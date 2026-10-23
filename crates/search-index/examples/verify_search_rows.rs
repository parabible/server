//! Compare paginated mapped searches with independently grouped scope matches.
//! cargo run --release -p parabible-search-index --example verify_search_rows -- \
//!   ../data3/build/artifacts
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use parabible_search_index::{
    mapped::MappedIndex, EditionId, ScopeKind, SearchIndex, SearchQuery, SearchTerm, TextUnitId,
    TokenKey,
};

fn term(features: &[(&str, &str)]) -> SearchTerm {
    SearchTerm {
        features: features
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..SearchTerm::default()
    }
}

// Independent bipartite matcher: each query term needs a different token.
fn assign(
    slot: usize,
    candidates: &[Vec<u32>],
    owners: &mut HashMap<u32, usize>,
    visited: &mut HashSet<u32>,
) -> bool {
    for &token in &candidates[slot] {
        if !visited.insert(token) {
            continue;
        }
        if owners
            .get(&token)
            .copied()
            .is_none_or(|owner| assign(owner, candidates, owners, visited))
        {
            owners.insert(token, slot);
            return true;
        }
    }
    false
}

#[derive(Default)]
struct ExpectedRow {
    hot: HashSet<TokenKey>,
    warm: HashSet<TokenKey>,
    scope_count: usize,
}

