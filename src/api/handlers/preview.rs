//! The image a shared link unfurls with. The clients' link-preview Worker
//! (parabible-link-previews) points `og:image` at `GET /v1/card/{spec}.png`,
//! where `spec` is the link's passage or search, compactly, in base64url (see
//! `compact_params`): an address of letters and digits alone, short enough
//! for WhatsApp, which shows no image for a long, percent-encoded one.
//! `GET /v1/preview.png` takes the same as plain parameters: the link's
//! passage (`ref`, `scheme`) or its search (the `t.N.…` terms, `scope`,
//! `range`, `searchEditions` or `texts`, `at`, `hit`), and the texts it shows
//! (`editions`). Everything on the card comes from the data, never from text
//! the caller supplies. Anything that cannot be drawn gets the fixed card.

use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::api::compute::Cost;
use crate::api::handlers::{search, text};
use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Edition, EditionContent, SearchResultRow};
use crate::models::reference::lookup_book_by_reference_token;
use crate::models::search::SearchScope;
use crate::preview::{self, Card, Column, Piece, Row, Script, Word};

static FALLBACK: &[u8] = include_bytes!("../../preview/assets/og-card.png");
static VALUE_LABELS: &str = include_str!("../../preview/assets/value-labels.json");

/// The texts a card shows when a link names none: the reader's own defaults.
const DEFAULT_EDITIONS: [&str; 4] = [
    "bible.bhsa",
    "bible.rahlfs_lxx",
    "bible.sblgnt",
    "bible.net",
];
/// Columns at most: more would not be legible in a preview.
const MAX_COLUMNS: usize = 3;
/// Results shown on a search's card.
const RESULTS: u32 = 3;

#[derive(Deserialize)]
pub struct PreviewParams {
    #[serde(rename = "ref")]
    reference: Option<String>,
    editions: Option<String>,
    scheme: Option<String>,
    scope: Option<SearchScope>,
    range: Option<String>,
    #[serde(rename = "searchEditions")]
    search_editions: Option<String>,
    /// what the link searched, as it says it (`main`, `all`, or texts named, `main` among them or not)
    texts: Option<String>,
    at: Option<String>,
    hit: Option<String>,
    #[serde(flatten)]
    other: HashMap<String, String>,
}

pub async fn preview(
    State(state): State<Arc<AppState>>,
    Query(params): Query<PreviewParams>,
) -> Response {
    respond(state, params).await
}

/// `GET /v1/card/{spec}.png`: the same card, its passage or search in the path.
pub async fn card_png(State(state): State<Arc<AppState>>, Path(spec): Path<String>) -> Response {
    match compact_params(&spec) {
        Some(params) => respond(state, params).await,
        None => png_response(FALLBACK.to_vec(), 3_600),
    }
}

/// A card's parameters from its compact spec: base64url of `key=value` pairs joined by `&`, unescaped. A term's
/// feature is `N:name` (`0:lexeme=λόγος`), its partner's `Na:name` / `Nu:name` (aligned, unaligned; `edition`
/// among them), and `N!` inverts it; `s` is the scope, `r` the range, `x` the texts searched (main when absent),
/// `e` the texts shown (an edition without a dot is a Bible's: `bhsa` is bible.bhsa; the reader's defaults when
/// absent), `a` the result at the top, `h` the result pointed at, `ref` a passage and `n` its numbering (the
/// corpus's own when absent).
fn compact_params(spec: &str) -> Option<PreviewParams> {
    let bytes = base64url(spec.strip_suffix(".png").unwrap_or(spec))?;
    let text = String::from_utf8(bytes).ok()?;
    let mut params = PreviewParams {
        reference: None,
        editions: None,
        scheme: None,
        scope: None,
        range: None,
        search_editions: None,
        texts: None,
        at: None,
        hit: None,
        other: HashMap::new(),
    };
    for pair in text.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = value.to_string();
        match key {
            "ref" => params.reference = Some(value),
            "n" => params.scheme = Some(value),
            "s" => params.scope = serde_json::from_value(serde_json::Value::String(value)).ok(),
            "r" => params.range = Some(value),
            "x" => params.texts = Some(value),
            "e" => {
                params.editions = Some(
                    value
                        .split(',')
                        .map(|e| {
                            if e.contains('.') {
                                e.to_string()
                            } else {
                                format!("bible.{e}")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                )
            }
            "a" => params.at = Some(value),
            "h" => params.hit = Some(value),
            _ => {
                let (term, name) = key.split_once(':').unwrap_or((key, ""));
                let (n, side) = match term.strip_suffix(['a', 'u', '!']) {
                    Some(n) => (n, &term[n.len()..]),
                    None => (term, ""),
                };
                if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let key = match (side, name) {
                    ("!", _) => format!("t.{n}.inverted"),
                    ("", name) if !name.is_empty() => format!("t.{n}.features.{name}"),
                    ("a", name) if !name.is_empty() => format!("t.{n}.aligned.{name}"),
                    ("u", name) if !name.is_empty() => format!("t.{n}.unaligned.{name}"),
                    _ => continue,
                };
                params
                    .other
                    .insert(key, if side == "!" { "true".into() } else { value });
            }
        }
    }
    Some(params)
}

/// Unpadded base64url, as the Worker writes it.
fn base64url(s: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= value(c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        match chunk.len() {
            4 => out.extend_from_slice(&bytes[1..4]),
            3 => out.extend_from_slice(&bytes[1..3]),
            2 => out.push(bytes[1]),
            _ => return None,
        }
    }
    Some(out)
}

fn png_response(body: Vec<u8>, max_age: u32) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png".to_string()),
            (header::CACHE_CONTROL, format!("public, max-age={max_age}")),
        ],
        body,
    )
        .into_response()
}

