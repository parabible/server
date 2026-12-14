//! Surface forms as something a search can ask for.
//!
//! The compiled artifacts carry every token's surface (`tok2surf.u32` into
//! `surfaces.txt`) but no postings for it: 291k distinct spellings would not
//! fit the two-byte value ids `tokfeat.u16` uses, and most of them are
//! punctuation variants of one another. This table folds them once at startup
//! -- punctuation trimmed, Hebrew cantillation dropped, case lowered -- so
//! "Said," and "said" are one form, and a query for a form is a scan of the
//! searched editions' `tok2surf` against one folded id: a few milliseconds for
//! a million-word translation, no index to build or ship.
//!
//! The same fold defines what the lexeme profile calls a form (`forms`) and a
//! rendering (`renderings`), so every one of those rows is a search here.

use crate::collections::HashMap;

use roaring::RoaringBitmap;

use super::docs::DocsIndex;

/// A surface form without the punctuation the source attached to it.
pub fn trim_punctuation(surface: &str) -> &str {
    surface.trim_matches(|c: char| {
        c.is_ascii_punctuation()
            || matches!(
                c,
                '\u{00B7}'
                    | '\u{0387}'
                    | '—'
                    | '–'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
                    | '«'
                    | '»'
                    | '׃'
                    | '־'
                    | '׀'
            )
    })
}

/// Marks a script writes optionally, which vary between prints of the same
/// word: Hebrew cantillation and the signs that travel with it (the vowels
/// stay, since they distinguish forms; the client's `stripPointing` draws the
/// same line), Arabic tashkil and Quranic annotation signs, Syriac vowel
/// points. Greek accents and breathings are spelling and stay.
fn is_optional_mark(c: char) -> bool {
    matches!(
        c,
        // Hebrew
        '\u{0591}'..='\u{05AF}' | '\u{05BD}' | '\u{05BF}' | '\u{05C0}' | '\u{05C3}'..='\u{05C6}' | '\u{05EF}'
        // Arabic
        | '\u{064B}'..='\u{0652}' | '\u{0670}' | '\u{06D6}'..='\u{06DC}' | '\u{06DF}'..='\u{06E4}' | '\u{06E7}' | '\u{06E8}' | '\u{06EA}'..='\u{06ED}'
        // Syriac
        | '\u{0730}'..='\u{074A}'
    )
}

/// The form of a surface a search compares: punctuation trimmed, optional
/// marks dropped, lower-cased (with the Greek final sigma handled, since this
/// is the whole string and not a character at a time). Mirrored by
/// `data3/compile/src/lemmas.rs`, which folds the forms it lemmatises.
pub fn fold_surface(surface: &str) -> String {
    trim_punctuation(surface)
        .chars()
        .filter(|c| !is_optional_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

pub struct SurfaceTable {
    /// surface id -> folded id
    folded_of: Vec<u32>,
    /// folded id -> the folded form
    folded: Vec<String>,
    ids: HashMap<String, u32>,
}

impl SurfaceTable {
    pub fn build(surfaces: &[String]) -> Self {
        let mut folded: Vec<String> = Vec::new();
        let mut ids: HashMap<String, u32> = HashMap::default();
        let folded_of = surfaces
            .iter()
            .map(|surface| {
                let form = fold_surface(surface);
                *ids.entry(form.clone()).or_insert_with(|| {
                    folded.push(form);
                    folded.len() as u32 - 1
                })
            })
            .collect();
        Self {
            folded_of,
            folded,
            ids,
        }
    }

    /// Distinct folded forms.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.folded.len()
    }

    /// The folded id a query names, or `None` when no token is spelt so.
    pub fn folded_id(&self, word: &str) -> Option<u32> {
        self.ids.get(&fold_surface(word)).copied()
    }

    /// A token's folded surface; `None` for a token without one, `Some("")`
    /// for one that was all punctuation.
    pub fn token_folded(&self, docs: &DocsIndex, token: u32) -> Option<&str> {
        self.form(self.token_folded_id(docs, token)?)
    }

    /// The folded id of a token's surface.
    pub fn token_folded_id(&self, docs: &DocsIndex, token: u32) -> Option<u32> {
        self.folded_of
            .get(docs.token_surface_id(token)? as usize)
            .copied()
    }

    /// The folded form with this id.
    pub fn form(&self, folded: u32) -> Option<&str> {
        self.folded.get(folded as usize).map(String::as_str)
    }

    /// The tokens spelt as `folded`, among `within` (every token when `None`).
    pub fn tokens_with(
        &self,
        docs: &DocsIndex,
        folded: u32,
        within: Option<&RoaringBitmap>,
    ) -> RoaringBitmap {
        let spelt_so = |token: u32| {
            docs.token_surface_id(token)
                .and_then(|surface| self.folded_of.get(surface as usize))
                .is_some_and(|f| *f == folded)
        };
        match within {
            Some(within) => within.iter().filter(|t| spelt_so(*t)).collect(),
            None => (0..docs.token_count()).filter(|t| spelt_so(*t)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_merges_punctuation_case_and_cantillation() {
        assert_eq!(fold_surface("Said,"), "said");
        assert_eq!(fold_surface("“Behold”"), "behold");
        assert_eq!(fold_surface("ΛΌΓΟΣ"), "λόγος");
        // Cantillation goes, vowels stay.
        assert_eq!(fold_surface("וַיֹּ֥אמֶר"), "וַיֹּאמֶר");
        assert_eq!(fold_surface("אֶת־"), "אֶת");
        // Arabic tashkil go; Greek accents stay.
        assert_eq!(fold_surface("قَالَ"), "قال");
        assert_eq!(fold_surface("εἶπεν"), "εἶπεν");
    }

    #[test]
    fn a_table_answers_by_folded_form() {
        let table =
            SurfaceTable::build(&["".into(), "Said,".into(), "said".into(), "Light".into()]);
        assert_eq!(table.len(), 3);
        assert_eq!(table.folded_id("SAID"), table.folded_id("said,"));
        assert_ne!(table.folded_id("said"), table.folded_id("light"));
        assert_eq!(table.folded_id("darkness"), None);
    }
}
