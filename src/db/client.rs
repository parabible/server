use std::sync::Arc;

use clickhouse::Client;
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::config::CONFIG;

/// A ClickHouse client wrapper that limits concurrent query execution
/// via a semaphore. This prevents overwhelming ClickHouse in
/// resource-constrained environments.
#[derive(Clone)]
pub struct DbClient {
    client: Client,
    semaphore: Arc<Semaphore>,
}

impl DbClient {
    pub fn new() -> Self {
        let client = Client::default()
            .with_url(&CONFIG.clickhouse_url)
            .with_user(&CONFIG.clickhouse_user)
            .with_password(&CONFIG.clickhouse_password)
            .with_database(&CONFIG.clickhouse_db);

        let max_concurrent = CONFIG.max_db_concurrent_queries;
        tracing::info!(
            max_concurrent,
            "Initializing DbClient with query concurrency limit"
        );

        Self {
            client,
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
        }
    }

    pub async fn query_fetch_all<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self,
        sql: &str,
    ) -> Result<Vec<T>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_all().await
    }

    pub async fn query_fetch_one<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self,
        sql: &str,
    ) -> Result<T, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_one().await
    }

    pub async fn query_fetch_optional<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self,
        sql: &str,
    ) -> Result<Option<T>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_optional().await
    }

    /// Fetch query results as raw bytes in the given format (e.g. "JSON", "JSONEachRow").
    /// The permit is held until the full response is collected.
    pub async fn query_fetch_bytes(
        &self,
        sql: &str,
        format: &str,
    ) -> Result<Vec<u8>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        let mut cursor = self.client.query(sql).fetch_bytes(format)?;
        let bytes = cursor.collect().await?;
        Ok(bytes.to_vec())
    }
}
