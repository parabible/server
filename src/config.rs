use once_cell::sync::Lazy;

pub struct Config {
    pub clickhouse_url: String,
    pub clickhouse_user: String,
    pub clickhouse_password: String,
    pub clickhouse_db: String,
    pub server_host: String,
    pub server_port: u16,
    pub max_db_concurrent_queries: usize,
}

pub static CONFIG: Lazy<Config> = Lazy::new(|| {
    dotenvy::dotenv().ok();
    Config {
        clickhouse_url: std::env::var("CLICKHOUSE_URL")
            .unwrap_or_else(|_| "http://localhost:8123".into()),
        clickhouse_user: std::env::var("CLICKHOUSE_USER")
            .unwrap_or_else(|_| "default".into()),
        clickhouse_password: std::env::var("CLICKHOUSE_PASSWORD")
            .unwrap_or_else(|_| "".into()),
        clickhouse_db: std::env::var("CLICKHOUSE_DB")
            .unwrap_or_else(|_| "parabible".into()),
        server_host: std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
        server_port: std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
        max_db_concurrent_queries: std::env::var("MAX_DB_QUERIES")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(10),
    }
});
