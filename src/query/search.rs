use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

/// Builds CTE-based search queries for ClickHouse.
///
/// Strategy:
///   1. Candidate pruning — if any positive term has a `lexeme` filter, use the
///      `lexeme_lookup` projection to identify candidate verse_ids before the
///      expensive GROUP BY on the scope column.
///   2. Scope matching — GROUP BY (edition + scope column) for non-Parallel scopes
///      to prevent cross-edition mixing of colliding IDs. Parallel scope groups
///      only by `text_unit_slug` (globally unique, intentionally cross-edition).
///   3. Flatten to verse level, resolve text_unit_slugs via ref_lookup, compute
///      sort position via the `tradition_ordering_index` dictionary.
///   4. Deduplicate by `text_unit_slugs` so the same canonical verse matched by
///      multiple editions appears only once.
///   5. Paginate, returning `search_edition`, `display_ref`, `text_unit_slugs`,
///      `hot_tokens`, and `warm_tokens`.
pub struct SearchQueryBuilder {
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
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
        order_dict_expr: String,
    ) -> Self {
        Self {
            scope,
            terms,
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

    /// Paginated search query returning search_edition, display_ref, text_unit_slugs,
    /// sort_pos, hot_tokens, warm_tokens — one row per matched canonical verse.
    pub fn build_page(&self) -> String {
        let mut ctes: Vec<String> = Vec::new();

        if let Some(sieve) = self.build_candidate_sieve() {
            ctes.push(format!("candidate_verses AS (\n    {sieve}\n)"));
        }
        ctes.push(format!(
            "matched_scopes AS (\n    {}\n)",
            self.build_matched_scopes()
        ));
        ctes.push(format!(
            "verse_hits AS (\n    {}\n)",
            self.build_verse_hits()
        ));
        ctes.push(format!(
            "hit_refs AS (\n    {}\n)",
            self.build_hit_refs()
        ));
        ctes.push(format!(
            "deduped AS (\n    {}\n)",
            self.build_deduped()
        ));

        let offset = self.page * self.page_size;

        format!(
            "WITH\n{ctes}\n\
            SELECT\n    \
                search_edition,\n    \
                verse_reference AS display_ref,\n    \
                text_unit_slugs,\n    \
                min_sort_pos,\n    \
                hot_tokens,\n    \
                warm_tokens\n\
            FROM deduped\n\
            ORDER BY min_corpus_rank ASC, min_sort_pos ASC\n\
            LIMIT {limit} OFFSET {offset}",
            ctes = ctes.join(",\n"),
            limit = self.page_size,
            offset = offset,
        )
    }

    /// Count query — returns a single `total_count` row.
    pub fn build_count(&self) -> String {
        let mut ctes: Vec<String> = Vec::new();

        if let Some(sieve) = self.build_candidate_sieve() {
            ctes.push(format!("candidate_verses AS (\n    {sieve}\n)"));
        }
        ctes.push(format!(
            "matched_scopes AS (\n    {}\n)",
            self.build_matched_scopes()
        ));
        ctes.push(format!(
            "verse_hits AS (\n    {}\n)",
            self.build_verse_hits()
        ));
        ctes.push(format!(
            "hit_refs AS (\n    {}\n)",
            self.build_hit_refs()
        ));

        format!(
            "WITH\n{ctes}\n\
            SELECT count() AS total_count\n\
            FROM (SELECT text_unit_slugs FROM hit_refs GROUP BY text_unit_slugs)",
            ctes = ctes.join(",\n"),
        )
    }

    // ── CTE fragments ──────────────────────────────────────────────────

    /// If any positive term filters on `lexeme`, produce a candidate_verses CTE
    /// that exploits the `lexeme_lookup` projection for a fast initial sieve.
    fn build_candidate_sieve(&self) -> Option<String> {
        let lexeme_term = self
            .terms
            .iter()
            .find(|t| !t.inverted && t.features.contains_key("lexeme"));
        let lexeme_term = lexeme_term?;
        let lexeme_value = escape_sql_string(lexeme_term.features.get("lexeme").unwrap());

        let mut where_clauses = vec![
            format!("lexeme = '{lexeme_value}'"),
        ];
        if let Some(ref subquery) = self.range_text_unit_subquery {
            where_clauses.push(format!("text_unit_slug IN ({subquery})"));
        }

        Some(format!(
            "SELECT DISTINCT verse_id\n    FROM tokens\n    WHERE {where_clause}",
            where_clause = where_clauses.join("\n      AND "),
        ))
    }

    /// Phase 2: group by scope column, collect per-term token arrays.
    /// For non-Parallel scopes, includes `textual_edition_slug` in GROUP BY
    /// to prevent cross-edition mixing of colliding scope/verse IDs.
    fn build_matched_scopes(&self) -> String {
        let scope_col = self.scope.group_column();
        let group_filter = self.scope.group_filter();
        let include_edition = !self.is_parallel();

        let mut group_array_exprs = Vec::new();
        let mut having_clauses = vec![group_filter.to_string()];
        let mut positive_term_ids = Vec::new();

        for (i, term) in self.terms.iter().enumerate() {
            let filter = self.build_term_filter(term);
            let alias = format!("t{i}_tokens");

            group_array_exprs.push(format!("groupArrayIf(token_id, {filter}) AS {alias}"));

            if term.inverted {
                having_clauses.push(format!("length({alias}) = 0"));
            } else {
                having_clauses.push(format!("length({alias}) > 0"));
                positive_term_ids.push(alias);
            }
        }

        if positive_term_ids.len() >= 2 {
            let arr = positive_term_ids.join(", ");
            having_clauses.push(format!("set_cover_possible([{arr}]) = 1"));
        }

        let warm_select = if self.scope.has_warm_tokens() {
            ",\n        groupArray(token_id) AS warm_tokens"
        } else {
            ",\n        CAST([] AS Array(UInt32)) AS warm_tokens"
        };

        let mut where_clauses: Vec<String> = Vec::new();

        if self.build_candidate_sieve().is_some() {
            where_clauses
                .push("verse_id IN (SELECT verse_id FROM candidate_verses)".into());
        }

        // Range filter applied directly when there is no lexeme sieve
        if self.build_candidate_sieve().is_none() {
            if let Some(ref subquery) = self.range_text_unit_subquery {
                where_clauses.push(format!("text_unit_slug IN ({subquery})"));
            }
        }

        if scope_col != "verse_id" && scope_col != "text_unit_slug" {
            where_clauses.push(format!("{scope_col} != 0"));
        }

        let edition_select = if include_edition {
            "textual_edition_slug,\n        "
        } else {
            ""
        };
        let group_by = if include_edition {
            format!("textual_edition_slug, {scope_col}")
        } else {
            scope_col.to_string()
        };

        format!(
            "SELECT\n        \
                {edition_select}{scope_col} AS scope_id,\n        \
                {group_arrays}{warm_select},\n        \
                groupUniqArray(verse_id) AS scope_verse_ids\n    \
            FROM tokens\n    \
            WHERE {where_clause}\n    \
            GROUP BY {group_by}\n    \
            HAVING {having_clause}",
            edition_select = edition_select,
            scope_col = scope_col,
            group_arrays = group_array_exprs.join(",\n        "),
            warm_select = warm_select,
            where_clause = where_clauses.join("\n      AND "),
            group_by = group_by,
            having_clause = having_clauses.join("\n       AND "),
        )
    }

    /// Phase 3: flatten scopes to per-verse, aggregate hot + warm tokens.
    /// For non-Parallel scopes, preserves `textual_edition_slug` so that
    /// hot/warm token IDs stay associated with the correct edition.
    fn build_verse_hits(&self) -> String {
        let include_edition = !self.is_parallel();

        let positive_aliases: Vec<String> = self
            .terms
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.inverted)
            .map(|(i, _)| format!("t{i}_tokens"))
            .collect();

        let hot_expr = if positive_aliases.len() == 1 {
            format!(
                "arrayDistinct(arrayFlatten(groupArray({})))",
                positive_aliases[0]
            )
        } else {
            let concat_inner = positive_aliases
                .iter()
                .map(|a| format!("arrayFlatten(groupArray({a}))"))
                .collect::<Vec<_>>()
                .join(",\n                ");
            format!(
                "arrayDistinct(arrayConcat(\n                {concat_inner}\n            ))"
            )
        };

        let warm_expr = if self.scope.has_warm_tokens() {
            "arrayDistinct(arrayFlatten(groupArray(warm_tokens)))".to_string()
        } else {
            "CAST([] AS Array(UInt32))".to_string()
        };

        let edition_select = if include_edition {
            "textual_edition_slug,\n        "
        } else {
            ""
        };
        let group_by = if include_edition {
            "textual_edition_slug, v_id"
        } else {
            "v_id"
        };

        format!(
            "SELECT\n        \
                {edition_select}v_id AS verse_id,\n        \
                {hot_expr} AS hot_tokens,\n        \
                {warm_expr} AS warm_tokens\n    \
            FROM matched_scopes\n    \
            ARRAY JOIN scope_verse_ids AS v_id\n    \
            GROUP BY {group_by}",
            edition_select = edition_select,
            hot_expr = hot_expr,
            warm_expr = warm_expr,
            group_by = group_by,
        )
    }

    /// Phase 4: join with ref_lookup to get verse_reference, text_unit_slugs,
    /// and compute sort position via the dictionary.
    ///
    /// For non-Parallel scopes, self-joins on `vh.textual_edition_slug` so each
    /// hit gets its own edition's ref_lookup row. For Parallel scope, there is no
    /// edition column on verse_hits — we use the `text_unit_slug` (scope_id) to
    /// look up ref_lookup directly via `hasAny`.
    fn build_hit_refs(&self) -> String {
        let order_dict_expr = &self.order_dict_expr;
        // corpus_rank: ot=1, dc=2, nt=3, af=4, unknown=5
        let corpus_rank_expr = "multiIf(\
            dictGetOrDefault('tradition_ordering_index', 'corpus', s, '') = 'ot', 1,\
            dictGetOrDefault('tradition_ordering_index', 'corpus', s, '') = 'dc', 2,\
            dictGetOrDefault('tradition_ordering_index', 'corpus', s, '') = 'nt', 3,\
            dictGetOrDefault('tradition_ordering_index', 'corpus', s, '') = 'af', 4,\
            5)";

        if self.is_parallel() {
            format!(
                "SELECT\n        \
                    rl.textual_edition_slug AS search_edition,\n        \
                    vh.verse_id,\n        \
                    vh.hot_tokens,\n        \
                    vh.warm_tokens,\n        \
                    rl.verse_reference,\n        \
                    rl.text_unit_slugs,\n        \
                    ifNull(arrayMin(arrayMap(s -> {corpus_rank_expr}, rl.text_unit_slugs)), 5) AS corpus_rank,\n        \
                    ifNull(arrayMin(arrayMap(s -> {order_dict_expr}, rl.text_unit_slugs)), 0) AS sort_pos\n    \
                FROM verse_hits vh\n    \
                JOIN ref_lookup rl ON rl.verse_id = vh.verse_id",
                corpus_rank_expr = corpus_rank_expr,
                order_dict_expr = order_dict_expr,
            )
        } else {
            format!(
                "SELECT\n        \
                    vh.textual_edition_slug AS search_edition,\n        \
                    vh.verse_id,\n        \
                    vh.hot_tokens,\n        \
                    vh.warm_tokens,\n        \
                    rl.verse_reference,\n        \
                    rl.text_unit_slugs,\n        \
                    ifNull(arrayMin(arrayMap(s -> {corpus_rank_expr}, rl.text_unit_slugs)), 5) AS corpus_rank,\n        \
                    ifNull(arrayMin(arrayMap(s -> {order_dict_expr}, rl.text_unit_slugs)), 0) AS sort_pos\n    \
                FROM verse_hits vh\n    \
                JOIN ref_lookup rl \
                    ON rl.textual_edition_slug = vh.textual_edition_slug AND rl.verse_id = vh.verse_id",
                corpus_rank_expr = corpus_rank_expr,
                order_dict_expr = order_dict_expr,
            )
        }
    }

    /// Phase 5: deduplicate by text_unit_slugs so the same canonical verse
    /// matched by multiple editions appears only once. Picks the row with
    /// the best (lowest) sort_pos.
    fn build_deduped(&self) -> String {
        "SELECT\n        \
            argMin(search_edition, (corpus_rank, sort_pos)) AS search_edition,\n        \
            argMin(verse_reference, (corpus_rank, sort_pos)) AS verse_reference,\n        \
            text_unit_slugs,\n        \
            min(corpus_rank) AS min_corpus_rank,\n        \
            toUInt32(min(sort_pos)) AS min_sort_pos,\n        \
            argMin(hot_tokens, (corpus_rank, sort_pos)) AS hot_tokens,\n        \
            argMin(warm_tokens, (corpus_rank, sort_pos)) AS warm_tokens\n    \
        FROM hit_refs\n    \
        GROUP BY text_unit_slugs"
            .to_string()
    }

    // ── helpers ────────────────────────────────────────────────────────

    fn build_term_filter(&self, term: &SearchTerm) -> String {
        if term.features.is_empty() {
            return "1=1".into();
        }

        term.features
            .iter()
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

    /// Build an `order_dict_expr` string for the tradition_ordering_index dictionary.
    /// The expression uses `s` as the lambda variable (for arrayMap over text_unit_slugs).
    pub fn order_dict_expr_for(primary_edition: &str) -> String {
        match primary_edition {
            "bible.bhsa" | "bible.jps" => "coalesce(\
                dictGetOrDefault('tradition_ordering_index', 'position_in_bhs', s, toNullable(toUInt32(0))),\
                dictGetOrDefault('tradition_ordering_index', 'position_in_default', s, toNullable(toUInt32(0)))\
            )".to_string(),
            "bible.rahlfs_lxx" | "bible.en_lxx" => "coalesce(\
                dictGetOrDefault('tradition_ordering_index', 'position_in_lxx', s, toNullable(toUInt32(0))),\
                dictGetOrDefault('tradition_ordering_index', 'position_in_default', s, toNullable(toUInt32(0)))\
            )".to_string(),
            _ => "dictGetOrDefault('tradition_ordering_index', 'position_in_default', s, toNullable(toUInt32(0)))".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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

    #[test]
    fn single_lexeme_clause_search_uses_candidate_sieve() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Clause,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            SearchQueryBuilder::order_dict_expr_for("bible.bhsa"),
        );
        let sql = builder.build_page();
        assert!(sql.contains("candidate_verses"));
        assert!(sql.contains("lexeme = 'דבר'"));
        assert!(sql.contains("clause_node_id AS scope_id"));
        assert!(sql.contains("LIMIT 10 OFFSET 0"));
        // Non-parallel: edition in GROUP BY
        assert!(sql.contains("GROUP BY textual_edition_slug, clause_node_id"));
    }

    #[test]
    fn no_lexeme_term_skips_sieve() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Sentence,
            vec![
                make_term(vec![("part_of_speech", "verb")], false),
                make_term(vec![("part_of_speech", "noun")], false),
            ],
            SearchQueryBuilder::order_dict_expr_for("bible.sblgnt"),
        );
        let sql = builder.build_page();
        assert!(!sql.contains("candidate_verses"));
        assert!(sql.contains("sentence_node_id AS scope_id"));
        assert!(sql.contains("set_cover_possible([t0_tokens, t1_tokens])"));
        assert!(sql.contains("GROUP BY textual_edition_slug, sentence_node_id"));
    }

    #[test]
    fn inverted_term_requires_zero_length() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Verse,
            vec![
                make_term(vec![("lexeme", "דבר"), ("stem", "piel")], false),
                make_term(vec![("lexeme", "אֱלֹהִים")], true),
            ],
            SearchQueryBuilder::order_dict_expr_for("bible.bhsa"),
        );
        let sql = builder.build_page();
        assert!(sql.contains("length(t0_tokens) > 0"));
        assert!(sql.contains("length(t1_tokens) = 0"));
        // Only t0 is positive, so no set_cover_possible needed
        assert!(!sql.contains("set_cover_possible"));
    }

    #[test]
    fn count_query_deduplicates_by_text_unit_slugs() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Clause,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            SearchQueryBuilder::order_dict_expr_for("bible.bhsa"),
        );
        let sql = builder.build_count();
        assert!(sql.contains("count() AS total_count"));
        assert!(sql.contains("GROUP BY text_unit_slugs"));
        assert!(sql.contains("hit_refs"));
    }

    #[test]
    fn verse_scope_emits_no_warm_tokens() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Verse,
            vec![make_term(vec![("lexeme", "λόγος")], false)],
            SearchQueryBuilder::order_dict_expr_for("bible.sblgnt"),
        );
        let sql = builder.build_page();
        assert!(sql.contains("CAST([] AS Array(UInt32)) AS warm_tokens"));
    }

    #[test]
    fn range_filter_applied_in_sieve_when_lexeme_present() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Verse,
            vec![make_term(vec![("lexeme", "λόγος")], false)],
            SearchQueryBuilder::order_dict_expr_for("bible.sblgnt"),
        )
        .with_range_text_unit_subquery(Some(
            "SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = 'nt'".into(),
        ));
        let sql = builder.build_page();
        assert!(sql.contains("text_unit_slug IN (SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = 'nt')"));
    }

    #[test]
    fn parallel_scope_does_not_group_by_edition() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Parallel,
            vec![make_term(vec![("lexeme", "דבר")], false)],
            SearchQueryBuilder::order_dict_expr_for("bible.bhsa"),
        );
        let sql = builder.build_page();
        assert!(sql.contains("text_unit_slug AS scope_id"));
        // Parallel: no edition in GROUP BY
        assert!(!sql.contains("GROUP BY textual_edition_slug"));
        assert!(sql.contains("GROUP BY text_unit_slug"));
    }
}
