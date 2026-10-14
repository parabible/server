use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde::Deserialize;

use std::path::Path;

use crate::artifacts::surfaces::fold_surface;
use crate::artifacts::Artifacts;
use crate::config::CONFIG;
use crate::db::client::DbClient;
use crate::db::models::{EditionSlugRow, TraditionOrderingRow};
use crate::error::AppError;
use crate::models::reference::{RangeClause as ParsedRangeClause, RangeFilter, ReferenceSelector};
use crate::models::search::{PartnerSpec, SearchScope, SearchTerm};
use parabible_search_index::mapped::MappedIndex;
use parabible_search_index::{
    EditionId, Partners, RangeClause, RangeReferenceRecord, ScopeKind, SearchIndex,
    SearchIndexBuilder, SearchQuery, SearchTerm as IndexSearchTerm, TextUnitMask, TokenKey,
    TokenMask, TokenRecord,
};
use roaring::RoaringBitmap;
use tokio::sync::OnceCell;

const TOKEN_FEATURES: [(&str, &str); 8] = [
    ("part_of_speech", "part_of_speech"),
    ("lexeme", "lexeme"),
    ("lexeme_normalized", "lexeme_normalized"),
    ("number", "number"),
    ("gender", "gender"),
    ("person", "person"),
    ("case", "case_"),
    ("stem", "stem"),
];

#[derive(Debug, Clone)]
pub struct SearchHit {
    /// Which edition produced the row that ordered/deduplicated the match.
    pub search_edition: String,
    /// Edition-local verse reference. Bitmap search leaves this empty so
    /// TextService resolves it from hydrated display refs.
    pub display_ref: Vec<String>,
    /// Canonical text_unit_slugs for cross-edition alignment.
    pub text_unit_slugs: Vec<String>,
    /// Edition-qualified token IDs that matched positive search terms.
    pub hot_token_keys: Vec<String>,
    /// Editions that contributed at least one hot token, in first-seen order.
    /// Lets the API say where a match came from when that edition is not
    /// among the display editions.
    pub matched_editions: Vec<String>,
    /// Edition-qualified token IDs in the same scope as matches.
    pub warm_token_keys: Vec<String>,
}

pub struct SearchService {
    db: DbClient,
    index: OnceCell<Arc<SearchIndex>>,
    artifacts: Option<Arc<Artifacts>>,
}

#[derive(Debug, Deserialize)]
struct RangeIndexRow {
    textual_edition_slug: String,
    order_tradition_slug: String,
    text_unit_slug: String,
    corpus: String,
    verse_id: u64,
    verse_reference: Vec<String>,
}

impl SearchService {
    pub fn new(db: DbClient) -> Self {
        Self::with_artifacts(db, None)
    }

    pub fn with_artifacts(db: DbClient, artifacts: Option<Arc<Artifacts>>) -> Self {
        Self {
            db,
            index: OnceCell::new(),
            artifacts,
        }
    }

