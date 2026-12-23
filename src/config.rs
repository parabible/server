use std::time::Duration;

use once_cell::sync::Lazy;

pub struct Config {
    pub server_host: String,
    pub server_port: u16,
    /// The serving artifacts built by data3 (`pb3-compile`). Every endpoint
    /// reads them; the server will not start without them.
    pub artifact_dir: String,
    /// The Hebrew and Greek font of the link-preview cards (`PREVIEW_FONT`).
    /// Its licence is not the code's, so it is read at run time and not
    /// compiled in; without it every card is the fixed one.
    pub preview_font: String,
    /// The SQLite file analytics events go to (see `crate::analytics`).
    /// Unset, events are accepted and dropped.
    pub analytics_db: Option<String>,
    /// The most the analytics file may grow to (`ANALYTICS_MAX_MB`, 1024 by
    /// default); events past it are dropped.
    pub analytics_max_bytes: u64,
    /// Request jobs that may run at once (`crate::api::compute`); the cores
    /// the process may use, by default.
    pub compute_permits: usize,
    /// The longest any request may take (`REQUEST_TIMEOUT_SECS`). A request
    /// job waits at most 3/8 of it for a permit (`crate::api::compute`).
    pub request_timeout: Duration,
}

pub static CONFIG: Lazy<Config> = Lazy::new(|| {
    Config {
        artifact_dir: std::env::var("ARTIFACT_DIR")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/artifacts".into()),
        preview_font: std::env::var("PREVIEW_FONT")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "assets/fonts/SBL_BLit.ttf".into()),
        analytics_db: std::env::var("ANALYTICS_DB").ok().filter(|v| !v.is_empty()),
        analytics_max_bytes: std::env::var("ANALYTICS_MAX_MB")
            .ok()
            .and_then(|mb| mb.parse::<u64>().ok())
            .filter(|&mb| mb > 0)
            .and_then(|mb| mb.checked_mul(1024 * 1024))
            .unwrap_or(1024 * 1024 * 1024),
        compute_permits: std::env::var("COMPUTE_PERMITS")
            .ok()
            .and_then(|p| p.parse().ok())
            .filter(|&p| p > 0)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get())),
        // The slowest request measured at production's two CPUs is a first
        // profile of καί, about 1.6 s; a debug build runs ten to thirty
        // times slower, and the tests run side by side on a loaded machine.
        request_timeout: Duration::from_secs(
            std::env::var("REQUEST_TIMEOUT_SECS")
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|&s| s > 0)
                .unwrap_or(if cfg!(debug_assertions) || cfg!(test) {
                    300
                } else {
                    8
                }),
        ),
        server_host: std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
        server_port: std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
    }
});
