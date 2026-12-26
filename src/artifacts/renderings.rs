//! Rendering groups: which renderings of a translation are one word, and
//! which words of a rendering are one unit.
//!
//! A rendering is the words a translation aligns to one occurrence, in
//! reading order: "said", "and said", "he said", "says", "saying", "good
//! news". A reader wants those as one entry -- the *core* of the rendering
//! and its forms -- with the variants a click away, and "downcast" or
//! "release" left apart. Three questions, three sources of truth:
//!
//! - **Which forms are one word.** A dictionary, where the language has one
//!   (`lemmas.tsv`, WordNet for English): "sent", "send", "sends" and
//!   "sending" share the lemma *send*, "said" and "says" *say*, "men" *man*.
//!   The part of speech that picks the lemma comes from the original word
//!   being rendered -- for a Hebrew noun "ground" is *ground*, for a Hebrew
//!   verb it is *grind* -- which no monolingual lemmatiser could know. Where
//!   the dictionary is silent (a name, a language without one), the
//!   alignment decides: forms that share a lemma which is a main rendering
//!   target of both (among the three lemmas each renders most, two percent or
//!   more of each one's aligned occurrences), are not function words (render
//!   at most 150 distinct lemmas), and share a stem -- a common beginning of
//!   four letters or more, or all of the shorter form from three, with at most
//!   three letters left over on either side; the shared ending instead in a
//!   language that inflects by prefix -- are one word. Hausa's *bishara*,
//!   *bisharar*, *bisharan*, *bisharata* merge so; nothing merges "three"
//!   with "threw", which share only the conjunction every word is sometimes
//!   aligned to, nobody's main target.
//!   Where a dictionary exists it is the only authority: a word it does
//!   not know stays as it is.
//! - **Who renders what.** An aligner often links a clause's words as a
//!   block, so "went" is credited with the conjunction וְ as often as with
//!   הלך, and "the" with יהוה through "the LORD". Every original word is
//!   therefore credited to one translation word only: of the words aligned
//!   to it in the edition, the one that renders its lemma most and most
//!   specifically (count times share). "and" owns וְ, "lord" owns יהוה,
//!   "up" owns עלה in "went up", and the statistics below are of what each
//!   word owns.
//! - **What each word is.** The alignment says: a form is a function word
//!   when it owns less than a tenth of what it is aligned to (an auxiliary
//!   that only accompanies verbs), or when half or more of what it owns is
//!   the original's articles, prepositions, conjunctions and pronouns
//!   (Hausa's *wa*, English's *the*), or when no noun, verb or adjective
//!   lemma accounts for a tenth of what it owns; a language's table may also
//!   name its closed class of auxiliaries (`x`: have, will, did, let). The
//!   part of speech a form usually renders is its own part of speech --
//!   "giving" renders the verb נתן, "ground" the noun אֶרֶץ -- which is what
//!   a dictionary needs to pick the right lemma (*give*, *ground*) for a
//!   word the rendered lemma's part of speech does not govern. No stoplist
//!   is written by hand beyond that closed class.
//! - **Which word of a phrase is the core.** Given the rendered occurrence's
//!   lemma, the word most specific to it: the share of its aligned uses that
//!   render the lemma, smoothed by a prior of twenty uses so that a rare word
//!   aligned to it a few times by chance ("seeds" in "seeds fell") does not
//!   outrank the word that translates it, nor a frequent function word that
//!   merely keeps it company ("will" in "will fall").
//! - **What a phrase is grouped by.** Its core word, or its core word with
//!   its companions -- and which of the two is a fact about the lemma's
//!   whole set of renderings in the edition, not about one phrase. Where the
//!   core stands on its own as a rendering at least a fifth of the time
//!   ("firstborn", "send", "deep", "fall"), it is a word in its own right and
//!   its companions are additions: "firstborn son", "bring the firstborn",
//!   "sent messengers", "watery deep" and "fell facedown" fold into it,
//!   each still listed as a wording. Where the core hardly ever stands alone
//!   ("up" for ἀναβαίνω, "chief" for ἀρχιερεύς, "news" for εὐαγγέλιον), it
//!   needs its companions and the phrase is the unit: "went up" and "came
//!   up" are *go up* and *come up*, not both *up*; "chief priests" is *chief
//!   priest*; "good news" stays whole. Every word is brought to its lemma
//!   (or, failing a dictionary, to the base form of its stem class) first,
//!   so "gave thanks", "giving thanks" and "he had given thanks" are one
//!   group. Function words and adverbs drop out ("i will send" and "he sent"
//!   are *send*, "i always thank" is *thank*); a rendering of nothing but
//!   function words keeps its core word. The key is lemmas joined ("give
//!   thank"), an identity and not a phrase; the *label* a reader sees is a
//!   rendering that occurs -- the one that is the key, else the commonest --
//!   with the function words at its edges trimmed ("gave thanks"), or the
//!   lemma itself when the group is a single word (*send*).
//! - **Which words are one unit.** The translation's own text: two content
//!   words that stand together in a third or more of one of them's
//!   occurrences ("good news", "burnt offering", "cast lots") are a unit,
//!   learnt per language over every edition in it. A rendering the aligner
//!   cut short -- "news" alone, "good" alone -- is completed from the word
//!   beside it in the verse when the two are a unit, so the occurrences of
//!   εὐαγγέλιον the NET words as *good news* are one entry, not three.
//!
//! Merging is by equality of the key, so the groups partition the renderings
//! and every occurrence lands in exactly one, which is what keeps a share bar
//! honest. Stem classes are a union-find partition for the same reason. A
//! group is named by its lemma, or for a stem class by its base form (of the
//! members at least a twentieth as frequent as the commonest, the one that
//! begins the most others, then the shortest, then the commonest) -- always a
//! spelling that occurs, never a stem. That name is also the key a search
//! takes, `t.N.aligned.rendering_group=send`, and any member names the same
//! group. `Artifacts::rendering_key` is the one function the profile and the
//! search both go through, so a group's count is a search's token count.

