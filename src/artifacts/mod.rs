//! Read-only, mmap-backed serving artifacts produced by `data3/compile`.
//!
//! Loaded once at startup from `ARTIFACT_DIR`. Nothing here allocates per
//! request: lookups are hash probes into small tables plus slices of mmap'd
//! arrays, so reference resolution costs microseconds rather than round trips.

pub mod align;
pub mod docs;
pub mod documents;
pub mod families;
pub mod hydrate;
pub mod lemmas;
pub mod lexicon;
pub mod range;
pub mod rarity;
pub mod renderings;
pub mod surfaces;

pub use align::AlignIndex;
pub use docs::DocsIndex;
pub use documents::DocumentIndex;
pub use families::FamiliesIndex;
pub use hydrate::HydrateIndex;
pub use lemmas::LemmaTable;
pub use lexicon::LexiconIndex;
pub use range::RangeIndex;
pub use renderings::{Grouping, GroupingCache, Rendered, RenderingGroups};
pub use surfaces::SurfaceTable;

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use parabible_search_index::dictionary::Dictionary;

use crate::collections::{HashMap, HashSet};

use crate::error::AppError;

/// One of the dictionaries the compile interned against (`Dictionary`), from
/// the artifact directory. `findable` says which lines `id` should find.
fn dictionary(
    dir: &Path,
    name: &str,
    findable: impl Fn(u32, &str) -> bool,
) -> Result<Dictionary, AppError> {
    let path = dir.join(name);
    Dictionary::open(&path, findable)
        .map_err(|err| AppError::Internal(format!("artifact {} unreadable: {err}", path.display())))
}

/// The lines every reader's id map held: all but the empty one, which is
/// the interner's reserved slot.
fn named(_: u32, line: &str) -> bool {
    !line.is_empty()
}

/// Everything the server mmaps. Search artifacts are opened separately by
/// SearchService; lexicon, token and note artifacts land in a later phase.
pub struct Artifacts {
    pub range: RangeIndex,
    pub hydrate: HydrateIndex,
    /// Each edition as its own text, by chapter, for reading it alone.
    pub documents: DocumentIndex,
    pub docs: DocsIndex,
    pub lexicon: LexiconIndex,
    pub families: FamiliesIndex,
    pub align: AlignIndex,
    /// Surface forms folded for comparison; built from `docs` at open.
    pub surfaces: SurfaceTable,
    /// Dictionary lemmas per language, where the compile had a lexicon.
    pub lemmas: LemmaTable,
    /// Which renderings are one word, per edition; derived from the alignment
    /// on first use (`rendering_groups`), about a second.
    rendering_groups: OnceLock<RenderingGroups>,
    /// Each lemma's information content, counted on first use (`rarity`).
    rarity: OnceLock<rarity::Rarity>,
    /// Groupings already worked out, by lemma key: a profile and the
    /// searches launched from it ask for the same ones.
    groupings: Mutex<GroupingCache>,
    /// A bare key -> every key that shares its spelling, itself included, for
    /// the keys that have such company (`homographs`).
    homographs: HashMap<String, Vec<String>>,
    pub schema_version: u32,
    /// edition slug -> the reading order its builder declared
    /// (`textual_editions.order_tradition`, carried in meta.json).
    order_traditions: HashMap<String, String>,
    navigation_editions: HashMap<String, String>,
    /// edition slug -> its language (`textual_editions.language`).
    languages: HashMap<String, String>,
    /// Editions aligned to a parent in their own language: the Samaritan
    /// Pentateuch and the scrolls to the BHSA, the Septuagint's alternate
    /// texts to the primary Rahlfs. See `is_witness`.
    witnesses: HashSet<String>,
    /// edition slug -> the prefix its token ids carry as word coordinates
    /// (`textual_editions.coordinate_prefix`: `g` for the SBLGNT, `h` for the
    /// BHSA). Only original-language editions have one.
    coordinate_prefixes: HashMap<String, String>,
    /// tradition -> its reference edition (fixtures/traditions.json): the complete
    /// edition whose labels define what a passage is in that reading order.
    reference_editions: HashMap<String, String>,
}

