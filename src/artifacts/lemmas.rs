//! Dictionary lemmas: which forms are one word, by a lexicon rather than by
//! guesswork.
//!
//! `lemmas.tsv` is written by `pb3-compile` from a language's lexical
//! resource -- WordNet 3.0 for English (its exception lists give the
//! irregulars: sent/send, said/say, fell/fall, men/man; its detachment rules,
//! checked against its index, the regular forms) -- for every folded surface
//! form of every edition in that language, one line per part of speech the
//! form has a lemma in:
//!
//!     language \t form \t pos \t lemma        (pos: n v a r)
//!
//! A form absent from the table is unknown to the lexicon (a name, a spelling
//! the lexicon lacks, a language without one), and the caller falls back to
//! what the alignment can tell. The part of speech is the reader's to supply:
//! the original-language token being rendered says whether "ground" is the
//! noun or the verb "grind", which no monolingual lemmatiser could.
//!
//! An absent file means no dictionary, not an error.

use crate::collections::HashMap;
use std::path::Path;

use crate::error::AppError;

#[derive(Default)]
pub struct LemmaTable {
    /// language -> folded form -> (pos, lemma), a few entries per form
    by_language: HashMap<String, HashMap<String, Vec<(char, String)>>>,
}

impl LemmaTable {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let path = dir.join("lemmas.tsv");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(AppError::Internal(format!(
                    "artifact {} unreadable: {err}",
                    path.display()
                )))
            }
        };
        let mut by_language: HashMap<String, HashMap<String, Vec<(char, String)>>> =
            HashMap::default();
        for line in text.lines() {
            let mut cols = line.split('\t');
            let (Some(language), Some(form), Some(pos), Some(lemma)) =
                (cols.next(), cols.next(), cols.next(), cols.next())
            else {
                continue;
            };
            let Some(pos) = pos.chars().next() else {
                continue;
            };
            by_language
                .entry(language.to_string())
                .or_default()
                .entry(form.to_string())
                .or_default()
                .push((pos, lemma.to_string()));
        }
        Ok(Self { by_language })
    }

    /// Whether this language has a dictionary.
    pub fn covers(&self, language: &str) -> bool {
        self.by_language.contains_key(language)
    }

    /// The lemma of a form as this part of speech.
    pub fn lemma(&self, language: &str, form: &str, pos: char) -> Option<&str> {
        self.by_language
            .get(language)?
            .get(form)?
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, lemma)| lemma.as_str())
    }

    /// The lemma of a form, trying `preferred` first and then the other
    /// parts of speech in the order given.
    pub fn lemma_preferring(
        &self,
        language: &str,
        form: &str,
        preferred: Option<char>,
        order: &[char],
    ) -> Option<&str> {
        preferred
            .and_then(|pos| self.lemma(language, form, pos))
            .or_else(|| {
                order
                    .iter()
                    .find_map(|pos| self.lemma(language, form, *pos))
            })
    }

    /// Whether the language's table marks the form as an auxiliary or
    /// grammatical particle (part of speech `x`): "have", "will", "let".
    pub fn is_auxiliary(&self, language: &str, form: &str) -> bool {
        self.by_language
            .get(language)
            .and_then(|forms| forms.get(form))
            .is_some_and(|entries| entries.iter().any(|(pos, _)| *pos == 'x'))
    }

    /// Whether the dictionary knows the form only as an adverb ("always",
    /// "often"): a word that qualifies a rendering rather than being part of it.
    pub fn only_adverb(&self, language: &str, form: &str) -> bool {
        self.by_language
            .get(language)
            .and_then(|forms| forms.get(form))
            .is_some_and(|entries| {
                let lexical: Vec<char> = entries
                    .iter()
                    .map(|(pos, _)| *pos)
                    .filter(|pos| *pos != 'x')
                    .collect();
                !lexical.is_empty() && lexical.iter().all(|pos| *pos == 'r')
            })
    }

    /// Every lemma a form has, over all parts of speech, deduplicated.
    pub fn lemmas(&self, language: &str, form: &str) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .by_language
            .get(language)
            .and_then(|forms| forms.get(form))
            .map(|v| {
                v.iter()
                    .filter(|(pos, _)| *pos != 'x')
                    .map(|(_, lemma)| lemma.as_str())
                    .collect()
            })
            .unwrap_or_default();
        out.sort_unstable();
        out.dedup();
        out
    }
}