async fn respond(state: Arc<AppState>, params: PreviewParams) -> Response {
    if !preview::ready() {
        return png_response(FALLBACK.to_vec(), 3_600);
    }
    let job_state = Arc::clone(&state);
    let png = state
        .compute
        .run(Cost::Heavy, move || async move {
            Ok(draw(&job_state, params).await)
        })
        .await;
    // A card stays good as long as the data does; the fixed one is not worth keeping long in its place.
    // A busy server says so rather than handing an unfurler the fixed card to keep.
    match png {
        Ok(Some(png)) => png_response(png, 86_400),
        Err(AppError::Busy) => AppError::Busy.into_response(),
        Ok(None) | Err(_) => png_response(FALLBACK.to_vec(), 3_600),
    }
}

async fn draw(state: &Arc<AppState>, params: PreviewParams) -> Option<Vec<u8>> {
    match card(state, params).await {
        Ok(card) => card.map(|card| preview::render(&card)),
        Err(e) => {
            tracing::warn!(event = "preview_failed", error = %e);
            None
        }
    }
}

async fn card(state: &Arc<AppState>, params: PreviewParams) -> Result<Option<Card>, AppError> {
    let catalogue: HashMap<String, Edition> = state
        .edition_service
        .get_editions(None, None)
        .await?
        .into_iter()
        .map(|e| (e.slug.clone(), e))
        .collect();
    let mut shown: Vec<String> = params
        .editions
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| catalogue.contains_key(*s))
        .map(String::from)
        .take(10)
        .collect();
    if shown.is_empty() {
        shown = DEFAULT_EDITIONS.iter().map(|s| s.to_string()).collect();
    }
    let terms: HashMap<String, String> = params
        .other
        .iter()
        .filter(|(k, _)| k.starts_with("t."))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !terms.is_empty() {
        search_card(state, &params, terms, shown, &catalogue).await
    } else if let Some(reference) = params.reference.as_deref() {
        // A passage is in its corpus's own numbering unless the link names another.
        let scheme = params.scheme.clone().or_else(|| {
            reference
                .split_whitespace()
                .next()
                .and_then(lookup_book_by_reference_token)
                .and_then(|b| link_numbering(b.id))
                .map(String::from)
        });
        text_card(state, reference, scheme.as_deref(), shown, &catalogue).await
    } else {
        Ok(None)
    }
}

