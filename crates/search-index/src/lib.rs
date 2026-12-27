pub mod dictionary;
pub mod mapped;

#[cfg(test)]
mod fixture;

use roaring::RoaringBitmap;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Phrase,
    Clause,
    Sentence,
    Verse,
    Parallel,
}

impl ScopeKind {
    fn has_warm_tokens(self) -> bool {
        matches!(
            self,
            ScopeKind::Phrase | ScopeKind::Clause | ScopeKind::Sentence
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EditionId(u16);

impl EditionId {
    pub fn get(self) -> u16 {
        self.0
    }

    /// Ids normally come from a slug lookup. Verification walks them densely.
    #[doc(hidden)]
    pub fn from_raw(id: u16) -> Self {
        Self(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextUnitId(u32);

impl TextUnitId {
    pub fn get(self) -> u32 {
        self.0
    }

    #[doc(hidden)]
    pub fn from_raw(id: u32) -> Self {
        Self(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenKey {
    pub edition: EditionId,
    pub token_id: u32,
}

/// Extra tokens to light alongside a hot token of a term. An alignment
/// predicate supplies the partner words this way. Called only for the hot
/// tokens of one page of hits, so it may walk an index the engine knows
/// nothing about.
pub type Partners = Arc<dyn Fn(u32) -> Vec<u32> + Send + Sync>;

/// A restriction on which tokens a term may match, beyond its features.
///
/// The engine does not know what the restriction means. The caller resolves
/// it -- "this word, where the Septuagint renders it with ἀκούω" -- to the set
/// of tokens it admits, and the term simply matches fewer tokens. Scope
/// projection, the Hall shortcut, verification, ordering and paging are all
/// untouched, and because the mask is a set of token identities it says
/// something about each occurrence, not about the unit it sits in.
#[derive(Clone, Default)]
pub struct TokenMask {
    /// The tokens the term may match.
    pub tokens: RoaringBitmap,
    /// Names the restriction, so two terms with equal features and different
    /// masks are two terms and not one term asked for twice.
    pub signature: String,
    /// Tokens to mark hot alongside each hot token of the term, with their
    /// text units added to the hit's when they differ.
    pub partners: Option<Partners>,
}

impl fmt::Debug for TokenMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenMask")
            .field("tokens", &self.tokens.len())
            .field("signature", &self.signature)
            .field("partners", &self.partners.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchTerm {
    pub inverted: bool,
    pub features: BTreeMap<String, String>,
    /// A caller-resolved restriction on the term's tokens; `None` is no restriction.
    pub mask: Option<TokenMask>,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub scope: ScopeKind,
    pub editions: Vec<EditionId>,
    pub primary_edition: EditionId,
    pub terms: Vec<SearchTerm>,
    pub range: Option<TextUnitMask>,
    pub page: u32,
    pub page_size: u32,
    /// The order corpora's hits come in; `None` is the reading order
    /// (`CorpusOrder::READING`).
    pub corpus_order: Option<CorpusOrder>,
}

/// The order hits come in corpus by corpus, over the corpus ranks the
/// artifacts carry (data3's fixtures/corpora.json: ot 0, nt 1, dc 2, af 3,
/// philo 4, josephus 5). The ranks named come first, in the order named;
/// every other follows by rank. No two corpora ever share a place, so one
/// corpus's hits are never interleaved with another's however their passage
/// positions run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusOrder {
    place: [u8; 256],
}

impl CorpusOrder {
    /// The canon in the Septuagint's sequence (the deuterocanon before the
    /// New Testament), then the Apostolic Fathers, then Philo and Josephus.
    pub const READING: CorpusOrder = CorpusOrder::new(&[0, 2, 1, 3]);

    pub const fn new(first: &[u8]) -> Self {
        let mut place = [u8::MAX; 256];
        let mut taken = [false; 256];
        let mut next: u8 = 0;
        let mut i = 0;
        while i < first.len() {
            let rank = first[i] as usize;
            if !taken[rank] {
                taken[rank] = true;
                place[rank] = next;
                next = next.saturating_add(1);
            }
            i += 1;
        }
        let mut rank = 0;
        while rank < 256 {
            if !taken[rank] {
                place[rank] = next;
                next = next.saturating_add(1);
            }
            rank += 1;
        }
        Self { place }
    }

    /// Where a corpus (by its artifact rank) comes; lower is earlier.
    pub fn place_of(&self, corpus_rank: u8) -> u8 {
        self.place[corpus_rank as usize]
    }
}

impl Default for CorpusOrder {
    fn default() -> Self {
        Self::READING
    }
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub search_edition: EditionId,
    pub text_units: Vec<TextUnitId>,
    pub hot_token_keys: Vec<TokenKey>,
    pub warm_token_keys: Vec<TokenKey>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOutput {
    pub total: u64,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, Default)]
pub struct TextUnitMask {
    bitmap: RoaringBitmap,
}

impl TextUnitMask {
    pub fn is_empty(&self) -> bool {
        self.bitmap.is_empty()
    }

    pub fn contains(&self, id: TextUnitId) -> bool {
        self.bitmap.contains(id.0)
    }

    pub fn text_units(&self) -> &RoaringBitmap {
        &self.bitmap
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeClause {
    Corpus {
        corpus_ids: Vec<String>,
    },
    Book {
        book_tokens: Vec<String>,
    },
    ChapterRange {
        book_tokens: Vec<String>,
        start_chapter: u32,
        end_chapter: u32,
    },
    ChapterLabel {
        book_tokens: Vec<String>,
        chapter_label: String,
    },
    Exact {
        references: Vec<Vec<String>>,
    },
    VerseRange {
        start_references: Vec<Vec<String>>,
        end_references: Vec<Vec<String>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct HitSortKey {
    corpus_rank: u8,
    sort_pos: u32,
    edition_rank: usize,
    scope_id: u32,
}

#[derive(Debug, Clone)]
struct SelectedHit {
    sort_key: HitSortKey,
    scope_id: u32,
    search_edition: EditionId,
    text_units: Vec<TextUnitId>,
}

#[derive(Debug, Clone, Default)]
struct TextUnitMeta {
    corpus_rank: u8,
    position_default: u32,
    position_bhs: u32,
    position_lxx: u32,
}

/// The search engine over the compiled artifacts (`data3/compile`).
pub struct SearchIndex {
    mapped: mapped::MappedIndex,
}

impl SearchIndex {
    pub fn from_artifacts(index: mapped::MappedIndex) -> Self {
        Self { mapped: index }
    }

    /// The compiled artifacts. Lexeme profiles walk the token tables directly
    /// rather than going through a search.
    pub fn mapped(&self) -> &mapped::MappedIndex {
        &self.mapped
    }

    /// Tokens covered by a text-unit mask.
    pub fn token_mask(&self, mask: &TextUnitMask) -> RoaringBitmap {
        self.token_mask_for_text_units(mask)
    }

    /// Tokens carrying a feature value, or `None` when the index has never
    /// seen the value. What a term's feature resolves to, for a caller that
    /// wants to build a `TokenMask` from the same postings.
    pub fn feature_tokens(&self, key: &str, value: &str) -> Option<RoaringBitmap> {
        self.feature_tokens_of(normalize_feature_key(key), value)
    }

    /// Every token of these editions.
    pub fn tokens_of_editions(&self, editions: &[EditionId]) -> RoaringBitmap {
        self.edition_mask(editions)
    }

    pub fn edition_id(&self, slug: &str) -> Option<EditionId> {
        self.mapped.edition_id(slug)
    }

    pub fn edition_slug(&self, id: EditionId) -> Option<&str> {
        self.mapped.edition_slug(id)
    }

    pub fn text_unit_id(&self, slug: &str) -> Option<TextUnitId> {
        self.mapped.text_unit_id(slug)
    }

    pub fn text_unit_slug(&self, id: TextUnitId) -> Option<&str> {
        self.mapped.text_unit_slug(id)
    }

    fn text_unit_count(&self) -> usize {
        self.mapped.text_unit_count()
    }

    fn text_unit_meta_of(&self, id: TextUnitId) -> TextUnitMeta {
        let meta = self.mapped.slug_meta(id);
        TextUnitMeta {
            // The registry's rank (ot, nt, dc, af, philo, josephus); hits
            // are put in order by a query's `CorpusOrder`, which is free to
            // differ from it without the artifacts changing.
            corpus_rank: meta.corpus_rank,
            position_default: meta.position_default,
            position_bhs: meta.position_bhs,
            position_lxx: meta.position_lxx,
        }
    }

    /// Tokens carrying a feature value. `None` means the value is unknown, which
    /// makes the whole term empty -- distinct from a value with no tokens.
    fn feature_tokens_of(&self, key: &str, value: &str) -> Option<RoaringBitmap> {
        self.mapped.feature_tokens(key, value)
    }

    /// Scopes containing a token with this feature value. The postings are not
    /// partitioned by edition; see `MappedIndex::feature_scopes` for why the
    /// union is still exact.
    fn feature_scopes_of(&self, scope: ScopeKind, key: &str, value: &str) -> RoaringBitmap {
        self.mapped
            .feature_scopes(scope, key, value)
            .unwrap_or_default()
    }

    fn token_text_unit(&self, uuid: u32) -> Option<TextUnitId> {
        self.mapped.token_text_unit(uuid)
    }

    fn token_key_of(&self, uuid: u32) -> Option<TokenKey> {
        self.mapped.token_key(uuid)
    }

    fn scope_edition(&self, scope: ScopeKind, scope_id: u32) -> Option<EditionId> {
        self.mapped.scope_edition(scope, scope_id)
    }

    fn scope_raw_id(&self, scope: ScopeKind, scope_id: u32) -> u32 {
        self.mapped.scope_raw_id(scope, scope_id)
    }

    fn scope_text_units(&self, scope: ScopeKind, scope_id: u32) -> Vec<TextUnitId> {
        self.mapped.scope_text_units(scope, scope_id)
    }

    /// Mask from ids that index `slugs.txt`. Those ids *are* the text unit ids:
    /// every compiled artifact shares that one dictionary.
    pub fn text_unit_mask_from_ids(&self, ids: &[u32]) -> TextUnitMask {
        // The spine hands ids over sorted and distinct, which lets roaring fill
        // containers in bulk; anything else takes the one-at-a-time path.
        let bitmap = RoaringBitmap::from_sorted_iter(ids.iter().copied()).unwrap_or_else(|_| {
            let mut bitmap = RoaringBitmap::new();
            for id in ids {
                bitmap.insert(*id);
            }
            bitmap
        });
        TextUnitMask { bitmap }
    }

    pub fn text_unit_mask<'a>(&self, slugs: impl IntoIterator<Item = &'a str>) -> TextUnitMask {
        let mut bitmap = RoaringBitmap::new();
        for slug in slugs {
            if let Some(id) = self.text_unit_id(slug) {
                bitmap.insert(id.0);
            }
        }
        TextUnitMask { bitmap }
    }

    pub fn search(&self, query: &SearchQuery) -> SearchOutput {
        if query.terms.is_empty() || query.editions.is_empty() || query.page_size == 0 {
            return SearchOutput::default();
        }

        let edition_mask = self.edition_mask(&query.editions);
        if edition_mask.is_empty() {
            return SearchOutput::default();
        }

        // A range that keeps every token of the requested editions restricts
        // nothing, so it should cost nothing: `range=bible` over Bible editions,
        // `range=ot` over Hebrew ones. Otherwise the range would be materialised
        // as tokens and projected onto the scope, work that scales with the range
        // rather than with the answer.
        let range_token_mask = match query.range.as_ref() {
            None => None,
            Some(range) if self.range_covers_editions(&query.editions, range) => None,
            Some(range) => {
                let mask = self.token_mask_for_text_units(range);
                (!edition_mask.is_subset(&mask)).then_some(mask)
            }
        };
        let term_bitmaps = query
            .terms
            .iter()
            .map(|term| self.term_tokens(term, &edition_mask, range_token_mask.as_ref()))
            .collect::<Vec<_>>();

        let positive_groups = positive_groups(&query.terms);
        if positive_groups.is_empty() {
            return SearchOutput::default();
        }

        let broad_multifeature = (2..=3).contains(&positive_groups.len());
        let mut candidate_scopes: Option<RoaringBitmap> = None;
        for group in &positive_groups {
            let projected = self.candidate_scopes_for_term(
                &query.terms[group.term_index],
                query.scope,
                &term_bitmaps[group.term_index],
                broad_multifeature,
            );
            if let Some(candidate) = &mut candidate_scopes {
                *candidate &= &projected;
            } else {
                candidate_scopes = Some(projected);
            }
        }

        let mut candidate_scopes = candidate_scopes.unwrap_or_default();
        if range_token_mask.is_some() {
            // Candidates from the feature->scope postings are not range-aware,
            // and the verifiers below only enforce the range through the term
            // bitmaps, so narrow the candidates first. A parallel scope *is* its
            // text unit, so the range already is the projection. Elsewhere the
            // term bitmaps are already cut to the range, and any scope that
            // matches has an in-range token of every positive term, so the
            // smallest positive term is a projection that is both cheaper than
            // the range's own tokens and at least as tight.
            let in_range = match (query.scope, query.range.as_ref()) {
                (ScopeKind::Parallel, Some(range)) => Cow::Borrowed(&range.bitmap),
                _ => {
                    let smallest = positive_groups
                        .iter()
                        .map(|group| &term_bitmaps[group.term_index])
                        .min_by_key(|bitmap| bitmap.len())
                        .expect("positive_groups is non-empty");
                    Cow::Owned(self.project_to_scope(smallest, query.scope))
                }
            };
            candidate_scopes &= in_range.as_ref();
        }
        self.remove_inverted_scopes(
            query.scope,
            &query.terms,
            &term_bitmaps,
            &mut candidate_scopes,
        );

        let matching_scopes = if let Some(matching_scopes) = self.matching_scopes_by_hall(
            query.scope,
            &candidate_scopes,
            &term_bitmaps,
            &positive_groups,
        ) {
            matching_scopes
        } else {
            self.matching_scopes_by_local_verifier(
                query.scope,
                &candidate_scopes,
                &query.terms,
                &term_bitmaps,
                &positive_groups,
                range_token_mask.as_ref(),
            )
        };

        let mut selected_hits = self.finalize_hits(query, &matching_scopes);
        let total = selected_hits.len() as u64;
        let page = take_page(&mut selected_hits, query.page, query.page_size);
        let smallest_positive = positive_groups
            .iter()
            .map(|group| &term_bitmaps[group.term_index])
            .min_by_key(|bitmap| bitmap.len())
            .expect("positive_groups is non-empty");
        let hits = page
            .into_iter()
            .map(|selected| {
                let row_tokens =
                    self.matching_row_tokens(query, &selected, &matching_scopes, smallest_positive);
                let (hot_token_keys, warm_token_keys, partner_units) = self.materialize_heat(
                    query.scope,
                    row_tokens.as_ref(),
                    &query.terms,
                    &term_bitmaps,
                    &positive_groups,
                    range_token_mask.as_ref(),
                );
                // A partner found through alignment can sit in the next verse
                // (a translation that runs two verses together); the row then
                // shows both, as it does for a clause spanning two verses.
                let mut text_units = selected.text_units;
                for unit in partner_units {
                    if !text_units.contains(&unit) {
                        text_units.push(unit);
                    }
                }
                SearchHit {
                    search_edition: selected.search_edition,
                    text_units,
                    hot_token_keys,
                    warm_token_keys,
                }
            })
            .collect();

        SearchOutput { total, hits }
    }

    fn edition_mask(&self, editions: &[EditionId]) -> RoaringBitmap {
        let mut mask = RoaringBitmap::new();
        for edition in editions {
            mask |= self.mapped.edition_tokens(*edition);
        }
        mask
    }

    /// True when every text unit the editions have tokens in lies inside the
    /// range, i.e. the range cannot exclude anything.
    fn range_covers_editions(&self, editions: &[EditionId], range: &TextUnitMask) -> bool {
        editions.iter().all(|edition| {
            self.mapped
                .edition_text_units(*edition)
                .is_some_and(|units| units.is_subset(&range.bitmap))
        })
    }

    fn token_mask_for_text_units(&self, mask: &TextUnitMask) -> RoaringBitmap {
        let mut tokens = RoaringBitmap::new();
        for text_unit_id in mask.bitmap.iter() {
            self.mapped
                .scope_tokens_into(ScopeKind::Parallel, text_unit_id, &mut tokens);
        }
        tokens
    }

    fn term_tokens(
        &self,
        term: &SearchTerm,
        edition_mask: &RoaringBitmap,
        range_token_mask: Option<&RoaringBitmap>,
    ) -> RoaringBitmap {
        let mut bitmap = edition_mask.clone();
        if let Some(range_token_mask) = range_token_mask {
            bitmap &= range_token_mask;
        }
        // The mask is usually the smallest set in play, so it goes first and
        // the feature intersections below run over little.
        if let Some(mask) = &term.mask {
            bitmap &= &mask.tokens;
            if bitmap.is_empty() {
                return bitmap;
            }
        }

        for (key, value) in &term.features {
            let Some(feature_bitmap) = self.feature_tokens_of(normalize_feature_key(key), value)
            else {
                return RoaringBitmap::new();
            };
            bitmap &= &feature_bitmap;
            if bitmap.is_empty() {
                break;
            }
        }
        bitmap
    }

    fn candidate_scopes_for_term(
        &self,
        term: &SearchTerm,
        scope: ScopeKind,
        term_bitmap: &RoaringBitmap,
        broad_multifeature: bool,
    ) -> RoaringBitmap {
        // A masked term is already small -- the mask answers a question the
        // scope postings cannot ask -- so its own tokens are the tightest and
        // cheapest projection.
        if term.mask.is_some() {
            return self.project_to_scope(term_bitmap, scope);
        }
        if term.features.len() == 1 || broad_multifeature {
            let mut candidate: Option<RoaringBitmap> = None;
            for (feature_key, feature_value) in &term.features {
                let feature_scope_bitmap = self.feature_scopes_of(
                    scope,
                    normalize_feature_key(feature_key),
                    feature_value,
                );
                if feature_scope_bitmap.is_empty() {
                    return RoaringBitmap::new();
                }
                if let Some(candidate) = &mut candidate {
                    *candidate &= &feature_scope_bitmap;
                } else {
                    candidate = Some(feature_scope_bitmap);
                }
            }
            return candidate.unwrap_or_default();
        }

        self.project_to_scope(term_bitmap, scope)
    }

    fn project_to_scope(&self, token_bitmap: &RoaringBitmap, scope: ScopeKind) -> RoaringBitmap {
        let mut scope_bitmap = RoaringBitmap::new();
        for uuid in token_bitmap.iter() {
            if let Some(scope_id) = self.token_scope_id(uuid, scope) {
                scope_bitmap.insert(scope_id);
            }
        }
        scope_bitmap
    }

    fn remove_inverted_scopes(
        &self,
        scope: ScopeKind,
        terms: &[SearchTerm],
        term_bitmaps: &[RoaringBitmap],
        candidate_scopes: &mut RoaringBitmap,
    ) {
        for (i, term) in terms.iter().enumerate() {
            if !term.inverted {
                continue;
            }
            let rejected = self.project_to_scope(&term_bitmaps[i], scope);
            *candidate_scopes -= &rejected;
        }
    }

    fn matching_scopes_by_hall(
        &self,
        scope: ScopeKind,
        candidate_scopes: &RoaringBitmap,
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
    ) -> Option<RoaringBitmap> {
        match positive_groups.len() {
            2 => Some(self.matching_scopes_by_hall2(
                scope,
                candidate_scopes,
                term_bitmaps,
                positive_groups,
            )),
            3 => Some(self.matching_scopes_by_hall3(
                scope,
                candidate_scopes,
                term_bitmaps,
                positive_groups,
            )),
            _ => None,
        }
    }

    fn matching_scopes_by_hall2(
        &self,
        scope: ScopeKind,
        candidate_scopes: &RoaringBitmap,
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
    ) -> RoaringBitmap {
        let a = &term_bitmaps[positive_groups[0].term_index];
        let b = &term_bitmaps[positive_groups[1].term_index];
        let required_a = positive_groups[0].multiplicity as u16;
        let required_b = positive_groups[1].multiplicity as u16;
        let required_union = required_a + required_b;

        let mut union = a.clone();
        union |= b;

        let mut counts = vec![[0u16; 3]; self.scope_capacity(scope)];
        for uuid in union.iter() {
            let Some(scope_id) = self.token_scope_id(uuid, scope) else {
                continue;
            };

            let scope_counts = &mut counts[scope_id as usize];
            if a.contains(uuid) {
                scope_counts[0] = scope_counts[0].saturating_add(1);
            }
            if b.contains(uuid) {
                scope_counts[1] = scope_counts[1].saturating_add(1);
            }
            scope_counts[2] = scope_counts[2].saturating_add(1);
        }

        let mut matching_scopes = RoaringBitmap::new();
        for scope_id in candidate_scopes.iter() {
            let counts = counts[scope_id as usize];
            if counts[0] >= required_a && counts[1] >= required_b && counts[2] >= required_union {
                matching_scopes.insert(scope_id);
            }
        }

        matching_scopes
    }

    fn matching_scopes_by_hall3(
        &self,
        scope: ScopeKind,
        candidate_scopes: &RoaringBitmap,
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
    ) -> RoaringBitmap {
        let a = &term_bitmaps[positive_groups[0].term_index];
        let b = &term_bitmaps[positive_groups[1].term_index];
        let c = &term_bitmaps[positive_groups[2].term_index];
        let required_a = positive_groups[0].multiplicity as u16;
        let required_b = positive_groups[1].multiplicity as u16;
        let required_c = positive_groups[2].multiplicity as u16;
        let required_ab = required_a + required_b;
        let required_ac = required_a + required_c;
        let required_bc = required_b + required_c;
        let required_abc = required_a + required_b + required_c;

        let mut union = a.clone();
        union |= b;
        union |= c;

        let mut counts = vec![[0u16; 7]; self.scope_capacity(scope)];
        for uuid in union.iter() {
            let Some(scope_id) = self.token_scope_id(uuid, scope) else {
                continue;
            };

            let in_a = a.contains(uuid);
            let in_b = b.contains(uuid);
            let in_c = c.contains(uuid);
            let scope_counts = &mut counts[scope_id as usize];
            if in_a {
                scope_counts[0] = scope_counts[0].saturating_add(1);
            }
            if in_b {
                scope_counts[1] = scope_counts[1].saturating_add(1);
            }
            if in_c {
                scope_counts[2] = scope_counts[2].saturating_add(1);
            }
            if in_a || in_b {
                scope_counts[3] = scope_counts[3].saturating_add(1);
            }
            if in_a || in_c {
                scope_counts[4] = scope_counts[4].saturating_add(1);
            }
            if in_b || in_c {
                scope_counts[5] = scope_counts[5].saturating_add(1);
            }
            scope_counts[6] = scope_counts[6].saturating_add(1);
        }

        let mut matching_scopes = RoaringBitmap::new();
        for scope_id in candidate_scopes.iter() {
            let counts = counts[scope_id as usize];
            if counts[0] >= required_a
                && counts[1] >= required_b
                && counts[2] >= required_c
                && counts[3] >= required_ab
                && counts[4] >= required_ac
                && counts[5] >= required_bc
                && counts[6] >= required_abc
            {
                matching_scopes.insert(scope_id);
            }
        }

        matching_scopes
    }

    fn matching_scopes_by_local_verifier(
        &self,
        scope: ScopeKind,
        candidate_scopes: &RoaringBitmap,
        terms: &[SearchTerm],
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
        range_token_mask: Option<&RoaringBitmap>,
    ) -> RoaringBitmap {
        let mut matching_scopes = RoaringBitmap::new();
        for scope_id in candidate_scopes.iter() {
            let scope_tokens = self.scope_tokens(scope, scope_id);
            if self.scope_matches(
                scope_tokens.as_ref(),
                terms,
                term_bitmaps,
                positive_groups,
                range_token_mask,
            ) {
                matching_scopes.insert(scope_id);
            }
        }
        matching_scopes
    }

    fn scope_matches(
        &self,
        scope_tokens: &RoaringBitmap,
        terms: &[SearchTerm],
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
        range_token_mask: Option<&RoaringBitmap>,
    ) -> bool {
        let scoped;
        let scope_tokens = if let Some(range_token_mask) = range_token_mask {
            scoped = scope_tokens & range_token_mask;
            &scoped
        } else {
            scope_tokens
        };

        for (i, term) in terms.iter().enumerate() {
            if term.inverted && !scope_tokens.is_disjoint(&term_bitmaps[i]) {
                return false;
            }
        }

        if positive_groups.len() == 1 {
            let group = &positive_groups[0];
            return scope_tokens.intersection_len(&term_bitmaps[group.term_index])
                >= group.multiplicity as u64;
        }

        let mut group_candidates = vec![Vec::new(); positive_groups.len()];
        for (group_index, group) in positive_groups.iter().enumerate() {
            let mut matching = scope_tokens.clone();
            matching &= &term_bitmaps[group.term_index];
            if matching.len() < group.multiplicity as u64 {
                return false;
            }
            group_candidates[group_index].extend(matching.iter());
        }

        let mut slot_candidates = Vec::new();
        for (group_index, group) in positive_groups.iter().enumerate() {
            for _ in 0..group.multiplicity {
                slot_candidates.push(group_candidates[group_index].clone());
            }
        }

        has_distinct_assignment(&mut slot_candidates)
    }

    fn scope_capacity(&self, scope: ScopeKind) -> usize {
        self.mapped.scope_capacity(scope)
    }

    /// The token's scope at this level, or `None` where it has none. The
    /// artifacts spell "none" u32::MAX, and 0 is a real scope.
    fn token_scope_id(&self, uuid: u32, scope: ScopeKind) -> Option<u32> {
        self.mapped.token_scope(uuid, scope)
    }

    fn scope_tokens(&self, scope: ScopeKind, scope_id: u32) -> Cow<'_, RoaringBitmap> {
        Cow::Owned(self.mapped.scope_tokens(scope, scope_id))
    }

    fn finalize_hits(
        &self,
        query: &SearchQuery,
        matching_scopes: &RoaringBitmap,
    ) -> Vec<SelectedHit> {
        match query.scope {
            ScopeKind::Parallel => self.finalize_parallel_hits(query, matching_scopes),
            _ => self.finalize_non_parallel_hits(query, matching_scopes),
        }
    }

    fn finalize_parallel_hits(
        &self,
        query: &SearchQuery,
        matching_scopes: &RoaringBitmap,
    ) -> Vec<SelectedHit> {
        matching_scopes
            .iter()
            .map(|text_unit_id| {
                let text_unit = TextUnitId(text_unit_id);
                let meta = self.text_unit_meta_of(text_unit);
                SelectedHit {
                    sort_key: HitSortKey {
                        corpus_rank: corpus_order(query).place_of(meta.corpus_rank),
                        sort_pos: self.sort_position(text_unit, query.primary_edition),
                        edition_rank: 0,
                        scope_id: text_unit_id,
                    },
                    scope_id: text_unit_id,
                    search_edition: query.primary_edition,
                    text_units: vec![text_unit],
                }
            })
            .collect()
    }

    fn finalize_non_parallel_hits(
        &self,
        query: &SearchQuery,
        matching_scopes: &RoaringBitmap,
    ) -> Vec<SelectedHit> {
        let mut best_by_single_slug = vec![None::<SelectedHit>; self.text_unit_count()];
        let mut best_by_multi_slug: HashMap<Vec<TextUnitId>, SelectedHit> = HashMap::new();

        for scope_id in matching_scopes.iter() {
            let text_units = self.scope_text_units_for_query(
                self.scope_text_units(query.scope, scope_id),
                query.range.as_ref(),
            );
            if text_units.is_empty() {
                continue;
            }

            let Some(edition) = self.scope_edition(query.scope, scope_id) else {
                continue;
            };
            let edition_rank = query
                .editions
                .iter()
                .position(|candidate| *candidate == edition)
                .unwrap_or(usize::MAX);
            let sort_key = self.hit_sort_key(
                &text_units,
                corpus_order(query),
                query.primary_edition,
                edition_rank,
                self.scope_raw_id(query.scope, scope_id),
            );
            let selected = SelectedHit {
                sort_key,
                scope_id,
                search_edition: edition,
                text_units,
            };

            if selected.text_units.len() == 1 {
                let slot = &mut best_by_single_slug[selected.text_units[0].0 as usize];
                if slot
                    .as_ref()
                    .map(|existing| selected.sort_key < existing.sort_key)
                    .unwrap_or(true)
                {
                    *slot = Some(selected);
                }
            } else {
                best_by_multi_slug
                    .entry(selected.text_units.clone())
                    .and_modify(|existing| {
                        if selected.sort_key < existing.sort_key {
                            *existing = selected.clone();
                        }
                    })
                    .or_insert(selected);
            }
        }

        best_by_single_slug
            .into_iter()
            .flatten()
            .chain(best_by_multi_slug.into_values())
            .collect()
    }

    fn scope_text_units_for_query(
        &self,
        text_units: Vec<TextUnitId>,
        range: Option<&TextUnitMask>,
    ) -> Vec<TextUnitId> {
        match range {
            Some(range) => text_units
                .into_iter()
                .filter(|text_unit| range.bitmap.contains(text_unit.0))
                .collect(),
            None => text_units,
        }
    }

    /// Recover every verified scope belonging to a paginated row. The
    /// representative scope orders the row; it is not its only match.
    /// Every matching scope contains a token of the smallest positive term,
    /// so projecting that term's tokens within the row is a complete, local
    /// lookup. Exact text-unit equality keeps spanning scopes in their own rows.
    fn matching_row_tokens(
        &self,
        query: &SearchQuery,
        selected: &SelectedHit,
        matching_scopes: &RoaringBitmap,
        smallest_positive: &RoaringBitmap,
    ) -> Cow<'_, RoaringBitmap> {
        if matches!(query.scope, ScopeKind::Parallel) {
            return self.scope_tokens(query.scope, selected.scope_id);
        }

        let mut row_scopes = RoaringBitmap::new();
        for &unit in &selected.text_units {
            let mut project = |uuid| {
                if let Some(scope_id) = self.token_scope_id(uuid, query.scope) {
                    if matching_scopes.contains(scope_id) {
                        row_scopes.insert(scope_id);
                    }
                }
            };
            self.mapped
                .text_unit_matching_tokens(unit, smallest_positive)
                .for_each(&mut project);
        }

        debug_assert!(row_scopes.contains(selected.scope_id));
        if row_scopes.len() == 1 {
            return self.scope_tokens(query.scope, selected.scope_id);
        }

        let mut tokens = RoaringBitmap::new();
        for scope_id in row_scopes {
            if self.scope_text_units_for_query(
                self.scope_text_units(query.scope, scope_id),
                query.range.as_ref(),
            ) != selected.text_units
            {
                continue;
            }
            self.mapped
                .scope_tokens_into(query.scope, scope_id, &mut tokens);
        }
        Cow::Owned(tokens)
    }

    fn hit_sort_key(
        &self,
        text_units: &[TextUnitId],
        order: &CorpusOrder,
        primary_edition: EditionId,
        edition_rank: usize,
        scope_id: u32,
    ) -> HitSortKey {
        let corpus_rank = text_units
            .iter()
            .map(|text_unit| order.place_of(self.text_unit_meta_of(*text_unit).corpus_rank))
            .min()
            .unwrap_or(u8::MAX);
        let sort_pos = text_units
            .iter()
            .map(|text_unit| self.sort_position(*text_unit, primary_edition))
            .filter(|pos| *pos != 0)
            .min()
            .unwrap_or(0);
        HitSortKey {
            corpus_rank,
            sort_pos,
            edition_rank,
            scope_id,
        }
    }

    fn sort_position(&self, text_unit: TextUnitId, primary_edition: EditionId) -> u32 {
        let meta = self.text_unit_meta_of(text_unit);
        match self.edition_slug(primary_edition).unwrap_or_default() {
            "bible.bhsa" | "bible.jps" => {
                if meta.position_bhs != 0 {
                    meta.position_bhs
                } else {
                    meta.position_default
                }
            }
            "bible.rahlfs_lxx" | "bible.en_lxx" => {
                if meta.position_lxx != 0 {
                    meta.position_lxx
                } else {
                    meta.position_default
                }
            }
            _ => meta.position_default,
        }
    }

    /// Hot and warm tokens of one hit, and the text units of any partner
    /// tokens that lie outside the hit's own.
    fn materialize_heat(
        &self,
        scope: ScopeKind,
        scope_tokens: &RoaringBitmap,
        terms: &[SearchTerm],
        term_bitmaps: &[RoaringBitmap],
        positive_groups: &[PositiveGroup],
        range_token_mask: Option<&RoaringBitmap>,
    ) -> (Vec<TokenKey>, Vec<TokenKey>, Vec<TextUnitId>) {
        let mut hot = Vec::new();
        let mut hot_uuids = Vec::new();
        let mut warm = Vec::new();
        for uuid in scope_tokens.iter() {
            if !range_token_mask
                .map(|range| range.contains(uuid))
                .unwrap_or(true)
            {
                continue;
            }

            let Some(token_key) = self.token_key_of(uuid) else {
                continue;
            };
            if positive_groups
                .iter()
                .any(|group| term_bitmaps[group.term_index].contains(uuid))
            {
                hot.push(token_key);
                hot_uuids.push(uuid);
            }
            if scope.has_warm_tokens() {
                warm.push(token_key);
            }
        }

        // Partners are reached through the term's own hot tokens, not the
        // scope, so they may lie in another edition or another text unit.
        // Terms in one group share a signature and so a mask; the group's
        // representative speaks for all of them.
        let mut partner_units = Vec::new();
        for group in positive_groups {
            let Some(partners) = terms[group.term_index]
                .mask
                .as_ref()
                .and_then(|mask| mask.partners.as_ref())
            else {
                continue;
            };
            let bitmap = &term_bitmaps[group.term_index];
            for &uuid in &hot_uuids {
                if !bitmap.contains(uuid) {
                    continue;
                }
                for partner in partners(uuid) {
                    let Some(key) = self.token_key_of(partner) else {
                        continue;
                    };
                    if hot.contains(&key) {
                        continue;
                    }
                    hot.push(key);
                    if let Some(unit) = self.token_text_unit(partner) {
                        if !partner_units.contains(&unit) {
                            partner_units.push(unit);
                        }
                    }
                }
            }
        }
        (hot, warm, partner_units)
    }
}

#[derive(Debug, Clone)]
struct PositiveGroup {
    term_index: usize,
    multiplicity: usize,
}

fn positive_groups(terms: &[SearchTerm]) -> Vec<PositiveGroup> {
    let mut groups = Vec::<(String, PositiveGroup)>::new();
    for (i, term) in terms.iter().enumerate() {
        if term.inverted {
            continue;
        }

        let signature = term_signature(term);
        if let Some((_, group)) = groups.iter_mut().find(|(sig, _)| sig == &signature) {
            group.multiplicity += 1;
        } else {
            groups.push((
                signature,
                PositiveGroup {
                    term_index: i,
                    multiplicity: 1,
                },
            ));
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

fn term_signature(term: &SearchTerm) -> String {
    let mut out = String::new();
    for (key, value) in &term.features {
        out.push_str(normalize_feature_key(key));
        out.push('=');
        out.push_str(value);
        out.push('\u{1f}');
    }
    if let Some(mask) = &term.mask {
        out.push_str("mask:");
        out.push_str(&mask.signature);
        out.push('\u{1f}');
    }
    out
}

fn corpus_order(query: &SearchQuery) -> &CorpusOrder {
    query.corpus_order.as_ref().unwrap_or(&CorpusOrder::READING)
}

fn take_page(hits: &mut Vec<SelectedHit>, page: u32, page_size: u32) -> Vec<SelectedHit> {
    let offset = page as usize * page_size as usize;
    if offset >= hits.len() {
        return Vec::new();
    }

    let end = (offset + page_size as usize).min(hits.len());
    if end < hits.len() {
        hits.select_nth_unstable_by_key(end, |hit| hit.sort_key);
        hits.truncate(end);
    }
    hits.sort_by_key(|hit| hit.sort_key);
    hits[offset..].to_vec()
}

fn has_distinct_assignment(slot_candidates: &mut [Vec<u32>]) -> bool {
    slot_candidates.sort_by_key(|tokens| tokens.len());
    let mut assigned_token_to_slot: HashMap<u32, usize> = HashMap::new();
    for slot in 0..slot_candidates.len() {
        let mut seen = RoaringBitmap::new();
        if !try_assign(
            slot,
            slot_candidates,
            &mut assigned_token_to_slot,
            &mut seen,
        ) {
            return false;
        }
    }
    true
}

fn try_assign(
    slot: usize,
    slot_candidates: &[Vec<u32>],
    assigned_token_to_slot: &mut HashMap<u32, usize>,
    seen: &mut RoaringBitmap,
) -> bool {
    for token in &slot_candidates[slot] {
        if !seen.insert(*token) {
            continue;
        }
        if let Some(previous_slot) = assigned_token_to_slot.get(token).copied() {
            if try_assign(previous_slot, slot_candidates, assigned_token_to_slot, seen) {
                assigned_token_to_slot.insert(*token, slot);
                return true;
            }
        } else {
            assigned_token_to_slot.insert(*token, slot);
            return true;
        }
    }
    false
}

pub(crate) fn normalize_feature_key(key: &str) -> &str {
    match key {
        "case_" => "case",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, TokenRecord};
    use std::collections::HashSet;

    fn term(features: &[(&str, &str)]) -> SearchTerm {
        SearchTerm {
            inverted: false,
            features: features
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
            mask: None,
        }
    }

    fn inverted(features: &[(&str, &str)]) -> SearchTerm {
        SearchTerm {
            inverted: true,
            ..term(features)
        }
    }

    fn masked(features: &[(&str, &str)], tokens: &[u32], signature: &str) -> SearchTerm {
        SearchTerm {
            mask: Some(TokenMask {
                tokens: tokens.iter().copied().collect(),
                signature: signature.to_string(),
                partners: None,
            }),
            ..term(features)
        }
    }

    fn query(scope: ScopeKind, edition: EditionId, terms: Vec<SearchTerm>) -> SearchQuery {
        SearchQuery {
            scope,
            editions: vec![edition],
            primary_edition: edition,
            terms,
            range: None,
            page: 0,
            page_size: 10,
            corpus_order: None,
        }
    }

    fn tiny_index() -> (SearchIndex, EditionId) {
        let mut builder = Fixture::new();
        let edition = builder.add_edition("bible.test");
        builder.add_text_unit("org.test.1.1", "nt", 1, 0, 0);
        builder.add_text_unit("org.test.1.2", "nt", 2, 0, 0);
        builder.add_token(TokenRecord {
            token_uuid: 1,
            edition_slug: "bible.test",
            token_id: 1,
            text_unit_slug: "org.test.1.1",
            verse_id: 101,
            sentence_id: 201,
            clause_id: 301,
            phrase_id: 401,
            features: vec![("part_of_speech", "verb"), ("number", "sg")],
        });
        builder.add_token(TokenRecord {
            token_uuid: 2,
            edition_slug: "bible.test",
            token_id: 2,
            text_unit_slug: "org.test.1.1",
            verse_id: 101,
            sentence_id: 201,
            clause_id: 301,
            phrase_id: 402,
            features: vec![("part_of_speech", "noun"), ("number", "sg")],
        });
        builder.add_token(TokenRecord {
            token_uuid: 3,
            edition_slug: "bible.test",
            token_id: 3,
            text_unit_slug: "org.test.1.2",
            verse_id: 102,
            sentence_id: 202,
            clause_id: 302,
            phrase_id: 403,
            features: vec![("part_of_speech", "verb"), ("number", "pl")],
        });
        (builder.finish(), edition)
    }

    #[test]
    fn vocabulary_counts_values_and_scopes_per_edition() {
        let mut builder = Fixture::new();
        let parsed = builder.add_edition("bible.parsed");
        let plain = builder.add_edition("bible.plain");
        builder.add_text_unit("org.test.1.1", "nt", 1, 0, 0);
        let token = |uuid, edition_slug, syntax, features| TokenRecord {
            token_uuid: uuid,
            edition_slug,
            token_id: uuid,
            text_unit_slug: "org.test.1.1",
            verse_id: 100 + uuid as u64,
            sentence_id: syntax,
            clause_id: syntax,
            phrase_id: syntax,
            features,
        };
        builder.add_token(token(1, "bible.parsed", 201, vec![("case_", "nom")]));
        builder.add_token(token(2, "bible.parsed", 201, vec![("case_", "nom")]));
        builder.add_token(token(
            3,
            "bible.plain",
            0,
            vec![("case_", "nom"), ("number", "pl")],
        ));
        let vocabulary = builder.finish().mapped().vocabulary();

        let named = |id| -> Vec<(String, String, u32)> {
            let mut rows: Vec<_> = vocabulary
                .counts(id)
                .iter()
                .map(|&(p, n)| {
                    let (f, value) = &vocabulary.postings[p as usize];
                    (vocabulary.features[*f].clone(), value.clone(), n)
                })
                .collect();
            rows.sort();
            rows
        };
        // Postings stand in the order of feature, then value.
        assert!(vocabulary.postings.windows(2).all(|two| two[0] < two[1]));
        // `case_` is reported as a query names it.
        assert_eq!(named(parsed), vec![("case".into(), "nom".into(), 2)]);
        assert_eq!(
            named(plain),
            vec![
                ("case".into(), "nom".into(), 1),
                ("number".into(), "pl".into(), 1)
            ]
        );
        assert_eq!(vocabulary.scopes(parsed).len(), 5);
        assert_eq!(
            vocabulary.scopes(plain),
            &[ScopeKind::Verse, ScopeKind::Parallel]
        );
    }

    #[test]
    fn finds_distinct_tokens_in_sentence_scope() {
        let (index, edition) = tiny_index();
        let output = index.search(&SearchQuery {
            scope: ScopeKind::Sentence,
            editions: vec![edition],
            primary_edition: edition,
            terms: vec![
                term(&[("part_of_speech", "verb")]),
                term(&[("part_of_speech", "noun")]),
            ],
            range: None,
            page: 0,
            page_size: 10,
            corpus_order: None,
        });

        assert_eq!(output.total, 1);
        assert_eq!(output.hits[0].text_units.len(), 1);
        assert_eq!(output.hits[0].hot_token_keys.len(), 2);
        assert_eq!(output.hits[0].warm_token_keys.len(), 2);
    }

    #[test]
    fn duplicate_terms_require_distinct_tokens() {
        let (index, edition) = tiny_index();
        let output = index.search(&SearchQuery {
            scope: ScopeKind::Sentence,
            editions: vec![edition],
            primary_edition: edition,
            terms: vec![term(&[("number", "pl")]), term(&[("number", "pl")])],
            range: None,
            page: 0,
            page_size: 10,
            corpus_order: None,
        });

        assert_eq!(output.total, 0);
    }

    #[test]
    fn inverted_terms_reject_scope() {
        let (index, edition) = tiny_index();
        let output = index.search(&SearchQuery {
            scope: ScopeKind::Sentence,
            editions: vec![edition],
            primary_edition: edition,
            terms: vec![
                term(&[("part_of_speech", "verb")]),
                inverted(&[("part_of_speech", "noun")]),
            ],
            range: None,
            page: 0,
            page_size: 10,
            corpus_order: None,
        });

        assert_eq!(output.total, 1);
        let slug = index.text_unit_slug(output.hits[0].text_units[0]).unwrap();
        assert_eq!(slug, "org.test.1.2");
    }

    #[test]
    fn range_limits_tokens_and_returned_text_units() {
        let (index, edition) = tiny_index();
        let range = index.text_unit_mask(["org.test.1.2"]);
        let output = index.search(&SearchQuery {
            scope: ScopeKind::Sentence,
            editions: vec![edition],
            primary_edition: edition,
            terms: vec![term(&[("part_of_speech", "verb")])],
            range: Some(range),
            page: 0,
            page_size: 10,
            corpus_order: None,
        });

        assert_eq!(output.total, 1);
        assert_eq!(output.hits[0].hot_token_keys[0].token_id, 3);
        assert_eq!(output.hits[0].warm_token_keys[0].token_id, 3);
        let slug = index.text_unit_slug(output.hits[0].text_units[0]).unwrap();
        assert_eq!(slug, "org.test.1.2");
    }

    #[test]
    fn a_mask_restricts_a_term_to_its_tokens() {
        let (index, edition) = tiny_index();
        // Both verbs match the features; the mask admits only the second.
        let output = index.search(&query(
            ScopeKind::Sentence,
            edition,
            vec![masked(&[("part_of_speech", "verb")], &[3], "second")],
        ));

        assert_eq!(output.total, 1);
        assert_eq!(output.hits[0].hot_token_keys.len(), 1);
        assert_eq!(output.hits[0].hot_token_keys[0].token_id, 3);
        let slug = index.text_unit_slug(output.hits[0].text_units[0]).unwrap();
        assert_eq!(slug, "org.test.1.2");
    }

    #[test]
    fn masks_tell_equal_terms_apart() {
        let (index, edition) = tiny_index();
        // Same features, different masks: two terms, one word each.
        let distinct = index.search(&query(
            ScopeKind::Sentence,
            edition,
            vec![
                masked(&[("number", "sg")], &[1], "first"),
                masked(&[("number", "sg")], &[2], "second"),
            ],
        ));
        assert_eq!(distinct.total, 1);
        assert_eq!(distinct.hits[0].hot_token_keys.len(), 2);

        // Same mask twice: one term asked for twice, needing two distinct
        // tokens the mask does not have.
        let twice = index.search(&query(
            ScopeKind::Sentence,
            edition,
            vec![
                masked(&[("number", "sg")], &[1], "first"),
                masked(&[("number", "sg")], &[1], "first"),
            ],
        ));
        assert_eq!(twice.total, 0);
    }

    #[test]
    fn partners_are_lit_and_bring_their_text_units() {
        let (index, edition) = tiny_index();
        let mut term = masked(&[("part_of_speech", "verb")], &[1], "with-partner");
        // Token 3 stands to token 1 as a partner would: another unit entirely.
        term.mask.as_mut().unwrap().partners =
            Some(Arc::new(
                |uuid| if uuid == 1 { vec![3] } else { Vec::new() },
            ));
        let output = index.search(&query(ScopeKind::Sentence, edition, vec![term]));

        assert_eq!(output.total, 1);
        let hit = &output.hits[0];
        let mut hot: Vec<u32> = hit.hot_token_keys.iter().map(|k| k.token_id).collect();
        hot.sort_unstable();
        assert_eq!(hot, vec![1, 3]);
        let mut units: Vec<&str> = hit
            .text_units
            .iter()
            .map(|u| index.text_unit_slug(*u).unwrap())
            .collect();
        units.sort_unstable();
        assert_eq!(units, vec!["org.test.1.1", "org.test.1.2"]);
        // Warm tokens are still the scope's own.
        assert_eq!(hit.warm_token_keys.len(), 2);
    }

    fn slugs(index: &SearchIndex, output: &SearchOutput) -> Vec<String> {
        output
            .hits
            .iter()
            .map(|hit| index.text_unit_slug(hit.text_units[0]).unwrap().to_string())
            .collect()
    }

    #[test]
    fn hits_run_through_the_corpora_in_canon_order() {
        // The artifacts rank corpora ot, nt, dc, af; hits read ot, dc, nt, af,
        // whatever the positions within each say.
        let mut builder = Fixture::new();
        let edition = builder.add_edition("bible.test");
        let units = [
            ("org.af", "af", 1),
            ("org.nt", "nt", 2),
            ("org.dc", "dc", 3),
            ("org.ot", "ot", 4),
        ];
        for (uuid, (slug, corpus, position)) in units.into_iter().enumerate() {
            builder.add_text_unit(slug, corpus, position, position, position);
            builder.add_token(TokenRecord {
                token_uuid: uuid as u32 + 1,
                edition_slug: "bible.test",
                token_id: uuid as u32 + 1,
                text_unit_slug: slug,
                verse_id: uuid as u64 + 1,
                sentence_id: 0,
                clause_id: 0,
                phrase_id: 0,
                features: vec![("lexeme", "a")],
            });
        }
        let index = builder.finish();
        let output = index.search(&query(
            ScopeKind::Verse,
            edition,
            vec![term(&[("lexeme", "a")])],
        ));
        assert_eq!(
            slugs(&index, &output),
            ["org.ot", "org.dc", "org.nt", "org.af"]
        );
    }

    #[test]
    fn the_primary_edition_chooses_the_reading_order() {
        // Two units the Hebrew order reads the other way round from the default.
        let mut builder = Fixture::new();
        let hebrew = builder.add_edition("bible.bhsa");
        let english = builder.add_edition("bible.test");
        builder.add_text_unit("org.first", "ot", 1, 2, 0);
        builder.add_text_unit("org.second", "ot", 2, 1, 0);
        let mut uuid = 1;
        for edition in ["bible.bhsa", "bible.test"] {
            for slug in ["org.first", "org.second"] {
                builder.add_token(TokenRecord {
                    token_uuid: uuid,
                    edition_slug: edition,
                    token_id: uuid,
                    text_unit_slug: slug,
                    verse_id: uuid as u64,
                    sentence_id: 0,
                    clause_id: 0,
                    phrase_id: 0,
                    features: vec![("lexeme", "a")],
                });
                uuid += 1;
            }
        }
        let index = builder.finish();
        let mut q = query(ScopeKind::Parallel, hebrew, vec![term(&[("lexeme", "a")])]);
        q.editions = vec![hebrew, english];
        assert_eq!(
            slugs(&index, &index.search(&q)),
            ["org.second", "org.first"]
        );
        q.primary_edition = english;
        assert_eq!(
            slugs(&index, &index.search(&q)),
            ["org.first", "org.second"]
        );
    }

    fn add_match_token(
        builder: &mut Fixture,
        uuid: u32,
        edition: &str,
        unit: u32,
        scope: u64,
        lexeme: &str,
    ) {
        builder.add_token(TokenRecord {
            token_uuid: uuid,
            edition_slug: edition,
            token_id: uuid,
            text_unit_slug: &format!("org.test.1.{unit}"),
            verse_id: 100 + unit as u64,
            sentence_id: scope,
            clause_id: scope,
            phrase_id: scope,
            features: vec![("lexeme", lexeme)],
        });
    }

    fn multiple_match_builder() -> (Fixture, EditionId) {
        let mut builder = Fixture::new();
        let edition = builder.add_edition("bible.test");
        for unit in 1..=3 {
            builder.add_text_unit(&format!("org.test.1.{unit}"), "ot", unit, unit, unit);
        }
        for (uuid, unit, scope, lexeme) in [
            (1, 1, 10, "a"),
            (2, 1, 10, "b"),
            (3, 1, 10, "context"),
            (4, 1, 20, "a"),
            (5, 1, 20, "b"),
            (6, 1, 20, "context"),
            (7, 1, 30, "a"),
            (8, 1, 40, "a"),
            (9, 1, 40, "b"),
            (10, 1, 40, "forbidden"),
            (11, 2, 50, "a"),
            (12, 2, 50, "b"),
        ] {
            add_match_token(&mut builder, uuid, "bible.test", unit, scope, lexeme);
        }
        (builder, edition)
    }

    fn token_ids(tokens: &[TokenKey]) -> Vec<u32> {
        let mut ids: Vec<_> = tokens.iter().map(|key| key.token_id).collect();
        ids.sort_unstable();
        assert!(
            ids.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate token"
        );
        ids
    }

    #[test]
    fn every_qualifying_scope_is_highlighted_in_a_grouped_row() {
        let (builder, edition) = multiple_match_builder();
        let index = builder.finish();
        for scope in [ScopeKind::Phrase, ScopeKind::Clause, ScopeKind::Sentence] {
            let mut q = query(
                scope,
                edition,
                vec![term(&[("lexeme", "a")]), term(&[("lexeme", "b")])],
            );
            q.page_size = 1;
            let first = index.search(&q);
            assert_eq!(first.total, 2);
            assert_eq!(first.hits.len(), 1);
            assert_eq!(
                token_ids(&first.hits[0].hot_token_keys),
                vec![1, 2, 4, 5, 8, 9]
            );
            assert_eq!(
                token_ids(&first.hits[0].warm_token_keys),
                vec![1, 2, 3, 4, 5, 6, 8, 9, 10]
            );
            q.page = 1;
            let second = index.search(&q);
            assert_eq!(second.total, 2);
            assert_eq!(token_ids(&second.hits[0].hot_token_keys), vec![11, 12]);
            q.page = 2;
            let empty = index.search(&q);
            assert_eq!(empty.total, 2);
            assert!(empty.hits.is_empty());
        }
    }

    #[test]
    fn inversion_and_token_masks_exclude_only_the_rejected_scopes() {
        let (builder, edition) = multiple_match_builder();
        let index = builder.finish();
        let output = index.search(&query(
            ScopeKind::Phrase,
            edition,
            vec![
                term(&[("lexeme", "a")]),
                term(&[("lexeme", "b")]),
                inverted(&[("lexeme", "forbidden")]),
            ],
        ));
        assert_eq!(token_ids(&output.hits[0].hot_token_keys), vec![1, 2, 4, 5]);
        assert_eq!(
            token_ids(&output.hits[0].warm_token_keys),
            vec![1, 2, 3, 4, 5, 6]
        );
        let output = index.search(&query(
            ScopeKind::Phrase,
            edition,
            vec![
                masked(&[("lexeme", "a")], &[4], "second"),
                term(&[("lexeme", "b")]),
            ],
        ));
        assert_eq!(output.total, 1);
        assert_eq!(token_ids(&output.hits[0].hot_token_keys), vec![4, 5]);
        assert_eq!(token_ids(&output.hits[0].warm_token_keys), vec![4, 5, 6]);
    }

    #[test]
    fn repeated_terms_need_distinct_tokens_in_each_contributing_scope() {
        let (mut builder, edition) = multiple_match_builder();
        add_match_token(&mut builder, 13, "bible.test", 1, 10, "a");
        add_match_token(&mut builder, 14, "bible.test", 1, 20, "a");
        let index = builder.finish();
        let output = index.search(&query(
            ScopeKind::Phrase,
            edition,
            vec![term(&[("lexeme", "a")]); 2],
        ));
        assert_eq!(output.total, 1);
        assert_eq!(
            token_ids(&output.hits[0].hot_token_keys),
            vec![1, 4, 13, 14]
        );
        assert_eq!(
            token_ids(&output.hits[0].warm_token_keys),
            vec![1, 2, 3, 4, 5, 6, 13, 14]
        );
    }

    #[test]
    fn spanning_scopes_keep_their_exact_group_until_a_range_clips_it() {
        let (mut builder, edition) = multiple_match_builder();
        add_match_token(&mut builder, 13, "bible.test", 1, 60, "a");
        add_match_token(&mut builder, 14, "bible.test", 2, 60, "b");
        add_match_token(&mut builder, 15, "bible.test", 2, 60, "a");
        let index = builder.finish();
        let mut q = query(ScopeKind::Sentence, edition, vec![term(&[("lexeme", "a")])]);
        let output = index.search(&q);
        assert_eq!(output.total, 3);
        let single = output
            .hits
            .iter()
            .find(|h| h.text_units == vec![index.text_unit_id("org.test.1.1").unwrap()])
            .unwrap();
        assert_eq!(token_ids(&single.hot_token_keys), vec![1, 4, 7, 8]);
        let spanning = output
            .hits
            .iter()
            .find(|h| h.text_units.len() == 2)
            .unwrap();
        assert_eq!(token_ids(&spanning.hot_token_keys), vec![13, 15]);
        assert_eq!(token_ids(&spanning.warm_token_keys), vec![13, 14, 15]);
        q.range = Some(index.text_unit_mask(["org.test.1.2"]));
        let output = index.search(&q);
        assert_eq!(output.total, 1);
        assert_eq!(token_ids(&output.hits[0].hot_token_keys), vec![11, 15]);
        assert_eq!(
            token_ids(&output.hits[0].warm_token_keys),
            vec![11, 12, 14, 15]
        );
    }

    #[test]
    fn grouped_rows_include_other_editions_with_colliding_local_ids() {
        let (mut builder, edition) = multiple_match_builder();
        let other = builder.add_edition("bible.other");
        for (uuid, local, lexeme) in [(13, 1, "a"), (14, 2, "b")] {
            builder.add_token(TokenRecord {
                token_uuid: uuid,
                token_id: local,
                edition_slug: "bible.other",
                text_unit_slug: "org.test.1.1",
                verse_id: 101,
                sentence_id: 10,
                clause_id: 10,
                phrase_id: 10,
                features: vec![("lexeme", lexeme)],
            });
        }
        let index = builder.finish();
        for scope in [
            ScopeKind::Phrase,
            ScopeKind::Clause,
            ScopeKind::Sentence,
            ScopeKind::Verse,
            ScopeKind::Parallel,
        ] {
            let mut q = query(
                scope,
                edition,
                vec![term(&[("lexeme", "a")]), term(&[("lexeme", "b")])],
            );
            q.editions.push(other);
            let output = index.search(&q);
            assert_eq!(output.total, 2);
            assert_eq!(output.hits[0].search_edition, edition);
            let hot: HashSet<_> = output.hits[0].hot_token_keys.iter().copied().collect();
            assert_eq!(hot.len(), output.hits[0].hot_token_keys.len());
            for token_id in [1, 2] {
                assert!(hot.contains(&TokenKey {
                    edition: other,
                    token_id
                }));
            }
            assert!(hot.contains(&TokenKey {
                edition,
                token_id: 4
            }));
            if !matches!(scope, ScopeKind::Parallel) {
                q.editions.reverse();
                let reversed = index.search(&q);
                assert_eq!(reversed.total, output.total);
                assert_eq!(reversed.hits[0].search_edition, other);
                assert_eq!(
                    reversed.hits[0]
                        .hot_token_keys
                        .iter()
                        .copied()
                        .collect::<HashSet<_>>(),
                    hot,
                );
            }
        }
    }

    #[test]
    fn partners_of_every_contributing_scope_are_included_once() {
        let (builder, edition) = multiple_match_builder();
        let index = builder.finish();
        let mut positive = masked(&[("lexeme", "a")], &[1, 4], "two-with-partners");
        positive.mask.as_mut().unwrap().partners = Some(Arc::new(|uuid| match uuid {
            1 => vec![11],
            4 => vec![11, 12],
            _ => Vec::new(),
        }));
        let output = index.search(&query(ScopeKind::Phrase, edition, vec![positive]));
        assert_eq!(output.total, 1);
        assert_eq!(
            token_ids(&output.hits[0].hot_token_keys),
            vec![1, 4, 11, 12]
        );
        assert_eq!(
            token_ids(&output.hits[0].warm_token_keys),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert_eq!(output.hits[0].text_units.len(), 2);
    }

    /// Units in several corpora whose passage positions interleave, as Philo's
    /// and Josephus's do; each holds one verb.
    fn corpora_index() -> (SearchIndex, EditionId) {
        let mut builder = Fixture::new();
        let edition = builder.add_edition("bible.test");
        let units = [
            ("josephus.1", "josephus", 1),
            ("philo.2", "philo", 2),
            ("josephus.3", "josephus", 3),
            ("nt.4", "nt", 4),
            ("philo.5", "philo", 5),
            ("dc.6", "dc", 6),
            ("ot.7", "ot", 7),
        ];
        for (i, (slug, corpus, position)) in units.iter().enumerate() {
            builder.add_text_unit(slug, corpus, *position, 0, 0);
            let n = i as u32 + 1;
            builder.add_token(TokenRecord {
                token_uuid: n,
                edition_slug: "bible.test",
                token_id: n,
                text_unit_slug: slug,
                verse_id: 100 + u64::from(n),
                sentence_id: 200 + u64::from(n),
                clause_id: 300 + u64::from(n),
                phrase_id: 400 + u64::from(n),
                features: vec![("part_of_speech", "verb")],
            });
        }
        (builder.finish(), edition)
    }

    fn unit_order(index: &SearchIndex, output: &SearchOutput) -> Vec<String> {
        output
            .hits
            .iter()
            .map(|hit| index.text_unit_slug(hit.text_units[0]).unwrap().to_string())
            .collect()
    }

    #[test]
    fn hits_come_corpus_by_corpus_in_reading_order() {
        let (index, edition) = corpora_index();
        for scope in [ScopeKind::Verse, ScopeKind::Parallel] {
            let output = index.search(&query(
                scope,
                edition,
                vec![term(&[("part_of_speech", "verb")])],
            ));
            assert_eq!(
                unit_order(&index, &output),
                [
                    "ot.7",
                    "dc.6",
                    "nt.4",
                    "philo.2",
                    "philo.5",
                    "josephus.1",
                    "josephus.3"
                ],
                "{scope:?}"
            );
        }
    }

    #[test]
    fn a_query_can_put_corpora_in_another_order() {
        let (index, edition) = corpora_index();
        let output = index.search(&SearchQuery {
            corpus_order: Some(CorpusOrder::new(&[5, 0])),
            ..query(
                ScopeKind::Verse,
                edition,
                vec![term(&[("part_of_speech", "verb")])],
            )
        });
        // Josephus, then the Old Testament, then the rest by rank: nt, dc, philo.
        assert_eq!(
            unit_order(&index, &output),
            [
                "josephus.1",
                "josephus.3",
                "ot.7",
                "nt.4",
                "dc.6",
                "philo.2",
                "philo.5"
            ]
        );
    }
}