#[cfg(test)]
use crate::collections::HashSet;
use crate::collections::{HashMap, StrTable};
use std::borrow::Cow;
use std::sync::Arc;

use super::align::AlignIndex;
use super::docs::DocsIndex;
use super::lemmas::LemmaTable;
use super::surfaces::SurfaceTable;

/// Languages that inflect by prefix, where a shared stem is a shared ending.
const PREFIXING: [&str; 3] = ["swa", "nya", "sna"];
/// A lemma is a main rendering target of a form when it is among this many
/// of the lemmas the form renders most...
const MAIN_TARGETS: usize = 3;
/// ...and accounts for at least this share of the form's aligned
/// occurrences, in hundredths.
const SPECIFIC_PERCENT: u32 = 2;
/// A form owning less than this fraction of what it is aligned to is a
/// function word: it accompanies, and never translates.
const OWNED_MIN_TENTHS: u32 = 1;
/// Unseen uses a form is credited with when its specificity to a lemma is
/// judged, so a handful of chance alignments of a rare word count for little.
const PRIOR_USES: u32 = 20;
/// A form is a candidate for naming its stem class from this fraction of the
/// commonest member's frequency.
const LABEL_FRACTION: u32 = 20;
/// Two words are a unit when they stand together at least this often...
const UNIT_MIN: u32 = 3;
/// ...and in at least this share of one of them's occurrences, in hundredths.
const UNIT_PERCENT: u32 = 33;
/// Parts of speech tried for a lemma after the rendered word's own, in this order.
const POS_ORDER: [char; 4] = ['v', 'n', 'a', 'r'];
/// A core word that stands on its own as a rendering in at least this share
/// of its renderings (in hundredths) is a word in its own right, and its
/// companions fold into it; below it, the phrase is the unit.
const STANDS_ALONE_PERCENT: u32 = 20;

/// What a form's aligned uses render, as classes of the original word's part
/// of speech: noun (with proper nouns), verb, adjective, adverb, numeral,
/// and the function words (article, prepositions, conjunctions, pronouns,
/// negation, particles, interjections, interrogatives).
const CLASS_N: usize = 0;
const CLASS_V: usize = 1;
const CLASS_A: usize = 2;
const CLASS_R: usize = 3;
const CLASS_NUM: usize = 4;
const CLASS_FUNCTION: usize = 5;