async fn search_card(
    state: &Arc<AppState>,
    params: &PreviewParams,
    terms: HashMap<String, String>,
    shown: Vec<String>,
    catalogue: &HashMap<String, Edition>,
) -> Result<Option<Card>, AppError> {
    let scope = params.scope.unwrap_or_default();
    let at = params
        .at
        .as_deref()
        .and_then(|a| a.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let searched = params
        .search_editions
        .clone()
        .unwrap_or_else(|| search_editions(params.texts.as_deref()));
    let ask = |range: Option<String>, page: u32, page_size: u32| search::SearchParams {
        editions: shown.join(","),
        search_editions: Some(searched.clone()),
        range,
        scope,
        page,
        page_size,
        other: terms.clone(),
    };
    // The card is already a compute job: call the search itself, not its handler, which would queue for another.
    let found = search::run_search(
        state.clone(),
        ask(params.range.clone(), (at - 1) / RESULTS, RESULTS),
    )
    .await?;
    let total = found.total_results;
    // A link to one result shows that one: the search again, over its passage only.
    let hit = params.hit.as_deref().and_then(hit_reference);
    let rows = match hit {
        Some(range) => match search::run_search(state.clone(), ask(Some(range), 0, 1)).await {
            Ok(one) if !one.results.is_empty() => one.results,
            _ => found.results,
        },
        None => found.results,
    };
    if rows.is_empty() {
        return Ok(None);
    }
    let units: Vec<&Vec<EditionContent>> = rows.iter().map(|r| &r.editions).collect();
    let columns = columns_for(&shown, &units, catalogue);
    if columns.is_empty() {
        return Ok(None);
    }
    let mut heading: Vec<Piece> = describe_terms(&terms)
        .into_iter()
        .map(Piece::Chip)
        .collect();
    heading.push(Piece::Text(format!(
        "{} {} in {}",
        thousands(total),
        unit_word(scope, total),
        range_label(params.range.as_deref())
    )));
    Ok(Some(Card {
        heading,
        rows: rows
            .iter()
            .map(|r| row_of(r, &columns, &prefixes(catalogue)))
            .collect(),
        columns: columns.into_iter().map(|(_, c)| c).collect(),
    }))
}

async fn text_card(
    state: &Arc<AppState>,
    reference: &str,
    scheme: Option<&str>,
    shown: Vec<String>,
    catalogue: &HashMap<String, Edition>,
) -> Result<Option<Card>, AppError> {
    let response = text::run_text(
        state.clone(),
        text::TextParams {
            reference: reference.to_string(),
            editions: shown.join(","),
            scheme: scheme.map(String::from),
            include: None,
        },
    )
    .await?;
    let units: Vec<&Vec<EditionContent>> = response
        .rows
        .iter()
        .filter(|r| r.iter().any(|u| u.content_type != "heading"))
        .collect();
    if units.is_empty() {
        return Ok(None);
    }
    let columns = columns_for(&shown, &units, catalogue);
    if columns.is_empty() {
        return Ok(None);
    }
    let book = reference
        .split_whitespace()
        .next()
        .and_then(lookup_book_by_reference_token);
    let mut label = match &book {
        Some(b) => format!(
            "{} {}",
            b.display_name,
            reference
                .split_whitespace()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" ")
                .replace('-', "\u{2013}")
        ),
        None => reference.to_string(),
    };
    // A place written in another numbering than its corpus's own says so: LXX Psalm 50 is not the English Psalm 50.
    if let (Some(scheme), Some(b)) = (scheme, &book) {
        if Some(scheme) != link_numbering(b.id) {
            label.push_str(&format!(
                " ({} numbering)",
                catalogue
                    .get(scheme)
                    .map(|e| e.shortname.as_str())
                    .unwrap_or(scheme)
            ));
        }
    }
    let several = units.len() > 1;
    let shown_rows = units
        .iter()
        .map(|units| {
            let mut row = cells_of(units, &[], &columns, &prefixes(catalogue));
            if several {
                row.reference = verse_label(units, &columns);
            }
            row
        })
        .collect();
    Ok(Some(Card {
        heading: vec![Piece::Text(label)],
        rows: shown_rows,
        columns: columns.into_iter().map(|(_, c)| c).collect(),
    }))
}

/// The numbering a link means when it names none, by corpus (the clients' linkNumbering).
fn link_numbering(book_id: u32) -> Option<&'static str> {
    Some(match book_id {
        1..=66 => "bible.bsb",
        67..=999 => "bible.rahlfs_lxx",
        1001..=1999 => "af.grc",
        3001..=3999 => "philo.grc",
        4001..=4999 => "josephus.whiston",
        _ => return None,
    })
}

/// Each word-level text's coordinate prefix ("h" for the BHSA): how other texts name its words.
fn prefixes(catalogue: &HashMap<String, Edition>) -> HashMap<String, String> {
    catalogue
        .iter()
        .filter_map(|(slug, e)| Some((slug.clone(), e.coordinate_prefix.clone()?)))
        .collect()
}

/// The main text of each corpus, as the clients' mainTexts: what `texts=main` searches.
const MAIN_TEXTS: [&str; 6] = [
    "bible.bhsa",
    "bible.rahlfs_lxx",
    "bible.sblgnt",
    "af.grc",
    "philo.grc",
    "josephus.grc",
];

/// The API's `searchEditions` for a link's `texts`: `all`, or the texts named, the main ones among them.
fn search_editions(texts: Option<&str>) -> String {
    let texts = texts.unwrap_or("main");
    if texts == "all" {
        return "all".into();
    }
    let tokens: Vec<&str> = texts
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    let mut list: Vec<&str> = if tokens.is_empty() || tokens.contains(&"main") {
        MAIN_TEXTS.to_vec()
    } else {
        vec![]
    };
    for t in tokens.into_iter().filter(|t| *t != "main") {
        if !list.contains(&t) {
            list.push(t);
        }
    }
    list.truncate(10);
    list.join(",")
}

