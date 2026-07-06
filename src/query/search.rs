use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

#[derive(Debug, Clone)]
struct PositiveFilterGroup {
    first_index: usize,
    filter: String,
    multiplicity: usize,
}

const MIN_PARALLEL_RARE_SIEVE_GROUPS: usize = 6;

/// Builds CTE-based search queries for ClickHouse.
///
/// Strategy:
///   1. Candidate pruning — if positive terms use selective projection-backed
///      features (`lexeme`, `lexeme_normalized`), identify matching
///      edition/scope pairs before the expensive full-scope GROUP BY. Complex
///      parallel searches may also use a conservative rare-term sieve when no
///      lexical sieve is available.
///   2. Scope matching — GROUP BY (edition + scope column) for non-Parallel scopes
///      to prevent cross-edition mixing of colliding IDs. Parallel scope groups
///      only by `text_unit_slug` (globally unique, intentionally cross-edition).
///      Parallel rows reconstruct `[scope_id]` directly instead of aggregating
///      a one-item slug array.
///   3. (Non-Parallel) Compute sort position + corpus rank from the
///      `tradition_ordering_index` dictionary, then deduplicate by
///      `text_unit_slugs` so the same verse matched by multiple editions
///      appears only once.
///   4. Paginate, returning `search_edition`, `text_unit_slugs`,
///      `hot_token_keys`, and `warm_token_keys`. `display_ref` is resolved by
///      the application layer.
pub struct SearchQueryBuilder {
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
    /// Requested editions. Search terms are evaluated only inside this set.
    pub editions: Vec<String>,
    /// First requested edition — determines `search_edition` for Parallel scope.
    pub primary_edition: String,
    /// SQL expression for ordering (applied via `arrayMap` over text_unit_slugs).
    /// The lambda variable is `s`.
    pub order_dict_expr: String,
    /// Optional text_unit_slug subquery for range filtering.
    pub range_text_unit_subquery: Option<String>,
    pub page_size: u32,
    pub page: u32,
}

impl SearchQueryBuilder {
    pub fn new(
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        editions: Vec<String>,
        primary_edition: String,
        order_dict_expr: String,
    ) -> Self {
        let editions = if editions.is_empty() {
            vec![primary_edition.clone()]
        } else {
            editions
        };

        Self {
            scope,
            terms,
            editions,
            primary_edition,
            order_dict_expr,
            range_text_unit_subquery: None,
            page_size: 10,
            page: 0,
        }
    }

    pub fn with_range_text_unit_subquery(mut self, subquery: Option<String>) -> Self {
        self.range_text_unit_subquery = subquery;
        self
    }

    pub fn with_pagination(mut self, page: u32, page_size: u32) -> Self {
        self.page = page;
        self.page_size = page_size;
        self
    }

    fn is_parallel(&self) -> bool {
        matches!(self.scope, SearchScope::Parallel)
    }

    // ── public query builders ──────────────────────────────────────────

