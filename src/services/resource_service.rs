use std::sync::Arc;

use crate::artifacts::Artifacts;
use crate::db::client::DbClient;
use crate::db::models::ResourceRow;
use crate::error::AppError;
use crate::validation::escape_sql_string;

pub struct ResourceService {
    db: DbClient,
    artifacts: Option<Arc<Artifacts>>,
}

impl ResourceService {
    pub fn new(db: DbClient) -> Self {
        Self::with_artifacts(db, None)
    }

    pub fn with_artifacts(db: DbClient, artifacts: Option<Arc<Artifacts>>) -> Self {
        Self { db, artifacts }
    }

    /// The six rows meta.json carries, ordered by slug as the query was.
    fn from_artifacts(&self) -> Option<Result<Vec<ResourceRow>, AppError>> {
        let artifacts = self.artifacts.as_ref()?;
        let value = artifacts.docs.meta.get("reference_resources")?.clone();
        Some(
            serde_json::from_value::<Vec<ResourceRow>>(value)
                .map_err(|err| {
                    AppError::Internal(format!("meta.json reference_resources unreadable: {err}"))
                })
                .map(|mut rows| {
                    rows.sort_by(|a, b| a.resource_slug.cmp(&b.resource_slug));
                    rows
                }),
        )
    }

    /// List resources with optional type filter
    pub async fn get_resources(
        &self,
        resource_type: Option<&str>,
    ) -> Result<Vec<ResourceRow>, AppError> {
        if let Some(rows) = self.from_artifacts() {
            let rows = rows?;
            return Ok(match resource_type {
                Some(wanted) => rows
                    .into_iter()
                    .filter(|row| row.resource_type == wanted)
                    .collect(),
                None => rows,
            });
        }

        let mut sql = "SELECT resource_slug, resource_type, title, shortname, description, license, copyright_holders, publication_year FROM reference_resources".to_string();

        if let Some(r_type) = resource_type {
            sql.push_str(&format!(
                " WHERE resource_type = '{}'",
                escape_sql_string(r_type)
            ));
        }

        sql.push_str(" ORDER BY resource_slug");

        Ok(self.db.query_fetch_all(&sql).await?)
    }

    /// Get a single resource by slug
    pub async fn get_resource_by_slug(&self, slug: &str) -> Result<Option<ResourceRow>, AppError> {
        if let Some(rows) = self.from_artifacts() {
            return Ok(rows?.into_iter().find(|row| row.resource_slug == slug));
        }

        let sql = format!(
            "SELECT resource_slug, resource_type, title, shortname, description, license, copyright_holders, publication_year 
             FROM reference_resources 
             WHERE resource_slug = '{}' 
             LIMIT 1",
            escape_sql_string(slug)
        );

        Ok(self.db.query_fetch_optional(&sql).await?)
    }
}