/// "JHN/3/16" (or "JHN 3:16") as the API's passage range "JHN 3:16".
fn hit_reference(hit: &str) -> Option<String> {
    let parts: Vec<&str> = hit
        .split(['/', ' ', ':'])
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [book, chapter, verse] => Some(format!("{book} {chapter}:{verse}")),
        _ => None,
    }
}

/// The texts to show, in the order asked: those with words in what is shown, three at most.
fn columns_for(
    shown: &[String],
    rows: &[&Vec<EditionContent>],
    catalogue: &HashMap<String, Edition>,
) -> Vec<(String, Column)> {
    shown
        .iter()
        .filter(|slug| {
            rows.iter().any(|r| {
                r.iter()
                    .any(|u| &u.edition == *slug && u.content_type != "heading")
            })
        })
        .filter_map(|slug| {
            let e = catalogue.get(slug)?;
            let script = match e.language.as_str() {
                "heb" | "hbo" | "arc" => Script::Hebrew,
                "grc" => Script::Greek,
                _ => Script::Latin,
            };
            Some((
                slug.clone(),
                Column {
                    label: e.shortname.clone(),
                    rtl: e.reading_direction == "rtl",
                    script,
                },
            ))
        })
        .take(MAX_COLUMNS)
        .collect()
}

fn row_of(
    row: &SearchResultRow,
    columns: &[(String, Column)],
    prefixes: &HashMap<String, String>,
) -> Row {
    let mut out = cells_of(&row.editions, &row.hidden_hits, columns, prefixes);
    out.reference = Some(place_label(&row.display_ref));
    out
}

#[derive(Deserialize)]
struct Token {
    id: Option<u64>,
    /// what stands before the word: an opening quotation mark or bracket
    l: Option<String>,
    txt: Option<String>,
    tr: Option<String>,
    temp: Option<String>,
    /// the coordinates of the words this one is aligned to (a version's word: the original's it renders)
    h: Option<Vec<String>>,
}

/// A row's words in each column, the hits marked as the reader marks them (lib/searchAlignment.ts): each hot
/// word's own coordinate and those it is aligned to are the row's hits, and any other word whose coordinate,
/// alignment or markup names one of them is aligned to a hit. So a hit in the LXX lights the BHSA word it
/// renders, and the NET words that render that. `hidden_hits` are the row's hits in texts not shown (the
/// search row's own), so the NET's "meek" is lit for a hit in a hidden SBLGNT.
fn cells_of(
    units: &[EditionContent],
    hidden_hits: &[String],
    columns: &[(String, Column)],
    prefixes: &HashMap<String, String>,
) -> Row {
    let prefix = |edition: &str| prefixes.get(edition).cloned().unwrap_or_default();
    let tokens: Vec<(&EditionContent, Vec<Token>)> = units
        .iter()
        .filter_map(|u| {
            Some((
                u,
                serde_json::from_str::<Vec<Token>>(u.content_json.as_ref()?.get()).ok()?,
            ))
        })
        .collect();
    let mut hits: HashSet<String> = hidden_hits.iter().cloned().collect();
    for (u, toks) in &tokens {
        let p = prefix(&u.edition);
        for t in toks.iter().filter(|t| t.temp.as_deref() == Some("hot")) {
            if let (Some(id), false) = (t.id, p.is_empty()) {
                hits.insert(format!("{p}{id}"));
            }
            hits.extend(t.h.iter().flatten().cloned());
        }
    }
    for u in units.iter().filter(|u| u.content_json.is_none()) {
        hits.extend(html_hot_coordinates(
            u.content_html.as_deref().unwrap_or(""),
        ));
    }
    let cells = columns
        .iter()
        .map(|(slug, _)| {
            units
                .iter()
                .filter(|u| &u.edition == slug && u.content_type != "heading")
                .flat_map(|u| match &u.content_json {
                    Some(raw) => json_words(
                        serde_json::from_str::<Vec<Token>>(raw.get()).unwrap_or_default(),
                        &prefix(&u.edition),
                        &hits,
                    ),
                    None => html_words(u.content_html.as_deref().unwrap_or(""), &hits),
                })
                .collect()
        })
        .collect();
    Row {
        reference: None,
        cells,
    }
}

