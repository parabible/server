use std::collections::HashSet;

use tokio::sync::RwLock;

use crate::db::client::DbClient;
use crate::db::models::TextualEditionRow;
use crate::error::AppError;
use crate::models::domain::{Edition, EditionUrl};

pub struct EditionService {
    db: DbClient,
    cache: RwLock<Option<EditionCache>>,
}

#[derive(Clone)]
struct EditionCache {
    editions: Vec<Edition>,
    valid_slugs: HashSet<String>,
}

impl EditionService {
    pub fn new(db: DbClient) -> Self {
        Self {
            db,
            cache: RwLock::new(None),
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

    async fn get_cache(&self) -> Result<EditionCache, AppError> {
        // Check cache
        {
            let cache = self.cache.read().await;
            if let Some(ref cache) = *cache {
                return Ok(cache.clone());
            }
        }

        // Query DB
        let query = "SELECT edition_slug, title, shortname, description, language, \
                     CAST(reading_direction AS String) AS reading_direction, \
                     license, copyright_holders, url_labels, url_urls, ref_delimiters, spine_edition, \
                     corpora, has_word_level_data, has_apparatus, has_syntax_data \
                     FROM textual_editions ORDER BY edition_slug";

        let rows: Vec<TextualEditionRow> = self.db.query_fetch_all(query).await?;
        let editions: Vec<Edition> = rows.into_iter().map(|row| row.into()).collect();
        let valid_slugs = editions
            .iter()
            .map(|edition| edition.slug.clone())
            .collect::<HashSet<_>>();
        let edition_cache = EditionCache {
            editions,
            valid_slugs,
        };

        // Populate cache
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
            has_word_level_data: row.has_word_level_data != 0,
            has_apparatus: row.has_apparatus != 0,
            has_syntax_data: row.has_syntax_data != 0,
        }
    }
}