    /// Paginated search query — one row per matched canonical verse.
    pub fn build_page(&self) -> String {
        let mut ctes: Vec<String> = Vec::new();

        if let Some(sieve) = self.build_candidate_sieve() {
            ctes.push(format!("candidate_scopes AS (\n    {sieve}\n)"));
        }
        ctes.push(format!(
            "matched_scopes AS (\n    {}\n)",
            self.build_matched_scopes(true, !self.is_parallel(), !self.is_parallel())
        ));

        let offset = self.page * self.page_size;

        if self.is_parallel() {
            // Parallel: sort + paginate directly from matched_scopes.
            // No ref_lookup join — app layer resolves display_ref.
            let edition = escape_sql_string(&self.primary_edition);
            let order_dict_expr =
                Self::order_dict_expr_for_slug_expr(&self.primary_edition, "scope_id");
            let corpus_rank_expr = Self::corpus_rank_expr_for("scope_id");

            format!(
                "WITH\n{ctes}\n\
                SELECT\n    \
                    '{edition}' AS search_edition,\n    \
                    CAST([] AS Array(String)) AS display_ref,\n    \
                    [scope_id] AS text_unit_slugs,\n    \
                    toUInt32(ifNull({order_dict_expr}, 0)) AS min_sort_pos,\n    \
                    hot_token_keys,\n    \
                    CAST([] AS Array(String)) AS warm_token_keys\n\
                FROM matched_scopes\n\
                ORDER BY {corpus_rank_expr} ASC, min_sort_pos ASC\n\
                LIMIT {limit} OFFSET {offset}",
                ctes = ctes.join(",\n"),
                edition = edition,
                order_dict_expr = order_dict_expr,
                corpus_rank_expr = corpus_rank_expr,
                limit = self.page_size,
                offset = offset,
            )
        } else {
            // Non-Parallel: compute sort position from dict, dedup, paginate.
            ctes.push(format!(
                "scope_hits AS (\n    {}\n)",
                self.build_scope_hits()
            ));
            ctes.push(format!("deduped AS (\n    {}\n)", self.build_deduped()));

            format!(
                "WITH\n{ctes}\n\
                SELECT\n    \
                    search_edition,\n    \
                    CAST([] AS Array(String)) AS display_ref,\n    \
                    text_unit_slugs,\n    \
                    min_sort_pos,\n    \
                    hot_token_keys,\n    \
                    warm_token_keys\n\
                FROM deduped\n\
                ORDER BY min_corpus_rank ASC, min_sort_pos ASC\n\
                LIMIT {limit} OFFSET {offset}",
                ctes = ctes.join(",\n"),
                limit = self.page_size,
                offset = offset,
            )
        }
    }

    /// Count query — returns a single `total_count` row.
    pub fn build_count(&self) -> String {
        let mut ctes: Vec<String> = Vec::new();

        if let Some(sieve) = self.build_candidate_sieve() {
            ctes.push(format!("candidate_scopes AS (\n    {sieve}\n)"));
        }
        ctes.push(format!(
            "matched_scopes AS (\n    {}\n)",
            self.build_matched_scopes(false, false, !self.is_parallel())
        ));

        if self.is_parallel() {
            // Each matched_scopes row is already a unique text_unit_slug.
            format!(
                "WITH\n{ctes}\n\
                SELECT count() AS total_count FROM matched_scopes",
                ctes = ctes.join(",\n"),
            )
        } else {
            // Dedup by text_unit_slugs across editions.
            format!(
                "WITH\n{ctes}\n\
                SELECT count() AS total_count\n\
                FROM (SELECT text_unit_slugs FROM matched_scopes GROUP BY text_unit_slugs)",
                ctes = ctes.join(",\n"),
            )
        }
    }

    // ── CTE fragments ──────────────────────────────────────────────────

    /// Produce a candidate_scopes CTE for projection-backed positive terms.
    /// This first pass groups only matching tokens, then the main pass fetches
    /// complete scopes so warm-token highlighting remains exact.
    fn build_candidate_sieve(&self) -> Option<String> {
        let candidate_groups = self.candidate_filter_groups();
        if candidate_groups.is_empty() {
            return None;
        }

        let scope_col = self.scope.group_column();
        let set_cover_token_expr = self.set_cover_token_expr();
        let filters: Vec<&str> = candidate_groups
            .iter()
            .map(|group| group.filter.as_str())
            .collect();

        let mut where_clauses = vec![self.edition_filter(), self.scope.group_filter().to_string()];
        if let Some(ref subquery) = self.range_text_unit_subquery {
            where_clauses.push(format!("text_unit_slug IN ({subquery})"));
        }
        where_clauses.push(format!(
            "({})",
            filters
                .iter()
                .map(|filter| format!("({filter})"))
                .collect::<Vec<_>>()
                .join(" OR ")
        ));

        let requires_set_cover = candidate_groups.len() > 1;
        let mut select_exprs = Vec::new();
        let mut having_clauses = Vec::new();
        let mut token_aliases = Vec::new();
        for group in &candidate_groups {
            let filter = group.filter.as_str();
            if requires_set_cover {
                let alias = format!("c{}_tokens", group.first_index);
                select_exprs.push(format!(
                    "groupArrayIf({set_cover_token_expr}, {filter}) AS {alias}"
                ));
                having_clauses.push(format!("length({alias}) >= {}", group.multiplicity));
                for _ in 0..group.multiplicity {
                    token_aliases.push(alias.clone());
                }
            } else {
                let alias = format!("c{}_count", group.first_index);
                select_exprs.push(format!("countIf({filter}) AS {alias}"));
                having_clauses.push(format!("{alias} >= {}", group.multiplicity));
            }
        }

        if requires_set_cover {
            having_clauses.push(format!(
                "set_cover_possible([{}]) = 1",
                token_aliases.join(", ")
            ));
        }

        if !self.is_parallel() {
            select_exprs.insert(0, "textual_edition_slug".to_string());
        }
        select_exprs.insert(0, format!("{scope_col} AS scope_id"));
        let group_by = if self.is_parallel() {
            scope_col.to_string()
        } else {
            format!("textual_edition_slug, {scope_col}")
        };

        Some(format!(
            "SELECT\n        \
                {select_exprs}\n    \
            FROM tokens\n    \
            WHERE {where_clause}\n    \
            GROUP BY {group_by}\n    \
            HAVING {having_clause}",
            select_exprs = select_exprs.join(",\n        "),
            where_clause = where_clauses.join("\n      AND "),
            group_by = group_by,
            having_clause = having_clauses.join("\n       AND "),
        ))
    }