/// A word-level text's words: tokens joined until one is followed by a space (Hebrew prefixes run on). A word
/// is hot if a token in it is, and aligned to a hit if a token's own coordinate or alignment is a hit.
fn json_words(tokens: Vec<Token>, prefix: &str, hits: &HashSet<String>) -> Vec<Word> {
    let mut out = Vec::new();
    let mut word = Word::default();
    for t in tokens {
        // An opening mark is the leader of the word it opens, not the trailer of the one before („ [).
        word.text
            .push_str(t.l.as_deref().unwrap_or_default().trim_start());
        // Critical signs (⸀, ⸂ …) are not the words.
        word.text.extend(
            t.txt
                .as_deref()
                .unwrap_or_default()
                .chars()
                .filter(|c| !('\u{2E00}'..='\u{2E7F}').contains(c)),
        );
        let hot = t.temp.as_deref() == Some("hot");
        word.hot |= hot;
        let own =
            t.id.filter(|_| !prefix.is_empty())
                .map(|id| format!("{prefix}{id}"));
        word.aligned |= !hot
            && (own.is_some_and(|c| hits.contains(&c))
                || t.h.iter().flatten().any(|c| hits.contains(c)));
        let tr = t.tr.unwrap_or_default();
        word.text.push_str(tr.trim_end());
        if tr.chars().any(char::is_whitespace) && !word.text.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.text.is_empty() {
        out.push(word);
    }
    out
}

/// The coordinates a translation's own hot words render (an edition whose markup marks hits itself).
fn html_hot_coordinates(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<span") {
        let end = rest[i..].find('>').map(|j| i + j + 1).unwrap_or(rest.len());
        let tag = &rest[i..end];
        if attribute(tag, "class").is_some_and(|c| c.split_whitespace().any(|c| c == "hot")) {
            out.extend(
                attribute(tag, "data-h")
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(String::from),
            );
        }
        rest = &rest[end..];
    }
    out
}

