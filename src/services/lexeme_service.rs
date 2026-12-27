//! Lexeme profiles: how a word is used across a population of texts.
//!
//! The subject is the word in a language; editions are witnesses to a corpus.
//! By default the population is every word-level edition in the lexeme's
//! language with one witness per book, narrowed by the same range vocabulary
//! search uses. Rank, density and distribution are relative to that
//! population, which is what "how is this word used in Paul" actually asks.
//!
//! Identity is the `lexeme_normalized` key the data pipeline computes
//! (`data3/lib/lexicon_normalization.py::lexeme_key`): diacritics stripped
//! except for contested homographs (εἰς/εἷς), voice variants of one verb
//! merged (φοβέομαι/φοβέω), notation quirks reconciled. The key is never shown.
//! Each edition keeps the lemma its readers know, and where one label is
//! needed the New Testament tagger's spelling wins, then the LXX's, then the
//! Apostolic Fathers'.
//!
//! Nothing is precomputed on disk. The key's posting already answers "which
//! tokens are this word", and every section is a pass over that set: token ->
//! chapter for the distribution, token -> feature row for morphology and
//! facets, token -> scope -> member tokens for collocations. The only startup
//! work is the per-edition tables that turn a token into a chapter and give
//! each chapter its size, since a raw count without a denominator is what makes
//! Psalms look important and Jude look empty.
//!
//! Counts are kept per *chapter*, in the witness's own numbering, and summed
//! upward; a book, a corpus or a caller's grouping is a sum over cells.
//! Collocations count once per window and are scored by log-likelihood so
//! function words do not top every list.

use std::collections::BTreeMap;

use crate::collections::{HashMap, HashSet};
use std::sync::Arc;

use parabible_search_index::mapped::MappedIndex;
use parabible_search_index::{EditionId, ScopeKind, SearchIndex, TextUnitMask};
use roaring::RoaringBitmap;
use tokio::sync::OnceCell;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::artifacts::align::Relation;
use crate::artifacts::Artifacts;
use crate::error::AppError;
use crate::models::domain::{
    BookDistribution, ChapterDistribution, Collocate, Collocations, CorpusCount, CountedValue,
    DomainSiblings, EditionEquivalents, EditionRenderings, EquivalentLexeme, ExcludedEdition,
    Facet, FacetAxis, FacetCell, FamilyMember, FeatureBreakdown, LexemeDistribution,
    LexemeProfileResponse, LexemeRef, LexemeSense, LexemeSuggestion, LexemeSummary, Population,
    RelatedLexemes, RenderingGroup, Spelling, WordFamily,
};

/// Above this many occurrences the collocation pass is skipped: the result for
/// a word that frequent is noise, and the pass would walk a sizeable share of
/// the population to produce it.
const MAX_COLLOCATION_OCCURRENCES: u64 = 80_000;
/// Collocates ranked by raw co-occurrence before scoring. Scoring needs one
/// posting read per candidate, so the pool is bounded.
const CANDIDATE_COLLOCATES: usize = 400;
const MAX_FORMS: usize = 60;
const MAX_FACET_CELLS: usize = 200;
const MAX_FACET_FEATURES: usize = 3;
const MAX_FAMILY_MEMBERS: usize = 60;
const MAX_DOMAIN_CODES: usize = 8;
const MAX_DOMAIN_SIBLINGS: usize = 30;
const MAX_RENDERINGS: usize = 60;
/// Renderings listed within one group.
const MAX_VARIANTS: usize = 30;
const MAX_EQUIVALENTS: usize = 40;

/// Features that describe the lexeme rather than the token's inflection, or
/// that are shown elsewhere in the profile.
const NON_MORPHOLOGY_FEATURES: [&str; 12] = [
    "lexeme",
    "lexeme_normalized",
    "gloss",
    "louw_nida",
    "sdbh_domain",
    "sdbh_subdomain",
    "consonantal_root",
    "realized_lexeme",
    "qere",
    "g_prs_utf8",
    "suffix",
    "extra",
];

/// Collocation windows are exactly the search scopes, and only those: every
/// number the section shows must be reproducible by a `/v1/search` the client
/// can build from the response. A positional window (three tokens either side)
/// cannot be, so there is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollocationWindow {
    Phrase,
    Clause,
    Sentence,
    Verse,
}