/// `tradition -> reference_edition` from meta.json's `traditions`. Absent rows are
/// tolerated (an older artifact set), the server then falls back to the base
/// edition's own extent.
pub fn reference_editions_from_meta(meta: &serde_json::Value) -> HashMap<String, String> {
    meta.get("traditions")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((
                        row.get("slug")?.as_str()?.to_string(),
                        row.get("reference_edition")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `edition_slug -> order_tradition` from meta.json's `textual_editions`. Every
/// edition must declare one; the ingest enforces it, so a row without one means
/// the artifacts predate the column and the server should not guess.
/// `corpus slug -> edition` for every corpus whose registry entry names a
/// `navigation_edition`: the edition whose reference scheme subdivides the
/// corpus's works for navigation (Whiston's chapters for Josephus, whose Niese
/// books have no level between book and section). Declared in
/// fixtures/corpora.json and carried in meta.json's `corpora`.
/// Each edition's language, and the editions aligned to a parent in their own
/// language (a witness to the text its parent prints, not a translation of it).
pub fn languages_from_meta(meta: &serde_json::Value) -> (HashMap<String, String>, HashSet<String>) {
    let rows = meta
        .get("textual_editions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let languages: HashMap<String, String> = rows
        .iter()
        .filter_map(|row| {
            Some((
                row.get("edition_slug")?.as_str()?.to_string(),
                row.get("language")?.as_str()?.to_string(),
            ))
        })
        .collect();
    let witnesses = rows
        .iter()
        .filter_map(|row| {
            let slug = row.get("edition_slug")?.as_str()?;
            let language = languages.get(slug)?;
            let same_language_parent = row.get("alignments")?.as_array()?.iter().any(|alignment| {
                alignment
                    .get("parent_edition")
                    .and_then(|v| v.as_str())
                    .and_then(|parent| languages.get(parent))
                    == Some(language)
            });
            same_language_parent.then(|| slug.to_string())
        })
        .collect();
    (languages, witnesses)
}

/// `edition_slug -> coordinate_prefix` from meta.json's `textual_editions`, for
/// the editions that have one.
pub fn coordinate_prefixes_from_meta(meta: &serde_json::Value) -> HashMap<String, String> {
    meta.get("textual_editions")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let prefix = row
                        .get("coordinate_prefix")?
                        .as_str()
                        .filter(|p| !p.is_empty())?;
                    Some((
                        row.get("edition_slug")?.as_str()?.to_string(),
                        prefix.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn navigation_editions_from_meta(meta: &serde_json::Value) -> HashMap<String, String> {
    meta.get("corpora")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let slug = entry.get("slug")?.as_str()?;
                    let edition = entry.get("navigation_edition")?.as_str()?;
                    (!edition.is_empty()).then(|| (slug.to_string(), edition.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn order_traditions_from_meta(
    meta: &serde_json::Value,
) -> Result<HashMap<String, String>, AppError> {
    let rows = meta
        .get("textual_editions")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::Internal("meta.json has no textual_editions".into()))?;
    let mut traditions = HashMap::default();
    for row in rows {
        let slug = row
            .get("edition_slug")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AppError::Internal("meta.json edition without edition_slug".into()))?;
        let tradition = row
            .get("order_tradition")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "edition {slug} declares no order_tradition in meta.json; rebuild the artifacts"
                ))
            })?;
        traditions.insert(slug.to_string(), tradition.to_string());
    }
    Ok(traditions)
}

/// Keys that differ only by an ETCBC homograph marker, under the bare key
/// they share: `ענה` -> `ענה`, `ענה=`, `ענה==`, `ענה===`. The marker is not
/// in the text -- it is the tagger's judgement that this ענה is a different
/// word from that one -- so the bare form has to be able to mean all of them.
/// Only bare forms that are keys themselves are listed. Greek keys carry no
/// marker, so this never touches them.
pub fn homographs(docs: &DocsIndex) -> HashMap<String, Vec<String>> {
    let Some(fi_key) = docs.feature_index("lexeme_normalized") else {
        return HashMap::default();
    };
    let mut homographs: HashMap<String, Vec<String>> = HashMap::default();
    for (_, key) in docs.feature_values(fi_key) {
        let bare = key.trim_end_matches('=');
        if bare.len() != key.len() || key.is_empty() {
            homographs
                .entry(bare.to_string())
                .or_default()
                .push(key.to_string());
        }
    }
    homographs.retain(|bare, marked| {
        if docs.feature_value_id(fi_key, bare).is_none() {
            return false;
        }
        marked.push(bare.clone());
        marked.sort();
        true
    });
    homographs
}

/// The most the groupings kept between requests may hold
/// (`GroupingCache`). The 791 lemmas readers profiled in seven weeks come to
/// 51 MB together, the largest of them to 3 MB apiece, so in
/// ordinary use nothing is dropped, and a lemma that is dropped costs its
/// next request the walk of its occurrences again: 22 ms on average.
const GROUPING_CACHE_BYTES: usize = 64 << 20;

/// Layout version the server understands. `pb3-compile` stamps the artifacts with
/// its own; a mismatch means the reader would misinterpret the bytes, so refuse to
/// start rather than serve nonsense.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 3;

impl Artifacts {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let manifest_path = dir.join("MANIFEST.json");
        let manifest = std::fs::read_to_string(&manifest_path).map_err(|err| {
            AppError::Internal(format!(
                "artifact manifest unreadable at {}: {err}",
                manifest_path.display()
            ))
        })?;
        let manifest: serde_json::Value = serde_json::from_str(&manifest)
            .map_err(|err| AppError::Internal(format!("artifact manifest is not JSON: {err}")))?;
        let schema_version = manifest
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        if schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(AppError::Internal(format!(
                "artifact schema_version {schema_version} is not supported by this server \
                 (expected {SUPPORTED_SCHEMA_VERSION}); rebuild the artifacts or the server"
            )));
        }

        let docs = DocsIndex::open(dir)?;
        let order_traditions = order_traditions_from_meta(&docs.meta)?;
        let reference_editions = reference_editions_from_meta(&docs.meta);
        let navigation_editions = navigation_editions_from_meta(&docs.meta);
        let (languages, witnesses) = languages_from_meta(&docs.meta);
        let coordinate_prefixes = coordinate_prefixes_from_meta(&docs.meta);
        let surfaces = SurfaceTable::build(docs.surfaces());
        let homographs = homographs(&docs);
        Ok(Self {
            range: RangeIndex::open(dir)?,
            hydrate: HydrateIndex::open(dir)?,
            documents: DocumentIndex::open(dir)?,
            docs,
            lexicon: LexiconIndex::open(dir)?,
            families: FamiliesIndex::open(dir)?,
            align: AlignIndex::open(dir)?,
            surfaces,
            lemmas: LemmaTable::open(dir)?,
            rendering_groups: OnceLock::new(),
            rarity: OnceLock::new(),
            groupings: Mutex::new(GroupingCache::default()),
            homographs,
            schema_version,
            order_traditions,
            reference_editions,
            navigation_editions,
            languages,
            witnesses,
            coordinate_prefixes,
        })
    }

    /// The coordinates a word lights as a search hit, as the clients read a
    /// hot word (lib/searchAlignment.ts): its own, when its edition's words
    /// are coordinates, and those of the originals it renders (what a
    /// translation's markup names in `data-h` and a token list in `h`). A
    /// displayed word naming any of them is aligned to the hit.
    pub fn hit_coordinates(&self, edition: &str, token_id: u64) -> Vec<String> {
        let Some(token) = self.docs.token_number(edition, token_id) else {
            return Vec::new();
        };
        std::iter::once(token)
            .chain(self.align.coordinates(token))
            .filter_map(|t| {
                let prefix = self.coordinate_prefixes.get(self.docs.token_edition(t)?)?;
                Some(format!("{prefix}{}", self.docs.token_local_id(t)?))
            })
            .collect()
    }

    /// The edition whose labels define a passage in `tradition`, if declared.
    pub fn reference_edition(&self, tradition: &str) -> Option<&str> {
        self.reference_editions.get(tradition).map(String::as_str)
    }

    /// The edition whose reference scheme subdivides a corpus's works for
    /// navigation, if the corpus registry declares one.
    pub fn navigation_edition(&self, corpus: &str) -> Option<&str> {
        self.navigation_editions.get(corpus).map(String::as_str)
    }

    /// An edition's language code (`hbo`, `grc`, `eng`), as its builder declared it.
    pub fn edition_language(&self, edition: &str) -> Option<&str> {
        self.languages.get(edition).map(String::as_str)
    }

    /// Whether two editions are in one language, so that a word of the one
    /// aligned to a word of the other is the same word in another witness
    /// rather than a rendering of it.
    pub fn same_language(&self, a: &str, b: &str) -> bool {
        matches!((self.edition_language(a), self.edition_language(b)), (Some(x), Some(y)) if x == y)
    }

    /// Whether an edition is a witness to its parent's text: aligned to a
    /// parent in its own language (the scrolls to the BHSA). Its words reach
    /// translations only through the parent's words, so counting them as well
    /// would count each rendering twice; the profile leaves them to the parent.
    pub fn is_witness(&self, edition: &str) -> bool {
        self.witnesses.contains(edition)
    }

    /// The reading order an edition follows, as its builder declared it.
    pub fn order_tradition(&self, edition: &str) -> Option<&str> {
        self.order_traditions.get(edition).map(String::as_str)
    }

    /// Which renderings are one word, derived on first call.
    /// How much each lemma says when two passages share it (`rarity::Rarity`).
    pub fn rarity(&self) -> &rarity::Rarity {
        self.rarity.get_or_init(|| {
            let started = std::time::Instant::now();
            let built = rarity::Rarity::build(self);
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "Counted lemma rarity"
            );
            built
        })
    }

    pub fn rendering_groups(&self) -> &RenderingGroups {
        self.rendering_groups.get_or_init(|| {
            RenderingGroups::build(&self.docs, &self.align, &self.surfaces, &self.lemmas)
        })
    }

    /// The keys a profile of `key` measures over, and its renderings are
    /// grouped over.
    ///
    /// Asking after a bare Hebrew form pools its homographs, because the thing
    /// that separates them -- the ETCBC `=` marker -- is not in the text but in
    /// the tagging, and a reader may well disagree with it. Pooling also keeps
    /// the measurements honest: of the 723 split lemmas in the BHSA, 681 have a
    /// homograph under ten tokens, and a collocation over four tokens is noise
    /// rather than a finding. Asking after a marked key (ענה=) still measures
    /// that one alone. Greek keys never carry a marker, so ὄρος and ὅρος are
    /// never pooled: the page spells those apart.
    pub fn pooled_keys<'a>(&'a self, key: &'a str) -> Vec<&'a str> {
        match self.homographs.get(key) {
            Some(all) => all.iter().map(String::as_str).collect(),
            None => vec![key],
        }
    }

    /// How `edition` groups the renderings of the lemma `key`, worked out
    /// from every occurrence of the lemma and cached: whether a core word
    /// stands alone often enough to be a word in its own right is a fact
    /// about the whole set, and the profile and the searches launched from it
    /// must agree. What the profile's `renderings` groups by and
    /// `aligned.rendering_group` tests.
    ///
    /// The occurrences are those of the keys the lemma stands for
    /// (`pooled_keys`), which this decides and `tokens_of` only looks up in
    /// the search postings, since only the search index knows where a key
    /// occurs. Each caller used to bring its own occurrences: the profile a
    /// bare Hebrew form's with its homographs', the search the one key's.
    /// Both were cached under the key, so which a request got turned on
    /// which had been asked first.
    pub fn grouping(
        &self,
        edition: &str,
        key: u16,
        tokens_of: impl FnOnce(&[&str]) -> Vec<u32>,
    ) -> Arc<Grouping> {
        if let Some(found) = self
            .groupings
            .lock()
            .ok()
            .and_then(|mut cache| cache.get(key, edition))
        {
            return found;
        }
        let name = self
            .docs
            .feature_index("lexeme_normalized")
            .and_then(|fi| self.docs.feature_value(fi, key));
        let mut occurrences = name.map_or_else(Vec::new, |name| tokens_of(&self.pooled_keys(name)));
        // In token order whatever the caller's: a phrase takes its part of
        // speech from its first occurrence.
        occurrences.sort_unstable();
        occurrences.dedup();
        // Per edition, per phrase: how often, and what its occurrences render.
        // Every edition at once, and every edition's grouping cached:
        // `renderings_of` reads all of a token's partners whichever edition
        // is wanted, and a profile asks for each edition in turn, so working
        // one edition at a time walked the lemma once per edition -- over
        // fifteen seconds for καί the first time it was profiled. The
        // edition's words are aligned to the *coordinate* -- for a Septuagint
        // word, the Hebrew behind it -- so that is the lemma a word's
        // specificity is measured against; the part of speech is the
        // occurrence's own. Where occurrences of one phrase differ, the
        // commonest coordinate lemma speaks for the phrase.
        type PhraseCounts = HashMap<String, (u32, HashMap<Option<u16>, u32>, Option<char>)>;
        let mut by_edition: HashMap<&str, PhraseCounts> = HashMap::default();
        for token in &occurrences {
            let root = self
                .align
                .coordinates(*token)
                .first()
                .copied()
                .unwrap_or(*token);
            let own = self.rendered(*token);
            let behind = self.rendered(root);
            for rendering in self.renderings_of(*token) {
                let counts = by_edition.entry(rendering.edition).or_default();
                let entry = counts.entry(rendering.phrase).or_insert((
                    0,
                    HashMap::default(),
                    own.pos.or(behind.pos),
                ));
                entry.0 += 1;
                *entry.1.entry(behind.lemma.or(own.lemma)).or_default() += 1;
            }
        }
        let group = |edition: &str, counts: &PhraseCounts| {
            let phrases: Vec<(&str, u32, Rendered)> = counts
                .iter()
                .map(|(phrase, (count, lemmas, pos))| {
                    // Ties go to the lower lemma id, not to the map's order,
                    // which differs from process to process: a phrase's
                    // group must not change when the server restarts.
                    let lemma = lemmas
                        .iter()
                        .max_by_key(|(lemma, n)| (**n, std::cmp::Reverse(**lemma)))
                        .and_then(|(lemma, _)| *lemma);
                    (phrase.as_str(), *count, Rendered { lemma, pos: *pos })
                })
                .collect();
            Arc::new(self.rendering_groups().grouping(
                &self.surfaces,
                &self.lemmas,
                edition,
                &phrases,
            ))
        };
        let groupings: HashMap<String, Arc<Grouping>> = by_edition
            .iter()
            .map(|(edition, counts)| (edition.to_string(), group(edition, counts)))
            .collect();
        // An edition with none of the lemma's renderings groups nothing.
        let grouping = groupings.get(edition).cloned().unwrap_or_default();
        if let Ok(mut cache) = self.groupings.lock() {
            cache.insert(key, groupings, GROUPING_CACHE_BYTES);
            let (lemmas, bytes) = cache.size();
            tracing::debug!(lemmas, bytes, "Kept a lemma's groupings");
        }
        grouping
    }

    /// What a reader sees for a rendering group: its lemma when it is one
    /// word, else the rendering that is the key, or the commonest, trimmed of
    /// edge function words. `variants` come commonest first.
    pub fn rendering_label(&self, edition: &str, key: &str, variants: &[&str]) -> String {
        self.rendering_groups()
            .label_for(&self.surfaces, edition, key, variants)
    }

    /// Every key a request naming `member` may mean, in an edition.
    pub fn rendering_keys_named_by<'a>(
        &'a self,
        edition: &str,
        member: &'a str,
    ) -> Vec<Cow<'a, str>> {
        self.rendering_groups()
            .keys_named_by(&self.surfaces, &self.lemmas, edition, member)
    }

    /// What a token is, for grouping the words that render it: its identity
    /// key and the dictionary class of its part of speech.
    pub fn rendered(&self, token: u32) -> Rendered {
        let key = self
            .docs
            .feature_index("lexeme_normalized")
            .map(|fi| self.docs.token_feature_id(token, fi));
        let pos = self
            .docs
            .feature_index("part_of_speech")
            .and_then(|fi| {
                self.docs
                    .feature_value(fi, self.docs.token_feature_id(token, fi))
            })
            .and_then(|value| match value {
                "noun" | "nmpr" => Some('n'),
                "verb" => Some('v'),
                "adj" => Some('a'),
                "adv" => Some('r'),
                _ => None,
            });
        Rendered {
            lemma: key.filter(|k| *k != 0),
            pos,
        }
    }

    /// A token's identity key (`lexeme_normalized`), or `None` where it has none.
    pub fn lemma_key(&self, token: u32) -> Option<u16> {
        self.rendered(token).lemma
    }

    /// How each aligned edition words this token: for every edition but its
    /// own that has words in its alignment family, those words' folded forms
    /// in reading order, joined by spaces, with the tokens they came from.
    /// Token numbers run in reading order within an edition and `family` is
    /// sorted by them, so one pass groups each edition's words and orders
    /// them at once.
    ///
    /// Where the aligner cut a unit short -- "news" marked, the "good" beside
    /// it not -- the rendering is completed from the word next to it in the
    /// same verse when the two are a unit of the language (`RenderingGroups`),
    /// one step to either side.
    ///
    /// This is what the lexeme profile lists under `renderings` and what the
    /// search predicate `aligned.rendering=…` compares against, so a row in
    /// the one is exactly a query in the other.
    pub fn renderings_of(&self, token: u32) -> Vec<Rendering<'_>> {
        let own = self.docs.token_edition(token);
        let family: Vec<u32> = self
            .align
            .family(token)
            .into_iter()
            .map(|(member, _)| member)
            .collect();
        let groups = self.rendering_groups();
        let mut out = Vec::new();
        let mut i = 0;
        while i < family.len() {
            let Some(edition) = self.docs.token_edition(family[i]) else {
                i += 1;
                continue;
            };
            let mut tokens: Vec<u32> = Vec::new();
            while i < family.len() && self.docs.token_edition(family[i]) == Some(edition) {
                tokens.push(family[i]);
                i += 1;
            }
            // Its own edition's words are not renderings, nor are another
            // witness's in the same language: the scroll's חזון is not how
            // 1QIsaᵃ "renders" the BHSA's.
            if Some(edition) == own || own.is_some_and(|own| self.same_language(own, edition)) {
                continue;
            }
            // Complete a unit the aligner cut short.
            let word = |t: u32| {
                self.surfaces
                    .token_folded(&self.docs, t)
                    .filter(|w| !w.is_empty())
            };
            let same_verse = |a: u32, b: u32| {
                self.docs.token_edition(b) == Some(edition)
                    && self.docs.token_unit(a).is_some()
                    && self.docs.token_unit(a) == self.docs.token_unit(b)
            };
            if let (Some(&first), Some(before)) = (
                tokens.first(),
                tokens.first().and_then(|t| t.checked_sub(1)),
            ) {
                if same_verse(first, before) {
                    if let (Some(a), Some(b)) = (word(before), word(first)) {
                        if groups.is_unit(&self.surfaces, edition, a, b) {
                            tokens.insert(0, before);
                        }
                    }
                }
            }
            if let Some(&last) = tokens.last() {
                let after = last + 1;
                if same_verse(last, after) {
                    if let (Some(a), Some(b)) = (word(last), word(after)) {
                        if groups.is_unit(&self.surfaces, edition, a, b) {
                            tokens.push(after);
                        }
                    }
                }
            }
            let words: Vec<&str> = tokens.iter().filter_map(|t| word(*t)).collect();
            if !words.is_empty() {
                out.push(Rendering {
                    edition,
                    phrase: words.join(" "),
                    tokens,
                });
            }
        }
        out
    }
}