    /// Phase 2: group by scope column, collect per-term token arrays.
    /// For non-Parallel scopes, includes `textual_edition_slug` in GROUP BY
    /// to prevent cross-edition mixing of colliding scope/verse IDs.
    fn build_matched_scopes(
        &self,
        include_token_keys: bool,
        include_warm_token_keys: bool,
        include_text_unit_slugs: bool,
    ) -> String {
        let scope_col = self.scope.group_column();
        let group_filter = self.scope.group_filter();
        let include_edition = !self.is_parallel();
        let set_cover_token_expr = self.set_cover_token_expr();

        let positive_groups = self.positive_filter_groups(false);
        let requires_set_cover = positive_groups.len() > 1;
        let mut select_exprs = Vec::new();
        let mut having_clauses = vec![group_filter.to_string()];
        let mut positive_term_ids = Vec::new();

        if include_edition {
            select_exprs.push("textual_edition_slug".to_string());
        }
        select_exprs.push(format!("{scope_col} AS scope_id"));

        for group in positive_groups {
            let filter = group.filter;

            if requires_set_cover {
                let alias = format!("t{}_tokens", group.first_index);
                select_exprs.push(format!(
                    "groupArrayIf({set_cover_token_expr}, {filter}) AS {alias}"
                ));
                having_clauses.push(format!("length({alias}) >= {}", group.multiplicity));
                for _ in 0..group.multiplicity {
                    positive_term_ids.push(alias.clone());
                }
            } else {
                let alias = format!("t{}_count", group.first_index);
                select_exprs.push(format!("countIf({filter}) AS {alias}"));
                having_clauses.push(format!("{alias} >= {}", group.multiplicity));
            }
        }

        for (i, term) in self
            .terms
            .iter()
            .enumerate()
            .filter(|(_, term)| term.inverted)
        {
            let filter = self.build_term_filter(term);
            let alias = format!("t{i}_count");

            select_exprs.push(format!("countIf({filter}) AS {alias}"));
            having_clauses.push(format!("{alias} = 0"));
        }

        if requires_set_cover {
            let arr = positive_term_ids.join(", ");
            having_clauses.push(format!("set_cover_possible([{arr}]) = 1"));
        }

        if include_token_keys {
            if let Some(filter) = self.positive_hot_filter() {
                select_exprs.push(format!(
                    "groupArrayIf(concat(textual_edition_slug, ':', toString(token_id)), {filter}) AS hot_token_keys"
                ));
            } else {
                select_exprs.push("CAST([] AS Array(String)) AS hot_token_keys".to_string());
            }
        }

        if include_warm_token_keys {
            if self.scope.has_warm_tokens() {
                select_exprs.push(
                    "groupArray(concat(textual_edition_slug, ':', toString(token_id))) AS warm_token_keys"
                        .to_string(),
                );
            } else {
                select_exprs.push("CAST([] AS Array(String)) AS warm_token_keys".to_string());
            }
        }

        if include_text_unit_slugs {
            select_exprs
                .push("arraySort(groupUniqArray(text_unit_slug)) AS text_unit_slugs".to_string());
        }

        let mut where_clauses: Vec<String> = vec![self.edition_filter(), group_filter.to_string()];

        if self.has_candidate_sieve() {
            if self.is_parallel() {
                where_clauses
                    .push("text_unit_slug IN (SELECT scope_id FROM candidate_scopes)".into());
            } else {
                where_clauses.push(format!(
                    "(textual_edition_slug, {scope_col}) IN (SELECT textual_edition_slug, scope_id FROM candidate_scopes)"
                ));
            }
        }

        // Apply the text-unit range even when a lexeme sieve is present.
        // The sieve only narrows candidate verse_ids; the final grouped rows
        // still need the slug-level range restriction to avoid cross-corpus leakage.
        if let Some(ref subquery) = self.range_text_unit_subquery {
            where_clauses.push(format!("text_unit_slug IN ({subquery})"));
        }

        let where_clause = where_clauses.join("\n      AND ");

        let group_by = if include_edition {
            format!("textual_edition_slug, {scope_col}")
        } else {
            scope_col.to_string()
        };

        format!(
            "SELECT\n        \
                {select_exprs}\n    \
            FROM tokens\n    \
            WHERE {where_clause}\n    \
            GROUP BY {group_by}\n    \
            HAVING {having_clause}",
            select_exprs = select_exprs.join(",\n        "),
            where_clause = where_clause,
            group_by = group_by,
            having_clause = having_clauses.join("\n       AND "),
        )
    }