fn class_of_pos(value: &str) -> usize {
    match value {
        "noun" | "nmpr" => CLASS_N,
        "verb" => CLASS_V,
        "adj" => CLASS_A,
        "adv" => CLASS_R,
        "num" => CLASS_NUM,
        _ => CLASS_FUNCTION,
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FormStats {
    /// Aligned tokens spelt so.
    freq: u32,
    /// Alignments the form owns (see the module notes), out of `freq`
    /// tokens' parents.
    owned: u32,
    /// Distinct original lemmas the form owns renderings of.
    lemmas: u32,
    /// Stem class.
    group: u32,
    /// Owned renderings by class of the original word.
    classes: [u32; 6],
    /// The most an owned noun, verb, adjective or numeral lemma accounts for.
    top_content: u32,
    /// Named an auxiliary by the language's table.
    auxiliary: bool,
}

impl FormStats {
    /// A function word: named one by the table; or owning less than a tenth
    /// of its alignments; or owning mostly the original's function words; or
    /// owning no content lemma worth a tenth of what it owns.
    fn is_function(&self) -> bool {
        if self.auxiliary {
            return true;
        }
        let parents: u32 = self.classes.iter().sum::<u32>().max(self.owned);
        if self.freq >= 20 && self.owned * 10 < self.freq * OWNED_MIN_TENTHS {
            return true;
        }
        parents > 0
            && (self.classes[CLASS_FUNCTION] * 2 >= parents || self.top_content * 10 < parents)
    }

    /// The part of speech the form usually renders, as a dictionary class.
    fn own_pos(&self) -> Option<char> {
        [
            (CLASS_N, 'n'),
            (CLASS_V, 'v'),
            (CLASS_A, 'a'),
            (CLASS_R, 'r'),
        ]
        .into_iter()
        .filter(|(class, _)| self.classes[*class] > 0)
        .max_by_key(|(class, _)| self.classes[*class])
        .map(|(_, pos)| pos)
    }

    /// Whether the word is part of what a phrase means, for grouping: not a
    /// function word, and not an adverb (which qualifies the phrase, "i
    /// always thank", rather than being part of the rendering).
    fn is_content(&self) -> bool {
        !self.is_function() && self.own_pos() != Some('r')
    }
}

#[derive(Default)]
struct EditionGroups {
    language: String,
    /// folded id -> its statistics and stem class
    forms: HashMap<u32, FormStats>,
    /// (folded id, lemma key) -> aligned tokens spelt so that render the lemma
    renders: HashMap<(u32, u16), u32>,
    /// stem class -> folded id of its base form
    canonical: Vec<u32>,
}

/// Collocations of one language: how often each content form occurs, and how
/// often two stand side by side.
#[derive(Default)]
struct Units {
    unigrams: HashMap<u32, u32>,
    bigrams: HashMap<(u32, u32), u32>,
}

impl Units {
    fn is_unit(&self, first: u32, second: u32) -> bool {
        let Some(&together) = self.bigrams.get(&(first, second)) else {
            return false;
        };
        let bound_to = |word: u32| {
            self.unigrams
                .get(&word)
                .is_some_and(|&n| together * 100 >= n * UNIT_PERCENT)
        };
        together >= UNIT_MIN && (bound_to(first) || bound_to(second))
    }
}

pub struct RenderingGroups {
    by_edition: HashMap<String, EditionGroups>,
    by_language: HashMap<String, Units>,
}

/// What is known of the occurrence a rendering renders: its identity key and
/// the part of speech its lemma is, as a dictionary class (n, v, a, r).
#[derive(Clone, Copy, Debug, Default)]
pub struct Rendered {
    pub lemma: Option<u16>,
    pub pos: Option<char>,
}

/// A rendering taken apart: its meaning-bearing words at their bases, and
/// which of them is the core.
struct Analysed {
    core: usize,
    bases: Vec<String>,
}

/// The grouping of one lemma's renderings in one edition: phrase -> key.
///
/// Only the phrases that go by another name are held, since `key` answers
/// any other with the phrase itself, and they are held end to end with each
/// distinct key once. As a map from `String` to `String` the groupings of
/// the 791 lemmas readers profiled in seven weeks were 3.3 million
/// allocations and 229 MB resident for 47 MB of text.
#[derive(Debug, Default)]
pub struct Grouping {
    phrases: StrTable,
    /// phrase id -> key id
    key_of: Vec<u32>,
    keys: StrTable,
}

impl Grouping {
    /// The key a rendering belongs to; the rendering itself when it was not
    /// among those the grouping was built from.
    pub fn key<'a>(&'a self, phrase: &'a str) -> &'a str {
        self.phrases
            .id(phrase)
            .and_then(|id| self.keys.get(*self.key_of.get(id as usize)?))
            .unwrap_or(phrase)
    }

    /// `phrase` goes by `key`; said twice, the later stands.
    fn set(&mut self, phrase: &str, key: &str) {
        let known = self.phrases.id(phrase);
        if known.is_none() && phrase == key {
            return;
        }
        let key = self.keys.insert(key);
        match known {
            Some(id) => self.key_of[id as usize] = key,
            None => {
                self.phrases.insert(phrase);
                self.key_of.push(key);
            }
        }
    }

    /// Whether every phrase goes by itself.
    fn is_empty(&self) -> bool {
        self.phrases.len() == 0
    }

    fn shrink_to_fit(&mut self) {
        self.phrases.shrink_to_fit();
        self.key_of.shrink_to_fit();
        self.keys.shrink_to_fit();
    }

    /// The heap this holds, in bytes.
    pub fn heap_bytes(&self) -> usize {
        self.phrases.heap_bytes() + 4 * self.key_of.capacity() + self.keys.heap_bytes()
    }
}

/// A lemma's groupings in the editions that render it. One walk of the
/// lemma's occurrences works them all out, so they are kept and dropped
/// together.
struct LemmaGroupings {
    by_edition: HashMap<String, Arc<Grouping>>,
    bytes: usize,
    /// When it was last asked for, by the cache's count of askings.
    used: u64,
}

/// What a grouping costs beside its own heap: itself behind its `Arc`, its
/// place in the map, and the allocator's share of each allocation.
const GROUPING_OVERHEAD: usize = std::mem::size_of::<Grouping>() + 160;

/// Groupings already worked out, by lemma: a profile asks for each edition's
/// in turn, a search for the same one at every word it tests, and the
/// searches launched from a profile for the ones it showed.
///
/// It is bounded by what it holds, not by how many: one lemma's groupings
/// run from a few hundred bytes to several megabytes, and a bound of 20,000
/// groupings let the cache reach 229 MB on what readers profiled in seven
/// weeks. When it is over, the lemmas asked for longest ago go.
#[derive(Default)]
pub struct GroupingCache {
    lemmas: HashMap<u16, LemmaGroupings>,
    bytes: usize,
    asked: u64,
    /// What an edition that renders none of a lemma's occurrences has.
    none: Arc<Grouping>,
}

impl GroupingCache {
    /// A lemma's grouping in `edition`, if the lemma's have been worked out.
    pub fn get(&mut self, key: u16, edition: &str) -> Option<Arc<Grouping>> {
        let lemma = self.lemmas.get_mut(&key)?;
        self.asked += 1;
        lemma.used = self.asked;
        Some(Arc::clone(
            lemma.by_edition.get(edition).unwrap_or(&self.none),
        ))
    }

    /// Keep a lemma's groupings, one for each edition that renders it, and
    /// drop the lemmas asked for longest ago until the cache holds at most
    /// `budget` bytes. The lemma just kept stays however large it is, since
    /// the request that worked it out is about to ask for it again.
    pub fn insert(
        &mut self,
        key: u16,
        mut by_edition: HashMap<String, Arc<Grouping>>,
        budget: usize,
    ) {
        // An edition whose every phrase goes by itself is answered as one
        // that renders nothing is.
        by_edition.retain(|_, grouping| !grouping.is_empty());
        by_edition.shrink_to_fit();
        let bytes = by_edition
            .iter()
            .map(|(edition, grouping)| edition.len() + grouping.heap_bytes() + GROUPING_OVERHEAD)
            .sum::<usize>();
        self.asked += 1;
        let kept = LemmaGroupings {
            by_edition,
            bytes,
            used: self.asked,
        };
        if let Some(replaced) = self.lemmas.insert(key, kept) {
            self.bytes -= replaced.bytes;
        }
        self.bytes += bytes;
        while self.bytes > budget {
            let oldest = self
                .lemmas
                .iter()
                .filter(|(other, _)| **other != key)
                .min_by_key(|(_, lemma)| lemma.used)
                .map(|(other, _)| *other);
            let Some(gone) = oldest.and_then(|other| self.lemmas.remove(&other)) else {
                break;
            };
            self.bytes -= gone.bytes;
        }
    }

    /// How many lemmas are held, and in how many bytes.
    pub fn size(&self) -> (usize, usize) {
        (self.lemmas.len(), self.bytes)
    }
}

/// What `RenderingGroups::explain` says of a form: the alignments it owns, the
/// distinct lemmas it renders, its stem class's label, and its renderings as
/// (lemma key, count), most first.
#[cfg(test)]
type FormExplanation<'a> = (u32, u32, &'a str, Vec<(u16, u32)>);

impl RenderingGroups {
    pub fn build(
        docs: &DocsIndex,
        align: &AlignIndex,
        surfaces: &SurfaceTable,
        lemmas_table: &LemmaTable,
    ) -> Self {
        let fi_key = docs.feature_index("lexeme_normalized");
        let fi_pos = docs.feature_index("part_of_speech");
        let languages: HashMap<&str, &str> = docs
            .meta
            .get("textual_editions")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some((
                            row.get("edition_slug")?.as_str()?,
                            row.get("language")?.as_str()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut by_edition: HashMap<String, EditionGroups> = HashMap::default();
        for (slug, lo, hi) in docs.editions() {
            if !align.renders_any_in(lo, hi) {
                continue;
            }
            let language = languages.get(slug).copied().unwrap_or("");
            let word_of = |token: u32| -> Option<u32> {
                surfaces
                    .token_folded_id(docs, token)
                    .filter(|f| surfaces.form(*f).is_some_and(|s| !s.is_empty()))
            };
            let key_of = |parent: u32| -> Option<u16> {
                let key = docs.token_feature_id(parent, fi_key?);
                (key != 0).then_some(key)
            };

            // Pass one: how often each form is aligned to each lemma, raw.
            let mut forms: HashMap<u32, FormStats> = HashMap::default();
            let mut raw: HashMap<(u32, u16), u32> = HashMap::default();
            for token in lo..hi {
                let parents = align.parents(token);
                if parents.is_empty() {
                    continue;
                }
                let Some(form) = word_of(token) else {
                    continue;
                };
                forms.entry(form).or_default().freq += 1;
                for parent in parents {
                    if let Some(key) = key_of(parent) {
                        *raw.entry((form, key)).or_default() += 1;
                    }
                }
            }
            if forms.is_empty() {
                continue;
            }

            // Pass two: each original word goes to the one word aligned to
            // it that renders its lemma most and most specifically (count
            // times share, so an "and" of fifteen thousand וְ outweighs the
            // "went" beside it), and only owned renderings are counted.
            let freqs: HashMap<u32, u32> = forms.iter().map(|(f, s)| (*f, s.freq)).collect();
            let weight = |form: u32, key: u16| -> u64 {
                let count = raw.get(&(form, key)).copied().unwrap_or(0) as u64;
                let freq = freqs.get(&form).copied().unwrap_or(0) as u64;
                count * count * 1000 / (freq + PRIOR_USES as u64)
            };
            let mut renders: HashMap<(u32, u16), u32> = HashMap::default();
            for token in lo..hi {
                let parents = align.parents(token);
                if parents.is_empty() {
                    continue;
                }
                let Some(form) = word_of(token) else {
                    continue;
                };
                for parent in parents {
                    let Some(key) = key_of(parent) else {
                        continue;
                    };
                    let owner = align
                        .children(parent)
                        .into_iter()
                        .filter(|child| *child >= lo && *child < hi)
                        .filter_map(|child| Some((child, word_of(child)?)))
                        .max_by_key(|(child, word)| (weight(*word, key), std::cmp::Reverse(*child)))
                        .map(|(child, _)| child);
                    if owner != Some(token) {
                        continue;
                    }
                    let stats = forms.get_mut(&form).expect("form counted");
                    stats.owned += 1;
                    if let Some(fi) = fi_pos {
                        let value = docs
                            .feature_value(fi, docs.token_feature_id(parent, fi))
                            .unwrap_or("");
                        stats.classes[class_of_pos(value)] += 1;
                    }
                    *renders.entry((form, key)).or_default() += 1;
                }
            }

            // Each form's promiscuity and strongest content lemma, and the
            // forms for which each lemma is a main rendering target.
            let mut key_class: HashMap<u16, usize> = HashMap::default();
            if let (Some(fi_p), Some(fi_k)) = (fi_pos, fi_key) {
                for token in lo..hi {
                    for parent in align.parents(token) {
                        let key = docs.token_feature_id(parent, fi_k);
                        if key != 0 {
                            key_class.entry(key).or_insert_with(|| {
                                class_of_pos(
                                    docs.feature_value(fi_p, docs.token_feature_id(parent, fi_p))
                                        .unwrap_or(""),
                                )
                            });
                        }
                    }
                }
            }
            let mut targets: HashMap<u32, Vec<(u32, u16)>> = HashMap::default();
            for (&(form, key), &count) in &renders {
                let stats = forms.get_mut(&form).expect("form counted");
                stats.lemmas += 1;
                if matches!(
                    key_class.get(&key).copied().unwrap_or(CLASS_N),
                    CLASS_N | CLASS_V | CLASS_A | CLASS_NUM
                ) {
                    stats.top_content = stats.top_content.max(count);
                }
                targets.entry(form).or_default().push((count, key));
            }
            for (form, stats) in forms.iter_mut() {
                if let Some(word) = surfaces.form(*form) {
                    stats.auxiliary = lemmas_table.is_auxiliary(language, word);
                }
            }
            let mut forms_of_lemma: HashMap<u16, Vec<u32>> = HashMap::default();
            for (form, mut lemmas) in targets {
                if forms[&form].is_function() {
                    continue;
                }
                lemmas.sort_unstable_by(|a, b| b.cmp(a));
                let freq = forms[&form].freq;
                for (count, key) in lemmas.into_iter().take(MAIN_TARGETS) {
                    if count * 100 >= freq * SPECIFIC_PERCENT {
                        forms_of_lemma.entry(key).or_default().push(form);
                    }
                }
            }

            // Union-find over the edition's forms, joined where a shared lemma
            // and a shared stem say two spellings are one word.
            // In id order, so classes and their base forms come out the same
            // whatever order the map holds them in.
            let mut ids: Vec<u32> = forms.keys().copied().collect();
            ids.sort_unstable();
            let index: HashMap<u32, usize> = ids.iter().enumerate().map(|(i, f)| (*f, i)).collect();
            let mut parent: Vec<usize> = (0..ids.len()).collect();
            fn find(parent: &mut [usize], mut i: usize) -> usize {
                while parent[i] != i {
                    parent[i] = parent[parent[i]];
                    i = parent[i];
                }
                i
            }
            let prefixing = PREFIXING.contains(&language);
            for siblings in forms_of_lemma.values() {
                for (n, a) in siblings.iter().enumerate() {
                    for b in &siblings[n + 1..] {
                        let (Some(fa), Some(fb)) = (surfaces.form(*a), surfaces.form(*b)) else {
                            continue;
                        };
                        if same_word(fa, fb, prefixing) {
                            let (ra, rb) =
                                (find(&mut parent, index[a]), find(&mut parent, index[b]));
                            if ra != rb {
                                parent[ra] = rb;
                            }
                        }
                    }
                }
            }

            // Stem classes, each named by its base form.
            let mut group_of_root: HashMap<usize, u32> = HashMap::default();
            let mut members: Vec<Vec<u32>> = Vec::new();
            for (i, form) in ids.iter().enumerate() {
                let root = find(&mut parent, i);
                let group = *group_of_root.entry(root).or_insert_with(|| {
                    members.push(Vec::new());
                    members.len() as u32 - 1
                });
                members[group as usize].push(*form);
                forms.get_mut(form).expect("form counted").group = group;
            }
            let canonical = members
                .iter()
                .map(|group| {
                    let top = group.iter().map(|f| forms[f].freq).max().unwrap_or(0);
                    let spelt: Vec<&str> = group.iter().filter_map(|f| surfaces.form(*f)).collect();
                    *group
                        .iter()
                        .filter(|f| forms[f].freq * LABEL_FRACTION >= top)
                        .min_by_key(|f| {
                            let form = surfaces.form(**f).unwrap_or_default();
                            let begins = spelt
                                .iter()
                                .filter(|other| **other != form && other.starts_with(form))
                                .count();
                            (
                                std::cmp::Reverse(begins),
                                form.chars().count(),
                                std::cmp::Reverse(forms[f].freq),
                            )
                        })
                        .expect("a group has members")
                })
                .collect();
            by_edition.insert(
                slug.to_string(),
                EditionGroups {
                    language: language.to_string(),
                    forms,
                    renders,
                    canonical,
                },
            );
        }

        // Collocations, per language, over the editions with alignment: how
        // often each content form occurs and how often two are neighbours in
        // one verse. Function words (by promiscuity) take no part.
        let mut by_language: HashMap<String, Units> = HashMap::default();
        for (slug, lo, hi) in docs.editions() {
            let Some(groups) = by_edition.get(slug) else {
                continue;
            };
            let content = |form: u32| groups.forms.get(&form).is_none_or(|s| !s.is_function());
            let units = by_language.entry(groups.language.clone()).or_default();
            let mut previous: Option<(u32, u32)> = None;
            for token in lo..hi {
                let unit = docs.token_unit(token);
                let form = surfaces
                    .token_folded_id(docs, token)
                    .filter(|f| surfaces.form(*f).is_some_and(|s| !s.is_empty()) && content(*f));
                if let (Some(form), Some(unit)) = (form, unit) {
                    *units.unigrams.entry(form).or_default() += 1;
                    if let Some((prev_form, prev_unit)) = previous {
                        if prev_unit == unit {
                            *units.bigrams.entry((prev_form, form)).or_default() += 1;
                        }
                    }
                }
                previous = form.zip(unit);
            }
        }
        Self {
            by_edition,
            by_language,
        }
    }

    /// Editions with groups.
    pub fn edition_count(&self) -> usize {
        self.by_edition.len()
    }

    /// Whether two neighbouring words of an edition's text are one unit.
    pub fn is_unit(
        &self,
        surfaces: &SurfaceTable,
        edition: &str,
        first: &str,
        second: &str,
    ) -> bool {
        let Some(groups) = self.by_edition.get(edition) else {
            return false;
        };
        let Some(units) = self.by_language.get(&groups.language) else {
            return false;
        };
        match (surfaces.folded_id(first), surfaces.folded_id(second)) {
            (Some(a), Some(b)) => units.is_unit(a, b),
            _ => false,
        }
    }

    /// One rendering taken apart: its words that carry meaning, each at its
    /// base (lemma, or stem-class base form, or itself), with the core --
    /// the word most specific to the rendered lemma -- marked. `None` when
    /// no word of it is known in the edition.
    fn analyse(
        &self,
        surfaces: &SurfaceTable,
        lemmas: &LemmaTable,
        edition: &str,
        phrase: &str,
        rendered: Rendered,
    ) -> Option<Analysed> {
        let groups = self.by_edition.get(edition)?;
        let words: Vec<&str> = phrase.split(' ').filter(|w| !w.is_empty()).collect();
        let stats_of = |word: &str| surfaces.folded_id(word).and_then(|f| groups.forms.get(&f));
        let stem_base = |word: &str| -> Option<&str> {
            stats_of(word).and_then(|stats| surfaces.form(groups.canonical[stats.group as usize]))
        };
        // The words a phrase means by: not function words, not adverbs --
        // by what the alignment says a word renders, and by what the
        // dictionary knows it as (only an adverb: "always"). A phrase with
        // none keeps its non-function words, then all its words.
        let mut content: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| {
                stats_of(w).is_none_or(FormStats::is_content)
                    && !lemmas.only_adverb(&groups.language, w)
            })
            .collect();
        if content.is_empty() {
            content = words
                .iter()
                .copied()
                .filter(|w| stats_of(w).is_none_or(|s| !s.is_function()))
                .collect();
        }
        if content.is_empty() {
            content = words.clone();
        }
        // A word brought to what it is a form of: its dictionary lemma, as
        // the part of speech preferred, then the one the word itself usually
        // renders, then any. A dictionary that only gives the word back (the
        // plural "judges" is also a book of the Bible) yields to the
        // alignment's stem class when that names another form of the word
        // the dictionary also knows ("judge"). Where the language has a
        // dictionary, a word it does not know is left as it is -- a name, a
        // compound, a rare word -- rather than handed to the stem classes,
        // whose chains would fold "facedown" into "face" through "faced".
        // Where it has none, the stem class's base form stands in.
        let dictionary = lemmas.covers(&groups.language);
        let base = |word: &str, preferred: Option<char>| -> String {
            let own = stats_of(word).and_then(FormStats::own_pos);
            let mut tried: Vec<char> = preferred.into_iter().chain(own).collect();
            tried.extend(POS_ORDER);
            if let Some(lemma) = lemmas.lemma_preferring(&groups.language, word, None, &tried) {
                if lemma == word {
                    if let Some(stem) = stem_base(word).filter(|stem| *stem != word) {
                        if lemmas.lemmas(&groups.language, word).contains(&stem) {
                            return stem.to_string();
                        }
                    }
                }
                return lemma.to_string();
            }
            if dictionary {
                return word.to_string();
            }
            stem_base(word).unwrap_or(word).to_string()
        };
        // The core: the word most specific to the rendered lemma, ranked so
        // that the smallest tuple wins -- specificity descending (negated
        // per-mille), then promiscuity and frequency ascending.
        let mut core: Option<((i64, u32, u32), usize)> = None;
        for (i, word) in content.iter().enumerate() {
            let Some(stats) = stats_of(word) else {
                continue;
            };
            let form = surfaces.folded_id(word).expect("stats found by folded id");
            let specific = rendered
                .lemma
                .and_then(|key| groups.renders.get(&(form, key)))
                .map_or(0, |count| {
                    (*count as i64 * 1000) / (stats.freq + PRIOR_USES) as i64
                });
            let rank = (-specific, stats.lemmas, stats.freq);
            if core.is_none_or(|(best, _)| rank < best) {
                core = Some((rank, i));
            }
        }
        let core = core.map(|(_, i)| i).unwrap_or(0);
        // The rendered word's part of speech steers only the core word (the
        // verb πίπτω makes "fell" *fall*); the words around it go by what
        // they themselves usually render ("giving" the verb נתן, so *give*;
        // "ground" the noun אֶרֶץ, so *ground*, not *grind*).
        let bases: Vec<String> = content
            .iter()
            .enumerate()
            .map(|(i, w)| base(w, if i == core { rendered.pos } else { None }))
            .collect();
        Some(Analysed { core, bases })
    }

    /// How one lemma's renderings in one edition group, from all of them at
    /// once with their counts: whether a core word stands alone often enough
    /// to be a word in its own right is a fact about the set. Each phrase
    /// comes with what its occurrences render -- the lemma the edition's
    /// words are actually aligned to (for a Septuagint word, the Hebrew
    /// behind it) and the part of speech -- which is what picks its core
    /// word. The result answers for every phrase given and, as a fallback,
    /// for any other.
    pub fn grouping(
        &self,
        surfaces: &SurfaceTable,
        lemmas: &LemmaTable,
        edition: &str,
        phrases: &[(&str, u32, Rendered)],
    ) -> Grouping {
        let analysed: Vec<(usize, Option<Analysed>)> = phrases
            .iter()
            .enumerate()
            .map(|(i, (phrase, _, rendered))| {
                (
                    i,
                    self.analyse(surfaces, lemmas, edition, phrase, *rendered),
                )
            })
            .collect();
        // Per core base: renderings where it stands alone, and all its renderings.
        let mut alone: HashMap<&str, u32> = HashMap::default();
        let mut total: HashMap<&str, u32> = HashMap::default();
        for (i, a) in &analysed {
            let Some(a) = a else { continue };
            let count = phrases[*i].1;
            let core = a.bases[a.core].as_str();
            *total.entry(core).or_default() += count;
            if a.bases.len() == 1 {
                *alone.entry(core).or_default() += count;
            }
        }
        let mut grouping = Grouping::default();
        for (i, a) in &analysed {
            let phrase = phrases[*i].0;
            let Some(a) = a else {
                grouping.set(phrase, phrase);
                continue;
            };
            let core = a.bases[a.core].as_str();
            let stands_alone = alone.get(core).copied().unwrap_or(0) * 100
                >= total.get(core).copied().unwrap_or(1) * STANDS_ALONE_PERCENT;
            if a.bases.len() == 1 || stands_alone {
                grouping.set(phrase, core);
            } else {
                grouping.set(phrase, &a.bases.join(" "));
            }
        }
        grouping.shrink_to_fit();
        grouping
    }

    /// What a reader sees for a group: the key itself when it is one word (a
    /// lemma, *send*); else, of the group's renderings with the function
    /// words at their edges trimmed, the one that *is* the key ("the deep
    /// sea" for *deep sea*) when there is one, otherwise the commonest ("and
    /// gave thanks" reads "gave thanks") -- a phrase that occurs, where the
    /// key ("give thank") is an identity. `variants` come commonest first.
    pub fn label_for(
        &self,
        surfaces: &SurfaceTable,
        edition: &str,
        key: &str,
        variants: &[&str],
    ) -> String {
        if !key.contains(' ') {
            return key.to_string();
        }
        let Some(groups) = self.by_edition.get(edition) else {
            return variants.first().map_or(key, |v| v).to_string();
        };
        let is_function = |word: &&str| {
            surfaces
                .folded_id(word)
                .and_then(|f| groups.forms.get(&f))
                .is_some_and(FormStats::is_function)
        };
        let trimmed = |variant: &str| -> String {
            let words: Vec<&str> = variant.split(' ').filter(|w| !w.is_empty()).collect();
            let start = words.iter().position(|w| !is_function(w));
            let end = words.iter().rposition(|w| !is_function(w));
            match (start, end) {
                (Some(start), Some(end)) if start <= end => words[start..=end].join(" "),
                _ => variant.to_string(),
            }
        };
        let candidates: Vec<String> = variants.iter().map(|v| trimmed(v)).collect();
        candidates
            .iter()
            .find(|c| c.as_str() == key)
            .or(candidates.first())
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    /// Every key a form or phrase named in a request may stand for, so a
    /// request may name a group by any member: "sent" for *send*, "falling"
    /// for *fall*, "sent messengers" for *send messenger*.
    pub fn keys_named_by<'a>(
        &'a self,
        surfaces: &'a SurfaceTable,
        lemmas: &'a LemmaTable,
        edition: &str,
        member: &'a str,
    ) -> Vec<Cow<'a, str>> {
        let mut out: Vec<Cow<'a, str>> = vec![Cow::Borrowed(member)];
        let Some(groups) = self.by_edition.get(edition) else {
            return out;
        };
        let dictionary = lemmas.covers(&groups.language);
        let stem_base = |w: &'a str| -> &'a str {
            if dictionary {
                return w;
            }
            surfaces
                .folded_id(w)
                .and_then(|f| groups.forms.get(&f))
                .and_then(|stats| surfaces.form(groups.canonical[stats.group as usize]))
                .unwrap_or(w)
        };
        let words: Vec<&'a str> = member.split(' ').filter(|w| !w.is_empty()).collect();
        if words.len() > 1 {
            let key = words
                .iter()
                .map(|w| {
                    let own = surfaces
                        .folded_id(w)
                        .and_then(|f| groups.forms.get(&f))
                        .and_then(FormStats::own_pos);
                    lemmas
                        .lemma_preferring(&groups.language, w, own, &POS_ORDER)
                        .unwrap_or_else(|| stem_base(w))
                })
                .collect::<Vec<_>>()
                .join(" ");
            out.push(Cow::Owned(key));
            out.sort();
            out.dedup();
            return out;
        }
        for lemma in lemmas.lemmas(&groups.language, member) {
            out.push(Cow::Borrowed(lemma));
        }
        out.push(Cow::Borrowed(stem_base(member)));
        out.sort();
        out.dedup();
        out
    }

    /// Calibration: how many aligned forms an edition has, how many distinct
    /// lemmas they render, and the forms ranked by promiscuity, most first.
    #[doc(hidden)]
    #[cfg(test)]
    pub fn promiscuity_profile<'a>(
        &self,
        surfaces: &'a SurfaceTable,
        edition: &str,
    ) -> (usize, usize, Vec<(&'a str, u32)>) {
        let Some(groups) = self.by_edition.get(edition) else {
            return (0, 0, Vec::new());
        };
        let lemmas: HashSet<u16> = groups.renders.keys().map(|(_, key)| *key).collect();
        let mut ranked: Vec<(&str, u32)> = groups
            .forms
            .iter()
            .filter_map(|(f, stats)| Some((surfaces.form(*f)?, stats.lemmas)))
            .collect();
        ranked.sort_by_key(|a| std::cmp::Reverse(a.1));
        (groups.forms.len(), lemmas.len(), ranked)
    }

    /// One form's statistics in an edition -- aligned tokens, distinct lemmas
    /// rendered, stem class label -- for calibration and diagnosis.
    #[doc(hidden)]
    #[cfg(test)]
    pub fn explain<'a>(
        &self,
        surfaces: &'a SurfaceTable,
        edition: &str,
        form: &str,
    ) -> Option<FormExplanation<'a>> {
        let groups = self.by_edition.get(edition)?;
        let id = surfaces.folded_id(form)?;
        let stats = groups.forms.get(&id)?;
        let mut renders: Vec<(u16, u32)> = groups
            .renders
            .iter()
            .filter(|((f, _), _)| *f == id)
            .map(|((_, key), count)| (*key, *count))
            .collect();
        renders.sort_by_key(|a| std::cmp::Reverse(a.1));
        Some((
            stats.owned,
            stats.lemmas,
            surfaces.form(groups.canonical[stats.group as usize])?,
            renders,
        ))
    }
}

