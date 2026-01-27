use clickhouse::Client;

use crate::db::client::create_client;
use crate::services::{SearchService, TextService};

pub struct AppState {
    pub db: Client,
    pub text_service: TextService,
    pub search_service: SearchService,
}

impl AppState {
    pub fn new() -> Self {
        let db = create_client();
        Self {
            text_service: TextService::new(db.clone()),
            search_service: SearchService::new(db.clone()),
            db,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
