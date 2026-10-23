//! `GET /v1/preview.png`: the image a shared link unfurls with. The clients'
//! link-preview Worker (parabible-link-previews) points `og:image` here with
//! the link's passage (`ref`, `scheme`) or its search (the `t.N.…` terms,
//! `scope`, `range`, `searchEditions`, `at`, `hit`), and the texts it shows
//! (`editions`). Everything on the card comes from the data, never from text
//! the caller supplies. Anything that cannot be drawn gets the fixed card.

use axum::{
    extract::{Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::api::handlers::{search, text};
use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Edition, EditionContent, SearchResultRow};
use crate::models::reference::lookup_book_by_reference_token;
use crate::models::search::SearchScope;
use crate::preview::{self, Card, Column, Piece, Row, Script, Word};

static FALLBACK: &[u8] = include_bytes!("../../../assets/preview/og-card.png");
static VALUE_LABELS: &str = include_str!("../../../assets/preview/value-labels.json");

/// The texts a card shows when a link names none: the reader's own defaults.
const DEFAULT_EDITIONS: [&str; 4] = ["bible.bhsa", "bible.rahlfs_lxx", "bible.sblgnt", "bible.net"];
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
    at: Option<String>,
    hit: Option<String>,
    #[serde(flatten)]
    other: HashMap<String, String>,
}

