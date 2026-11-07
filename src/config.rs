use once_cell::sync::Lazy;

pub struct Config {
    pub server_host: String,
    pub server_port: u16,
    /// The serving artifacts built by data3 (`pb3-compile`). Every endpoint
    /// reads them; the server will not start without them.
    pub artifact_dir: String,
    /// The SQLite file analytics events go to (see `crate::analytics`).
    /// Unset, events are accepted and dropped.
    pub analytics_db: Option<String>,
}

pub static CONFIG: Lazy<Config> = Lazy::new(|| {
    dotenvy::dotenv().ok();
    Config {
        artifact_dir: std::env::var("ARTIFACT_DIR")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/artifacts".into()),
        analytics_db: std::env::var("ANALYTICS_DB").ok().filter(|v| !v.is_empty()),
        server_host: std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
        server_port: std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
    }
});
