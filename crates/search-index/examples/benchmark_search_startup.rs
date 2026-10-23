//! Time opening an index and its first query, without warmups.
//! cargo run --release -p parabible-search-index --example benchmark_search_startup \
//!   -- <artifact-dir> [elohim|broad]
//! For cold I/O, use a private on-disk copy and evict only that copy's cached
//! pages between processes. Do not evict a running server's artifact files.
use std::path::Path;
use std::time::Instant;

use parabible_search_index::{
    mapped::MappedIndex, ScopeKind, SearchIndex, SearchQuery, SearchTerm,
};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let dir = args.get(1).expect("artifact directory required");
    let case = args.get(2).map(String::as_str).unwrap_or("elohim");
    let started = Instant::now();
    let index = SearchIndex::from_artifacts(MappedIndex::open(Path::new(dir)).unwrap());
    let open_us = started.elapsed().as_secs_f64() * 1e6;
    let edition = index.edition_id("bible.bhsa").unwrap();
    let features = match case {
        "elohim" => vec![("lexeme", "אֱלֹהִים"), ("lexeme", "הַ")],
        "broad" => vec![("number", "sg")],
        _ => panic!("expected elohim or broad"),
    };
    let query = SearchQuery {
        scope: ScopeKind::Phrase,
        editions: vec![edition],
        primary_edition: edition,
        terms: features
            .into_iter()
            .map(|(key, value)| SearchTerm {
                features: [(key.to_string(), value.to_string())].into_iter().collect(),
                ..SearchTerm::default()
            })
            .collect(),
        range: None,
        page: 0,
        page_size: 20,
        corpus_order: None,
    };
    let started = Instant::now();
    let output = index.search(&query);
    let search_us = started.elapsed().as_secs_f64() * 1e6;
    println!("case\topen_us\tfirst_query_us\ttotal\trows\thot");
    println!(
        "{case}\t{open_us:.2}\t{search_us:.2}\t{}\t{}\t{}",
        output.total,
        output.hits.len(),
        output
            .hits
            .iter()
            .map(|hit| hit.hot_token_keys.len())
            .sum::<usize>()
    );
}