fn verify(index: &SearchIndex, query: &SearchQuery, label: &str) {
    let mapped = index.mapped();
    let edition_tokens = index.tokens_of_editions(&query.editions);
    let range_tokens = query.range.as_ref().map(|range| index.token_mask(range));
    let terms: Vec<_> = query
        .terms
        .iter()
        .map(|term| {
            let mut tokens = edition_tokens.clone();
            for (key, value) in &term.features {
                tokens &= &index.feature_tokens(key, value).unwrap_or_default();
            }
            if let Some(mask) = &term.mask {
                tokens &= &mask.tokens;
            }
            if let Some(range) = &range_tokens {
                tokens &= range;
            }
            tokens
        })
        .collect();
    let seed = query.terms.iter().position(|t| !t.inverted).unwrap();
    let scopes: HashSet<_> = terms[seed]
        .iter()
        .filter_map(|uuid| mapped.token_scope(uuid, query.scope))
        .collect();
    let mut expected: BTreeMap<Vec<TextUnitId>, ExpectedRow> = BTreeMap::new();
    for scope in scopes {
        let mut members = mapped.scope_tokens(query.scope, scope);
        if let Some(range) = &range_tokens {
            members &= range;
        }
        if query
            .terms
            .iter()
            .zip(&terms)
            .any(|(term, tokens)| term.inverted && !members.is_disjoint(tokens))
        {
            continue;
        }
        let candidates: Vec<Vec<u32>> = query
            .terms
            .iter()
            .zip(&terms)
            .filter(|(term, _)| !term.inverted)
            .map(|(_, tokens)| (&members & tokens).iter().collect())
            .collect();
        let mut owners = HashMap::new();
        if !(0..candidates.len())
            .all(|slot| assign(slot, &candidates, &mut owners, &mut HashSet::new()))
        {
            continue;
        }
        let mut units = mapped.scope_text_units(query.scope, scope);
        if let Some(range) = &query.range {
            units.retain(|unit| range.contains(*unit));
        }
        if units.is_empty() {
            continue;
        }
        let row = expected.entry(units).or_default();
        row.scope_count += 1;
        for uuid in members {
            let key = mapped.token_key(uuid).unwrap();
            if query
                .terms
                .iter()
                .zip(&terms)
                .any(|(term, tokens)| !term.inverted && tokens.contains(uuid))
            {
                row.hot.insert(key);
            }
            if matches!(
                query.scope,
                ScopeKind::Phrase | ScopeKind::Clause | ScopeKind::Sentence
            ) {
                row.warm.insert(key);
            }
        }
    }
    for page in [0, 1, 5] {
        let mut paged = query.clone();
        paged.page = page;
        let output = index.search(&paged);
        assert_eq!(output.total, expected.len() as u64, "{label} total");
        assert_eq!(
            output.hits.len(),
            expected
                .len()
                .saturating_sub(page as usize * query.page_size as usize)
                .min(query.page_size as usize),
            "{label} page size"
        );
        for hit in output.hits {
            let row = expected.get(&hit.text_units).expect("unexpected row key");
            let hot: HashSet<_> = hit.hot_token_keys.iter().copied().collect();
            let warm: HashSet<_> = hit.warm_token_keys.iter().copied().collect();
            assert_eq!(hot.len(), hit.hot_token_keys.len(), "duplicate hot token");
            assert_eq!(
                warm.len(),
                hit.warm_token_keys.len(),
                "duplicate warm token"
            );
            assert_eq!(hot, row.hot, "{label} hot {:?}", hit.text_units);
            assert_eq!(warm, row.warm, "{label} warm {:?}", hit.text_units);
        }
    }
    println!(
        "{label}: {} grouped rows, {} qualifying scopes; pages 0, 1, 5 agree",
        expected.len(),
        expected.values().map(|row| row.scope_count).sum::<usize>()
    );
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("artifact directory required");
    let index = SearchIndex::from_artifacts(MappedIndex::open(Path::new(&dir)).unwrap());
    let bhsa = index.edition_id("bible.bhsa").unwrap();
    let greek = index.edition_id("bible.sblgnt").unwrap();
    let all: Vec<_> = (1..index.mapped().edition_count())
        .map(|id| EditionId::from_raw(id as u16))
        .collect();
    let mut inverted = term(&[("lexeme", "אֱלֹהִים")]);
    inverted.inverted = true;
    for (label, scope, editions, terms, range) in [
        (
            "elohim_bhsa",
            ScopeKind::Phrase,
            vec![bhsa],
            vec![term(&[("lexeme", "אֱלֹהִים")]), term(&[("lexeme", "הַ")])],
            None,
        ),
        (
            "elohim_all",
            ScopeKind::Phrase,
            all.clone(),
            vec![term(&[("lexeme", "אֱלֹהִים")]), term(&[("lexeme", "הַ")])],
            None,
        ),
        (
            "gen_41_32",
            ScopeKind::Phrase,
            vec![bhsa],
            vec![term(&[("lexeme", "אֱלֹהִים")]), term(&[("lexeme", "הַ")])],
            Some(index.text_unit_mask(["org.gen.41.32"])),
        ),
        (
            "inverted_phrase",
            ScopeKind::Phrase,
            vec![bhsa],
            vec![term(&[("lexeme", "דבר")]), inverted],
            None,
        ),
        (
            "repeated_phrase",
            ScopeKind::Phrase,
            vec![bhsa],
            vec![term(&[("number", "sg")]); 2],
            None,
        ),
        (
            "multi_feature",
            ScopeKind::Phrase,
            vec![greek],
            vec![term(&[
                ("part_of_speech", "noun"),
                ("case", "nom"),
                ("number", "sg"),
            ])],
            None,
        ),
        (
            "sentence_all",
            ScopeKind::Sentence,
            all.clone(),
            vec![
                term(&[("part_of_speech", "verb")]),
                term(&[("part_of_speech", "noun")]),
            ],
            None,
        ),
        (
            "verse_all",
            ScopeKind::Verse,
            all.clone(),
            vec![
                term(&[("part_of_speech", "verb")]),
                term(&[("part_of_speech", "noun")]),
            ],
            None,
        ),
        (
            "parallel_control",
            ScopeKind::Parallel,
            all,
            vec![term(&[("lexeme", "λόγος")])],
            None,
        ),
    ] {
        verify(
            &index,
            &SearchQuery {
                scope,
                primary_edition: editions[0],
                editions,
                terms,
                range,
                page: 0,
                page_size: 100,
                corpus_order: None,
            },
            label,
        );
    }
}