/// One edition's wording of an occurrence.
#[derive(Debug, Clone)]
pub struct Rendering<'a> {
    pub edition: &'a str,
    /// The folded words in reading order, joined by spaces.
    pub phrase: String,
    /// The tokens the words came from, including any that completed a unit.
    pub tokens: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traditions_come_from_the_declared_column() {
        let meta = serde_json::json!({"textual_editions": [
            {"edition_slug": "bible.jps", "order_tradition": "bhs"},
            {"edition_slug": "bible.brenton", "order_tradition": "lxx"},
            {"edition_slug": "bible.net", "order_tradition": "default"},
        ]});
        let traditions = order_traditions_from_meta(&meta).unwrap();
        assert_eq!(traditions["bible.jps"], "bhs");
        assert_eq!(traditions["bible.brenton"], "lxx");
        assert_eq!(traditions["bible.net"], "default");
    }

    #[test]
    fn reference_editions_come_from_the_traditions_table() {
        let meta = serde_json::json!({"traditions": [
            {"slug": "bhs", "label": "Hebrew canon order", "reference_edition": "bible.bhsa"},
        ]});
        let refs = reference_editions_from_meta(&meta);
        assert_eq!(refs["bhs"], "bible.bhsa");
        assert!(reference_editions_from_meta(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn an_undeclared_edition_is_refused() {
        let meta = serde_json::json!({"textual_editions": [{"edition_slug": "bible.old"}]});
        assert!(order_traditions_from_meta(&meta).is_err());
    }
}
