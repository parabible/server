use std::collections::HashSet;
use std::sync::Arc;

use crate::artifacts::Artifacts;

use tokio::sync::RwLock;

use crate::error::AppError;
use crate::models::domain::{Edition, EditionUrl};
use crate::models::reference::lookup_book_by_reference_token;
use crate::models::rows::TextualEditionRow;

pub struct EditionService {
    cache: RwLock<Option<EditionCache>>,
    artifacts: Arc<Artifacts>,
}

#[derive(Clone)]
struct EditionCache {
    editions: Vec<Edition>,
    valid_slugs: HashSet<String>,
}

impl EditionService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self {
            cache: RwLock::new(None),
            artifacts,
        }
    }

    pub async fn get_editions(
        &self,
        corpus: Option<String>,
        language: Option<String>,
    ) -> Result<Vec<Edition>, AppError> {
        // Fetch all editions (cached)
        let all_editions = self.get_all_editions().await?;

        // Filter in memory
        let filtered = all_editions
            .into_iter()
            .filter(|e| {
                if let Some(ref c) = corpus {
                    let c_lower = c.to_lowercase();
                    if c_lower == "bible" {
                        // Bible matches if it has both OT and NT
                        if !e.corpora.iter().any(|cor| cor == "ot")
                            || !e.corpora.iter().any(|cor| cor == "nt")
                        {
                            return false;
                        }
                    } else if !e.corpora.iter().any(|cor| cor == &c_lower) {
                        return false;
                    }
                }
                if let Some(ref l) = language {
                    if e.language != *l {
                        return false;
                    }
                }
                true
            })
            .collect();

        Ok(filtered)
    }

    pub async fn validate_existing_editions(&self, editions: &[String]) -> Result<(), AppError> {
        let cache = self.get_cache().await?;
        let unknown = editions
            .iter()
            .filter(|edition| !cache.valid_slugs.contains(edition.as_str()))
            .cloned()
            .collect::<Vec<_>>();

        if unknown.is_empty() {
            Ok(())
        } else {
            Err(AppError::BadRequest(format!(
                "Unknown edition slug(s): {}",
                unknown.join(", ")
            )))
        }
    }

    async fn get_all_editions(&self) -> Result<Vec<Edition>, AppError> {
        Ok(self.get_cache().await?.editions)
    }

    /// Every edition that carries tokens, i.e. every edition a search can
    /// match in. `searchEditions=all` expands to this list.
    pub async fn word_level_edition_slugs(&self) -> Result<Vec<String>, AppError> {
        Ok(self
            .get_all_editions()
            .await?
            .into_iter()
            .filter(|e| e.has_word_level_data)
            .map(|e| e.slug)
            .collect())
    }

    async fn get_cache(&self) -> Result<EditionCache, AppError> {
        // Check cache
        {
            let cache = self.cache.read().await;
            if let Some(ref cache) = *cache {
                return Ok(cache.clone());
            }
        }

        // meta.json carries the textual_editions rows; deserialising them
        // through one row type keeps one definition of the shape.
        let mut editions: Vec<Edition> = {
            let raw = self
                .artifacts
                .docs
                .meta
                .get("textual_editions")
                .cloned()
                .unwrap_or_default();
            let rows: Vec<TextualEditionRow> =
                serde_json::from_value(raw.clone()).map_err(|err| {
                    AppError::Internal(format!("meta.json textual_editions unreadable: {err}"))
                })?;
            // Word coordinates exist only in the artifacts: the prefix an
            // original-language edition's token ids carry, and the parents a
            // translation is aligned to (lib/word_alignment.py).
            let extras = raw.as_array().cloned().unwrap_or_default();
            let mut books = self.artifacts.range.edition_books();
            rows.into_iter()
                .zip(extras)
                .map(|(row, extra)| {
                    let mut edition: Edition = row.into();
                    edition.has_page = self.artifacts.documents.has(&edition.slug);
                    // Listed under the name the book table gives each, which the data's
                    // own is held to (`api/catalogue_tests.rs`); a token the table does
                    // not know is passed on as it stands.
                    for token in books.remove(&edition.slug).unwrap_or_default() {
                        let name = lookup_book_by_reference_token(&token)
                            .map_or(token, |book| book.abbrev);
                        if !edition.books.contains(&name) {
                            edition.books.push(name);
                        }
                    }
                    edition.coordinate_prefix = extra
                        .get("coordinate_prefix")
                        .and_then(|v| v.as_str())
                        .filter(|p| !p.is_empty())
                        .map(str::to_string);
                    edition.alignments = extra
                        .get("alignments")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    edition.layout = extra
                        .get("layout")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    edition
                })
                .collect()
        };
        // The response is ordered by slug, and the order is observable;
        // meta.json is in table order.
        editions.sort_by(|a, b| a.slug.cmp(&b.slug));
        let valid_slugs = editions
            .iter()
            .map(|edition| edition.slug.clone())
            .collect::<HashSet<_>>();
        let edition_cache = EditionCache {
            editions,
            valid_slugs,
        };
        {
            let mut cache = self.cache.write().await;
            *cache = Some(edition_cache.clone());
        }
        Ok(edition_cache)
    }
}

impl From<TextualEditionRow> for Edition {
    fn from(row: TextualEditionRow) -> Self {
        // Zip url_labels and url_urls into EditionUrl structs
        let urls: Vec<EditionUrl> = row
            .url_labels
            .into_iter()
            .zip(row.url_urls)
            .map(|(label, url)| EditionUrl { label, url })
            .collect();

        Edition {
            slug: row.edition_slug,
            shortname: row.shortname,
            title: row.title,
            description: row.description,
            language: row.language,
            reading_direction: row.reading_direction,
            license: row.license,
            copyright_holders: row.copyright_holders,
            urls,
            corpora: row.corpora,
            books: Vec::new(),
            order_tradition: row.order_tradition,
            has_word_level_data: row.has_word_level_data != 0,
            has_apparatus: row.has_apparatus != 0,
            has_syntax_data: row.has_syntax_data != 0,
            has_page: false,
            coordinate_prefix: None,
            alignments: Vec::new(),
            layout: Vec::new(),
        }
    }
}
