//! How much a word says when two passages share it.
//!
//! Comparing passages, a shared lemma is evidence in proportion to how
//! unlikely it is to turn up by chance: two chapters that both say θεός prove
//! nothing, two verses that both say δυνάστης and θρόνος are worth a look.
//! The measure is information content: −log2 of the lemma's share of its
//! language's content words (nouns, names, verbs, adjectives, adverbs,
//! numerals), counted over every edition with morphology except the witnesses
//! (the scrolls repeat the BHSA, the LXX's alternate texts repeat Rahlfs, and
//! counting them twice would make repeated words look commoner than they are).
//!
//! A lemma's kin are the words it is derived from (`family_bases`), so that
//! echoes which change the word along with its inflection (ταπεινούς in Luke
//! 1:52 for ταπεινοῖ in 1 Samuel 2:7) can be found too.

use std::collections::HashMap;

use super::Artifacts;

/// Parts of speech that carry the content a parallel is made of.
pub const CONTENT_POS: [&str; 6] = ["noun", "nmpr", "verb", "adj", "adv", "num"];

pub struct Rarity {
    /// key value id (`lexeme_normalized`) -> bits
    bits: Vec<f32>,
    /// key value id -> whether most of its tokens are content words (κατά
    /// tagged an adverb now and then is still a preposition)
    mostly_content: Vec<bool>,
}

impl Rarity {
    pub fn build(artifacts: &Artifacts) -> Self {
        let docs = &artifacts.docs;
        let (Some(fi_key), Some(fi_pos)) = (
            docs.feature_index("lexeme_normalized"),
            docs.feature_index("part_of_speech"),
        ) else {
            return Self {
                bits: Vec::new(),
                mostly_content: Vec::new(),
            };
        };
        let content: Vec<u16> = CONTENT_POS
            .iter()
            .filter_map(|p| docs.feature_value_id(fi_pos, p))
            .collect();
        let mut count: Vec<u32> = Vec::new();
        let mut all: Vec<u32> = Vec::new();
        let mut language_of: Vec<u8> = Vec::new();
        let mut languages: Vec<String> = Vec::new();
        let mut totals: Vec<u64> = Vec::new();
        for (slug, lo, hi) in docs.editions() {
            if !docs.edition_has_features(slug) || artifacts.is_witness(slug) {
                continue;
            }
            let Some(language) = artifacts.edition_language(slug) else {
                continue;
            };
            let li = match languages.iter().position(|l| l == language) {
                Some(i) => i,
                None => {
                    languages.push(language.to_string());
                    totals.push(0);
                    languages.len() - 1
                }
            };
            for token in lo..hi {
                let key = docs.token_feature_id(token, fi_key) as usize;
                if key == 0 {
                    continue;
                }
                if key >= count.len() {
                    count.resize(key + 1, 0);
                    all.resize(key + 1, 0);
                    language_of.resize(key + 1, 0);
                }
                all[key] += 1;
                if !content.contains(&docs.token_feature_id(token, fi_pos)) {
                    continue;
                }
                count[key] += 1;
                language_of[key] = li as u8;
                totals[li] += 1;
            }
        }
        let bits = count
            .iter()
            .zip(&language_of)
            .map(|(&c, &li)| {
                if c == 0 {
                    0.0
                } else {
                    (totals[li as usize] as f64 / c as f64).log2() as f32
                }
            })
            .collect();
        let mostly_content = count.iter().zip(&all).map(|(&c, &a)| c * 2 > a).collect();
        Self {
            bits,
            mostly_content,
        }
    }

    /// Whether a lemma is a content word more often than not.
    pub fn is_content(&self, key: u16) -> bool {
        self.mostly_content
            .get(key as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Bits a lemma carries, or None for a word the counts never met as a content word.
    pub fn bits(&self, key: u16) -> Option<f32> {
        self.bits.get(key as usize).copied().filter(|b| *b > 0.0)
    }
}

/// A lemma's kin for matching echoes: the words it is derived from, and
/// theirs (two steps: ταπείνωσις ← ταπεινόω ← ταπεινός), keeping only those
/// that are content words themselves, since Strong's etymologies reach into
/// prepositions (ὕψος ← ὑπέρ, καθαιρέω ← κατά) that relate nothing.
pub fn family_bases<'a>(
    artifacts: &'a Artifacts,
    rarity: &Rarity,
    fi_key: usize,
    key: &'a str,
) -> Vec<&'a str> {
    let content = |k: &str| {
        artifacts
            .docs
            .feature_value_id(fi_key, k)
            .is_some_and(|vid| rarity.is_content(vid))
    };
    let mut out: Vec<&'a str> = Vec::new();
    let mut frontier = vec![key];
    for _ in 0..2 {
        let mut next = Vec::new();
        for at in frontier {
            for edge in artifacts.families.bases(at) {
                let base = edge.key.as_str();
                if base != key && !out.contains(&base) && content(base) {
                    out.push(base);
                    next.push(base);
                }
            }
        }
        frontier = next;
    }
    out
}

/// Kin looked up once per request: a chapter repeats its words.
pub struct Kin<'a> {
    artifacts: &'a Artifacts,
    rarity: &'a Rarity,
    fi_key: usize,
    seen: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Kin<'a> {
    pub fn new(artifacts: &'a Artifacts, rarity: &'a Rarity, fi_key: usize) -> Self {
        Self {
            artifacts,
            rarity,
            fi_key,
            seen: HashMap::new(),
        }
    }

    pub fn of(&mut self, key: &'a str) -> &[&'a str] {
        let (artifacts, rarity, fi_key) = (self.artifacts, self.rarity, self.fi_key);
        self.seen
            .entry(key)
            .or_insert_with(|| family_bases(artifacts, rarity, fi_key, key))
    }
}