    /// Phase 3 (non-Parallel only): derive hot token keys from per-term arrays,
    /// compute corpus rank and sort position from the dictionary — no JOIN needed.
    fn build_scope_hits(&self) -> String {
        let order_dict_expr = &self.order_dict_expr;
        let corpus_rank_expr = Self::corpus_rank_lambda();
        let edition_rank_expr = self.edition_rank_expr();

        format!(
            "SELECT\n        \
                textual_edition_slug AS search_edition,\n        \
                {edition_rank_expr} AS edition_rank,\n        \
                scope_id,\n        \
                hot_token_keys,\n        \
                warm_token_keys,\n        \
                text_unit_slugs,\n        \
                ifNull(arrayMin(arrayMap(s -> {corpus_rank_expr}, text_unit_slugs)), 5) AS corpus_rank,\n        \
                ifNull(arrayMin(arrayMap(s -> {order_dict_expr}, text_unit_slugs)), 0) AS sort_pos\n    \
            FROM matched_scopes",
            corpus_rank_expr = corpus_rank_expr,
            order_dict_expr = order_dict_expr,
            edition_rank_expr = edition_rank_expr,
        )
    }

    fn corpus_rank_lambda() -> String {
        Self::corpus_rank_expr_for("s")
    }

    fn corpus_rank_expr_for(slug_expr: &str) -> String {
        format!(
            "multiIf(\
                dictGetOrDefault('tradition_ordering_index', 'corpus', {slug_expr}, '') = 'ot', 1,\
                dictGetOrDefault('tradition_ordering_index', 'corpus', {slug_expr}, '') = 'dc', 2,\
                dictGetOrDefault('tradition_ordering_index', 'corpus', {slug_expr}, '') = 'nt', 3,\
                dictGetOrDefault('tradition_ordering_index', 'corpus', {slug_expr}, '') = 'af', 4,\
                5)"
        )
    }

    /// Phase 5: deduplicate by text_unit_slugs so the same canonical verse
    /// matched by multiple editions appears only once. Picks the row with
    /// the best (lowest) sort_pos.
    fn build_deduped(&self) -> String {
        "SELECT\n        \
            argMin(search_edition, (corpus_rank, sort_pos, edition_rank, scope_id)) AS search_edition,\n        \
            text_unit_slugs,\n        \
            min(corpus_rank) AS min_corpus_rank,\n        \
            toUInt32(min(sort_pos)) AS min_sort_pos,\n        \
            argMin(hot_token_keys, (corpus_rank, sort_pos, edition_rank, scope_id)) AS hot_token_keys,\n        \
            argMin(warm_token_keys, (corpus_rank, sort_pos, edition_rank, scope_id)) AS warm_token_keys\n    \
        FROM scope_hits\n    \
        GROUP BY text_unit_slugs"
            .to_string()
    }