    pub async fn search(
        &self,
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        editions: &[String],
        primary_edition: &str,
        range: Option<TextUnitMask>,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchHit>, u64), AppError> {
        if terms.is_empty() {
            return Err(AppError::BadRequest("No search terms provided".into()));
        }

        let index = self.index().await?;
        let Some(primary_edition_id) = index.edition_id(primary_edition) else {
            return Ok((Vec::new(), 0));
        };

        let search_editions = editions
            .iter()
            .filter_map(|edition| index.edition_id(edition))
            .collect::<Vec<_>>();
        if search_editions.is_empty() {
            return Ok((Vec::new(), 0));
        }

        if range.as_ref().map(TextUnitMask::is_empty).unwrap_or(false) {
            return Ok((Vec::new(), 0));
        }

        let terms = index_terms(&index, self.artifacts.as_ref(), terms, &search_editions)?;
        let query = SearchQuery {
            scope: scope.into(),
            editions: search_editions,
            primary_edition: primary_edition_id,
            terms,
            range,
            page,
            page_size,
        };
        let output = index.search(&query);

        let hits = output
            .hits
            .into_iter()
            .map(|hit| {
                let search_edition = index
                    .edition_slug(hit.search_edition)
                    .ok_or_else(|| {
                        AppError::Internal("Search index returned an unknown edition".into())
                    })?
                    .to_string();
                let text_unit_slugs = hit
                    .text_units
                    .into_iter()
                    .map(|id| {
                        index
                            .text_unit_slug(id)
                            .ok_or_else(|| {
                                AppError::Internal(
                                    "Search index returned an unknown text unit".into(),
                                )
                            })
                            .map(str::to_string)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut matched_editions: Vec<String> = Vec::new();
                for key in &hit.hot_token_keys {
                    let edition = index.edition_slug(key.edition).ok_or_else(|| {
                        AppError::Internal("Search index returned an unknown token edition".into())
                    })?;
                    if !matched_editions.iter().any(|e| e == edition) {
                        matched_editions.push(edition.to_string());
                    }
                }
                Ok(SearchHit {
                    search_edition,
                    display_ref: Vec::new(),
                    text_unit_slugs,
                    matched_editions,
                    hot_token_keys: format_token_keys(index.as_ref(), &hit.hot_token_keys)?,
                    warm_token_keys: format_token_keys(index.as_ref(), &hit.warm_token_keys)?,
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;

        Ok((hits, output.total))
    }

    /// Text units selected by a range, over every requested edition.
    ///
    /// The search itself runs across all of `editions`, so the range must too;
    /// resolving it against the primary alone made the result count depend on
    /// edition order (bible.sblgnt first turned `range=ot` into an empty mask).
    /// The primary edition still decides ordering and versification, downstream.
    pub async fn range_text_unit_mask(
        &self,
        editions: &[String],
        range_filter: &RangeFilter,
    ) -> Result<TextUnitMask, AppError> {
        let index = self.index().await?;
        let clauses = range_filter
            .clauses
            .iter()
            .map(index_range_clause)
            .collect::<Result<Vec<_>, _>>()?;

        let artifacts = self
            .artifacts
            .as_ref()
            .ok_or_else(|| AppError::Internal("range search needs artifacts".into()))?;
        let spines: Vec<(&str, &str)> = editions
            .iter()
            .map(|edition| {
                artifacts
                    .order_tradition(edition)
                    .map(|tradition| (edition.as_str(), tradition))
                    .ok_or_else(|| AppError::BadRequest(format!("Unknown edition slug: {edition}")))
            })
            .collect::<Result<_, _>>()?;

        // Resolution belongs to the spine, which already answers exactly this
        // for /v1/text; the search index only has to turn slugs into a mask.
        // Editions the spine does not know fall back to the index's own
        // partitions below, and the two masks are unioned.
        let mut mask = TextUnitMask::default();
        let mut unspined: Vec<(&str, &str)> = spines.clone();
        if let Some(spine) = self.artifacts.as_ref().map(|a| &a.range) {
            let (spined, rest): (Vec<_>, Vec<_>) = spines
                .iter()
                .copied()
                .partition(|(edition, tradition)| spine.has_spine(edition, tradition));
            unspined = rest;
            if !spined.is_empty() {
                let ids = spine.slug_ids_for_clauses_in(&spined, &clauses);
                // Both sides index the same slugs.txt, so a mapped index takes
                // the ids as they are. A database-built index numbers text units
                // its own way and has to go through the slug.
                mask = if index.is_mapped() {
                    index.text_unit_mask_from_ids(&ids)
                } else {
                    let slugs: Vec<&str> = ids.iter().filter_map(|id| spine.slug_at(*id)).collect();
                    index.text_unit_mask(slugs)
                };
            }
        }

        for (edition, tradition) in unspined {
            if let Some(edition_id) = index.edition_id(edition) {
                mask.union_with(index.range_mask(edition_id, tradition, &clauses));
            }
        }
        Ok(mask)
    }

    pub async fn index(&self) -> Result<Arc<SearchIndex>, AppError> {
        self.index
            .get_or_try_init(|| async { self.build_index().await.map(Arc::new) })
            .await
            .cloned()
    }

    async fn build_index(&self) -> Result<SearchIndex, AppError> {
        let started = Instant::now();

        // Mapping the artifacts replaces the whole load below: no export, no
        // parse, no heap-resident postings.
        if let Some(dir) = CONFIG.artifact_dir.as_deref() {
            let index = MappedIndex::open(Path::new(dir))
                .map_err(|err| AppError::Internal(format!("opening search artifacts: {err}")))?;
            tracing::info!(
                tokens = index.token_count(),
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                "Mapped search index"
            );
            return Ok(SearchIndex::from_artifacts(index));
        }

        let mut builder = SearchIndexBuilder::new();

        let editions: Vec<EditionSlugRow> = self
            .db
            .query_fetch_all("SELECT edition_slug FROM textual_editions ORDER BY edition_slug")
            .await?;
        for row in editions {
            builder.add_edition(&row.edition_slug);
        }

        let ordering: Vec<TraditionOrderingRow> = self
            .db
            .query_fetch_all(
                "SELECT text_unit_slug, corpus, position_in_default, position_in_bhs, position_in_lxx \
                 FROM tradition_ordering_index \
                 ORDER BY text_unit_slug",
            )
            .await?;
        for row in ordering {
            builder.add_text_unit(
                &row.text_unit_slug,
                &row.corpus,
                row.position_in_default.unwrap_or(0),
                row.position_in_bhs.unwrap_or(0),
                row.position_in_lxx.unwrap_or(0),
            );
        }

        let range_rows = self.load_range_references(&mut builder).await?;
        let token_rows = self.load_tokens(&mut builder).await?;
        let index = builder.finish();
        tracing::info!(
            token_rows,
            range_rows,
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Built bitmap search index"
        );

        Ok(index)
    }

    async fn load_tokens(&self, builder: &mut SearchIndexBuilder) -> Result<usize, AppError> {
        let select_features = TOKEN_FEATURES
            .iter()
            .map(|(_, column)| *column)
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT token_uuid, textual_edition_slug, token_id, text_unit_slug, \
                    verse_id, sentence_node_id, clause_node_id, phrase_node_id, {select_features} \
             FROM tokens \
             ORDER BY token_uuid"
        );

        let bytes = self.db.query_fetch_bytes(&sql, "TabSeparatedRaw").await?;
        let text = String::from_utf8(bytes).map_err(|err| {
            AppError::Internal(format!("Search index token export was not UTF-8: {err}"))
        })?;

        let mut rows = 0usize;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let cols = line.split('\t').collect::<Vec<_>>();
            if cols.len() != 8 + TOKEN_FEATURES.len() {
                return Err(AppError::Internal(format!(
                    "Search index token export returned {} columns; expected {}",
                    cols.len(),
                    8 + TOKEN_FEATURES.len()
                )));
            }

            let features = TOKEN_FEATURES
                .iter()
                .enumerate()
                .map(|(offset, (feature_key, _))| (*feature_key, cols[8 + offset]))
                .collect::<Vec<_>>();

            builder
                .add_token(TokenRecord {
                    token_uuid: parse_u32(cols[0], "token_uuid")?,
                    edition_slug: cols[1],
                    token_id: parse_u32(cols[2], "token_id")?,
                    text_unit_slug: cols[3],
                    verse_id: parse_u64(cols[4], "verse_id")?,
                    sentence_id: parse_u64(cols[5], "sentence_node_id")?,
                    clause_id: parse_u64(cols[6], "clause_node_id")?,
                    phrase_id: parse_u64(cols[7], "phrase_node_id")?,
                    features,
                })
                .map_err(|err| AppError::Internal(err.to_string()))?;
            rows += 1;
        }

        Ok(rows)
    }

    async fn load_range_references(
        &self,
        builder: &mut SearchIndexBuilder,
    ) -> Result<usize, AppError> {
        let sql = r#"
            SELECT
                textual_edition_slug,
                order_tradition_slug,
                text_unit_slug,
                corpus,
                verse_id,
                verse_reference
            FROM ref_text_unit_lookup
            ORDER BY textual_edition_slug, order_tradition_slug, verse_id, text_unit_slug
        "#;

        let bytes = self.db.query_fetch_bytes(sql, "JSONEachRow").await?;
        let text = String::from_utf8(bytes).map_err(|err| {
            AppError::Internal(format!(
                "Search index range-reference export was not UTF-8: {err}"
            ))
        })?;

        let mut row_count = 0usize;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let row: RangeIndexRow = serde_json::from_str(line).map_err(|err| {
                AppError::Internal(format!("Search index range-reference export failed: {err}"))
            })?;
            builder.add_range_reference(RangeReferenceRecord {
                edition_slug: &row.textual_edition_slug,
                order_tradition_slug: &row.order_tradition_slug,
                text_unit_slug: &row.text_unit_slug,
                corpus: &row.corpus,
                verse_id: row.verse_id,
                verse_reference: row.verse_reference.iter().map(String::as_str).collect(),
            });
            row_count += 1;
        }

        Ok(row_count)
    }
}

impl From<SearchScope> for ScopeKind {
    fn from(scope: SearchScope) -> Self {
        match scope {
            SearchScope::Phrase => ScopeKind::Phrase,
            SearchScope::Clause => ScopeKind::Clause,
            SearchScope::Sentence => ScopeKind::Sentence,
            SearchScope::Verse => ScopeKind::Verse,
            SearchScope::Parallel => ScopeKind::Parallel,
        }
    }
}

/// The terms as the engine takes them.
///
/// Two kinds of condition have no postings and are resolved here and nowhere
/// else: a surface form (`features.surface`, a scan of the searched editions'
/// surfaces) and an alignment predicate (`aligned` / `unaligned`, a walk of
/// the alignment index). The engine knows tokens and postings, the artifacts
/// know surfaces and coordinates, and only the service holds both. Each
/// condition becomes part of a `TokenMask` on its term -- the term's own
/// tokens pruned to those the condition holds of -- and the engine sees
/// nothing but a smaller term. That keeps the search crate agnostic of both
/// and every later stage unchanged.
fn index_terms(
    index: &Arc<SearchIndex>,
    artifacts: Option<&Arc<Artifacts>>,
    terms: Vec<SearchTerm>,
    editions: &[EditionId],
) -> Result<Vec<IndexSearchTerm>, AppError> {
    let mut out = Vec::with_capacity(terms.len());
    for term in terms {
        let mut features = term
            .features
            .into_iter()
            .map(|(key, value)| (normalize_feature_key(&key).to_string(), value))
            .collect::<BTreeMap<_, _>>();
        let surface = features.remove("surface");
        let mask = if surface.is_none() && term.aligned.is_none() && term.unaligned.is_none() {
            None
        } else {
            let artifacts = artifacts.ok_or_else(|| {
                AppError::BadRequest(
                    "Surface forms (t.N.features.surface) and alignment predicates (t.N.aligned) need the artifact index".into(),
                )
            })?;
            Some(term_mask(
                index,
                artifacts,
                &features,
                surface.as_deref(),
                term.aligned.as_ref(),
                term.unaligned.as_ref(),
                editions,
            )?)
        };
        out.push(IndexSearchTerm {
            inverted: term.inverted,
            features,
            mask,
        });
    }
    Ok(out)
}

/// The mask for one term: its tokens in the searched editions, cut to the
/// surface form if one is asked for, kept where they are aligned to a word
/// the `aligned` partner describes and dropped where they are aligned to one
/// the `unaligned` partner describes.
///
/// The range is not applied here; the engine applies it to the masked term as
/// it does to any other, so the mask is a superset of what the term matches.
#[allow(clippy::too_many_arguments)]
fn term_mask(
    index: &Arc<SearchIndex>,
    artifacts: &Arc<Artifacts>,
    features: &BTreeMap<String, String>,
    surface: Option<&str>,
    aligned: Option<&PartnerSpec>,
    unaligned: Option<&PartnerSpec>,
    editions: &[EditionId],
) -> Result<TokenMask, AppError> {
    let mut tokens = index.tokens_of_editions(editions);
    for (key, value) in features {
        match index.feature_tokens(key, value) {
            Some(found) => tokens &= found,
            // A value the index has never seen: the term matches nothing.
            None => tokens.clear(),
        }
        if tokens.is_empty() {
            break;
        }
    }

    let mut signature = String::new();
    if let Some(word) = surface {
        tokens = surface_tokens(artifacts, Some(&tokens), word);
        signature.push_str("surface=");
        signature.push_str(&fold_surface(word));
        signature.push('\u{1e}');
    }
    let mut partners: Option<Partners> = None;
    if let Some(spec) = aligned {
        let partner = Partner::resolve(index, artifacts, spec)?;
        tokens = partner.matching(&tokens, artifacts, index);
        signature.push_str("aligned");
        signature.push_str(&partner.signature);
        partners = Some(partner.lighter(Arc::clone(artifacts), Arc::clone(index)));
    }
    if let Some(spec) = unaligned {
        let partner = Partner::resolve(index, artifacts, spec)?;
        tokens -= partner.matching(&tokens, artifacts, index);
        signature.push_str("unaligned");
        signature.push_str(&partner.signature);
    }
    Ok(TokenMask {
        tokens,
        signature,
        partners,
    })
}

/// Tokens spelt as `word` once folded, among `within` (every token when `None`).
fn surface_tokens(artifacts: &Artifacts, within: Option<&RoaringBitmap>, word: &str) -> RoaringBitmap {
    match artifacts.surfaces.folded_id(word) {
        Some(folded) => artifacts.surfaces.tokens_with(&artifacts.docs, folded, within),
        None => RoaringBitmap::new(),
    }
}

/// A partner description, resolved. Most of it names *tokens* -- the named
/// editions' tokens (every token when none is named) carrying each feature,
/// spelt as the surface -- and an anchor satisfies it when it is aligned to
/// one of them. `rendering` is different in kind: it names the phrase the
/// anchor's aligned words in an edition form together (`Artifacts::
/// renderings_of`), a fact about the anchor rather than about any one
/// partner, and is tested anchor by anchor.
struct Partner {
    /// The tokens the description admits; `None` when it admits any.
    tokens: Option<RoaringBitmap>,
    /// Whether `tokens` narrows anything beyond what `rendering` already implies.
    by_tokens: bool,
    editions: Vec<String>,
    /// What the anchor's rendering in a named edition (or any) must be.
    rendering: Option<RenderingTest>,
    signature: String,
}

/// A condition on an anchor's rendering in an edition: the exact folded
/// phrase (`aligned.rendering`), or membership of a group of renderings that
/// are one word (`aligned.rendering_group`, named by any member form).
enum RenderingTest {
    Exactly(String),
    Grouped(String),
}

impl RenderingTest {
    /// Whether `anchor`, rendered `rendering` in `edition`, passes. A group
    /// is judged by the grouping of the anchor's lemma in the edition, worked
    /// out (once, then cached) from every occurrence of that lemma.
    fn holds(&self, artifacts: &Artifacts, index: &SearchIndex, edition: &str, rendering: &str, anchor: u32) -> bool {
        match self {
            RenderingTest::Exactly(phrase) => rendering == phrase,
            RenderingTest::Grouped(member) => {
                let Some(lemma) = artifacts.lemma_key(anchor) else {
                    return false;
                };
                let grouping = artifacts.grouping(edition, lemma, || {
                    let fi = artifacts.docs.feature_index("lexeme_normalized");
                    fi.and_then(|fi| artifacts.docs.feature_value(fi, lemma))
                        .and_then(|key| index.feature_tokens("lexeme_normalized", key))
                        .map(|tokens| tokens.iter().collect())
                        .unwrap_or_default()
                });
                let key = grouping.key(rendering);
                artifacts
                    .rendering_keys_named_by(edition, member)
                    .iter()
                    .any(|wanted| *wanted == key)
            }
        }
    }
}

impl Partner {
    fn resolve(index: &SearchIndex, artifacts: &Artifacts, spec: &PartnerSpec) -> Result<Self, AppError> {
        let mut features = spec.features.clone();
        let rendering = match (features.remove("rendering"), features.remove("rendering_group")) {
            (Some(_), Some(_)) => {
                return Err(AppError::BadRequest(
                    "A partner may name a rendering or a rendering_group, not both".into(),
                ))
            }
            (Some(phrase), None) => Some(RenderingTest::Exactly(fold_surface(&phrase))),
            (None, Some(member)) => Some(RenderingTest::Grouped(fold_surface(&member))),
            (None, None) => None,
        };
        let surface = features.remove("surface");
        let mut tokens: Option<RoaringBitmap> = None;
        if !spec.editions.is_empty() {
            let ids = spec
                .editions
                .iter()
                .map(|slug| {
                    index
                        .edition_id(slug)
                        .ok_or_else(|| AppError::BadRequest(format!("Unknown edition slug: {slug}")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            tokens = Some(index.tokens_of_editions(&ids));
        }
        for (key, value) in &features {
            // A value the index has never seen admits nothing.
            let found = index.feature_tokens(normalize_feature_key(key), value).unwrap_or_default();
            tokens = Some(match tokens {
                Some(mut have) => {
                    have &= found;
                    have
                }
                None => found,
            });
        }
        if let Some(word) = &surface {
            tokens = Some(surface_tokens(artifacts, tokens.as_ref(), word));
        }
        // A rendering in a named edition already implies alignment to that
        // edition, so the token test is only worth running when it narrows
        // further than the editions.
        let by_tokens = !features.is_empty() || surface.is_some() || (!spec.editions.is_empty() && rendering.is_none());
        Ok(Self {
            tokens,
            by_tokens,
            editions: spec.editions.clone(),
            rendering,
            signature: spec_signature(spec),
        })
    }

    /// The anchors the description holds of.
    fn matching(&self, anchors: &RoaringBitmap, artifacts: &Artifacts, index: &SearchIndex) -> RoaringBitmap {
        let aligned = match (&self.tokens, self.by_tokens) {
            (Some(partners), true) => aligned_subset(anchors, partners, &artifacts.align),
            _ => anchors.clone(),
        };
        let Some(test) = &self.rendering else {
            return aligned;
        };
        aligned
            .iter()
            .filter(|anchor| {
                artifacts.renderings_of(*anchor).iter().any(|r| {
                    (self.editions.is_empty() || self.editions.iter().any(|named| named == r.edition))
                        && test.holds(artifacts, index, r.edition, &r.phrase, *anchor)
                })
            })
            .collect()
    }

    /// The words to light beside an anchor: the members of its family the
    /// description admits, or for a rendering the words of the renderings
    /// that passed (a completed unit's neighbour included), in the editions
    /// that word the anchor so; the Septuagint's words are not lit for "said"
    /// just because the BSB's are. Walked only for the hot tokens of a page.
    fn lighter(self, artifacts: Arc<Artifacts>, index: Arc<SearchIndex>) -> Partners {
        let Partner {
            tokens,
            editions,
            rendering,
            ..
        } = self;
        Arc::new(move |token: u32| {
            let named = |edition: &str| editions.is_empty() || editions.iter().any(|slug| slug == edition);
            if let Some(test) = &rendering {
                return artifacts
                    .renderings_of(token)
                    .into_iter()
                    .filter(|r| named(r.edition) && test.holds(&artifacts, &index, r.edition, &r.phrase, token))
                    .flat_map(|r| r.tokens)
                    .collect();
            }
            artifacts
                .align
                .family(token)
                .into_iter()
                .map(|(member, _)| member)
                .filter(|member| match &tokens {
                    Some(admitted) => admitted.contains(*member),
                    None => artifacts.docs.token_edition(*member).is_some_and(named),
                })
                .collect()
        })
    }
}

/// The anchors aligned to at least one partner: those whose coordinates meet
/// a partner's. Two words are aligned exactly when their coordinate sets
/// intersect, so this is the definition applied, not an approximation of it;
/// it is `AlignIndex::family` asked of many tokens at once.
///
/// Two ways to ask it, chosen by size. From the partner side, collect every
/// partner's coordinates and test each anchor's against them: one bounded walk
/// per token on either side. From the anchor side, walk each anchor's family
/// and look for a partner in it: right when the partner set is huge (every
/// word of the Septuagint) and the anchor set is not. A word is never its own
/// partner, which only the family walk can tell, so an anchor that is itself
/// admitted as a partner is settled that way.
fn aligned_subset(
    anchors: &RoaringBitmap,
    partners: &RoaringBitmap,
    align: &crate::artifacts::AlignIndex,
) -> RoaringBitmap {
    let mut out = RoaringBitmap::new();
    if anchors.is_empty() || partners.is_empty() {
        return out;
    }
    let has_partner_in_family = |anchor: u32| {
        align
            .family(anchor)
            .iter()
            .any(|(member, _)| partners.contains(*member))
    };
    if partners.len() > anchors.len().saturating_mul(8) {
        for anchor in anchors.iter() {
            if has_partner_in_family(anchor) {
                out.insert(anchor);
            }
        }
        return out;
    }
    let mut coordinates = RoaringBitmap::new();
    for partner in partners.iter() {
        for coordinate in align.coordinates(partner) {
            coordinates.insert(coordinate);
        }
    }
    for anchor in anchors.iter() {
        let meets = align
            .coordinates(anchor)
            .iter()
            .any(|coordinate| coordinates.contains(*coordinate));
        if !meets {
            continue;
        }
        if partners.contains(anchor) && !has_partner_in_family(anchor) {
            continue;
        }
        out.insert(anchor);
    }
    out
}

fn spec_signature(spec: &PartnerSpec) -> String {
    let features = spec
        .features
        .iter()
        .map(|(key, value)| match key.as_str() {
            // Compared folded, so named folded: "Said" and "said" are one description.
            "surface" | "rendering" | "rendering_group" => format!("{key}={}", fold_surface(value)),
            _ => format!("{}={value}", normalize_feature_key(key)),
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("[{}|{features}]", spec.editions.join(","))
}

fn index_range_clause(clause: &ParsedRangeClause) -> Result<RangeClause, AppError> {
    match clause {
        ParsedRangeClause::Corpus(corpus) => Ok(RangeClause::Corpus {
            corpus_ids: corpus
                .corpus_ids()
                .into_iter()
                .map(str::to_string)
                .collect(),
        }),
        ParsedRangeClause::Book { book } => Ok(RangeClause::Book {
            book_tokens: book.reference_tokens.clone(),
        }),
        ParsedRangeClause::BookRange { books, .. } => Ok(RangeClause::Book {
            book_tokens: books
                .iter()
                .flat_map(|book| book.reference_tokens.clone())
                .collect(),
        }),
        ParsedRangeClause::ChapterRange {
            book,
            start_chapter,
            end_chapter,
        } => Ok(RangeClause::ChapterRange {
            book_tokens: book.reference_tokens.clone(),
            start_chapter: *start_chapter,
            end_chapter: *end_chapter,
        }),
        ParsedRangeClause::Reference(reference) => match &reference.selector {
            ReferenceSelector::Chapter { book, chapter } => Ok(RangeClause::ChapterRange {
                book_tokens: book.reference_tokens.clone(),
                start_chapter: *chapter,
                end_chapter: *chapter,
            }),
            ReferenceSelector::Exact { book, tail } if tail.len() == 1 => {
                Ok(RangeClause::ChapterLabel {
                    book_tokens: book.reference_tokens.clone(),
                    chapter_label: tail[0].clone(),
                })
            }
            ReferenceSelector::Exact { .. } => Ok(RangeClause::Exact {
                references: reference.exact_references(),
            }),
            ReferenceSelector::Range { .. } => {
                let (start_references, end_references) = reference
                    .range_reference_candidates()
                    .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                Ok(RangeClause::VerseRange {
                    start_references,
                    end_references,
                })
            }
        },
    }
}

fn normalize_feature_key(key: &str) -> &str {
    match key {
        "case_" => "case",
        other => other,
    }
}

fn format_token_keys(index: &SearchIndex, keys: &[TokenKey]) -> Result<Vec<String>, AppError> {
    keys.iter()
        .map(|key| {
            let edition = index.edition_slug(key.edition).ok_or_else(|| {
                AppError::Internal("Search index returned an unknown token edition".into())
            })?;
            Ok(format!("{}:{}", edition, key.token_id))
        })
        .collect()
}

fn parse_u32(value: &str, name: &str) -> Result<u32, AppError> {
    value
        .parse::<u32>()
        .map_err(|err| AppError::Internal(format!("Invalid {name} in token export: {err}")))
}

fn parse_u64(value: &str, name: &str) -> Result<u64, AppError> {
    value
        .parse::<u64>()
        .map_err(|err| AppError::Internal(format!("Invalid {name} in token export: {err}")))
}

/// Against the compiled artifacts, when a build sits beside this checkout
/// (`../data3/build/artifacts`) or `PB3_ARTIFACT_DIR` names one; without them
/// these tests pass vacuously. They hold the search predicate to the profile:
/// the two must agree because they are the same walk.
#[cfg(test)]
mod alignment_tests {
    use super::*;
    use crate::services::{CollocationWindow, DistributionLevel, LexemeService, ProfileSections};
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn artifact_dir() -> Option<PathBuf> {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data3/build/artifacts"));
        dir.join("MANIFEST.json").exists().then_some(dir)
    }

    fn open() -> Option<(Arc<Artifacts>, Arc<SearchIndex>)> {
        let dir = artifact_dir()?;
        let artifacts = Arc::new(Artifacts::open(&dir).expect("artifacts open"));
        let mapped = MappedIndex::open(&dir).expect("search artifacts open");
        Some((artifacts, Arc::new(SearchIndex::from_artifacts(mapped))))
    }

    fn spec(edition: &str, features: &[(&str, &str)]) -> PartnerSpec {
        PartnerSpec {
            editions: vec![edition.to_string()],
            features: features
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn term(
        features: &[(&str, &str)],
        aligned: Option<PartnerSpec>,
        unaligned: Option<PartnerSpec>,
    ) -> SearchTerm {
        SearchTerm {
            id: "t0".into(),
            inverted: false,
            features: features
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>(),
            aligned,
            unaligned,
        }
    }

    /// Masked token count per term, and the search's output, at parallel scope
    /// over `editions` with the first as primary.
    fn run(
        index: &Arc<SearchIndex>,
        artifacts: &Arc<Artifacts>,
        editions: &[EditionId],
        range: Option<TextUnitMask>,
        terms: Vec<SearchTerm>,
    ) -> (Vec<u64>, parabible_search_index::SearchOutput) {
        let terms = index_terms(index, Some(artifacts), terms, editions).unwrap();
        let masked: Vec<u64> = terms
            .iter()
            .map(|t| t.mask.as_ref().map_or(0, |m| m.tokens.len()))
            .collect();
        let output = index.search(&SearchQuery {
            scope: ScopeKind::Parallel,
            editions: editions.to_vec(),
            primary_edition: editions[0],
            terms,
            range,
            page: 0,
            page_size: 20,
        });
        (masked, output)
    }

    #[tokio::test]
    async fn grouped_search_hydrates_both_genesis_41_32_phrases() {
        let Some((artifacts, index)) = open() else { return };
        let db = DbClient::new();
        let search = SearchService::with_artifacts(db.clone(), Some(artifacts.clone()));
        assert!(search.index.set(index.clone()).is_ok());
        let editions = vec!["bible.net".to_string(), "bible.bhsa".to_string()];
        let terms = vec![
            term(&[("lexeme", "אֱלֹהִים")], None, None),
            term(&[("lexeme", "הַ")], None, None),
        ];
        let (hits, total) = search
            .search(
                SearchScope::Phrase,
                terms,
                &["bible.bhsa".to_string()],
                "bible.net",
                Some(index.text_unit_mask(["org.gen.41.32"])),
                0,
                20,
            )
            .await
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].hot_token_keys.len(), 4);
        let text = crate::services::TextService::with_artifacts(db, Some(artifacts));
        let rows = text
            .build_search_result_rows(&editions, "bible.net", &hits)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].display_ref, vec!["GEN", "41", "32"]);
        let hebrew = rows[0]
            .editions
            .iter()
            .find(|content| content.edition == "bible.bhsa")
            .unwrap();
        let tokens: serde_json::Value =
            serde_json::from_str(hebrew.content_json.as_ref().unwrap().get()).unwrap();
        let hot: Vec<_> = tokens
            .as_array()
            .unwrap()
            .iter()
            .filter(|token| token["temp"] == "hot")
            .collect();
        assert_eq!(hot.len(), 4);
    }

    #[tokio::test]
    async fn an_equivalents_row_is_one_search() {
        let Some((artifacts, index)) = open() else { return };
        let lexemes = LexemeService::with_artifacts(Some(artifacts.clone()));
        let population = lexemes
            .resolve_population(index.clone(), "hbo", Some(&["bible.bhsa".to_string()]))
            .await
            .unwrap();
        let profile = lexemes
            .profile(
                index.clone(),
                &population,
                "שׁמע",
                None,
                ProfileSections::parse("summary,equivalents").unwrap(),
                CollocationWindow::parse("clause").unwrap(),
                30,
                DistributionLevel::parse("book").unwrap(),
                &[],
            )
            .await
            .unwrap();
        let occurrences = profile.summary.as_ref().unwrap().occurrences as u64;
        let Some(block) = profile
            .equivalents
            .as_ref()
            .and_then(|blocks| blocks.iter().find(|b| b.edition == "bible.rahlfs_lxx"))
        else {
            // Artifacts without a Septuagint alignment have nothing to hold the search to.
            return;
        };
        let row = &block.items[0];
        let bhsa = index.edition_id("bible.bhsa").unwrap();
        let lxx = index.edition_id("bible.rahlfs_lxx").unwrap();
        let anchor = |aligned, unaligned| {
            term(&[("lexeme_normalized", &profile.key)], aligned, unaligned)
        };

        // The row: this key, aligned to that key in the Septuagint.
        let partner = spec("bible.rahlfs_lxx", &[("lexeme_normalized", &row.key)]);
        let (masked, output) = run(&index, &artifacts, &[bhsa], None, vec![anchor(Some(partner.clone()), None)]);
        assert_eq!(masked[0], row.count as u64, "occurrences aligned to {}", row.lexeme);
        assert_eq!(output.total, row.verses as u64, "verses with an occurrence aligned to {}", row.lexeme);
        for hit in &output.hits {
            assert!(hit.hot_token_keys.iter().any(|k| k.edition == bhsa), "the Hebrew word is hot");
            assert!(hit.hot_token_keys.iter().any(|k| k.edition == lxx), "its Greek partner is hot");
        }

        // The block's own figure: aligned to any Septuagint word at all.
        let (masked, _) = run(&index, &artifacts, &[bhsa], None, vec![anchor(Some(spec("bible.rahlfs_lxx", &[])), None)]);
        assert_eq!(masked[0], block.aligned as u64);

        // Negation is the complement, token for token.
        let (unaligned, _) = run(&index, &artifacts, &[bhsa], None, vec![anchor(None, Some(partner))]);
        assert_eq!(unaligned[0], occurrences - row.count as u64);
    }

    #[tokio::test]
    async fn a_renderings_row_and_a_form_are_one_search_each() {
        let Some((artifacts, index)) = open() else { return };
        let lexemes = LexemeService::with_artifacts(Some(artifacts.clone()));
        let population = lexemes
            .resolve_population(index.clone(), "hbo", Some(&["bible.bhsa".to_string()]))
            .await
            .unwrap();
        let profile = lexemes
            .profile(
                index.clone(),
                &population,
                "אמר",
                None,
                ProfileSections::parse("summary,forms,renderings").unwrap(),
                CollocationWindow::parse("clause").unwrap(),
                30,
                DistributionLevel::parse("book").unwrap(),
                &[],
            )
            .await
            .unwrap();
        let bhsa = index.edition_id("bible.bhsa").unwrap();
        let key = profile.key.as_str();

        // A surface form beside the lemma: as many tokens as the form counts.
        let form = &profile.forms.as_ref().unwrap()[0];
        let (masked, output) = run(
            &index,
            &artifacts,
            &[bhsa],
            None,
            vec![term(&[("lexeme_normalized", key), ("surface", &form.value)], None, None)],
        );
        assert_eq!(masked[0], form.count as u64, "tokens spelt {}", form.value);
        assert!(output.total > 0);

        let Some(block) = profile
            .renderings
            .as_ref()
            .and_then(|blocks| blocks.iter().find(|b| b.edition == "bible.bsb"))
        else {
            return;
        };
        let bsb = index.edition_id("bible.bsb").unwrap();
        let row = &block.items[0];
        let partner = |feature: &str, value: &str| {
            let mut spec = spec("bible.bsb", &[]);
            spec.features.insert(feature.into(), value.into());
            spec
        };
        // The group row: every occurrence the BSB words with any form of the core word.
        let (masked, output) = run(&index, &artifacts, &[bhsa], None, vec![term(&[("lexeme_normalized", key)], Some(partner("rendering_group", &row.key)), None)]);
        assert_eq!(masked[0], row.count as u64, "occurrences in the group {:?}", row.key);
        for hit in &output.hits {
            assert!(hit.hot_token_keys.iter().any(|k| k.edition == bsb), "the English words are hot");
        }
        assert!(
            row.variants.len() >= 2,
            "the commonest rendering of אמר has variants: {:?}",
            row.variants.iter().map(|v| (&v.value, v.count)).collect::<Vec<_>>()
        );
        let listed: u32 = row.variants.iter().map(|v| v.count).sum();
        assert!(listed <= row.count && (row.variants.len() == 30 || listed == row.count));
        // Each variant row: the occurrences the BSB words exactly so.
        for variant in row.variants.iter().take(2) {
            let (masked, _) = run(&index, &artifacts, &[bhsa], None, vec![term(&[("lexeme_normalized", key)], Some(partner("rendering", &variant.value)), None)]);
            assert_eq!(masked[0], variant.count as u64, "occurrences rendered {:?}", variant.value);
        }
        // Naming the group by any member finds the same group.
        let other = row.variants.iter().flat_map(|v| v.value.split(' ')).find(|w| *w != row.key && artifacts.rendering_keys_named_by("bible.bsb", w).iter().any(|k| *k == row.key));
        if let Some(other) = other {
            let (by_member, _) = run(&index, &artifacts, &[bhsa], None, vec![term(&[("lexeme_normalized", key)], Some(partner("rendering_group", other)), None)]);
            assert_eq!(by_member[0], row.count as u64, "group named by {other:?}");
        }
        // A word of a rendering, as a partner surface, admits at least the
        // occurrences worded exactly so.
        let top = &row.variants[0].value;
        let word = top.split(' ').next().unwrap();
        let (exact, _) = run(&index, &artifacts, &[bhsa], None, vec![term(&[("lexeme_normalized", key)], Some(partner("rendering", top)), None)]);
        let (wider, _) = run(&index, &artifacts, &[bhsa], None, vec![term(&[("lexeme_normalized", key)], Some(partner("surface", word)), None)]);
        assert!(wider[0] >= exact[0], "{word:?} admits at least {top:?}");

        // The same word searched for on its own, in the translation.
        let (masked, output) = run(&index, &artifacts, &[bsb], None, vec![term(&[("surface", word)], None, None)]);
        assert!(masked[0] > 0 && output.total > 0, "BSB has {word:?}");
        assert!(output.hits[0].hot_token_keys.iter().all(|k| k.edition == bsb));
    }

    /// Calibration aid, not a test: `cargo test explain_forms -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn explain_forms() {
        let Some((artifacts, _)) = open() else { return };
        let groups = artifacts.rendering_groups();
        let fi = artifacts.docs.feature_index("lexeme_normalized").unwrap();
        // Promiscuity percentiles per edition, to see where function words sit.
        for edition in ["bible.net", "bible.bsb", "bible.hausa"] {
            let (forms, lemmas, ranked) = groups.promiscuity_profile(&artifacts.surfaces, edition);
            println!("{edition:10} {forms} aligned forms rendering {lemmas} distinct lemmas; most promiscuous: {}", ranked.iter().take(60).map(|(f, n)| format!("{f}:{n}")).collect::<Vec<_>>().join(" "));
            for pct in [90u32, 95, 98, 99, 99.5f32 as u32] {
                let i = (ranked.len() as f64 * (1.0 - pct as f64 / 100.0)) as usize;
                if let Some((f, n)) = ranked.get(i) { println!("   p{pct}: {f} renders {n}"); }
            }
        }
        let probe = vec!["up", "out", "down", "away", "go", "went", "come", "came", "will", "shall", "would", "have", "has", "had", "is", "was", "were", "be", "been", "do", "did", "let", "may", "all", "one", "there", "again", "back", "deep", "after"];
        for (edition, forms) in [
            ("bible.net", probe.clone()),
            ("bible.bsb", probe),
            ("bible.hausa", vec!["wa", "da", "ya", "ta", "za", "mai", "gode", "godiya", "haura", "hau", "hawa"]),
        ] {
            for form in forms {
                let Some((freq, lemmas, _label, renders)) = groups.explain(&artifacts.surfaces, edition, form) else {
                    println!("{edition:10} {form:8} -");
                    continue;
                };
                let top: Vec<String> = renders
                    .iter()
                    .take(3)
                    .map(|(key, count)| format!("{}:{count}", artifacts.docs.feature_value(fi, *key).unwrap_or("?")))
                    .collect();
                let share = renders.first().map_or(0, |(_, c)| c * 100 / freq.max(1));
                println!("{edition:10} {form:8} freq {freq:>6} lemmas {lemmas:>4} top {share:>3}% {}", top.join(" "));
            }
        }
    }

    /// Calibration aid: how a translation words each occurrence of a lemma,
    /// with the aligned words' neighbours. `cargo test explain_renderings -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn explain_renderings() {
        let Some((artifacts, index)) = open() else { return };
        let mapped = index.mapped().unwrap();
        for (lexeme, edition) in [("ευαγγελιον", "bible.net"), ("ευαγγελιον", "bible.bsb"), ("ευαγγελιον", "bible.hausa"), ("שׁלח", "bible.net")] {
            let Some(occ) = index.feature_tokens("lexeme_normalized", lexeme) else { continue };
            println!("== {lexeme} in {edition}: {} occurrences", occ.len());
            let mut shown = 0;
            for anchor in occ.iter() {
                if artifacts.docs.token_edition(anchor) != Some("bible.sblgnt") && lexeme == "ευαγγελιον" { continue; }
                let unit = mapped.token_text_unit(anchor);
                let members: Vec<u32> = artifacts.align.family(anchor).into_iter().map(|(m, _)| m).filter(|m| artifacts.docs.token_edition(*m) == Some(edition)).collect();
                if members.is_empty() { continue; }
                let mut line = String::new();
                for m in &members {
                    // Neighbours: the token before and after, if in the same unit.
                    let ctx = |t: u32| -> String {
                        if mapped.token_text_unit(t) != unit || artifacts.docs.token_edition(t) != Some(edition) { return "|".into(); }
                        let s = artifacts.docs.token_surface(t).unwrap_or("?");
                        let parents = artifacts.align.parents(t);
                        let tag = if parents.is_empty() { "" } else if artifacts.align.family(anchor).iter().any(|(f, _)| *f == t) { "=" } else { "*" };
                        format!("{s}{tag}")
                    };
                    line.push_str(&format!("[{} <{}> {}] ", ctx(m.wrapping_sub(1)), artifacts.docs.token_surface(*m).unwrap_or("?"), ctx(m + 1)));
                }
                let slug = unit.and_then(|u| index.text_unit_slug(u)).unwrap_or("?");
                println!("  {slug:22} {line}");
                shown += 1;
                if shown >= 40 { break; }
            }
        }
    }

    #[test]
    fn a_partner_in_the_next_verse_is_found_and_shown() {
        let Some((artifacts, index)) = open() else { return };
        let mapped = index.mapped().unwrap();
        let Some(bsb) = index.edition_id("bible.bsb") else { return };
        // A translation's word whose original sits in another text unit: the
        // edge a join through a shared scope would lose.
        let mut found = None;
        for child in index.tokens_of_editions(&[bsb]).iter() {
            let Some(parent) = artifacts.align.parents(child).first().copied() else {
                continue;
            };
            let (Some(child_unit), Some(parent_unit)) =
                (mapped.token_text_unit(child), mapped.token_text_unit(parent))
            else {
                continue;
            };
            if child_unit != parent_unit {
                found = Some((child, parent, child_unit, parent_unit));
                break;
            }
        }
        let Some((child, parent, child_unit, parent_unit)) = found else { return };
        let parent_edition = mapped.token_edition(parent).unwrap();
        let fi = artifacts.docs.feature_index("lexeme_normalized").unwrap();
        let key = artifacts
            .docs
            .feature_value(fi, artifacts.docs.token_feature_id(parent, fi))
            .expect("the original carries a lexeme key");

        let range = index.text_unit_mask_from_ids(&[parent_unit.get()]);
        let (_, output) = run(
            &index,
            &artifacts,
            &[parent_edition],
            Some(range),
            vec![term(&[("lexeme_normalized", key)], Some(spec("bible.bsb", &[])), None)],
        );
        assert_eq!(output.total, 1);
        let hit = &output.hits[0];
        assert!(hit.text_units.contains(&parent_unit));
        assert!(hit.text_units.contains(&child_unit), "the partner's verse rides along");
        assert!(hit.hot_token_keys.contains(&mapped.token_key(child).unwrap()));
    }
}
