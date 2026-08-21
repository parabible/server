//! Check the mapped store's primitives against the compiled artifacts.
//!
//! Everything asserted here is cross-checked between two independent artifact
//! files, so a compiler bug that touched only one of them shows up. The
//! end-to-end check that the mapped index answers queries identically to the
//! database-backed one is the server differential, not this.
//!
//! Usage: cargo run --release --example verify_mapped -- <artifact-dir>

use std::path::PathBuf;

use parabible_search_index::mapped::MappedIndex;
use parabible_search_index::ScopeKind;

const SCOPES: [ScopeKind; 5] = [
    ScopeKind::Phrase,
    ScopeKind::Clause,
    ScopeKind::Sentence,
    ScopeKind::Verse,
    ScopeKind::Parallel,
];

fn main() {
    let dir: PathBuf = std::env::args()
        .nth(1)
        .expect("usage: verify_mapped <artifact-dir>")
        .into();
    let index = MappedIndex::open(&dir).expect("opening artifacts");

    let tokens = index.token_count();
    println!(
        "opened: {tokens} tokens, {} editions, {} text units",
        index.edition_count() - 1,
        index.text_unit_count() - 1
    );

    let mut failures = 0;
    let mut check = |ok: bool, what: &str| {
        if !ok {
            failures += 1;
            println!("  FAIL {what}");
        }
    };

    // Every token resolves to an edition, a local id and a text unit.
    let step = (tokens / 20_000).max(1);
    let mut sampled = 0;
    for uuid in (0..tokens).step_by(step as usize) {
        sampled += 1;
        if index.token_edition(uuid).is_none() {
            check(false, &format!("token {uuid} has no edition"));
            break;
        }
        if index.token_text_unit(uuid).is_none() {
            check(false, &format!("token {uuid} has no text unit"));
            break;
        }
        if index.token_key(uuid).is_none() {
            check(false, &format!("token {uuid} has no key"));
            break;
        }
    }
    println!("token identity: {sampled} sampled");

    // The edition ranges must tile [0, tokens) exactly.
    let union: u64 = (1..index.edition_count())
        .map(|i| index.edition_tokens(edition(i)).len())
        .sum();
    check(
        union == tokens as u64,
        &format!("edition token ranges cover {union}, expected {tokens}"),
    );
    println!("edition ranges: cover {union} tokens");

    // A scope's own segments must agree with the token -> scope array, and its
    // text units must be exactly those of its member tokens.
    for scope in SCOPES {
        let capacity = index.scope_capacity(scope);
        let step = (capacity / 3_000).max(1);
        let mut checked = 0;
        // Parallel is indexed by slug id, and a slug from a text-only edition
        // legitimately has no tokens; id 0 is the reserved empty slot.
        let parallel = matches!(scope, ScopeKind::Parallel);
        let mut empty = 0;
        for id in (if parallel { 1 } else { 0 }..capacity).step_by(step) {
            let id = id as u32;
            let members = index.scope_tokens(scope, id);
            if members.is_empty() {
                if parallel {
                    empty += 1;
                    continue;
                }
                check(false, &format!("{scope:?} scope {id} has no tokens"));
                break;
            }
            for uuid in members.iter().take(64) {
                if index.token_scope(uuid, scope) != Some(id) {
                    check(
                        false,
                        &format!("{scope:?} scope {id} claims token {uuid}, which disagrees"),
                    );
                    break;
                }
            }
            let units = index.scope_text_units(scope, id);
            if units.is_empty() {
                check(false, &format!("{scope:?} scope {id} has no text units"));
                break;
            }
            if index.scope_edition(scope, id).is_none() {
                check(false, &format!("{scope:?} scope {id} has no edition"));
                break;
            }
            checked += 1;
        }
        println!("{scope:?}: {capacity} scopes, {checked} checked, {empty} token-less");
    }

    // Parallel scope is keyed by text unit, so a unit's tokens must be exactly
    // the tokens whose tok2unit names it. Derived from the independent array
    // rather than from the same segment lookup, or the check proves nothing.
    let mut compared = 0;
    let mut with_tokens = 0;
    let step = (index.text_unit_count() / 400).max(1);
    for id in (1..index.text_unit_count()).step_by(step) {
        let unit = text_unit(id);
        let via_segments = index.text_unit_tokens(unit);
        let via_tok2unit: std::collections::BTreeSet<u32> = (0..tokens)
            .filter(|&uuid| index.token_text_unit(uuid) == Some(unit))
            .collect();
        let via_segments: std::collections::BTreeSet<u32> = via_segments.iter().collect();
        if via_segments != via_tok2unit {
            check(
                false,
                &format!(
                    "text unit {id}: segments give {} tokens, tok2unit gives {}",
                    via_segments.len(),
                    via_tok2unit.len()
                ),
            );
            break;
        }
        if !via_segments.is_empty() {
            with_tokens += 1;
        }
        compared += 1;
    }
    println!("text unit / parallel scope: {compared} compared ({with_tokens} with tokens)");

    // Postings must be consistent with the token -> scope projection: every
    // scope in a scope posting must contain a token from the token posting.
    for (feature, value) in [
        ("part_of_speech", "noun"),
        ("part_of_speech", "verb"),
        ("lexeme", "λόγος"),
        ("lexeme", "דבר"),
    ] {
        let Some(token_hits) = index.feature_tokens(feature, value) else {
            println!("{feature}={value}: absent");
            continue;
        };
        for scope in SCOPES {
            let mut projected = std::collections::HashSet::new();
            for uuid in token_hits.iter() {
                if let Some(id) = index.token_scope(uuid, scope) {
                    projected.insert(id);
                }
            }
            let posted = index.feature_scopes(scope, feature, value);
            let posted_len = posted.as_ref().map(|b| b.len()).unwrap_or(0);
            check(
                posted_len as usize == projected.len(),
                &format!(
                    "{feature}={value} {scope:?}: posting has {posted_len} scopes, \
                     projection has {}",
                    projected.len()
                ),
            );
            if let Some(posted) = posted {
                for id in posted.iter() {
                    if !projected.contains(&id) {
                        check(
                            false,
                            &format!("{feature}={value} {scope:?}: scope {id} posted but absent"),
                        );
                        break;
                    }
                }
            }
        }
        println!(
            "{feature}={value}: {} tokens, postings agree with projection at all 5 scopes",
            token_hits.len()
        );
    }

    if failures == 0 {
        println!("\nok");
    } else {
        println!("\n{failures} failures");
        std::process::exit(1);
    }
}

fn edition(i: usize) -> parabible_search_index::EditionId {
    // The public constructor is deliberately absent; ids only ever come from a
    // lookup. Tests walk them densely, so go through the slug table.
    parabible_search_index::EditionId::from_raw(i as u16)
}

fn text_unit(i: usize) -> parabible_search_index::TextUnitId {
    parabible_search_index::TextUnitId::from_raw(i as u32)
}