pub async fn preview(State(state): State<Arc<AppState>>, Query(params): Query<PreviewParams>) -> Response {
    let card = match card(&state, params).await {
        Ok(card) => card,
        Err(e) => {
            tracing::warn!(event = "preview_failed", error = %e);
            None
        }
    };
    let png = match card {
        Some(card) => tokio::task::spawn_blocking(move || preview::render(&card)).await.ok(),
        None => None,
    };
    // A card stays good as long as the data does; the fixed one is not worth keeping long in its place.
    let (body, max_age) = match png {
        Some(png) => (png, 86_400),
        None => (FALLBACK.to_vec(), 3_600),
    };
    (
        [(header::CONTENT_TYPE, "image/png".to_string()), (header::CACHE_CONTROL, format!("public, max-age={max_age}"))],
        body,
    )
        .into_response()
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
    let terms: HashMap<String, String> = params.other.iter().filter(|(k, _)| k.starts_with("t.")).map(|(k, v)| (k.clone(), v.clone())).collect();
    if !terms.is_empty() {
        search_card(state, &params, terms, shown, &catalogue).await
    } else if let Some(reference) = params.reference.as_deref() {
        text_card(state, reference, params.scheme.as_deref(), shown, &catalogue).await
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
    let at = params.at.as_deref().and_then(|a| a.parse::<u32>().ok()).unwrap_or(1).max(1);
    let ask = |range: Option<String>, page: u32, page_size: u32| search::SearchParams {
        editions: shown.join(","),
        search_editions: params.search_editions.clone(),
        range,
        scope,
        page,
        page_size,
        other: terms.clone(),
    };
    let found = search::search(State(state.clone()), Query(ask(params.range.clone(), (at - 1) / RESULTS, RESULTS))).await?.0;
    let total = found.total_results;
    // A link to one result shows that one: the search again, over its passage only.
    let hit = params.hit.as_deref().and_then(hit_reference);
    let rows = match hit {
        Some(range) => match search::search(State(state.clone()), Query(ask(Some(range), 0, 1))).await {
            Ok(one) if !one.0.results.is_empty() => one.0.results,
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
    let mut heading: Vec<Piece> = describe_terms(&terms).into_iter().map(Piece::Chip).collect();
    heading.push(Piece::Text(format!(
        "{} {} in {}",
        thousands(total),
        unit_word(scope, total),
        range_label(params.range.as_deref())
    )));
    Ok(Some(Card {
        heading,
        rows: rows.iter().map(|r| row_of(r, &columns, catalogue)).collect(),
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
    let response = text::get_text(
        State(state.clone()),
        Query(text::TextParams { reference: reference.to_string(), editions: shown.join(","), scheme: scheme.map(String::from), include: None }),
    )
    .await?
    .0;
    let units: Vec<&Vec<EditionContent>> = response.rows.iter().filter(|r| r.iter().any(|u| u.content_type != "heading")).collect();
    if units.is_empty() {
        return Ok(None);
    }
    let columns = columns_for(&shown, &units, catalogue);
    if columns.is_empty() {
        return Ok(None);
    }
    let book = reference.split_whitespace().next().and_then(lookup_book_by_reference_token);
    let mut label = match &book {
        Some(b) => format!("{} {}", b.display_name, reference.split_whitespace().skip(1).collect::<Vec<_>>().join(" ").replace('-', "\u{2013}")),
        None => reference.to_string(),
    };
    // A place written in another numbering than its corpus's own says so: LXX Psalm 50 is not the English Psalm 50.
    if let (Some(scheme), Some(b)) = (scheme, &book) {
        if Some(scheme) != link_numbering(b.id) {
            label.push_str(&format!(" ({} numbering)", catalogue.get(scheme).map(|e| e.shortname.as_str()).unwrap_or(scheme)));
        }
    }
    let several = units.len() > 1;
    let shown_rows = units
        .iter()
        .map(|units| {
            let mut row = cells_of(units, &columns, catalogue);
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

/// "JHN/3/16" (or "JHN 3:16") as the API's passage range "JHN 3:16".
fn hit_reference(hit: &str) -> Option<String> {
    let parts: Vec<&str> = hit.split(['/', ' ', ':']).filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        [book, chapter, verse] => Some(format!("{book} {chapter}:{verse}")),
        _ => None,
    }
}

/// The texts to show, in the order asked: those with words in what is shown, three at most.
fn columns_for(shown: &[String], rows: &[&Vec<EditionContent>], catalogue: &HashMap<String, Edition>) -> Vec<(String, Column)> {
    shown
        .iter()
        .filter(|slug| rows.iter().any(|r| r.iter().any(|u| &u.edition == *slug && u.content_type != "heading")))
        .filter_map(|slug| {
            let e = catalogue.get(slug)?;
            let script = match e.language.as_str() {
                "heb" | "hbo" | "arc" => Script::Hebrew,
                "grc" => Script::Greek,
                _ => Script::Latin,
            };
            Some((slug.clone(), Column { label: e.shortname.clone(), rtl: e.reading_direction == "rtl", script }))
        })
        .take(MAX_COLUMNS)
        .collect()
}

fn row_of(row: &SearchResultRow, columns: &[(String, Column)], catalogue: &HashMap<String, Edition>) -> Row {
    let mut out = cells_of(&row.editions, columns, catalogue);
    out.reference = Some(place_label(&row.display_ref));
    out
}

#[derive(Deserialize)]
struct Token {
    id: Option<u64>,
    txt: Option<String>,
    tr: Option<String>,
    temp: Option<String>,
}

/// A row's words in each column, the hits marked: a word-level text's own hot words, and in a translation the
/// words aligned to them (its markup names the tokens each word renders).
fn cells_of(units: &[EditionContent], columns: &[(String, Column)], catalogue: &HashMap<String, Edition>) -> Row {
    let tokens: HashMap<&str, Vec<Token>> = units
        .iter()
        .filter_map(|u| Some((u.edition.as_str(), serde_json::from_str::<Vec<Token>>(u.content_json.as_ref()?.get()).ok()?)))
        .collect();
    let hot: HashSet<String> = tokens
        .iter()
        .flat_map(|(edition, toks)| {
            let prefix = catalogue.get(*edition).and_then(|e| e.coordinate_prefix.clone()).unwrap_or_default();
            toks.iter().filter(|t| t.temp.as_deref() == Some("hot")).filter_map(move |t| Some(format!("{prefix}{}", t.id?)))
        })
        .collect();
    let cells = columns
        .iter()
        .map(|(slug, _)| {
            units
                .iter()
                .filter(|u| &u.edition == slug && u.content_type != "heading")
                .flat_map(|u| match &u.content_json {
                    Some(raw) => json_words(serde_json::from_str::<Vec<Token>>(raw.get()).unwrap_or_default()),
                    None => html_words(u.content_html.as_deref().unwrap_or(""), &hot),
                })
                .collect()
        })
        .collect();
    Row { reference: None, cells }
}

/// A word-level text's words: tokens joined until one is followed by a space (Hebrew prefixes run on).
fn json_words(tokens: Vec<Token>) -> Vec<Word> {
    let mut out = Vec::new();
    let (mut text, mut hot) = (String::new(), false);
    for t in tokens {
        // Critical signs (⸀, ⸂ …) are not the words.
        text.extend(t.txt.unwrap_or_default().chars().filter(|c| !('\u{2E00}'..='\u{2E7F}').contains(c)));
        hot |= t.temp.as_deref() == Some("hot");
        let tr = t.tr.unwrap_or_default();
        text.push_str(tr.trim_end());
        if tr.chars().any(char::is_whitespace) && !text.is_empty() {
            out.push(Word { text: std::mem::take(&mut text), hot });
            hot = false;
        }
    }
    if !text.is_empty() {
        out.push(Word { text, hot });
    }
    out
}

/// A translation's words from its markup; a word is hot when a span in it renders a hot token.
fn html_words(html: &str, hot: &HashSet<String>) -> Vec<Word> {
    let mut chars: Vec<(char, bool)> = Vec::new();
    let mut lit = false;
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
            } else if lower.starts_with("<br") || lower.starts_with("</p") || lower.starts_with("</div") || lower.starts_with("</li") {
                chars.push((' ', false));
            } else if lower.starts_with("<span") {
                lit = attribute(tag, "data-h").map(|h| h.split_whitespace().any(|c| hot.contains(c))).unwrap_or(false);
            } else if lower.starts_with("</span") {
                lit = false;
            }
            rest = &rest[end..];
        } else if c == '&' {
            let end = rest.find(';').filter(|i| *i < 8).map(|i| i + 1).unwrap_or(1);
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
                chars.push((decoded, lit));
            }
            rest = &rest[end..];
        } else {
            if skip == 0 {
                chars.push((c, lit));
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    let mut out = Vec::new();
    let (mut text, mut on) = (String::new(), false);
    for (c, l) in chars {
        if c.is_whitespace() {
            if !text.is_empty() {
                out.push(Word { text: std::mem::take(&mut text), hot: on });
            }
            on = false;
        } else {
            text.push(c);
            on |= l;
        }
    }
    if !text.is_empty() {
        out.push(Word { text, hot: on });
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
    let book = display_ref.first().and_then(|b| lookup_book_by_reference_token(b)).map(|b| b.display_name).unwrap_or_default();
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
    let lemma = |k: &str| matches!(k, "lexeme" | "lexeme_normalized" | "lexeme_base" | "consonantal_root");
    let value = |k: &str, v: &str| -> String {
        if lemma(k) {
            let marks = v.len() - v.trim_end_matches('=').len();
            let base = v.trim_end_matches('=');
            return match marks {
                0 => base.to_string(),
                n => format!("{base} {}", ["II", "III", "IV", "V", "VI"].get(n - 1).copied().unwrap_or("+")),
            };
        }
        labels.get(k).and_then(|m| m.get(v)).map(|l| l.to_lowercase()).unwrap_or_else(|| v.to_string())
    };
    let mut by_term: Vec<(u32, Vec<(String, String)>, Vec<(String, String)>, bool)> = Vec::new();
    for (key, v) in terms {
        let mut parts = key.splitn(3, '.');
        let (Some("t"), Some(n), Some(rest)) = (parts.next(), parts.next().and_then(|n| n.parse::<u32>().ok()), parts.next()) else { continue };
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
        list.iter().map(|(k, v)| value(k, v)).collect::<Vec<_>>().join(" ")
    };
    by_term
        .into_iter()
        .map(|(_, mut own, mut partner, inverted)| {
            let mut s = words(&mut own);
            if !partner.is_empty() {
                s = format!("{s} \u{2192} {}", words(&mut partner)).trim().to_string();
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
        Some(r) => r.split(',').map(str::trim).filter(|t| !t.is_empty()).collect(),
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
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translations_words_are_hot_where_they_render_a_hit() {
        let hot: HashSet<String> = ["g2430".to_string()].into();
        let html = r#"<span data-w="1" data-h="g2429">For</span> <span data-w="2" data-h="g2430">love</span><sup>a</sup>, <span data-h="g2431">those</span><br/>Line"#;
        let w = html_words(html, &hot);
        assert_eq!(w.iter().map(|w| (w.text.as_str(), w.hot)).collect::<Vec<_>>(), [("For", false), ("love,", true), ("those", false), ("Line", false)]);
    }

    #[test]
    fn a_word_level_texts_tokens_join_into_words() {
        let toks: Vec<Token> = serde_json::from_str(r#"[{"id":1,"txt":"⸂בְּ"},{"id":2,"txt":"רֵאשִׁ֖ית","tr":" "},{"id":3,"txt":"בָּרָ֣א","tr":" ","temp":"hot"},{"id":4,"txt":"ὑμᾶς","tr":", "}]"#).unwrap();
        let w = json_words(toks);
        assert_eq!(w.iter().map(|w| (w.text.as_str(), w.hot)).collect::<Vec<_>>(), [("בְּרֵאשִׁ֖ית", false), ("בָּרָ֣א", true), ("ὑμᾶς,", false)]);
    }

    #[test]
    fn labels() {
        let terms: HashMap<String, String> = [("t.1.features.lexeme".into(), "ענה=".into()), ("t.0.features.tense".into(), "aorist".into()), ("t.0.features.lexeme_normalized".into(), "λεγω".into()), ("t.1.inverted".into(), "true".into())].into();
        assert_eq!(describe_terms(&terms), ["λεγω aorist", "not ענה II"]);
        assert_eq!(range_label(Some("ot,nt")), "the Old and New Testaments");
        assert_eq!(range_label(Some("nt")), "the New Testament");
        assert_eq!(range_label(Some("GEN 3,dc")), "the Apocrypha and Genesis 3");
        assert_eq!(hit_reference("JHN/3/16").as_deref(), Some("JHN 3:16"));
        assert_eq!(thousands(1727), "1,727");
    }
}
