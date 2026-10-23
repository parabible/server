use once_cell::sync::Lazy;

pub struct Config {
    pub server_host: String,
    pub server_port: u16,
    /// The serving artifacts built by data3 (`pb3-compile`). Every endpoint
    /// reads them; the server will not start without them.
    pub artifact_dir: String,
}

pub static CONFIG: Lazy<Config> = Lazy::new(|| {
    dotenvy::dotenv().ok();
    Config {
        artifact_dir: std::env::var("ARTIFACT_DIR")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/artifacts".into()),
        server_host: std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
        server_port: std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
    }
});
