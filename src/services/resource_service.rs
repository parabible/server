use std::sync::Arc;

use crate::artifacts::Artifacts;
use crate::error::AppError;
use crate::models::rows::ResourceRow;

pub struct ResourceService {
    artifacts: Arc<Artifacts>,
}

impl ResourceService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self { artifacts }
    }

    /// The rows meta.json carries, ordered by slug.
    fn rows(&self) -> Result<Vec<ResourceRow>, AppError> {
        let value = self
            .artifacts
            .docs
            .meta
            .get("reference_resources")
            .cloned()
            .ok_or_else(|| AppError::Internal("meta.json has no reference_resources".into()))?;
        serde_json::from_value::<Vec<ResourceRow>>(value)
            .map_err(|err| {
                AppError::Internal(format!("meta.json reference_resources unreadable: {err}"))
            })
            .map(|mut rows| {
                rows.sort_by(|a, b| a.resource_slug.cmp(&b.resource_slug));
                rows
            })
    }

    /// List resources with optional type filter
    pub async fn get_resources(
        &self,
        resource_type: Option<&str>,
    ) -> Result<Vec<ResourceRow>, AppError> {
        let rows = self.rows()?;
        Ok(match resource_type {
            Some(wanted) => rows
                .into_iter()
                .filter(|row| row.resource_type == wanted)
                .collect(),
            None => rows,
        })
    }

    /// Get a single resource by slug
    pub async fn get_resource_by_slug(&self, slug: &str) -> Result<Option<ResourceRow>, AppError> {
        Ok(self
            .rows()?
            .into_iter()
            .find(|row| row.resource_slug == slug))
    }
}
