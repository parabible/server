use crate::db::client::DbClient;
use crate::db::models::ResourceRow;
use crate::error::AppError;
use crate::validation::escape_sql_string;

pub struct ResourceService {
    db: DbClient,
}

impl ResourceService {
    pub fn new(db: DbClient) -> Self {
        Self { db }
    }

    /// List resources with optional type filter
    pub async fn get_resources(
        &self,
        resource_type: Option<&str>,
    ) -> Result<Vec<ResourceRow>, AppError> {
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