impl CollocationWindow {
    pub fn parse(spec: &str) -> Result<Self, AppError> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "phrase" => Ok(Self::Phrase),
            "clause" | "" => Ok(Self::Clause),
            "sentence" => Ok(Self::Sentence),
            "verse" => Ok(Self::Verse),
            other => Err(AppError::BadRequest(format!(
                "Invalid window `{other}`: expected phrase, clause, sentence or verse"
            ))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Phrase => "phrase",
            Self::Clause => "clause",
            Self::Sentence => "sentence",
            Self::Verse => "verse",
        }
    }

    fn scope(self) -> ScopeKind {
        match self {
            Self::Phrase => ScopeKind::Phrase,
            Self::Clause => ScopeKind::Clause,
            Self::Sentence => ScopeKind::Sentence,
            Self::Verse => ScopeKind::Verse,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistributionLevel {
    Corpus,
    Book,
    Chapter,
}

impl DistributionLevel {
    pub fn parse(spec: &str) -> Result<Self, AppError> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "corpus" => Ok(Self::Corpus),
            "book" => Ok(Self::Book),
            "chapter" | "" => Ok(Self::Chapter),
            other => Err(AppError::BadRequest(format!(
                "Invalid distribution level `{other}`: expected corpus, book or chapter"
            ))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Corpus => "corpus",
            Self::Book => "book",
            Self::Chapter => "chapter",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProfileSections {
    pub summary: bool,
    pub distribution: bool,
    pub morphology: bool,
    pub paradigm: bool,
    /// Surface forms are opt-in: a cross-tab says more than a list of spellings.
    pub forms: bool,
    pub collocations: bool,
    pub related: bool,
    pub lexicon: bool,
    /// How aligned translations render the word.
    pub renderings: bool,
    /// Lemma-level equivalents in aligned editions that have word-level data.
    pub equivalents: bool,
}

impl ProfileSections {
    pub fn all() -> Self {
        Self {
            summary: true,
            distribution: true,
            morphology: true,
            paradigm: true,
            forms: false,
            collocations: true,
            related: true,
            lexicon: true,
            renderings: true,
            equivalents: true,
        }
    }

    pub fn parse(spec: &str) -> Result<Self, AppError> {
        let mut sections = Self {
            summary: false,
            distribution: false,
            morphology: false,
            paradigm: false,
            forms: false,
            collocations: false,
            related: false,
            lexicon: false,
            renderings: false,
            equivalents: false,
        };
        for name in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match name.to_ascii_lowercase().as_str() {
                "summary" => sections.summary = true,
                "distribution" => sections.distribution = true,
                "morphology" => sections.morphology = true,
                "paradigm" => sections.paradigm = true,
                "forms" => sections.forms = true,
                "collocations" => sections.collocations = true,
                "related" => sections.related = true,
                "lexicon" => sections.lexicon = true,
                "renderings" => sections.renderings = true,
                "equivalents" => sections.equivalents = true,
                "all" => sections = Self::all(),
                other => {
                    return Err(AppError::BadRequest(format!(
                        "Unknown profile section `{other}`"
                    )))
                }
            }
        }
        Ok(sections)
    }
}

/// Paradigm order for the closed feature sets, so a heatmap's axes read the
/// way a grammar lays them out. Anything not listed falls back to frequency.
fn canonical_order(feature: &str) -> Option<&'static [&'static str]> {
    Some(match feature {
        "case_" | "case" => &["nom", "gen", "dat", "acc", "voc"],
        "number" | "pron_suffix_number" => &["sg", "du", "pl"],
        "gender" | "pron_suffix_gender" => &["masc", "fem", "neut"],
        "person" | "pron_suffix_person" => &["1", "2", "3"],
        "tense" => &["pres", "impf", "fut", "aor", "perf", "plupf"],
        "voice" => &["act", "mid", "mid-pass", "pass"],
        "mood" => &["ind", "impv", "subj", "opt", "inf", "ptc"],
        "degree" => &["comp", "super"],
        "stem" => &[
            "qal", "nif", "piel", "pual", "hit", "hif", "hof", "peal", "peil", "pael", "hafel",
            "afel", "shafel", "htpe", "htpa", "hsht", "hotp", "nit", "pasq", "poal", "poel", "tif",
            "etpa", "etpe",
        ],
        "verbal_form" => &[
            "perf", "impf", "wayq", "impv", "infa", "infc", "ptca", "ptcp",
        ],
        "state" => &["a", "c", "e"],
        _ => return None,
    })
}

/// Default cross-tabs for a part of speech, as (feature, feature) pairs.
fn paradigm_plan(language: &str, pos: &str) -> Vec<[&'static str; 2]> {
    let nominal = matches!(
        pos,
        "noun"
            | "nmpr"
            | "adj"
            | "art"
            | "num"
            | "pron"
            | "pron_pers"
            | "pron_dem"
            | "pron_rel"
            | "pron_interrog"
            | "pron_indef"
            | "pron_refl"
            | "pron_recip"
            | "pron_correl"
    );
    match (language, pos) {
        ("grc", "verb") => vec![["tense", "mood"], ["person", "number"], ["tense", "voice"]],
        ("hbo", "verb") => vec![
            ["stem", "verbal_form"],
            ["person", "number"],
            ["gender", "number"],
        ],
        ("grc", _) if nominal => vec![["case_", "number"], ["case_", "gender"]],
        ("hbo", _) if nominal => vec![["state", "number"], ["gender", "number"]],
        _ => Vec::new(),
    }
}

/// Which language a lexeme string belongs to, from its script.
pub fn infer_language(lexeme: &str) -> Option<&'static str> {
    lexeme.chars().find_map(|c| match c as u32 {
        0x0370..=0x03FF | 0x1F00..=0x1FFF => Some("grc"),
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => Some("hbo"),
        _ => None,
    })
}

/// Diacritic-blind, case-blind form of a lexeme string, for the last-resort
/// lookup when a caller types a word without accents. Mirrors the pipeline's
/// `normalize_greek` (marks off, lowercase, final sigma) and, for Hebrew, its
/// consonantal mode.
fn stripped(s: &str) -> String {
    let mut out: String = s
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .replace('ς', "σ");
    if out.ends_with('σ') {
        out.pop();
        out.push('ς');
    }
    out.nfc().collect()
}

/// Union of the token sets of several keys. What a profile measures over once
/// `Artifacts::pooled_keys` has said which keys that is.
fn tokens_of_keys(mapped: &MappedIndex, keys: &[&str]) -> Option<RoaringBitmap> {
    let mut out: Option<RoaringBitmap> = None;
    for key in keys {
        let Some(tokens) = mapped.feature_tokens("lexeme_normalized", key) else {
            continue;
        };
        match &mut out {
            Some(acc) => *acc |= tokens,
            None => out = Some(tokens),
        }
    }
    out
}

/// Tokens sampled when picking a lemma's commonest gloss. Enough for the mode
/// to settle, small enough that a word with thousands of tokens costs nothing.
const GLOSS_SAMPLE: usize = 512;

/// The form the type-ahead compares on: diacritic-blind, and with a Hebrew
/// final letter put back to its ordinary shape. The stored base is already
/// de-finalised (the pipeline's `normalize_hebrew` does it), so without this a
/// reader typing אלהים -- which ends in a final mem -- would match nothing.
pub(crate) fn suggest_form(s: &str) -> String {
    stripped(s)
        .chars()
        .map(|c| match c {
            '\u{05DA}' => '\u{05DB}',
            '\u{05DD}' => '\u{05DE}',
            '\u{05DF}' => '\u{05E0}',
            '\u{05E3}' => '\u{05E4}',
            '\u{05E5}' => '\u{05E6}',
            other => other,
        })
        .collect()
}

/// The base lemma of an identity key: what `lexeme_base` holds, and what a
/// lemma search matches. Greek drops the accents a contested form keeps (ὄρος
/// and ὅρος both give ορος), Hebrew drops the ETCBC homograph marker (all four
/// ענה give ענה). Mirrors the pipeline's `lexicon_normalization.lexeme_base`.
fn base_of(key: &str) -> String {
    match infer_language(key) {
        Some("hbo") => key.trim_end_matches('=').to_string(),
        _ => stripped(key),
    }
}

fn scope_index(kind: ScopeKind) -> usize {
    match kind {
        ScopeKind::Phrase => 0,
        ScopeKind::Clause => 1,
        ScopeKind::Sentence => 2,
        ScopeKind::Verse => 3,
        ScopeKind::Parallel => 4,
    }
}

/// Reading order across corpora; the artifacts rank them ot, nt, dc, af.
fn corpus_rank(corpus: &str) -> u8 {
    match corpus {
        "ot" => 0,
        "dc" => 1,
        "nt" => 2,
        "af" => 3,
        "philo" => 4,
        "josephus" => 5,
        _ => 6,
    }
}

/// Whose spelling labels a word: New Testament first, then the LXX (which
/// spans ot and dc), then the Apostolic Fathers.
fn label_priority(first_corpus_rank: u8) -> u8 {
    match first_corpus_rank {
        2 => 0,
        0 | 1 => 1,
        3 => 2,
        4 | 5 => 3,
        _ => 4,
    }
}

struct BookTable {
    token: String,
    corpus: String,
    chapters: Vec<String>,
    chapter_tokens: Vec<u32>,
    tokens: u32,
}

struct EditionTables {
    slug: String,
    language: String,
    /// Token range `[lo, hi)`.
    lo: u32,
    hi: u32,
    /// text unit id -> (book index, chapter index) in this edition's spine.
    unit_loc: HashMap<u32, (u16, u16)>,
    books: Vec<BookTable>,
    /// Lowest corpus rank among the books; orders witnesses.
    first_corpus_rank: u8,
    /// Scope ids present in this edition, per syntactic kind (phrase, clause,
    /// sentence, verse). Empty where the edition has no such data.
    scopes: [RoaringBitmap; 4],
    /// Occurrences per identity key (normalized-lexeme value id).
    key_counts: Vec<u32>,
    /// identity key -> the spellings (lexeme value id, count) that carry it in
    /// this edition, most frequent first.
    key_spellings: HashMap<u16, Vec<(u16, u32)>>,
}

struct ProfileTables {
    editions: Vec<EditionTables>,
    by_slug: HashMap<String, usize>,
    /// Edition indices in label-priority order.
    label_order: Vec<usize>,
    /// Diacritic-blind lexeme string -> lexeme value ids that strip to it.
    stripped_lexemes: HashMap<String, Vec<u16>>,
    fi_lexeme: usize,
    fi_key: usize,
    fi_gloss: Option<usize>,
    fi_pos: Option<usize>,
    fi_ln: Option<usize>,
    fi_sdbh: Option<usize>,
    /// A Louw-Nida code -> the cells that name it, by their value ids.
    ln_cells: HashMap<String, Vec<u16>>,
    /// The same for an SDBH domain.
    sdbh_cells: HashMap<String, Vec<u16>>,
}

/// A domain code -> the cells of its feature that name it, in the order of
/// their ids. A cell is a list of codes and the postings are keyed by whole
/// cell, so a profile wants every cell naming each of its codes, and used to
/// read the whole dictionary once for each to find them.
fn cells_by_code(
    docs: &crate::artifacts::DocsIndex,
    fi: Option<usize>,
    sep: char,
) -> HashMap<String, Vec<u16>> {
    let mut cells: HashMap<String, Vec<u16>> = HashMap::default();
    for (vid, cell) in fi.into_iter().flat_map(|fi| docs.feature_values(fi)) {
        for code in cell.split(sep).map(str::trim) {
            let naming = cells.entry(code.to_string()).or_default();
            if naming.last() != Some(&vid) {
                naming.push(vid);
            }
        }
    }
    cells
}

impl ProfileTables {
    /// The semantic-domain feature for a language and how its cells split:
    /// Louw-Nida cells are space-separated codes, SDBH cells `|`-joined names.
    fn domain_feature(&self, language: &str) -> Option<(usize, char)> {
        match language {
            "hbo" => self.fi_sdbh.map(|fi| (fi, '|')),
            _ => self.fi_ln.map(|fi| (fi, ' ')),
        }
    }

    /// The cells of a language's domain feature that name `code`.
    fn domain_cells(&self, language: &str, code: &str) -> &[u16] {
        let cells = match language {
            "hbo" => &self.sdbh_cells,
            _ => &self.ln_cells,
        };
        cells.get(code).map_or(&[], Vec::as_slice)
    }

    /// The spelling shown for a key wherever one label is needed.
    fn label(&self, docs: &crate::artifacts::DocsIndex, key: u16) -> String {
        for &i in &self.label_order {
            if let Some(spellings) = self.editions[i].key_spellings.get(&key) {
                if let Some((vid, _)) = spellings.first() {
                    if let Some(s) = docs.feature_value(self.fi_lexeme, *vid) {
                        return s.to_string();
                    }
                }
            }
        }
        docs.feature_value(self.fi_key, key)
            .unwrap_or_default()
            .to_string()
    }
}

/// The texts a profile is computed over.
#[derive(Debug, Clone)]
pub struct ResolvedPopulation {
    pub language: String,
    pub witnesses: Vec<String>,
    pub excluded_variants: Vec<String>,
}

pub struct LexemeService {
    artifacts: Arc<Artifacts>,
    tables: OnceCell<Arc<ProfileTables>>,
}

impl LexemeService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self {
            artifacts,
            tables: OnceCell::new(),
        }
    }

    /// Build the tables now rather than on the first profile: about a second
    /// at two CPUs.
    pub async fn warm(&self, index: Arc<SearchIndex>) -> Result<(), AppError> {
        self.tables(index).await.map(|_| ())
    }

    async fn tables(&self, index: Arc<SearchIndex>) -> Result<Arc<ProfileTables>, AppError> {
        let artifacts = self.artifacts.clone();
        self.tables
            .get_or_try_init(|| async move {
                // A full pass over every token; ~100 ms in release, once.
                tokio::task::spawn_blocking(move || build_tables(&index, &artifacts))
                    .await
                    .map_err(|err| AppError::Internal(format!("profile tables: {err}")))?
                    .map(Arc::new)
            })
            .await
            .cloned()
    }

    /// Decide which editions stand for the language. Without an explicit list,
    /// every word-level edition in the language except variant texts: an
    /// edition whose slug extends another's (`bible.rahlfs_lxx.jdg_a`) is a
    /// variant of it and would double count its books.
    pub async fn resolve_population(
        &self,
        index: Arc<SearchIndex>,
        language: &str,
        witnesses: Option<&[String]>,
    ) -> Result<ResolvedPopulation, AppError> {
        let tables = self.tables(index).await?;
        let mut in_language: Vec<&EditionTables> = tables
            .editions
            .iter()
            .filter(|ed| ed.language == language)
            .collect();
        if in_language.is_empty() {
            return Err(AppError::BadRequest(format!(
                "No edition with word-level data has language `{language}`"
            )));
        }
        in_language.sort_by(|a, b| {
            a.first_corpus_rank
                .cmp(&b.first_corpus_rank)
                .then_with(|| a.slug.cmp(&b.slug))
        });

        let (witnesses, excluded_variants) = match witnesses {
            Some(requested) => {
                let mut chosen = Vec::new();
                for slug in requested {
                    if !in_language.iter().any(|ed| &ed.slug == slug) {
                        return Err(AppError::BadRequest(format!(
                            "{slug} is not a word-level edition in language `{language}`"
                        )));
                    }
                    if !chosen.contains(slug) {
                        chosen.push(slug.clone());
                    }
                }
                // Keep reading order regardless of how the caller listed them.
                chosen.sort_by_key(|slug| {
                    in_language
                        .iter()
                        .position(|ed| &ed.slug == slug)
                        .unwrap_or(usize::MAX)
                });
                (chosen, Vec::new())
            }
            None => {
                let slugs: Vec<&str> = in_language.iter().map(|ed| ed.slug.as_str()).collect();
                let is_variant = |slug: &str| {
                    slugs.iter().any(|other| {
                        slug.len() > other.len() && slug.starts_with(&format!("{other}."))
                    })
                };
                let (variants, main): (Vec<&str>, Vec<&str>) =
                    slugs.iter().partition(|slug| is_variant(slug));
                (
                    main.into_iter().map(str::to_string).collect(),
                    variants.into_iter().map(str::to_string).collect(),
                )
            }
        };

        Ok(ResolvedPopulation {
            language: language.to_string(),
            witnesses,
            excluded_variants,
        })
    }

    /// Turn what the caller typed into an identity key: an exact lemma from any
    /// edition, the key itself, failing both a diacritic-blind match, and
    /// failing that a spelling the pipeline merged into another word's key.
    fn resolve_key(
        tables: &ProfileTables,
        docs: &crate::artifacts::DocsIndex,
        mapped: &MappedIndex,
        families: &crate::artifacts::FamiliesIndex,
        lexeme: &str,
    ) -> Result<u16, AppError> {
        let key_of_lexeme = |value: &str| -> Option<u16> {
            let token = mapped.feature_tokens("lexeme", value)?.min()?;
            Some(docs.token_feature_id(token, tables.fi_key)).filter(|&k| k > 0)
        };
        // The key first, where the caller typed one. A Hebrew lemma's
        // homographs all print alike -- all four ענה are spelled ענה -- so the
        // display spelling cannot say which is meant, and going by it would
        // pick whichever happens to occur first in the corpus.
        if let Some(key) = docs.feature_value_id(tables.fi_key, lexeme) {
            return Ok(key);
        }
        if docs.feature_value_id(tables.fi_lexeme, lexeme).is_some() {
            if let Some(key) = key_of_lexeme(lexeme) {
                return Ok(key);
            }
        }
        let blind = stripped(lexeme);
        if let Some(key) = docs.feature_value_id(tables.fi_key, &blind) {
            return Ok(key);
        }
        let mut keys: Vec<u16> = tables
            .stripped_lexemes
            .get(&blind)
            .into_iter()
            .flatten()
            .filter_map(|&vid| key_of_lexeme(docs.feature_value(tables.fi_lexeme, vid)?))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        match keys.as_slice() {
            [key] => Ok(*key),
            // A citation form repaired away in every edition (εὐαγγελίζομαι,
            // now εὐαγγελίζω throughout) is carried by no token, but the
            // register still says which word it names.
            [] => families
                .alias(&blind)
                .and_then(|key| docs.feature_value_id(tables.fi_key, key))
                .ok_or_else(|| AppError::NotFound(format!("Lexeme {lexeme} not found"))),
            many => Err(AppError::BadRequest(format!(
                "`{lexeme}` matches several words; pass one of: {}",
                many.iter()
                    .map(|k| tables.label(docs, *k))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Lemma type-ahead. Matches `prefix` against the base lemma, forgivingly:
    /// an accented Greek spelling or a pointed Hebrew one finds the same rows
    /// as the bare form, because the reader should not have to know which the
    /// index holds.
    ///
    /// A row is a *base* lemma, the value a `lexeme_base` term wants, and it
    /// carries the homographs it covers so a reader who wants only one -- ענה
    /// "be lowly" rather than all four ענה -- can say so with the `key` beside
    /// it. Glosses are what tell those apart, since their spelling cannot.
    pub async fn suggest(
        &self,
        index: Arc<SearchIndex>,
        prefix: &str,
        language: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LexemeSuggestion>, AppError> {
        let tables = self.tables(index.clone()).await?;
        let artifacts = &self.artifacts;
        let mapped = index.mapped();
        let docs = &artifacts.docs;
        let fi_base = docs.feature_index("lexeme_base").ok_or_else(|| {
            AppError::Internal("artifacts predate the lexeme_base feature; recompile them".into())
        })?;

        let typed = prefix.trim();
        let typed_bare = suggest_form(typed);
        let count_of = |feature: &str, value: &str| -> u32 {
            mapped
                .feature_tokens(feature, value)
                .map(|b| b.len() as u32)
                .unwrap_or(0)
        };

        // Bases whose own spelling or bare form opens with what was typed.
        let mut hits: Vec<(u32, u16, String)> = docs
            .feature_values(fi_base)
            .filter(|(_, value)| !value.is_empty())
            .filter(|(_, value)| {
                value.starts_with(typed) || suggest_form(value).starts_with(&typed_bare)
            })
            .filter(|(_, value)| match language {
                Some(lang) => infer_language(value) == Some(lang),
                None => true,
            })
            .map(|(vid, value)| (count_of("lexeme_base", value), vid, value.to_string()))
            .filter(|(count, _, _)| *count > 0)
            .collect();
        hits.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
        hits.truncate(limit);

        // Which keys sit under a base, so a row can offer its homographs. Built
        // from the key strings themselves, which is where the distinguishing
        // marks are, so it costs one pass over the key dictionary.
        let mut keys_by_base: HashMap<String, Vec<u16>> = HashMap::default();
        if !hits.is_empty() {
            let wanted: HashSet<&str> = hits.iter().map(|(_, _, b)| b.as_str()).collect();
            for (vid, key) in docs.feature_values(tables.fi_key) {
                let base = base_of(key);
                if wanted.contains(base.as_str()) {
                    keys_by_base.entry(base).or_default().push(vid);
                }
            }
        }

        let mut out = Vec::with_capacity(hits.len());
        for (count, _, base) in hits {
            let mut senses: Vec<LexemeSense> = keys_by_base
                .get(base.as_str())
                .into_iter()
                .flatten()
                .filter_map(|&vid| {
                    let key = docs.feature_value(tables.fi_key, vid)?;
                    let tokens = mapped.feature_tokens("lexeme_normalized", key)?;
                    Some(LexemeSense {
                        key: key.to_string(),
                        lemma: tables.label(docs, vid),
                        // The commonest gloss, not the first token's: the
                        // SBLGNT and the LXX gloss a token in context, so one
                        // token gives λόγος "words" and λογίζομαι "was
                        // reckoned". A sample is enough to find the mode and
                        // keeps a frequent word from being walked in full.
                        gloss: tables.fi_gloss.and_then(|fi| {
                            // Philo and Josephus gloss nothing, so an unglossed
                            // token must not win the vote by weight of numbers.
                            let mut votes: HashMap<u16, u32> = HashMap::default();
                            for token in tokens.iter().take(GLOSS_SAMPLE) {
                                let gid = docs.token_feature_id(token, fi);
                                if docs.feature_value(fi, gid).is_none_or(str::is_empty) {
                                    continue;
                                }
                                *votes.entry(gid).or_default() += 1;
                            }
                            votes
                                .into_iter()
                                .max_by_key(|&(gid, n)| (n, std::cmp::Reverse(gid)))
                                .and_then(|(gid, _)| docs.feature_value(fi, gid))
                                .map(str::to_string)
                        }),
                        count: tokens.len() as u32,
                    })
                })
                .collect();
            senses.sort_unstable_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
            let lemma = senses
                .first()
                .map(|s| s.lemma.clone())
                .unwrap_or_else(|| base.clone());
            let gloss = senses.first().and_then(|s| s.gloss.clone());
            let language = infer_language(&base).unwrap_or("").to_string();
            // Only a base covering more than one word makes the reader choose,
            // and only then is the list of homographs worth its room.
            if senses.len() < 2 {
                senses.clear();
            }
            out.push(LexemeSuggestion {
                base,
                lemma,
                language,
                gloss,
                count,
                senses,
            });
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn profile(
        &self,
        index: Arc<SearchIndex>,
        population: &ResolvedPopulation,
        lexeme: &str,
        range: Option<(&str, &TextUnitMask)>,
        sections: ProfileSections,
        window: CollocationWindow,
        limit: usize,
        level: DistributionLevel,
        facet_features: &[String],
    ) -> Result<LexemeProfileResponse, AppError> {
        let tables = self.tables(index.clone()).await?;
        let artifacts = &self.artifacts;
        let mapped = index.mapped();
        let docs = &artifacts.docs;

        let witnesses: Vec<&EditionTables> = population
            .witnesses
            .iter()
            .filter_map(|slug| tables.by_slug.get(slug).map(|&i| &tables.editions[i]))
            .collect();
        if witnesses.is_empty() {
            return Err(AppError::BadRequest("Population has no witnesses".into()));
        }

        let key_vid = Self::resolve_key(&tables, docs, mapped, &artifacts.families, lexeme)?;
        let key = docs
            .feature_value(tables.fi_key, key_vid)
            .unwrap_or_default()
            .to_string();
        let label = tables.label(docs, key_vid);

        let mut spellings: Vec<Spelling> = Vec::new();
        for ed in &witnesses {
            for (vid, count) in ed.key_spellings.get(&key_vid).into_iter().flatten() {
                let Some(spelling) = docs.feature_value(tables.fi_lexeme, *vid) else {
                    continue;
                };
                spellings.push(Spelling {
                    edition: ed.slug.clone(),
                    lexeme: spelling.to_string(),
                    count: *count,
                    exact: spelling == lexeme,
                });
            }
        }
        if spellings.is_empty() {
            return Err(AppError::NotFound(format!(
                "Lexeme {lexeme} does not occur in {}",
                population.witnesses.join(", ")
            )));
        }

        // --- token sets ------------------------------------------------------
        let mut population_tokens = RoaringBitmap::new();
        for ed in &witnesses {
            population_tokens.insert_range(ed.lo..ed.hi);
        }
        let range_tokens: Option<RoaringBitmap> = range.map(|(_, mask)| {
            let mut tokens = index.token_mask(mask);
            tokens &= &population_tokens;
            tokens
        });
        let scope_tokens = range_tokens
            .clone()
            .unwrap_or_else(|| population_tokens.clone());

        let mut population_occ =
            tokens_of_keys(mapped, &artifacts.pooled_keys(&key)).unwrap_or_default();
        population_occ &= &population_tokens;
        let mut occ = population_occ.clone();
        occ &= &scope_tokens;

        let ctx = Ctx {
            mapped,
            artifacts: artifacts.as_ref(),
            docs,
            families: &artifacts.families,
            align: &artifacts.align,
            tables: &tables,
            language: &population.language,
            witnesses: &witnesses,
            key_vid,
            own_vids: artifacts
                .pooled_keys(&key)
                .iter()
                .filter_map(|k| docs.feature_value_id(tables.fi_key, k))
                .collect(),
            key: &key,
            occ: &occ,
            scope_tokens: &scope_tokens,
            has_range: range.is_some(),
            population_occurrences: population_occ.len() as u32,
            population_tokens: population_tokens.len() as u32,
        };

        let facets = if facet_features.is_empty() {
            None
        } else {
            Some(vec![ctx.facet(facet_features)?])
        };
        let paradigm = sections
            .paradigm
            .then(|| ctx.paradigm(&population.language))
            .filter(|p| !p.is_empty());

        let summary = sections.summary.then(|| ctx.summary());
        let distribution = sections.distribution.then(|| ctx.distribution(level));
        let morphology = sections.morphology.then(|| ctx.morphology());
        let forms = sections.forms.then(|| ctx.forms());
        let collocations = sections
            .collocations
            .then(|| ctx.collocations(window, limit));
        let related = sections.related.then(|| ctx.related());
        let renderings = sections
            .renderings
            .then(|| ctx.renderings())
            .filter(|r| !r.is_empty());
        let equivalents = sections
            .equivalents
            .then(|| ctx.equivalents())
            .filter(|e| !e.is_empty());

        Ok(LexemeProfileResponse {
            lexeme: lexeme.to_string(),
            label,
            key,
            language: population.language.clone(),
            range: range.map(|(label, _)| label.to_string()),
            population: Population {
                witnesses: population.witnesses.clone(),
                excluded_variants: population.excluded_variants.clone(),
            },
            spellings,
            summary,
            distribution,
            morphology,
            paradigm,
            facets,
            forms,
            collocations,
            related,
            renderings,
            equivalents,
            lexicon_entries: None,
        })
    }
}

fn build_tables(index: &SearchIndex, artifacts: &Artifacts) -> Result<ProfileTables, AppError> {
    let started = std::time::Instant::now();
    let mapped = index.mapped();
    let docs = &artifacts.docs;
    let fi_lexeme = docs
        .feature_index("lexeme")
        .ok_or_else(|| AppError::Internal("artifacts have no `lexeme` feature".into()))?;
    let fi_key = docs.feature_index("lexeme_normalized").ok_or_else(|| {
        AppError::Internal("artifacts have no `lexeme_normalized` feature".into())
    })?;
    let key_dict = docs.feature_values(fi_key).count() + 1;

    let languages: HashMap<String, String> = docs
        .meta
        .get("textual_editions")
        .and_then(|v| v.as_array())
        .map(|editions| {
            editions
                .iter()
                .filter_map(|e| {
                    Some((
                        e.get("edition_slug")?.as_str()?.to_string(),
                        e.get("language")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut stripped_lexemes: HashMap<String, Vec<u16>> = HashMap::default();
    for (vid, value) in docs.feature_values(fi_lexeme) {
        stripped_lexemes
            .entry(stripped(value))
            .or_default()
            .push(vid);
    }

    let mut editions = Vec::new();
    for raw in 0..mapped.edition_count() {
        let id = EditionId::from_raw(raw as u16);
        let tokens = mapped.edition_tokens(id);
        let (Some(lo), Some(hi)) = (tokens.min(), tokens.max().map(|hi| hi + 1)) else {
            continue;
        };
        let Some(slug) = mapped.edition_slug(id) else {
            continue;
        };
        let tradition = artifacts.order_tradition(slug).ok_or_else(|| {
            AppError::Internal(format!(
                "edition {slug} has tokens but no declared order_tradition"
            ))
        })?;

        // Spine order gives the edition's own book and chapter sequence.
        let mut unit_loc: HashMap<u32, (u16, u16)> = HashMap::default();
        let mut books: Vec<BookTable> = Vec::new();
        let mut book_index: HashMap<String, u16> = HashMap::default();
        let spine_len = artifacts.range.spine_len(slug, tradition).unwrap_or(0);
        for pos in 0..spine_len {
            let Some(verse) = artifacts.range.verse_at(slug, tradition, pos as u32) else {
                continue;
            };
            let Some(book) = verse.verse_reference.first() else {
                continue;
            };
            let chapter = verse.verse_reference.get(1).cloned().unwrap_or_default();
            let b = match book_index.get(book) {
                Some(&b) => b,
                None => {
                    let b = books.len() as u16;
                    books.push(BookTable {
                        token: book.clone(),
                        corpus: verse.corpus.clone(),
                        chapters: Vec::new(),
                        chapter_tokens: Vec::new(),
                        tokens: 0,
                    });
                    book_index.insert(book.clone(), b);
                    b
                }
            };
            let table = &mut books[b as usize];
            let c = match table.chapters.iter().position(|c| *c == chapter) {
                Some(c) => c as u16,
                None => {
                    table.chapters.push(chapter);
                    table.chapter_tokens.push(0);
                    (table.chapters.len() - 1) as u16
                }
            };
            for unit_slug in &verse.text_unit_slugs {
                if let Some(unit) = index.text_unit_id(unit_slug) {
                    unit_loc.entry(unit.get()).or_insert((b, c));
                }
            }
        }

        let mut scopes: [RoaringBitmap; 4] = Default::default();
        let mut key_counts = vec![0u32; key_dict];
        let mut pairs: HashMap<u16, HashMap<u16, u32>> = HashMap::default();
        for uuid in lo..hi {
            if let Some((b, c)) = mapped
                .token_text_unit(uuid)
                .and_then(|unit| unit_loc.get(&unit.get()))
            {
                let table = &mut books[*b as usize];
                table.tokens += 1;
                table.chapter_tokens[*c as usize] += 1;
            }
            for kind in [
                ScopeKind::Phrase,
                ScopeKind::Clause,
                ScopeKind::Sentence,
                ScopeKind::Verse,
            ] {
                if let Some(sid) = mapped.token_scope(uuid, kind) {
                    scopes[scope_index(kind)].insert(sid);
                }
            }
            let key = docs.token_feature_id(uuid, fi_key);
            if key > 0 && (key as usize) < key_counts.len() {
                key_counts[key as usize] += 1;
                let vid = docs.token_feature_id(uuid, fi_lexeme);
                if vid > 0 {
                    *pairs.entry(key).or_default().entry(vid).or_default() += 1;
                }
            }
        }
        let key_spellings = pairs
            .into_iter()
            .map(|(key, spellings)| {
                let mut list: Vec<(u16, u32)> = spellings.into_iter().collect();
                list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                (key, list)
            })
            .collect();
        let first_corpus_rank = books
            .iter()
            .map(|b| corpus_rank(&b.corpus))
            .min()
            .unwrap_or(u8::MAX);

        editions.push(EditionTables {
            slug: slug.to_string(),
            language: languages.get(slug).cloned().unwrap_or_default(),
            lo,
            hi,
            unit_loc,
            books,
            first_corpus_rank,
            scopes,
            key_counts,
            key_spellings,
        });
    }
    let by_slug = editions
        .iter()
        .enumerate()
        .map(|(i, ed)| (ed.slug.clone(), i))
        .collect();
    let mut label_order: Vec<usize> = (0..editions.len()).collect();
    label_order.sort_by_key(|&i| {
        (
            label_priority(editions[i].first_corpus_rank),
            editions[i].slug.len(),
            editions[i].slug.clone(),
        )
    });

    tracing::info!(
        editions = editions.len(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        "Built lexeme profile tables"
    );

    Ok(ProfileTables {
        editions,
        by_slug,
        label_order,
        stripped_lexemes,
        fi_lexeme,
        fi_key,
        fi_gloss: docs.feature_index("gloss"),
        fi_pos: docs.feature_index("part_of_speech"),
        fi_ln: docs.feature_index("louw_nida"),
        fi_sdbh: docs.feature_index("sdbh_domain"),
        ln_cells: cells_by_code(docs, docs.feature_index("louw_nida"), ' '),
        sdbh_cells: cells_by_code(docs, docs.feature_index("sdbh_domain"), '|'),
    })
}

/// Everything one profile request needs, so the section builders stay small.
struct Ctx<'a> {
    mapped: &'a MappedIndex,
    artifacts: &'a Artifacts,
    docs: &'a crate::artifacts::DocsIndex,
    families: &'a crate::artifacts::FamiliesIndex,
    align: &'a crate::artifacts::AlignIndex,
    tables: &'a ProfileTables,
    language: &'a str,
    witnesses: &'a [&'a EditionTables],
    /// The profiled word's identity key.
    key_vid: u16,
    /// Every key the profile pools, `key_vid` included. A word is not its own
    /// collocate, and once a Hebrew lemma pools its homographs that has to
    /// mean all of them: otherwise ענה tops its own collocate list.
    own_vids: Vec<u16>,
    key: &'a str,
    /// Occurrences in scope.
    occ: &'a RoaringBitmap,
    /// Population tokens in scope (the range, or the whole population).
    scope_tokens: &'a RoaringBitmap,
    has_range: bool,
    population_occurrences: u32,
    population_tokens: u32,
}

/// Per-word accumulator: windows shared, plus the first-seen POS and gloss so
/// the list can be read without a second lookup per row.
#[derive(Default, Clone)]
struct Cooc {
    count: u32,
    /// Distinct text units, kept only where a section reports verses.
    units: RoaringBitmap,
    pos: u16,
    gloss: u16,
}

fn per_10k(count: u32, tokens: u32) -> f64 {
    if tokens == 0 {
        return 0.0;
    }
    (count as f64 * 10_000.0 / tokens as f64 * 100.0).round() / 100.0
}

/// Dunning's log-likelihood for a 2x2 contingency table, signed negative when
/// the pair co-occurs less than chance predicts.
fn log_likelihood(k: u32, f_w: u32, f_c: u32, n: u32) -> f64 {
    let o11 = k as f64;
    let o12 = (f_w as f64 - o11).max(0.0);
    let o21 = (f_c as f64 - o11).max(0.0);
    let o22 = (n as f64 - o11 - o12 - o21).max(0.0);
    let total = o11 + o12 + o21 + o22;
    if total <= 0.0 {
        return 0.0;
    }
    let (r1, r2, c1, c2) = (o11 + o12, o21 + o22, o11 + o21, o12 + o22);
    let expected = |r: f64, c: f64| r * c / total;
    let term = |o: f64, e: f64| {
        if o > 0.0 && e > 0.0 {
            o * (o / e).ln()
        } else {
            0.0
        }
    };
    let g = 2.0
        * (term(o11, expected(r1, c1))
            + term(o12, expected(r1, c2))
            + term(o21, expected(r2, c1))
            + term(o22, expected(r2, c2)));
    let g = (g * 100.0).round() / 100.0;
    if o11 < expected(r1, c1) {
        -g
    } else {
        g
    }
}

fn sorted_counts(counts: HashMap<String, u32>, limit: usize) -> Vec<CountedValue> {
    let mut out: Vec<CountedValue> = counts
        .into_iter()
        .map(|(value, count)| CountedValue { value, count })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    out.truncate(limit);
    out
}

/// Each cell contributes its token count once to each domain it names.
fn domain_counts<'a>(
    cells: impl IntoIterator<Item = (&'a str, u32)>,
    sep: char,
) -> HashMap<String, u32> {
    let mut counts = HashMap::default();
    let mut seen = HashSet::default();
    for (cell, n) in cells {
        seen.clear();
        for code in cell.split(sep).map(str::trim) {
            if !code.is_empty() && seen.insert(code) {
                *counts.entry(code.to_string()).or_default() += n;
            }
        }
    }
    counts
}

fn sort_by_score(items: &mut [Collocate]) {
    items.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.lexeme.cmp(&b.lexeme))
            .then_with(|| a.key.cmp(&b.key))
    });
}

impl<'a> Ctx<'a> {
    /// Identity key of a token.
    fn key_of(&self, token: u32) -> u16 {
        self.docs.token_feature_id(token, self.tables.fi_key)
    }

    fn key_string(&self, key: u16) -> Option<&'a str> {
        self.docs.feature_value(self.tables.fi_key, key)
    }

    /// The witness a token belongs to.
    fn witness_of(&self, token: u32) -> Option<&'a EditionTables> {
        self.witnesses
            .iter()
            .copied()
            .find(|ed| token >= ed.lo && token < ed.hi)
    }

    fn book_of(&self, token: u32) -> Option<(&'a EditionTables, &'a BookTable, u16)> {
        let ed = self.witness_of(token)?;
        let (b, c) = ed
            .unit_loc
            .get(&self.mapped.token_text_unit(token)?.get())?;
        Some((ed, &ed.books[*b as usize], *c))
    }

    /// How many of the occurrences carry each value of a feature, by the
    /// value's id. A common word has a value to count for every occurrence,
    /// so they are counted as the numbers the tokens hold and each value is
    /// named once.
    fn value_id_counts(&self, fi: usize) -> HashMap<u16, u32> {
        let mut counts: HashMap<u16, u32> = HashMap::default();
        for token in self.occ.iter() {
            *counts
                .entry(self.docs.token_feature_id(token, fi))
                .or_default() += 1;
        }
        counts
    }

    fn value_counts(&self, fi: usize, limit: usize) -> Vec<CountedValue> {
        let mut counts: HashMap<String, u32> = HashMap::default();
        for (vid, n) in self.value_id_counts(fi) {
            if let Some(value) = self.docs.feature_value(fi, vid) {
                *counts.entry(value.to_string()).or_default() += n;
            }
        }
        sorted_counts(counts, limit)
    }

    /// Most frequent non-null value id of a feature across the occurrences.
    fn dominant_vid(&self, fi: usize) -> Option<u16> {
        self.dominant_vid_in(self.occ, fi)
    }

    /// Most frequent non-null value id of a feature across a set of tokens,
    /// ties to the lower id.
    fn dominant_vid_in(&self, tokens: &RoaringBitmap, fi: usize) -> Option<u16> {
        let mut counts: HashMap<u16, u32> = HashMap::default();
        for token in tokens.iter() {
            let vid = self.docs.token_feature_id(token, fi);
            if vid > 0 {
                *counts.entry(vid).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by_key(|&(vid, c)| (c, std::cmp::Reverse(vid)))
            .map(|(vid, _)| vid)
    }

    fn lexeme_ref(&self, key: u16, info: &Cooc) -> LexemeRef {
        LexemeRef {
            lexeme: self.tables.label(self.docs, key),
            key: self.key_string(key).unwrap_or_default().to_string(),
            verses: info.units.len() as u32,
            total: None,
            part_of_speech: self
                .tables
                .fi_pos
                .and_then(|fi| self.docs.feature_value(fi, info.pos))
                .map(str::to_string),
            gloss: self
                .tables
                .fi_gloss
                .and_then(|fi| self.docs.feature_value(fi, info.gloss))
                .map(str::to_string),
            count: info.count,
        }
    }

    fn note(&self, token: u32, entry: &mut Cooc) {
        entry.count += 1;
        if entry.pos == 0 {
            if let Some(fi) = self.tables.fi_pos {
                entry.pos = self.docs.token_feature_id(token, fi);
            }
        }
        if entry.gloss == 0 {
            if let Some(fi) = self.tables.fi_gloss {
                entry.gloss = self.docs.token_feature_id(token, fi);
            }
        }
    }

    /// Words in a token set other than the target, with counts and verses.
    /// Is this key one the profile is about, rather than a neighbour of it?
    fn is_own(&self, key: u16) -> bool {
        self.own_vids.contains(&key)
    }

    fn group_counts(&self, tokens: &RoaringBitmap) -> HashMap<u16, Cooc> {
        let mut groups: HashMap<u16, Cooc> = HashMap::default();
        for token in tokens.iter() {
            let key = self.key_of(token);
            if key == 0 || self.is_own(key) {
                continue;
            }
            let entry = groups.entry(key).or_default();
            self.note(token, entry);
            if let Some(unit) = self.mapped.token_text_unit(token) {
                entry.units.insert(unit.get());
            }
        }
        groups
    }

    /// Words in a token set other than the target, ranked by how strongly
    /// they belong to the set rather than by raw frequency: Dunning's
    /// log-likelihood of (in the set, is the word) over the scope. A word most
    /// of whose occurrences fall in the set outranks a frequent word found
    /// everywhere, so a domain row leads with its characteristic members.
    /// `counts` are scope-wide key counts (`scope_counts`); each row carries
    /// its own as `total`.
    fn group_by_key_scored(
        &self,
        tokens: &RoaringBitmap,
        counts: &[u32],
        limit: usize,
    ) -> Vec<LexemeRef> {
        let n = self.scope_tokens.len() as u32;
        let f_c = tokens.len() as u32;
        let mut scored: Vec<(f64, LexemeRef)> = self
            .group_counts(tokens)
            .into_iter()
            .map(|(key, info)| {
                let f_w = counts
                    .get(key as usize)
                    .copied()
                    .unwrap_or(info.count)
                    .max(info.count);
                let mut item = self.lexeme_ref(key, &info);
                item.total = Some(f_w);
                (log_likelihood(info.count, f_w, f_c, n), item)
            })
            .collect();
        // Two keys can share a label (גַּד the noun and גַּד the god), and
        // the map's order differs between runs, so the key comes last.
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.count.cmp(&a.1.count))
                .then_with(|| a.1.lexeme.cmp(&b.1.lexeme))
                .then_with(|| a.1.key.cmp(&b.1.key))
        });
        scored.truncate(limit);
        scored.into_iter().map(|(_, item)| item).collect()
    }

    /// A word by key with its occurrences in scope, or None when it has none
    /// there (the reproducibility rule: nothing is listed that a search in
    /// the same scope would not find).
    fn ref_for_key(&self, key: &str) -> Option<LexemeRef> {
        let vid = self.docs.feature_value_id(self.tables.fi_key, key)?;
        let mut tokens = tokens_of_keys(self.mapped, &self.artifacts.pooled_keys(key))?;
        tokens &= self.scope_tokens;
        if tokens.is_empty() {
            return None;
        }
        let mut info = Cooc::default();
        for token in tokens.iter() {
            self.note(token, &mut info);
            if let Some(unit) = self.mapped.token_text_unit(token) {
                info.units.insert(unit.get());
            }
        }
        Some(self.lexeme_ref(vid, &info))
    }

    /// Key counts over the scope and population tokens per corpus in scope.
    /// Without a range both are sums of the startup tables; with one they are
    /// a pass over the range's tokens.
    fn scope_counts(&self) -> (Vec<u32>, HashMap<String, u32>) {
        let mut counts = vec![0u32; self.tables.editions[0].key_counts.len()];
        let mut corpus_tokens: HashMap<String, u32> = HashMap::default();
        if !self.has_range {
            for ed in self.witnesses {
                for (key, c) in ed.key_counts.iter().enumerate() {
                    counts[key] += c;
                }
                for book in &ed.books {
                    *corpus_tokens.entry(book.corpus.clone()).or_default() += book.tokens;
                }
            }
            return (counts, corpus_tokens);
        }
        for token in self.scope_tokens.iter() {
            let key = self.key_of(token) as usize;
            if key > 0 && key < counts.len() {
                counts[key] += 1;
            }
            if let Some((_, book, _)) = self.book_of(token) {
                *corpus_tokens.entry(book.corpus.clone()).or_default() += 1;
            }
        }
        (counts, corpus_tokens)
    }

    fn summary(&self) -> LexemeSummary {
        let occurrences = self.occ.len() as u32;
        let mut units = RoaringBitmap::new();
        let mut corpus_occ: HashMap<String, u32> = HashMap::default();
        for token in self.occ.iter() {
            if let Some(unit) = self.mapped.token_text_unit(token) {
                units.insert(unit.get());
            }
            if let Some((_, book, _)) = self.book_of(token) {
                *corpus_occ.entry(book.corpus.clone()).or_default() += 1;
            }
        }

        let (counts, corpus_tokens) = self.scope_counts();
        let mine = counts.get(self.key_vid as usize).copied().unwrap_or(0);
        let (mut rank, mut rarer, mut types) = (1u32, 0u32, 0u32);
        for (key, &c) in counts.iter().enumerate() {
            if c == 0 {
                continue;
            }
            types += 1;
            if self.is_own(key as u16) {
                continue;
            }
            if c > mine {
                rank += 1;
            } else if c < mine {
                rarer += 1;
            }
        }
        let percentile = if types == 0 {
            0.0
        } else {
            (rarer as f64 * 10_000.0 / types as f64).round() / 100.0
        };

        let mut by_corpus: Vec<CorpusCount> = corpus_tokens
            .iter()
            .map(|(corpus, tokens)| {
                let count = corpus_occ.get(corpus).copied().unwrap_or(0);
                CorpusCount {
                    corpus: corpus.clone(),
                    count,
                    tokens: *tokens,
                    per_10k: per_10k(count, *tokens),
                }
            })
            .collect();
        by_corpus.sort_by_key(|c| corpus_rank(&c.corpus));

        let tokens_in_scope = self.scope_tokens.len() as u32;
        LexemeSummary {
            lexeme_normalized: Some(self.key.to_string()),
            occurrences,
            verses: units.len() as u32,
            tokens_in_scope,
            per_10k: per_10k(occurrences, tokens_in_scope),
            population_occurrences: self.population_occurrences,
            population_tokens: self.population_tokens,
            rank,
            lexeme_types: types,
            percentile,
            by_corpus,
            part_of_speech: self
                .tables
                .fi_pos
                .map(|fi| self.value_counts(fi, 6))
                .unwrap_or_default(),
            glosses: self
                .tables
                .fi_gloss
                .map(|fi| self.value_counts(fi, 12))
                .unwrap_or_default(),
            domains: self
                .tables
                .domain_feature(self.language)
                .map(|(fi, sep)| self.domain_codes(fi, sep, 12))
                .unwrap_or_default(),
        }
    }

    /// Domain cells hold several codes (Louw-Nida: space-separated, SDBH:
    /// `|`-joined); count each code once per token.
    fn domain_codes(&self, fi: usize, sep: char, limit: usize) -> Vec<CountedValue> {
        let cells = self
            .value_id_counts(fi)
            .into_iter()
            .filter_map(|(vid, n)| self.docs.feature_value(fi, vid).map(|cell| (cell, n)));
        sorted_counts(domain_counts(cells, sep), limit)
    }

    /// A key's tokens inside the scope; None when it has none there.
    fn key_tokens_in_scope(&self, key: &str) -> Option<RoaringBitmap> {
        let mut tokens = tokens_of_keys(self.mapped, &self.artifacts.pooled_keys(key))?;
        tokens &= self.scope_tokens;
        (!tokens.is_empty()).then_some(tokens)
    }

    fn family_member(&self, key: &str, relation: &str, source: &str) -> Option<FamilyMember> {
        let tokens = self.key_tokens_in_scope(key)?;
        let mut units = RoaringBitmap::new();
        for token in tokens.iter() {
            if let Some(unit) = self.mapped.token_text_unit(token) {
                units.insert(unit.get());
            }
        }
        let vid = self.docs.feature_value_id(self.tables.fi_key, key)?;
        // The gloss most of its tokens carry, read the same way as for collocates and domain lexemes.
        let gloss = self
            .tables
            .fi_gloss
            .and_then(|fi| {
                self.dominant_vid_in(&tokens, fi)
                    .and_then(|g| self.docs.feature_value(fi, g))
            })
            .map(str::to_string);
        Some(FamilyMember {
            lexeme: self.tables.label(self.docs, vid),
            key: key.to_string(),
            gloss,
            count: tokens.len() as u32,
            verses: units.len() as u32,
            relation: relation.to_string(),
            source: source.to_string(),
        })
    }

    /// Bases, derivatives and siblings, each limited to words that occur in
    /// the population so every row is a search away.
    fn family(&self) -> Option<WordFamily> {
        let mut bases: Vec<FamilyMember> = self
            .families
            .bases(self.key)
            .iter()
            .filter_map(|e| self.family_member(&e.key, &e.relation, &e.source))
            .collect();
        let mut derivatives: Vec<FamilyMember> = self
            .families
            .derivatives(self.key)
            .iter()
            .filter_map(|e| self.family_member(&e.key, &e.relation, &e.source))
            .collect();
        let mut seen: Vec<&str> = vec![self.key];
        let mut siblings: Vec<FamilyMember> = Vec::new();
        for base in self.families.bases(self.key) {
            for e in self.families.derivatives(&base.key) {
                if seen.contains(&e.key.as_str()) {
                    continue;
                }
                seen.push(e.key.as_str());
                if let Some(m) = self.family_member(&e.key, &base.key, &e.source) {
                    siblings.push(m);
                }
            }
        }
        for list in [&mut bases, &mut derivatives, &mut siblings] {
            list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.lexeme.cmp(&b.lexeme)));
            list.truncate(MAX_FAMILY_MEMBERS);
        }
        (!bases.is_empty() || !derivatives.is_empty() || !siblings.is_empty()).then_some(
            WordFamily {
                bases,
                derivatives,
                siblings,
            },
        )
    }

    fn distribution(&self, level: DistributionLevel) -> LexemeDistribution {
        // (witness index, book index) -> chapter index -> count
        let mut cells: BTreeMap<(usize, u16), HashMap<u16, u32>> = BTreeMap::new();
        for token in self.occ.iter() {
            let Some(ed) = self.witness_of(token) else {
                continue;
            };
            let Some(&(b, c)) = self
                .mapped
                .token_text_unit(token)
                .and_then(|unit| ed.unit_loc.get(&unit.get()))
            else {
                continue;
            };
            let w = self
                .witnesses
                .iter()
                .position(|e| e.slug == ed.slug)
                .unwrap_or(0);
            *cells.entry((w, b)).or_default().entry(c).or_default() += 1;
        }

        // Merge witnesses by book token; two witnesses on one book (both Judges
        // texts selected) sum, and their chapter labels merge by label.
        struct Agg {
            order: (u8, usize, u16),
            corpus: String,
            count: u32,
            tokens: u32,
            chapters: Vec<(String, u32, u32)>,
        }
        let mut books: BTreeMap<String, Agg> = BTreeMap::new();
        for ((w, b), chapters) in cells {
            let table = &self.witnesses[w].books[b as usize];
            let count: u32 = chapters.values().sum();
            let agg = books.entry(table.token.clone()).or_insert_with(|| Agg {
                order: (corpus_rank(&table.corpus), w, b),
                corpus: table.corpus.clone(),
                count: 0,
                tokens: 0,
                chapters: Vec::new(),
            });
            agg.count += count;
            agg.tokens += table.tokens;
            for (c, label) in table.chapters.iter().enumerate() {
                let n = chapters.get(&(c as u16)).copied().unwrap_or(0);
                let t = table.chapter_tokens[c];
                match agg.chapters.iter_mut().find(|(l, _, _)| l == label) {
                    Some(existing) => {
                        existing.1 += n;
                        existing.2 += t;
                    }
                    None => agg.chapters.push((label.clone(), n, t)),
                }
            }
        }

        let mut corpora: HashMap<String, (u32, u32)> = HashMap::default();
        for agg in books.values() {
            corpora.entry(agg.corpus.clone()).or_default().0 += agg.count;
        }
        for ed in self.witnesses {
            for book in &ed.books {
                corpora.entry(book.corpus.clone()).or_default().1 += book.tokens;
            }
        }
        let mut corpora: Vec<CorpusCount> = corpora
            .into_iter()
            .filter(|(_, (count, _))| *count > 0)
            .map(|(corpus, (count, tokens))| CorpusCount {
                corpus,
                count,
                tokens,
                per_10k: per_10k(count, tokens),
            })
            .collect();
        corpora.sort_by_key(|c| corpus_rank(&c.corpus));

        let mut ordered: Vec<(String, Agg)> = books.into_iter().collect();
        ordered.sort_by_key(|(_, agg)| agg.order);
        let books = match level {
            DistributionLevel::Corpus => Vec::new(),
            _ => ordered
                .into_iter()
                .map(|(book, agg)| BookDistribution {
                    book,
                    corpus: agg.corpus,
                    count: agg.count,
                    tokens: agg.tokens,
                    per_10k: per_10k(agg.count, agg.tokens),
                    chapters: matches!(level, DistributionLevel::Chapter).then(|| {
                        agg.chapters
                            .into_iter()
                            .map(|(chapter, count, tokens)| ChapterDistribution {
                                chapter,
                                count,
                                tokens,
                            })
                            .collect()
                    }),
                })
                .collect(),
        };
        LexemeDistribution {
            by: level.label().to_string(),
            corpora,
            books,
        }
    }

    fn morphology(&self) -> Vec<FeatureBreakdown> {
        let mut out = Vec::new();
        for fi in 0..self.docs.feature_count() {
            let Some(name) = self.docs.feature_name(fi) else {
                continue;
            };
            if NON_MORPHOLOGY_FEATURES.contains(&name) {
                continue;
            }
            let values = self.value_counts(fi, usize::MAX);
            if values.is_empty() {
                continue;
            }
            out.push(FeatureBreakdown {
                feature: name.to_string(),
                values,
            });
        }
        out
    }

    /// The default heatmaps for the lexeme's dominant part of speech. Pairs
    /// where one feature is never set on these tokens are dropped, so a Greek
    /// noun does not come back with an empty case-by-gender grid.
    fn paradigm(&self, language: &str) -> Vec<Facet> {
        let Some(pos) = self
            .tables
            .fi_pos
            .and_then(|fi| self.dominant_vid(fi))
            .and_then(|vid| self.docs.feature_value(self.tables.fi_pos?, vid))
        else {
            return Vec::new();
        };
        paradigm_plan(language, pos)
            .into_iter()
            .filter_map(|pair| {
                let features: Vec<String> = pair.iter().map(|f| f.to_string()).collect();
                let facet = self.facet(&features).ok()?;
                let informative = facet
                    .axes
                    .iter()
                    .all(|axis| axis.values.iter().any(|v| v != "-"));
                informative.then_some(facet)
            })
            .collect()
    }

    /// Cross-tabulate the occurrences over several features at once.
    fn facet(&self, features: &[String]) -> Result<Facet, AppError> {
        if features.len() > MAX_FACET_FEATURES {
            return Err(AppError::BadRequest(format!(
                "At most {MAX_FACET_FEATURES} facet features"
            )));
        }
        let mut indices = Vec::new();
        for name in features {
            // `case` is what a search term and `/v1/features` call the
            // `case_` column; take either.
            let column = if name == "case" {
                "case_"
            } else {
                name.as_str()
            };
            let fi = self
                .docs
                .feature_index(column)
                .ok_or_else(|| AppError::BadRequest(format!("Unknown facet feature `{name}`")))?;
            if matches!(name.as_str(), "lexeme" | "lexeme_normalized") {
                return Err(AppError::BadRequest(format!(
                    "`{name}` is the profiled lexeme itself; facet on another feature"
                )));
            }
            indices.push(fi);
        }
        let mut cells: HashMap<Vec<u16>, u32> = HashMap::default();
        for token in self.occ.iter() {
            let key: Vec<u16> = indices
                .iter()
                .map(|&fi| self.docs.token_feature_id(token, fi))
                .collect();
            *cells.entry(key).or_default() += 1;
        }
        let mut cells: Vec<FacetCell> = cells
            .into_iter()
            .map(|(key, count)| FacetCell {
                values: key
                    .iter()
                    .zip(&indices)
                    .map(|(&vid, &fi)| self.docs.feature_value(fi, vid).unwrap_or("-").to_string())
                    .collect(),
                count,
            })
            .collect();
        cells.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.values.cmp(&b.values)));
        cells.truncate(MAX_FACET_CELLS);

        // Axis values: paradigm order where the feature has one, else by
        // frequency; only values that actually occur, with `-` last.
        let axes = features
            .iter()
            .enumerate()
            .map(|(i, feature)| {
                let mut totals: HashMap<&str, u32> = HashMap::default();
                for cell in &cells {
                    *totals.entry(cell.values[i].as_str()).or_default() += cell.count;
                }
                let mut values: Vec<&str> = totals.keys().copied().collect();
                let order = canonical_order(feature);
                values.sort_by(|a, b| {
                    let rank = |v: &str| match (v, order) {
                        ("-", _) => usize::MAX,
                        (v, Some(order)) => {
                            order.iter().position(|o| *o == v).unwrap_or(usize::MAX - 1)
                        }
                        _ => 0,
                    };
                    rank(a)
                        .cmp(&rank(b))
                        .then_with(|| totals[b].cmp(&totals[a]))
                        .then_with(|| a.cmp(b))
                });
                FacetAxis {
                    feature: feature.clone(),
                    values: values.into_iter().map(str::to_string).collect(),
                }
            })
            .collect();
        Ok(Facet {
            features: features.to_vec(),
            axes,
            cells,
        })
    }

    /// Surface forms with the punctuation the source left attached stripped,
    /// so `λόγον,` and `λόγον` count as one form.
    /// The word's spellings, folded the way a search compares them
    /// (`SurfaceTable`): punctuation off, cantillation off, case lowered. A
    /// form is then one search, `surface=<form>` beside the lemma.
    fn forms(&self) -> Vec<CountedValue> {
        let mut counts: HashMap<String, u32> = HashMap::default();
        for token in self.occ.iter() {
            if let Some(form) = self.artifacts.surfaces.token_folded(self.docs, token) {
                if form.is_empty() {
                    continue;
                }
                *counts.entry(form.to_string()).or_default() += 1;
            }
        }
        sorted_counts(counts, MAX_FORMS)
    }

    /// The words aligned to this occurrence, in every edition but its own,
    /// each with how it stands to the word: `renders` (the occurrence renders
    /// it), `rendered_by`, or `parallel` (both render one original). The walk
    /// is `AlignIndex::family`, the same one the search predicate `aligned.*`
    /// uses, so every count built on it is a search away. Words of the
    /// profiled word's own edition are left out, so a Hebrew word rendered by
    /// two Greek words does not report the other Greek word as its own
    /// equivalent. Words of another edition in the same language are left
    /// out too: a scroll's or the Samaritan Pentateuch's word aligned to the
    /// BHSA's is the same word in another witness, not an equivalent of it.
    fn aligned_family(&self, token: u32) -> Vec<(u32, &'static str)> {
        let own = self.docs.token_edition(token);
        self.align
            .family(token)
            .into_iter()
            .filter(|(member, _)| {
                let edition = self.docs.token_edition(*member);
                edition != own
                    && !matches!((own, edition), (Some(a), Some(b)) if self.artifacts.same_language(a, b))
            })
            .map(|(member, relation)| {
                let relation = match relation {
                    Relation::Renders => "renders",
                    Relation::RenderedBy => "rendered_by",
                    Relation::Parallel => "parallel",
                };
                (member, relation)
            })
            .collect()
    }

    /// Lemma-level equivalents in every aligned edition that has word-level
    /// data: the Greek lemmas the Septuagint renders a Hebrew word with, the
    /// Hebrew lemmas a Septuagint word stands for, and the lemmas of any other
    /// witness aligned to the same original.
    ///
    /// Counted once per occurrence of the profiled word per lemma, so an
    /// occurrence rendered by two words of one lemma does not count twice and
    /// the items sum to at most `aligned`. The label is the spelling the
    /// aligned tokens themselves carry most often, which is how a Greek lemma
    /// comes out accented without any cross-language table.
    ///
    /// Every row is one search: the profiled key as a term with
    /// `aligned.lexeme_normalized=<row key>` and `aligned.edition=<edition>`,
    /// over the same witnesses and range. The search prunes the term's tokens
    /// by the same family walk, so its token count is `count` and its total at
    /// parallel scope is `verses`; `search_service::alignment_tests` holds it to that.
    fn equivalents(&self) -> Vec<EditionEquivalents> {
        if self.align.is_empty() {
            return Vec::new();
        }
        /// One partner lemma's tally: (occurrences, their verses, spelling counts, gloss counts)
        type LemmaTally = (u32, RoaringBitmap, HashMap<u16, u32>, HashMap<u16, u32>);
        #[derive(Default)]
        struct Acc {
            /// key value id -> (occurrences, their verses, spelling counts, gloss counts)
            by_key: HashMap<u16, LemmaTally>,
            aligned: u32,
            /// Editions of the profiled word that carried these alignments.
            via: Vec<String>,
        }
        let mut per: HashMap<(String, &'static str), Acc> = HashMap::default();
        let occ_by_edition = self.occurrences_by_edition();
        for token in self.occ.iter() {
            if self.in_witness(token) {
                continue;
            }
            // One occurrence contributes one count per lemma per edition.
            let mut seen: HashMap<(String, &'static str), Vec<u16>> = HashMap::default();
            for (partner, relation) in self.aligned_family(token) {
                let Some(edition) = self.docs.token_edition(partner) else {
                    continue;
                };
                // 0 means the column is null, or the edition has no word-level data.
                let key = self.docs.token_feature_id(partner, self.tables.fi_key);
                if key == 0 {
                    continue;
                }
                let slot = (edition.to_string(), relation);
                let entry = per.entry(slot.clone()).or_default();
                let row = entry.by_key.entry(key).or_default();
                *row.2
                    .entry(self.docs.token_feature_id(partner, self.tables.fi_lexeme))
                    .or_default() += 1;
                if let Some(fi) = self.tables.fi_gloss {
                    let gloss = self.docs.token_feature_id(partner, fi);
                    if gloss != 0 {
                        *row.3.entry(gloss).or_default() += 1;
                    }
                }
                let keys = seen.entry(slot).or_default();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            let unit = self.mapped.token_text_unit(token).map(|u| u.get());
            let own = self.docs.token_edition(token);
            for (slot, keys) in seen {
                let entry = per.entry(slot).or_default();
                entry.aligned += 1;
                if let Some(own) = own {
                    if !entry.via.iter().any(|e| e == own) {
                        entry.via.push(own.to_string());
                    }
                }
                for key in keys {
                    let row = entry.by_key.entry(key).or_default();
                    row.0 += 1;
                    if let Some(u) = unit {
                        row.1.insert(u);
                    }
                }
            }
        }
        // The value most tokens carried, ties to the lower id so the choice is stable.
        let best = |counts: &HashMap<u16, u32>, fi: usize| -> Option<String> {
            counts
                .iter()
                .max_by_key(|(vid, count)| (*count, std::cmp::Reverse(**vid)))
                .and_then(|(vid, _)| self.docs.feature_value(fi, *vid))
                .map(str::to_string)
        };
        let mut out: Vec<EditionEquivalents> = per
            .into_iter()
            .map(|((edition, direction), acc)| {
                let mut items: Vec<EquivalentLexeme> = acc
                    .by_key
                    .into_iter()
                    .filter_map(|(key, (count, units, spellings, glosses))| {
                        let key_string = self
                            .docs
                            .feature_value(self.tables.fi_key, key)?
                            .to_string();
                        Some(EquivalentLexeme {
                            lexeme: best(&spellings, self.tables.fi_lexeme)
                                .unwrap_or_else(|| key_string.clone()),
                            key: key_string,
                            gloss: self.tables.fi_gloss.and_then(|fi| best(&glosses, fi)),
                            count,
                            verses: units.len() as u32,
                        })
                    })
                    .collect();
                items.sort_by(|a, b| {
                    b.count
                        .cmp(&a.count)
                        .then_with(|| a.lexeme.cmp(&b.lexeme))
                        .then_with(|| a.key.cmp(&b.key))
                });
                items.truncate(MAX_EQUIVALENTS);
                let mut via = acc.via;
                via.sort();
                EditionEquivalents {
                    edition,
                    direction: direction.to_string(),
                    aligned: acc.aligned,
                    unaligned: Self::covered(&occ_by_edition, &via).saturating_sub(acc.aligned),
                    via,
                    items,
                }
            })
            .filter(|e| !e.items.is_empty())
            .collect();
        out.sort_by(|a, b| {
            b.aligned
                .cmp(&a.aligned)
                .then_with(|| a.edition.cmp(&b.edition))
                .then_with(|| a.direction.cmp(&b.direction))
        });
        out
    }

    /// How each aligned edition words the occurrences in scope, as folded
    /// phrases (`Artifacts::renderings_of`): the words aligned to one
    /// occurrence, in reading order, make one rendering. Renderings that are
    /// one word inflected or phrased -- "said", "and said", "he said" -- are
    /// one group under their core word (`Artifacts::grouping`), each
    /// still listed as a variant; "fell" stays apart from "fall". Editions
    /// with word-level data are reported here too; `equivalents` reads the
    /// same alignments as lemmas.
    ///
    /// Every row is one search: the profiled key as a term with
    /// `aligned.edition=<edition>` and `aligned.rendering_group=<group key>`,
    /// or `aligned.rendering=<variant>` for one variant; the search prunes the
    /// term by the same functions, so its token count is the row's `count`.
    ///
    /// `unaligned` is counted only over the profiled word's editions that
    /// carried an alignment to this one (`via`): of BHSA, the Samaritan
    /// Pentateuch and the scrolls only BHSA is aligned to any translation, so
    /// an occurrence in the Pentateuch says nothing about how NET renders the
    /// word and would only swell the count.
    fn renderings(&self) -> Vec<EditionRenderings> {
        if self.align.is_empty() {
            return Vec::new();
        }
        // edition -> (rendering -> count, occurrences aligned, editions of the profiled word they came from)
        type RenderingTally = (HashMap<String, u32>, u32, Vec<String>);
        let mut per_edition: HashMap<String, RenderingTally> = HashMap::default();
        let occ_by_edition = self.occurrences_by_edition();
        for token in self.occ.iter() {
            if self.in_witness(token) {
                continue;
            }
            let own = self.docs.token_edition(token);
            for rendering in self.artifacts.renderings_of(token) {
                let entry = per_edition
                    .entry(rendering.edition.to_string())
                    .or_default();
                *entry.0.entry(rendering.phrase).or_default() += 1;
                entry.1 += 1;
                if let Some(own) = own {
                    if !entry.2.iter().any(|e| e == own) {
                        entry.2.push(own.to_string());
                    }
                }
            }
        }
        let by_count = |a: &CountedValue, b: &CountedValue| {
            b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value))
        };
        let mut out: Vec<EditionRenderings> = per_edition
            .into_iter()
            .map(|(edition, (counts, aligned, mut via))| {
                via.sort();
                // Grouped before the cut, so a group's count is whole and
                // every occurrence is in exactly one listed or unlisted group.
                // Grouped over every occurrence of the lemma, not only those
                // in scope, so a narrowed profile and the searches launched
                // from it group alike.
                let grouping = self.artifacts.grouping(&edition, self.key_vid, |keys| {
                    tokens_of_keys(self.mapped, keys)
                        .map(|tokens| tokens.iter().collect())
                        .unwrap_or_default()
                });
                let mut groups: HashMap<String, (u32, Vec<CountedValue>)> = HashMap::default();
                for (rendering, count) in counts {
                    let key = grouping.key(&rendering).to_string();
                    let group = groups.entry(key).or_default();
                    group.0 += count;
                    group.1.push(CountedValue {
                        value: rendering,
                        count,
                    });
                }
                let mut items: Vec<RenderingGroup> = groups
                    .into_iter()
                    .map(|(key, (count, mut variants))| {
                        variants.sort_by(by_count);
                        variants.truncate(MAX_VARIANTS);
                        let wordings: Vec<&str> =
                            variants.iter().map(|v| v.value.as_str()).collect();
                        RenderingGroup {
                            value: self.artifacts.rendering_label(&edition, &key, &wordings),
                            key,
                            count,
                            variants,
                        }
                    })
                    .collect();
                items.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
                items.truncate(MAX_RENDERINGS);
                EditionRenderings {
                    edition,
                    aligned,
                    unaligned: Self::covered(&occ_by_edition, &via).saturating_sub(aligned),
                    via,
                    items,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.aligned
                .cmp(&a.aligned)
                .then_with(|| a.edition.cmp(&b.edition))
        });
        out
    }

    /// Whether an occurrence is in a witness to another edition's text (a
    /// scroll aligned to the BHSA). Its alignments run through the parent's
    /// words, which the profile already counts, so renderings and
    /// equivalents leave it to them (`Artifacts::is_witness`).
    fn in_witness(&self, token: u32) -> bool {
        self.docs
            .token_edition(token)
            .is_some_and(|edition| self.artifacts.is_witness(edition))
    }

    /// The occurrences in scope, by the edition each is in.
    fn occurrences_by_edition(&self) -> HashMap<String, u32> {
        let mut out: HashMap<String, u32> = HashMap::default();
        for token in self.occ.iter() {
            if let Some(edition) = self.docs.token_edition(token) {
                *out.entry(edition.to_string()).or_default() += 1;
            }
        }
        out
    }

    /// The occurrences that fall in `editions`: what an alignment reaching
    /// only those editions can have aligned or left unaligned.
    fn covered(occ_by_edition: &HashMap<String, u32>, editions: &[String]) -> u32 {
        editions
            .iter()
            .map(|e| occ_by_edition.get(e).copied().unwrap_or(0))
            .sum()
    }

    /// Scope ids of `tokens` at `kind` within the given witnesses.
    fn scopes_of(
        &self,
        tokens: &RoaringBitmap,
        kind: ScopeKind,
        witnesses: &[&EditionTables],
    ) -> RoaringBitmap {
        let mut out = RoaringBitmap::new();
        for ed in witnesses {
            let mut lane = RoaringBitmap::new();
            lane.insert_range(ed.lo..ed.hi);
            lane &= tokens;
            for token in lane.iter() {
                if let Some(sid) = self.mapped.token_scope(token, kind) {
                    out.insert(sid);
                }
            }
        }
        out
    }

    /// Collocations over exactly the witnesses that have the requested window.
    /// No fallback to a coarser window: a client must be able to reproduce
    /// every count with `/v1/search` over `editions`, `scope = window` and the
    /// two keys, and a mixed window would answer a query nobody can pose.
    fn collocations(&self, window: CollocationWindow, limit: usize) -> Collocations {
        let kind = window.scope();
        let (included, excluded): (Vec<&EditionTables>, Vec<&EditionTables>) = self
            .witnesses
            .iter()
            .copied()
            .partition(|ed| !ed.scopes[scope_index(kind)].is_empty());
        let editions: Vec<String> = included.iter().map(|ed| ed.slug.clone()).collect();
        let excluded: Vec<ExcludedEdition> = excluded
            .iter()
            .map(|ed| ExcludedEdition {
                edition: ed.slug.clone(),
                reason: format!("no {} data", window.label()),
            })
            .collect();
        let empty = |skipped: Option<String>| Collocations {
            window: window.label().to_string(),
            editions: editions.clone(),
            excluded: excluded.clone(),
            windows: 0,
            total_windows: 0,
            items: Vec::new(),
            skipped,
        };
        if included.is_empty() {
            return empty(Some(format!(
                "no witness in the population has {} data",
                window.label()
            )));
        }
        if self.occ.len() > MAX_COLLOCATION_OCCURRENCES {
            return empty(Some(format!(
                "{} occurrences; collocations are not computed above {}",
                self.occ.len(),
                MAX_COLLOCATION_OCCURRENCES
            )));
        }

        let baseline = if self.has_range {
            self.scopes_of(self.scope_tokens, kind, &included)
        } else {
            let mut all = RoaringBitmap::new();
            for ed in &included {
                all |= &ed.scopes[scope_index(kind)];
            }
            all
        };
        let target_scopes = self.scopes_of(self.occ, kind, &included);

        let mut cooc: HashMap<u16, Cooc> = HashMap::default();
        let mut members = RoaringBitmap::new();
        let mut seen: Vec<u16> = Vec::new();
        for sid in target_scopes.iter() {
            members.clear();
            self.mapped.scope_tokens_into(kind, sid, &mut members);
            seen.clear();
            for token in members.iter() {
                let key = self.key_of(token);
                if key == 0 || self.is_own(key) || seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                self.note(token, cooc.entry(key).or_default());
            }
        }
        let f_w = target_scopes.len() as u32;
        let n = baseline.len() as u32;

        // Only the commonest neighbours are scored. Among those tied at the
        // cut, the rarer word in the population goes first: with the same
        // co-occurrence count it has the higher log-likelihood, so the cut
        // keeps the likelier collocates, and the same ones every time.
        let rarity = |key: u16| -> u32 {
            included
                .iter()
                .map(|ed| ed.key_counts.get(key as usize).copied().unwrap_or(0))
                .sum()
        };
        let mut candidates: Vec<(u32, u16, Cooc)> = cooc
            .into_iter()
            .map(|(key, info)| (rarity(key), key, info))
            .collect();
        candidates.sort_by(|a, b| {
            b.2.count
                .cmp(&a.2.count)
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| self.key_string(a.1).cmp(&self.key_string(b.1)))
        });
        candidates.truncate(CANDIDATE_COLLOCATES);

        let mut items: Vec<Collocate> = candidates
            .into_iter()
            .filter_map(|(_, key, info)| {
                let key_string = self.key_string(key)?;
                let f_c = self
                    .mapped
                    .feature_scopes(kind, "lexeme_normalized", key_string)
                    .map(|scopes| scopes.intersection_len(&baseline) as u32)
                    .unwrap_or(0)
                    .max(info.count);
                let reference = self.lexeme_ref(key, &info);
                Some(Collocate {
                    lexeme: reference.lexeme,
                    key: reference.key,
                    part_of_speech: reference.part_of_speech,
                    gloss: reference.gloss,
                    count: info.count,
                    frequency: f_c,
                    score: log_likelihood(info.count, f_w, f_c, n),
                })
            })
            .collect();
        sort_by_score(&mut items);
        items.truncate(limit);

        Collocations {
            window: window.label().to_string(),
            editions,
            excluded,
            windows: f_w,
            total_windows: n,
            items,
            skipped: None,
        }
    }

    /// Words the dictionary lists with `relation` against this word's sense in
    /// `domain`, in scope, without repeats.
    fn listed_in_domain(&self, relation: &str, domain: &str) -> Vec<LexemeRef> {
        let mut seen: Vec<&str> = Vec::new();
        self.families
            .relations(self.key)
            .iter()
            .filter(|r| r.relation == relation && r.domain == domain)
            .filter(|r| {
                if seen.contains(&r.key.as_str()) {
                    false
                } else {
                    seen.push(r.key.as_str());
                    true
                }
            })
            .filter_map(|r| self.ref_for_key(&r.key))
            .collect()
    }

    fn related(&self) -> RelatedLexemes {
        let occurrences = self.occ.len() as u32;
        let domains = match self.tables.domain_feature(self.language) {
            Some((fi, sep)) => {
                let codes = self.domain_codes(fi, sep, MAX_DOMAIN_CODES);
                let (counts, _) = if codes.is_empty() {
                    (Vec::new(), HashMap::default())
                } else {
                    self.scope_counts()
                };
                codes
                    .into_iter()
                    .filter_map(|code| {
                        // A cell is a list of codes, so every cell naming this
                        // code contributes; the postings are keyed by whole cell.
                        let feature = self.docs.feature_name(fi)?;
                        let mut tokens = RoaringBitmap::new();
                        for &cell in self.tables.domain_cells(self.language, &code.value) {
                            let posting = self
                                .docs
                                .feature_value(fi, cell)
                                .and_then(|cell| self.mapped.feature_tokens(feature, cell));
                            if let Some(posting) = posting {
                                tokens |= posting;
                            }
                        }
                        tokens &= self.scope_tokens;
                        let synonyms = self.listed_in_domain("synonym", &code.value);
                        let antonyms = self.listed_in_domain("antonym", &code.value);
                        let listed: Vec<&str> = synonyms
                            .iter()
                            .chain(antonyms.iter())
                            .map(|l| l.key.as_str())
                            .collect();
                        let lexemes: Vec<LexemeRef> = self
                            .group_by_key_scored(
                                &tokens,
                                &counts,
                                MAX_DOMAIN_SIBLINGS + listed.len(),
                            )
                            .into_iter()
                            .filter(|l| !listed.contains(&l.key.as_str()))
                            .take(MAX_DOMAIN_SIBLINGS)
                            .collect();
                        (!lexemes.is_empty() || !synonyms.is_empty()).then(|| DomainSiblings {
                            share: if occurrences == 0 {
                                0.0
                            } else {
                                (code.count as f64 / occurrences as f64 * 1000.0).round() / 1000.0
                            },
                            count: code.count,
                            code: code.value,
                            synonyms,
                            antonyms,
                            lexemes,
                        })
                    })
                    .collect()
            }
            None => Vec::new(),
        };

        RelatedLexemes {
            family: self.family(),
            domains,
        }
    }
}

#[cfg(test)]
mod domain_tests {
    use super::{cells_by_code, domain_counts};
    use crate::artifacts::DocsIndex;

    #[test]
    fn a_repeated_domain_counts_once_per_token() {
        // Five occurrences of עָנִי in the BHSA repeat the same SDBH code.
        let counts = domain_counts(
            [
                ("Classes|Insignificant|Insignificant", 5),
                ("Classes|Unsafe|Poor", 68),
            ],
            '|',
        );
        assert_eq!(counts["Insignificant"], 5);
        assert_eq!(counts["Classes"], 73);

        let counts = domain_counts([("1.1  2.2 1.1", 3), ("2.2 3.3", 2)], ' ');
        assert_eq!(counts["1.1"], 3);
        assert_eq!(counts["2.2"], 5);
        assert!(!counts.contains_key(""));
    }

    /// A code is given every cell that names it, no cell that does not, and
    /// each once in id order: what reading the whole dictionary for the code
    /// finds. Needs the compiled artifacts and passes vacuously without.
    #[test]
    fn a_code_names_the_cells_a_reading_of_them_all_finds() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../data3/build/artifacts")
            });
        let Ok(docs) = DocsIndex::open(&dir) else {
            return;
        };
        for (feature, sep) in [("louw_nida", ' '), ("sdbh_domain", '|')] {
            let Some(fi) = docs.feature_index(feature) else {
                continue;
            };
            // How a cell was asked whether it names a code.
            let names = |cell: &str, code: &str| cell.split(sep).any(|c| c.trim() == code);
            let cells = cells_by_code(&docs, Some(fi), sep);
            assert!(!cells.is_empty(), "{feature}");
            for (code, naming) in &cells {
                let ordered = naming.windows(2).all(|two| two[0] < two[1]);
                assert!(ordered, "{feature} {code:?}");
                for vid in naming {
                    // An empty cell was never read, so it names nothing.
                    let cell = docs.feature_value(fi, *vid).filter(|cell| !cell.is_empty());
                    assert!(
                        cell.is_some_and(|cell| names(cell, code)),
                        "{feature} {code:?} {vid}"
                    );
                }
            }
            for (vid, cell) in docs.feature_values(fi) {
                for code in cell.split(sep).map(str::trim) {
                    let naming = cells.get(code).map_or(&[][..], Vec::as_slice);
                    assert!(
                        naming.binary_search(&vid).is_ok(),
                        "{feature} {code:?} {vid}"
                    );
                }
            }
        }
        assert!(cells_by_code(&docs, None, ' ').is_empty());
    }
}