    // ── helpers ────────────────────────────────────────────────────────

    fn build_term_filter(&self, term: &SearchTerm) -> String {
        if term.features.is_empty() {
            return "1=1".into();
        }

        let mut features = term.features.iter().collect::<Vec<_>>();
        features.sort_by_key(|(field, _)| field.as_str());

        features
            .into_iter()
            .map(|(field, value)| {
                let col = match field.as_str() {
                    "case" => "case_",
                    other => other,
                };
                format!("`{}` = '{}'", col, escape_sql_string(value))
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn positive_filter_groups(&self, sieveable_only: bool) -> Vec<PositiveFilterGroup> {
        self.positive_filter_groups_by(|term| {
            !sieveable_only || Self::is_projection_sieveable_term(term)
        })
    }

    fn positive_filter_groups_by(
        &self,
        mut should_include: impl FnMut(&SearchTerm) -> bool,
    ) -> Vec<PositiveFilterGroup> {
        let mut groups: Vec<PositiveFilterGroup> = Vec::new();
        for (i, term) in self.terms.iter().enumerate() {
            if term.inverted || !should_include(term) {
                continue;
            }

            let filter = self.build_term_filter(term);
            if let Some(group) = groups.iter_mut().find(|group| group.filter == filter) {
                group.multiplicity += 1;
            } else {
                groups.push(PositiveFilterGroup {
                    first_index: i,
                    filter,
                    multiplicity: 1,
                });
            }
        }
        groups
    }

    fn has_candidate_sieve(&self) -> bool {
        !self.candidate_filter_groups().is_empty()
    }

    fn candidate_filter_groups(&self) -> Vec<PositiveFilterGroup> {
        let projection_groups = self.positive_filter_groups_by(Self::is_projection_sieveable_term);
        if !projection_groups.is_empty() {
            return projection_groups;
        }

        if !self.is_parallel() {
            return Vec::new();
        }

        let positive_groups = self.positive_filter_groups(false);
        if positive_groups.len() < MIN_PARALLEL_RARE_SIEVE_GROUPS {
            return Vec::new();
        }

        self.best_parallel_rare_sieve_group().into_iter().collect()
    }

    fn best_parallel_rare_sieve_group(&self) -> Option<PositiveFilterGroup> {
        let mut best_rank: Option<u8> = None;
        let mut groups: Vec<PositiveFilterGroup> = Vec::new();

        for (i, term) in self.terms.iter().enumerate() {
            if term.inverted {
                continue;
            }

            let Some(rank) = Self::parallel_rare_sieve_rank(term) else {
                continue;
            };

            if best_rank.map_or(true, |best| rank < best) {
                best_rank = Some(rank);
                groups.clear();
            } else if best_rank != Some(rank) {
                continue;
            }

            let filter = self.build_term_filter(term);
            if let Some(group) = groups.iter_mut().find(|group| group.filter == filter) {
                group.multiplicity += 1;
            } else {
                groups.push(PositiveFilterGroup {
                    first_index: i,
                    filter,
                    multiplicity: 1,
                });
            }
        }

        groups.into_iter().min_by_key(|group| group.first_index)
    }

    fn positive_hot_filter(&self) -> Option<String> {
        let groups = self.positive_filter_groups(false);
        match groups.len() {
            0 => None,
            1 => Some(groups[0].filter.clone()),
            _ => Some(
                groups
                    .into_iter()
                    .map(|group| format!("({})", group.filter))
                    .collect::<Vec<_>>()
                    .join(" OR "),
            ),
        }
    }

    fn is_projection_sieveable_term(term: &SearchTerm) -> bool {
        term.features.contains_key("lexeme") || term.features.contains_key("lexeme_normalized")
    }

    fn parallel_rare_sieve_rank(term: &SearchTerm) -> Option<u8> {
        if term.features.len() != 1 {
            return None;
        }

        match term.features.get("part_of_speech").map(String::as_str) {
            Some("ptcl") => Some(0),
            _ => None,
        }
    }

    /// Token identity used only inside set-cover checks. Returned hot/warm
    /// marker keys stay edition-qualified token IDs for text hydration.
    fn set_cover_token_expr(&self) -> &'static str {
        if self.is_parallel() {
            "token_uuid"
        } else {
            "token_id"
        }
    }

    fn edition_filter(&self) -> String {
        if self.editions.len() == 1 {
            return format!(
                "textual_edition_slug = '{}'",
                escape_sql_string(&self.editions[0])
            );
        }

        let editions = self
            .editions
            .iter()
            .map(|edition| format!("'{}'", escape_sql_string(edition)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("textual_edition_slug IN ({editions})")
    }

    fn edition_rank_expr(&self) -> String {
        let editions = self
            .editions
            .iter()
            .map(|edition| format!("'{}'", escape_sql_string(edition)))
            .collect::<Vec<_>>()
            .join(", ");

        format!("indexOf([{editions}], textual_edition_slug)")
    }

    /// Build an `order_dict_expr` string for the tradition_ordering_index dictionary.
    /// The expression uses `s` as the lambda variable (for arrayMap over text_unit_slugs).
    pub fn order_dict_expr_for(primary_edition: &str) -> String {
        Self::order_dict_expr_for_slug_expr(primary_edition, "s")
    }

    fn order_dict_expr_for_slug_expr(primary_edition: &str, slug_expr: &str) -> String {
        match primary_edition {
            "bible.bhsa" | "bible.jps" => format!(
                "coalesce(\
                    dictGetOrDefault('tradition_ordering_index', 'position_in_bhs', {slug_expr}, toNullable(toUInt32(0))),\
                    dictGetOrDefault('tradition_ordering_index', 'position_in_default', {slug_expr}, toNullable(toUInt32(0)))\
                )"
            ),
            "bible.rahlfs_lxx" | "bible.en_lxx" => format!(
                "coalesce(\
                    dictGetOrDefault('tradition_ordering_index', 'position_in_lxx', {slug_expr}, toNullable(toUInt32(0))),\
                    dictGetOrDefault('tradition_ordering_index', 'position_in_default', {slug_expr}, toNullable(toUInt32(0)))\
                )"
            ),
            _ => format!(
                "dictGetOrDefault('tradition_ordering_index', 'position_in_default', {slug_expr}, toNullable(toUInt32(0)))"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_term(features: Vec<(&str, &str)>, inverted: bool) -> SearchTerm {
        SearchTerm {
            id: "t0".into(),
            inverted,
            features: features
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn builder_for(
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        edition: &str,
    ) -> SearchQueryBuilder {
        SearchQueryBuilder::new(
            scope,
            terms,
            vec![edition.into()],
            edition.into(),
            SearchQueryBuilder::order_dict_expr_for(edition),
        )
    }

    #[test]
    fn single_lexeme_clause_search_uses_candidate_sieve() {
        let builder = builder_for(
            SearchScope::Clause,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(sql.contains("candidate_scopes"));
        assert!(sql.contains("`lexeme` = 'דבר'"));
        assert!(sql.contains("clause_node_id AS scope_id"));
        assert!(sql.contains("textual_edition_slug = 'bible.bhsa'"));
        assert!(sql.contains("LIMIT 10 OFFSET 0"));
        // Non-parallel: edition in GROUP BY
        assert!(sql.contains("GROUP BY textual_edition_slug, clause_node_id"));
        assert!(sql.contains(
            "(textual_edition_slug, clause_node_id) IN (SELECT textual_edition_slug, scope_id FROM candidate_scopes)"
        ));
    }

    #[test]
    fn pos_only_sentence_search_skips_candidate_scopes() {
        let builder = builder_for(
            SearchScope::Sentence,
            vec![
                make_term(vec![("part_of_speech", "verb")], false),
                make_term(vec![("part_of_speech", "noun")], false),
            ],
            "bible.sblgnt",
        );
        let sql = builder.build_page();
        assert!(!sql.contains("candidate_scopes"));
        assert!(sql.contains("sentence_node_id AS scope_id"));
        assert!(sql.contains("set_cover_possible([t0_tokens, t1_tokens])"));
        assert!(sql.contains("GROUP BY textual_edition_slug, sentence_node_id"));
    }

    #[test]
    fn duplicate_positive_filters_reuse_one_aggregation_alias() {
        let builder = builder_for(
            SearchScope::Parallel,
            vec![
                make_term(vec![("number", "sg")], false),
                make_term(vec![("number", "sg")], false),
                make_term(vec![("number", "sg")], false),
            ],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert_eq!(
            sql.matches("countIf(`number` = 'sg') AS t0_count").count(),
            1
        );
        assert_eq!(
            sql.matches("groupArrayIf(concat(textual_edition_slug, ':', toString(token_id)), `number` = 'sg')")
                .count(),
            1
        );
        assert!(sql.contains("t0_count >= 3"));
        assert!(!sql.contains("set_cover_possible"));
        assert!(!sql.contains("t1_token_keys"));
        assert!(!sql.contains("t2_token_keys"));
    }

    #[test]
    fn parallel_set_cover_uses_global_token_identity_but_returns_edition_qualified_hot_keys() {
        let builder = builder_for(
            SearchScope::Parallel,
            vec![
                make_term(vec![("part_of_speech", "verb")], false),
                make_term(vec![("part_of_speech", "noun")], false),
            ],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(sql.contains("groupArrayIf(token_uuid, `part_of_speech` = 'verb') AS t0_tokens"));
        assert!(!sql.contains("candidate_scopes"));
        assert!(sql.contains("set_cover_possible([t0_tokens, t1_tokens])"));
        assert!(sql.contains(
            "groupArrayIf(concat(textual_edition_slug, ':', toString(token_id)), (`part_of_speech` = 'verb') OR (`part_of_speech` = 'noun')) AS hot_token_keys"
        ));
        assert!(!sql.contains("t0_token_keys"));
        assert!(!sql.contains("t1_token_keys"));
    }

    #[test]
    fn parallel_rare_pos_term_uses_candidate_sieve() {
        let builder = builder_for(
            SearchScope::Parallel,
            vec![
                make_term(vec![("number", "sg")], false),
                make_term(vec![("number", "pl")], false),
                make_term(vec![("part_of_speech", "ptcl")], false),
                make_term(vec![("person", "1")], false),
                make_term(vec![("gender", "masc")], false),
                make_term(vec![("case", "nom")], false),
            ],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(sql.contains("candidate_scopes"));
        assert!(sql.contains("`part_of_speech` = 'ptcl'"));
        assert!(sql.contains("text_unit_slug IN (SELECT scope_id FROM candidate_scopes)"));
        assert!(sql.contains("groupArrayIf(token_uuid, `number` = 'sg') AS t0_tokens"));
        assert!(sql.contains("groupArrayIf(token_uuid, `person` = '1') AS t3_tokens"));
        assert!(sql.contains(
            "set_cover_possible([t0_tokens, t1_tokens, t2_tokens, t3_tokens, t4_tokens, t5_tokens])"
        ));
    }

    #[test]
    fn ordinary_parallel_rare_pos_term_skips_candidate_sieve() {
        let builder = builder_for(
            SearchScope::Parallel,
            vec![
                make_term(vec![("number", "sg")], false),
                make_term(vec![("part_of_speech", "ptcl")], false),
                make_term(vec![("person", "1")], false),
                make_term(vec![("gender", "masc")], false),
            ],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(!sql.contains("candidate_scopes"));
        assert!(sql.contains("groupArrayIf(token_uuid, `part_of_speech` = 'ptcl') AS t1_tokens"));
    }

    #[test]
    fn inverted_term_requires_zero_length() {
        let builder = builder_for(
            SearchScope::Verse,
            vec![
                make_term(vec![("lexeme", "דבר"), ("stem", "piel")], false),
                make_term(vec![("lexeme", "אֱלֹהִים")], true),
            ],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(sql.contains("countIf(`lexeme` = 'דבר' AND `stem` = 'piel') AS t0_count"));
        assert!(sql.contains("t0_count >= 1"));
        assert!(sql.contains("countIf(`lexeme` = 'אֱלֹהִים') AS t1_count"));
        assert!(sql.contains("t1_count = 0"));
        // Only t0 is positive, so no set_cover_possible needed
        assert!(!sql.contains("set_cover_possible"));
    }

    #[test]
    fn count_query_deduplicates_by_text_unit_slugs() {
        let builder = builder_for(
            SearchScope::Clause,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            "bible.bhsa",
        );
        let sql = builder.build_count();
        assert!(sql.contains("count() AS total_count"));
        assert!(sql.contains("GROUP BY text_unit_slugs"));
        assert!(sql.contains("matched_scopes"));
    }

    #[test]
    fn non_parallel_dedupe_uses_stable_scope_and_edition_tie_breakers() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Sentence,
            vec![
                make_term(vec![("part_of_speech", "verb")], false),
                make_term(vec![("part_of_speech", "noun")], false),
            ],
            vec!["bible.sblgnt".into(), "bible.net".into()],
            "bible.sblgnt".into(),
            SearchQueryBuilder::order_dict_expr_for("bible.sblgnt"),
        );

        let sql = builder.build_page();
        assert!(sql.contains("arraySort(groupUniqArray(text_unit_slug)) AS text_unit_slugs"));
        assert!(sql.contains(
            "indexOf(['bible.sblgnt', 'bible.net'], textual_edition_slug) AS edition_rank"
        ));
        assert!(sql.contains("scope_id"));
        assert!(sql.contains(
            "argMin(hot_token_keys, (corpus_rank, sort_pos, edition_rank, scope_id)) AS hot_token_keys"
        ));
        assert!(sql.contains(
            "argMin(warm_token_keys, (corpus_rank, sort_pos, edition_rank, scope_id)) AS warm_token_keys"
        ));
    }

    #[test]
    fn verse_scope_emits_no_warm_tokens() {
        let builder = builder_for(
            SearchScope::Verse,
            vec![make_term(vec![("lexeme", "λόγος")], false)],
            "bible.sblgnt",
        );
        let sql = builder.build_page();
        assert!(sql.contains("CAST([] AS Array(String)) AS warm_token_keys"));
    }

    #[test]
    fn non_projection_term_still_has_edition_and_scope_filters() {
        let builder = builder_for(
            SearchScope::Verse,
            vec![make_term(vec![("case", "nom")], false)],
            "bible.sblgnt",
        );
        let sql = builder.build_page();
        assert!(!sql.contains("candidate_scopes"));
        assert!(sql.contains("WHERE textual_edition_slug = 'bible.sblgnt'"));
        assert!(sql.contains("verse_id != 0"));
    }

    #[test]
    fn range_filter_applied_in_sieve_when_lexeme_present() {
        let builder = builder_for(
            SearchScope::Verse,
            vec![make_term(vec![("lexeme", "λόγος")], false)],
            "bible.sblgnt",
        )
        .with_range_text_unit_subquery(Some(
            "SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = 'nt'".into(),
        ));
        let sql = builder.build_page();
        assert!(sql.contains("text_unit_slug IN (SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = 'nt')"));
        assert!(sql.matches("text_unit_slug IN (SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = 'nt')").count() >= 2);
    }

    #[test]
    fn parallel_scope_does_not_group_by_edition() {
        let builder = builder_for(
            SearchScope::Parallel,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            "bible.bhsa",
        );
        let sql = builder.build_page();
        assert!(sql.contains("text_unit_slug AS scope_id"));
        // Parallel: no edition in GROUP BY
        assert!(!sql.contains("GROUP BY textual_edition_slug"));
        assert!(sql.contains("GROUP BY text_unit_slug"));
        assert!(sql.contains("[scope_id] AS text_unit_slugs"));
        assert!(!sql.contains("groupUniqArray(text_unit_slug) AS text_unit_slugs"));
        // Hot tokens are edition-qualified so every matching parallel edition can be highlighted.
        assert!(sql.contains(
            "groupArrayIf(concat(textual_edition_slug, ':', toString(token_id)), `lexeme` = 'דבר') AS hot_token_keys"
        ));
        assert!(sql.contains("hot_token_keys"));
        // Warm tokens empty for parallel
        assert!(sql.contains("CAST([] AS Array(String)) AS warm_token_keys"));
    }
}