/// Whether two forms are one word inflected regularly: a stem long enough to
/// mean something shared, with only a short ending (or, in a prefixing
/// language, a short beginning) apart on either side.
fn same_word(a: &str, b: &str, prefixing: bool) -> bool {
    if a == b {
        return true;
    }
    let (len_a, len_b) = (a.chars().count(), b.chars().count());
    let shared = if prefixing {
        a.chars()
            .rev()
            .zip(b.chars().rev())
            .take_while(|(x, y)| x == y)
            .count()
    } else {
        a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
    };
    let shorter = len_a.min(len_b);
    let leftover = if prefixing { 4 } else { 3 };
    (shared >= 4 || (shared >= 3 && shared == shorter))
        && len_a - shared <= leftover
        && len_b - shared <= leftover
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grouping(pairs: &[(&str, &str)]) -> Arc<Grouping> {
        let mut grouping = Grouping::default();
        for (phrase, key) in pairs {
            grouping.set(phrase, key);
        }
        grouping.shrink_to_fit();
        Arc::new(grouping)
    }

    #[test]
    fn a_grouping_answers_for_every_phrase() {
        let said = grouping(&[
            ("he said", "say"),
            ("said", "say"),
            ("say", "say"),
            ("went up", "go up"),
            ("spoke", "speak"),
            ("spoke", "say"),
        ]);
        assert_eq!(said.key("he said"), "say");
        assert_eq!(said.key("said"), "say");
        // A phrase that goes by itself is not held, and neither is one never given.
        assert_eq!(said.key("say"), "say");
        assert_eq!(said.key("answered"), "answered");
        assert_eq!(said.key("went up"), "go up");
        // Said twice, the later stands.
        assert_eq!(said.key("spoke"), "say");
        assert_eq!(said.phrases.len(), 4);
        assert_eq!(said.keys.len(), 3);
        assert!(!said.is_empty());

        let back = grouping(&[("spoke", "speak"), ("spoke", "spoke")]);
        assert_eq!(back.key("spoke"), "spoke");
        let itself = grouping(&[("say", "say"), ("go", "go")]);
        assert!(itself.is_empty());
        assert_eq!(itself.heap_bytes(), 0);
        assert_eq!(itself.key("say"), "say");
    }

    #[test]
    fn the_cache_drops_the_lemmas_asked_for_longest_ago() {
        let lemma = |n: usize| -> HashMap<String, Arc<Grouping>> {
            [
                (
                    "bible.bsb".to_string(),
                    grouping(&[(&format!("said {n}"), "say")]),
                ),
                ("bible.net".to_string(), grouping(&[("go", "go")])),
            ]
            .into_iter()
            .collect()
        };
        let mut cache = GroupingCache::default();
        cache.insert(1, lemma(1), usize::MAX);
        let (_, one) = cache.size();
        assert!(one > 0);
        // Its edition, an edition whose phrases all go by themselves, and one
        // that renders nothing; and a lemma not worked out.
        assert_eq!(cache.get(1, "bible.bsb").unwrap().key("said 1"), "say");
        assert_eq!(cache.get(1, "bible.net").unwrap().key("go"), "go");
        assert_eq!(cache.get(1, "bible.ult").unwrap().key("said 1"), "said 1");
        assert!(cache.get(2, "bible.bsb").is_none());

        // Room for three: the fourth pushes out the one asked for longest ago,
        // which is 2, since 1 was asked for after 2 and 3 were kept.
        let budget = one * 3 + one / 2;
        cache.insert(2, lemma(2), budget);
        cache.insert(3, lemma(3), budget);
        assert!(cache.get(1, "bible.bsb").is_some());
        cache.insert(4, lemma(4), budget);
        assert_eq!(cache.size(), (3, one * 3));
        assert!(cache.get(2, "bible.bsb").is_none());
        assert!(cache.get(1, "bible.bsb").is_some());
        assert!(cache.get(3, "bible.bsb").is_some());
        assert!(cache.get(4, "bible.bsb").is_some());

        // Kept again, a lemma is counted once.
        cache.insert(4, lemma(4), budget);
        assert_eq!(cache.size(), (3, one * 3));
        // One too large for the cache is still kept, alone: the request that
        // worked it out asks for it again at once.
        cache.insert(5, lemma(5), one / 2);
        assert_eq!(cache.size(), (1, one));
        assert!(cache.get(5, "bible.bsb").is_some());
    }

    #[test]
    fn inflections_merge_and_other_words_do_not() {
        for (a, b) in [
            ("fall", "falling"),
            ("falls", "fallen"),
            ("say", "says"),
            ("say", "saying"),
            ("reply", "replied"),
            ("answer", "answered"),
        ] {
            assert!(same_word(a, b, false), "{a} ~ {b}");
        }
        for (a, b) in [
            ("fall", "fell"),
            ("said", "say"),
            ("down", "downcast"),
            ("command", "commandment"),
            ("he", "her"),
            ("spoke", "speak"),
        ] {
            assert!(!same_word(a, b, false), "{a} !~ {b}");
        }
    }

    #[test]
    fn prefixing_languages_share_an_ending() {
        assert!(same_word("alisema", "wakasema", true));
        assert!(same_word("sema", "akasema", true));
        assert!(!same_word("alisema", "alikuja", true));
        // The same pair under the default rule is two words, which is the point of the switch.
        assert!(!same_word("alisema", "wakasema", false));
    }

    #[test]
    fn a_unit_is_bound_on_at_least_one_side() {
        let mut units = Units::default();
        // "news" occurs 10 times, 9 of them after "good"; "good" occurs 200 times.
        units.unigrams.insert(1, 200);
        units.unigrams.insert(2, 10);
        units.bigrams.insert((1, 2), 9);
        assert!(units.is_unit(1, 2));
        assert!(!units.is_unit(2, 1));
        // "he said": frequent together, but neither is bound to the other.
        units.unigrams.insert(3, 5000);
        units.unigrams.insert(4, 3000);
        units.bigrams.insert((3, 4), 400);
        assert!(!units.is_unit(3, 4));
        // Too rare to be sure.
        units.unigrams.insert(5, 2);
        units.unigrams.insert(6, 2);
        units.bigrams.insert((5, 6), 2);
        assert!(!units.is_unit(5, 6));
    }
}