/// A translation's words from its markup: hot where its markup says so, aligned to a hit where a span in the
/// word renders one.
fn html_words(html: &str, hits: &HashSet<String>) -> Vec<Word> {
    // (char, hot, aligned)
    let mut chars: Vec<(char, bool, bool)> = Vec::new();
    let mut lit = (false, false);
    let mut skip = 0usize; // inside a note (<sup>…</sup>)
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            let end = rest.find('>').map(|i| i + 1).unwrap_or(rest.len());
            let tag = &rest[..end];
            let lower = tag.to_ascii_lowercase();
            if lower.starts_with("<sup") {
                skip += 1;
            } else if lower.starts_with("</sup") {
                skip = skip.saturating_sub(1);
            } else if lower.starts_with("<br")
                || lower.starts_with("</p")
                || lower.starts_with("</div")
                || lower.starts_with("</li")
            {
                chars.push((' ', false, false));
            } else if lower.starts_with("<span") {
                let hot = attribute(tag, "class")
                    .is_some_and(|c| c.split_whitespace().any(|c| c == "hot"));
                lit = (
                    hot,
                    !hot && attribute(tag, "data-h")
                        .is_some_and(|h| h.split_whitespace().any(|c| hits.contains(c))),
                );
            } else if lower.starts_with("</span") {
                lit = (false, false);
            }
            rest = &rest[end..];
        } else if c == '&' {
            let end = rest
                .find(';')
                .filter(|i| *i < 8)
                .map(|i| i + 1)
                .unwrap_or(1);
            let decoded = match &rest[..end] {
                "&amp;" => '&',
                "&lt;" => '<',
                "&gt;" => '>',
                "&quot;" => '"',
                "&#39;" | "&apos;" => '\'',
                "&nbsp;" => ' ',
                _ => '&',
            };
            if skip == 0 {
                chars.push((decoded, lit.0, lit.1));
            }
            rest = &rest[end..];
        } else {
            if skip == 0 {
                chars.push((c, lit.0, lit.1));
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    let mut out = Vec::new();
    let mut word = Word::default();
    for (c, hot, aligned) in chars {
        if c.is_whitespace() {
            if !word.text.is_empty() {
                out.push(std::mem::take(&mut word));
            }
        } else {
            word.text.push(c);
            word.hot |= hot;
            word.aligned |= aligned;
        }
    }
    if !word.text.is_empty() {
        out.push(word);
    }
    out
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let start = tag.find(&format!("{name}=\""))? + name.len() + 2;
    let end = tag[start..].find('"')? + start;
    Some(&tag[start..end])
}

/// "John 3:16", "Psalms 51", from a display_ref.
fn place_label(display_ref: &[String]) -> String {
    let book = display_ref
        .first()
        .and_then(|b| lookup_book_by_reference_token(b))
        .map(|b| b.display_name)
        .unwrap_or_default();
    match display_ref {
        [_, chapter, verse, ..] => format!("{book} {chapter}:{verse}"),
        [_, chapter] => format!("{book} {chapter}"),
        _ => book,
    }
}

/// The reference of a row of a passage: its first verse in the first column's text.
fn verse_label(units: &[EditionContent], columns: &[(String, Column)]) -> Option<String> {
    let first = columns.first().map(|(slug, _)| slug.as_str());
    units
        .iter()
        .filter(|u| u.content_type == "verse")
        .find(|u| Some(u.edition.as_str()) == first)
        .or_else(|| units.iter().find(|u| u.content_type == "verse"))
        .map(|u| place_label(&u.display_ref))
}

/// Each term in a few words, for its chip: the lemma first, then the rest ("λέγω aorist"); "not θεός".
fn describe_terms(terms: &HashMap<String, String>) -> Vec<String> {
    static LABELS: OnceLock<HashMap<String, HashMap<String, String>>> = OnceLock::new();
    let labels = LABELS.get_or_init(|| serde_json::from_str(VALUE_LABELS).unwrap_or_default());
    let lemma = |k: &str| {
        matches!(
            k,
            "lexeme" | "lexeme_normalized" | "lexeme_base" | "consonantal_root"
        )
    };
    let value = |k: &str, v: &str| -> String {
        if lemma(k) {
            let marks = v.len() - v.trim_end_matches('=').len();
            let base = v.trim_end_matches('=');
            return match marks {
                0 => base.to_string(),
                n => format!(
                    "{base} {}",
                    ["II", "III", "IV", "V", "VI"]
                        .get(n - 1)
                        .copied()
                        .unwrap_or("+")
                ),
            };
        }
        labels
            .get(k)
            .and_then(|m| m.get(v))
            .map(|l| l.to_lowercase())
            .unwrap_or_else(|| v.to_string())
    };
    // One term as the link wrote it: its number, its own features and its
    // partner's as (name, value), and whether it is inverted.
    type TermParts = (u32, Vec<(String, String)>, Vec<(String, String)>, bool);
    let mut by_term: Vec<TermParts> = Vec::new();
    for (key, v) in terms {
        let mut parts = key.splitn(3, '.');
        let (Some("t"), Some(n), Some(rest)) = (
            parts.next(),
            parts.next().and_then(|n| n.parse::<u32>().ok()),
            parts.next(),
        ) else {
            continue;
        };
        let i = match by_term.iter().position(|t| t.0 == n) {
            Some(i) => i,
            None => {
                by_term.push((n, vec![], vec![], false));
                by_term.len() - 1
            }
        };
        if rest == "inverted" {
            by_term[i].3 = v == "true";
        } else if let Some(k) = rest.strip_prefix("features.") {
            by_term[i].1.push((k.to_string(), v.clone()));
        } else if let Some(k) = rest.strip_prefix("aligned.").filter(|k| *k != "edition") {
            by_term[i].2.push((k.to_string(), v.clone()));
        }
    }
    by_term.sort_by_key(|t| t.0);
    let words = |list: &mut Vec<(String, String)>| {
        list.sort_by_key(|(k, _)| !lemma(k));
        list.iter()
            .map(|(k, v)| value(k, v))
            .collect::<Vec<_>>()
            .join(" ")
    };
    by_term
        .into_iter()
        .map(|(_, mut own, mut partner, inverted)| {
            let mut s = words(&mut own);
            if !partner.is_empty() {
                s = format!("{s} \u{2192} {}", words(&mut partner))
                    .trim()
                    .to_string();
            }
            if inverted {
                format!("not {s}")
            } else {
                s
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Where a search ran, in words: "the New Testament", "the Old and New Testaments", "Genesis 3", "every text".
fn range_label(range: Option<&str>) -> String {
    let tokens: Vec<&str> = match range {
        None | Some("") | Some("all") => return "every text".into(),
        Some(r) => r
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect(),
    };
    let corpus = |t: &str| match t {
        "ot" => Some("the Old Testament"),
        "nt" => Some("the New Testament"),
        "dc" => Some("the Apocrypha"),
        "af" => Some("the Apostolic Fathers"),
        "philo" => Some("Philo"),
        "josephus" => Some("Josephus"),
        _ => None,
    };
    let both = tokens.contains(&"ot") && tokens.contains(&"nt");
    let mut names: Vec<String> = Vec::new();
    if both {
        names.push("the Old and New Testaments".into());
    }
    // Corpora first, then books and chapters, as the clients name a Where.
    for t in &tokens {
        if let Some(c) = corpus(t).filter(|_| !(both && (*t == "ot" || *t == "nt"))) {
            names.push(c.into());
        }
    }
    for t in &tokens {
        if corpus(t).is_none() {
            let mut parts = t.splitn(2, ' ');
            if let Some(book) = parts.next().and_then(lookup_book_by_reference_token) {
                names.push(match parts.next() {
                    Some(rest) => format!("{} {rest}", book.display_name),
                    None => book.display_name,
                });
            }
        }
    }
    match names.len() {
        0 => "every text".into(),
        1 => names.remove(0),
        n if n > 3 => format!("{n} books and corpora"),
        _ => {
            let last = names.pop().unwrap();
            format!("{} and {last}", names.join(", "))
        }
    }
}

/// What a search counts, by its scope: "verses", "clauses".
fn unit_word(scope: SearchScope, n: u64) -> &'static str {
    match (scope, n == 1) {
        (SearchScope::Phrase, true) => "phrase",
        (SearchScope::Phrase, false) => "phrases",
        (SearchScope::Clause, true) => "clause",
        (SearchScope::Clause, false) => "clauses",
        (SearchScope::Sentence, true) => "sentence",
        (SearchScope::Sentence, false) => "sentences",
        (SearchScope::Verse, true) => "verse",
        (SearchScope::Verse, false) => "verses",
        (SearchScope::Parallel, true) => "passage",
        (SearchScope::Parallel, false) => "passages",
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(words: &[Word]) -> Vec<(&str, bool, bool)> {
        words
            .iter()
            .map(|w| (w.text.as_str(), w.hot, w.aligned))
            .collect()
    }

    #[test]
    fn a_translations_words_are_aligned_where_they_render_a_hit() {
        let hits: HashSet<String> = ["g2430".to_string()].into();
        let html = r#"<span data-w="1" data-h="g2429">For</span> <span data-w="2" data-h="g2430">love</span><sup>a</sup>, <span class="hot" data-h="g9">those</span><br/>Line"#;
        assert_eq!(
            marks(&html_words(html, &hits)),
            [
                ("For", false, false),
                ("love,", false, true),
                ("those", true, false),
                ("Line", false, false)
            ]
        );
    }

    #[test]
    fn a_word_level_texts_tokens_join_into_words() {
        let toks: Vec<Token> = serde_json::from_str(r#"[{"id":1,"txt":"⸂בְּ"},{"id":2,"txt":"רֵאשִׁ֖ית","tr":" "},{"id":3,"txt":"בָּרָ֣א","tr":" ","temp":"hot"},{"id":4,"txt":"ὑμᾶς","tr":", "}]"#).unwrap();
        assert_eq!(
            marks(&json_words(toks, "h", &HashSet::new())),
            [
                ("בְּרֵאשִׁ֖ית", false, false),
                ("בָּרָ֣א", true, false),
                ("ὑμᾶς,", false, false)
            ]
        );
    }

    #[test]
    fn an_opening_mark_stays_with_the_word_it_opens() {
        // Philo, Opif. 26: φησιν „ἐν ἀρχῇ“, and a bracketed gloss of the Septuagint's (Gen 14:2).
        let toks: Vec<Token> = serde_json::from_str(r#"[{"id":1,"txt":"φησιν","tr":" "},{"id":2,"l":"„","txt":"ἐν","tr":" "},{"id":3,"txt":"ἀρχῇ","tr":"“ ","temp":"hot"},{"id":4,"l":"[","txt":"αὕτη","tr":"]."}]"#).unwrap();
        assert_eq!(
            marks(&json_words(toks, "", &HashSet::new())),
            [
                ("φησιν", false, false),
                ("„ἐν", false, false),
                ("ἀρχῇ“", true, false),
                ("[αὕτη].", false, false)
            ]
        );
    }

    #[test]
    fn a_hit_in_one_text_lights_the_words_aligned_to_it_in_the_others() {
        // The LXX's ἐφοβήθην is the hit and renders BHSA token h7; the NET's "afraid" renders h7 too.
        let unit = |edition: &str, json: Option<&str>, html: Option<&str>| EditionContent {
            edition: edition.into(),
            display_ref: vec!["GEN".into(), "3".into(), "10".into()],
            content_type: "verse".into(),
            offset: 0,
            content_html: html.map(String::from),
            content_json: json.map(|j| serde_json::value::RawValue::from_string(j.into()).unwrap()),
        };
        let units = vec![
            unit(
                "bible.rahlfs_lxx",
                Some(
                    r#"[{"id":50,"txt":"καὶ","tr":" "},{"id":51,"txt":"ἐφοβήθην","tr":" ","temp":"hot","h":["h7"]}]"#,
                ),
                None,
            ),
            unit(
                "bible.bhsa",
                Some(
                    r#"[{"id":6,"txt":"וָ"},{"id":7,"txt":"אִירָ֑א","tr":" "},{"id":8,"txt":"כִּֽי","tr":" "}]"#,
                ),
                None,
            ),
            unit(
                "bible.net",
                None,
                Some(r#"I <span data-h="h7">was afraid</span> because"#),
            ),
        ];
        let columns: Vec<(String, Column)> = ["bible.bhsa", "bible.rahlfs_lxx", "bible.net"]
            .iter()
            .map(|s| {
                (
                    s.to_string(),
                    Column {
                        label: s.to_string(),
                        rtl: false,
                        script: Script::Latin,
                    },
                )
            })
            .collect();
        let prefixes: HashMap<String, String> = [
            ("bible.bhsa".into(), "h".into()),
            ("bible.rahlfs_lxx".into(), "l".into()),
        ]
        .into();
        let row = cells_of(&units, &[], &columns, &prefixes);
        assert_eq!(
            marks(&row.cells[0]),
            [("וָאִירָ֑א", false, true), ("כִּֽי", false, false)]
        );
        assert_eq!(
            marks(&row.cells[1]),
            [("καὶ", false, false), ("ἐφοβήθην", true, false)]
        );
        assert_eq!(
            marks(&row.cells[2]),
            [
                ("I", false, false),
                ("was", false, true),
                ("afraid", false, true),
                ("because", false, false)
            ]
        );
    }

    #[test]
    fn a_hit_in_a_hidden_text_lights_the_shown_words_aligned_to_it() {
        let units = vec![EditionContent {
            edition: "bible.net".into(),
            display_ref: vec!["MAT".into(), "5".into(), "5".into()],
            content_type: "verse".into(),
            offset: 0,
            content_html: Some(
                r#"<span data-h="g1694">Blessed</span> <span data-h="g1696">meek</span>"#.into(),
            ),
            content_json: None,
        }];
        let columns = vec![(
            "bible.net".to_string(),
            Column {
                label: "NET".into(),
                rtl: false,
                script: Script::Latin,
            },
        )];
        let row = cells_of(&units, &["g1696".into()], &columns, &HashMap::new());
        assert_eq!(
            marks(&row.cells[0]),
            [("Blessed", false, false), ("meek", false, true)]
        );
    }

    #[test]
    fn a_compact_spec_says_what_the_plain_parameters_do() {
        let b64 = |s: &str| {
            const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let b = s.as_bytes();
            let mut out = String::new();
            for c in b.chunks(3) {
                let n = (c[0] as u32) << 16
                    | (*c.get(1).unwrap_or(&0) as u32) << 8
                    | *c.get(2).unwrap_or(&0) as u32;
                for i in 0..c.len() + 1 {
                    out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                }
            }
            out
        };
        let p = compact_params(&format!("{}.png", b64("0:lexeme=כחשׁ&1:lexeme=שָׂרָה&1a:edition=bible.net&2!&s=verse&r=ot,nt&e=bhsa,josephus.grc&a=21&h=GEN/18/15"))).unwrap();
        assert_eq!(
            p.other.get("t.0.features.lexeme").map(String::as_str),
            Some("כחשׁ")
        );
        assert_eq!(
            p.other.get("t.1.features.lexeme").map(String::as_str),
            Some("שָׂרָה")
        );
        assert_eq!(
            p.other.get("t.1.aligned.edition").map(String::as_str),
            Some("bible.net")
        );
        assert_eq!(
            p.other.get("t.2.inverted").map(String::as_str),
            Some("true")
        );
        assert!(matches!(p.scope, Some(SearchScope::Verse)));
        assert_eq!(
            (
                p.range.as_deref(),
                p.editions.as_deref(),
                p.at.as_deref(),
                p.hit.as_deref()
            ),
            (
                Some("ot,nt"),
                Some("bible.bhsa,josephus.grc"),
                Some("21"),
                Some("GEN/18/15")
            )
        );
        assert!(compact_params("not*base64.png").is_none());
        assert_eq!(search_editions(None), MAIN_TEXTS.join(","));
        assert_eq!(
            search_editions(Some("main,dss.1qisaa")),
            format!("{},dss.1qisaa", MAIN_TEXTS.join(","))
        );
        assert_eq!(search_editions(Some("sp.sp")), "sp.sp");
        assert_eq!(search_editions(Some("all")), "all");
    }

    #[test]
    fn labels() {
        let terms: HashMap<String, String> = [
            ("t.1.features.lexeme".into(), "ענה=".into()),
            ("t.0.features.tense".into(), "aorist".into()),
            ("t.0.features.lexeme_normalized".into(), "λεγω".into()),
            ("t.1.inverted".into(), "true".into()),
        ]
        .into();
        assert_eq!(describe_terms(&terms), ["λεγω aorist", "not ענה II"]);
        assert_eq!(range_label(Some("ot,nt")), "the Old and New Testaments");
        assert_eq!(range_label(Some("nt")), "the New Testament");
        assert_eq!(range_label(Some("GEN 3,dc")), "the Apocrypha and Genesis 3");
        assert_eq!(hit_reference("JHN/3/16").as_deref(), Some("JHN 3:16"));
        assert_eq!(thousands(1727), "1,727");
    }
}
