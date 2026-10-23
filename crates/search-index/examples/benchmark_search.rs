//! Release-mode search benchmark against a fixed artifact snapshot.
//!
//! cargo run --release -p parabible-search-index --example benchmark_search -- \
//!   ../data3/build/artifacts 100
//! Optional third argument filters case names. Set SEARCH_BENCH_ALLOCATIONS=1
//! for a separate allocation measurement; timing runs leave accounting disabled.
//! With `--worker` instead of the iteration count, accept `case\tpage\tpage_size`
//! lines on stdin and emit one measured search per line. This lets a caller
//! alternate before/after searches closely, avoiding drift between long runs.
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use parabible_search_index::{
    mapped::MappedIndex, EditionId, ScopeKind, SearchIndex, SearchQuery, SearchTerm,
};

struct Allocator;
static COUNT: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNT.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(size, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, size)
    }
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn term(features: &[(&str, &str)]) -> SearchTerm {
    SearchTerm {
        features: features
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        ..SearchTerm::default()
    }
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let dir = args.get(1).expect("artifact directory required");
    let worker = args.get(2).is_some_and(|arg| arg == "--worker");
    let iterations: usize = if worker {
        1
    } else {
        args.get(2).map(|s| s.parse().unwrap()).unwrap_or(100)
    };
    assert!(iterations > 0);
    let filter = args.get(3).map(String::as_str).unwrap_or("");
    let index = SearchIndex::from_artifacts(MappedIndex::open(Path::new(dir)).unwrap());
    let edition = |s| index.edition_id(s).expect("benchmark edition missing");
    let hebrew = vec![edition("bible.bhsa")];
    let greek = vec![edition("bible.sblgnt")];
    let all: Vec<EditionId> = (1..index.mapped().edition_count())
        .map(|id| EditionId::from_raw(id as u16))
        .collect();
    let elohim = || vec![term(&[("lexeme", "אֱלֹהִים")]), term(&[("lexeme", "הַ")])];
    let pos = || {
        vec![
            term(&[("part_of_speech", "verb")]),
            term(&[("part_of_speech", "noun")]),
        ]
    };
    let mut inverted = term(&[("lexeme", "אֱלֹהִים")]);
    inverted.inverted = true;
    let cases = vec![
        ("elohim_phrase", ScopeKind::Phrase, hebrew.clone(), elohim()),
        (
            "elohim_phrase_all",
            ScopeKind::Phrase,
            all.clone(),
            elohim(),
        ),
        (
            "hebrew_phrase_broad",
            ScopeKind::Phrase,
            hebrew.clone(),
            vec![term(&[("number", "sg")])],
        ),
        (
            "hebrew_clause_broad",
            ScopeKind::Clause,
            hebrew.clone(),
            pos(),
        ),
        (
            "greek_sentence_broad",
            ScopeKind::Sentence,
            greek.clone(),
            pos(),
        ),
        ("sentence_all", ScopeKind::Sentence, all.clone(), pos()),
        (
            "phrase_all",
            ScopeKind::Phrase,
            all.clone(),
            vec![term(&[("part_of_speech", "noun")])],
        ),
        ("verse_all", ScopeKind::Verse, all.clone(), pos()),
        (
            "duplicate_terms",
            ScopeKind::Verse,
            vec![edition("bible.bhsa"), edition("bible.sblgnt")],
            vec![term(&[("number", "sg")]); 11],
        ),
        (
            "phrase_inverted",
            ScopeKind::Phrase,
            hebrew.clone(),
            vec![term(&[("lexeme", "דבר")]), inverted],
        ),
        (
            "multi_feature",
            ScopeKind::Phrase,
            greek.clone(),
            vec![term(&[
                ("part_of_speech", "noun"),
                ("case", "nom"),
                ("number", "sg"),
            ])],
        ),
        (
            "parallel_control",
            ScopeKind::Parallel,
            all.clone(),
            vec![term(&[("lexeme", "λόγος")])],
        ),
        (
            "empty_control",
            ScopeKind::Phrase,
            hebrew.clone(),
            vec![term(&[("lexeme", "not-a-lexeme")])],
        ),
    ];
    let measure_allocations = std::env::var_os("SEARCH_BENCH_ALLOCATIONS").is_some();
    if worker {
        println!("ready");
        std::io::stdout().flush().unwrap();
        for line in std::io::stdin().lock().lines() {
            let line = line.unwrap();
            let fields: Vec<_> = line.split('\t').collect();
            assert_eq!(fields.len(), 3, "expected case, page, page size");
            let (_, scope, editions, terms) = cases
                .iter()
                .find(|case| case.0 == fields[0])
                .expect("unknown case");
            let query = SearchQuery {
                scope: *scope,
                primary_edition: editions[0],
                editions: editions.clone(),
                terms: terms.clone(),
                range: None,
                page: fields[1].parse().unwrap(),
                page_size: fields[2].parse().unwrap(),
                corpus_order: None,
            };
            let started = Instant::now();
            let output = black_box(index.search(black_box(&query)));
            let elapsed_us = started.elapsed().as_secs_f64() * 1e6;
            println!(
                "{elapsed_us:.2}\t{}\t{}\t{}\t{}",
                output.total,
                output.hits.len(),
                output
                    .hits
                    .iter()
                    .map(|hit| hit.hot_token_keys.len())
                    .sum::<usize>(),
                output
                    .hits
                    .iter()
                    .map(|hit| hit.warm_token_keys.len())
                    .sum::<usize>()
            );
            std::io::stdout().flush().unwrap();
        }
        return;
    }
    println!("case\tpage\tpage_size\ttotal\trows\thot\twarm\tp50_us\tp95_us\tallocations\tallocated_bytes");
    for (label, scope, editions, terms) in cases {
        if !label.contains(filter) {
            continue;
        }
        for (page, page_size) in [(0, 20), (0, 100), (0, 500), (5, 20)] {
            let q = SearchQuery {
                scope,
                primary_edition: editions[0],
                editions: editions.clone(),
                terms: terms.clone(),
                range: None,
                page,
                page_size,
                corpus_order: None,
            };
            for _ in 0..5 {
                black_box(index.search(&q));
            }
            let output = index.search(&q);
            let mut samples = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                let start = Instant::now();
                let result = black_box(index.search(black_box(&q)));
                samples.push(start.elapsed().as_secs_f64() * 1e6);
                black_box(result);
            }
            ALLOCATIONS.store(0, Ordering::Relaxed);
            BYTES.store(0, Ordering::Relaxed);
            COUNT.store(measure_allocations, Ordering::Relaxed);
            black_box(index.search(&q));
            COUNT.store(false, Ordering::Relaxed);
            samples.sort_by(f64::total_cmp);
            println!(
                "{label}\t{page}\t{page_size}\t{}\t{}\t{}\t{}\t{:.2}\t{:.2}\t{}\t{}",
                output.total,
                output.hits.len(),
                output
                    .hits
                    .iter()
                    .map(|h| h.hot_token_keys.len())
                    .sum::<usize>(),
                output
                    .hits
                    .iter()
                    .map(|h| h.warm_token_keys.len())
                    .sum::<usize>(),
                samples[iterations / 2],
                samples[((iterations * 95).div_ceil(100) - 1).min(iterations - 1)],
                ALLOCATIONS.load(Ordering::Relaxed),
                BYTES.load(Ordering::Relaxed)
            );
        }
    }
}
