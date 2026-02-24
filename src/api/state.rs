use crate::db::client::DbClient;
use crate::services::{EditionService, SearchService, TextService};

pub struct AppState {
    pub db: DbClient,
    pub text_service: TextService,
    pub search_service: SearchService,
    pub edition_service: EditionService,
}

impl AppState {
    pub fn new() -> Self {
        let db = DbClient::new();
        Self {
            text_service: TextService::new(db.clone()),
            search_service: SearchService::new(db.clone()),
            edition_service: EditionService::new(db.clone()),
            db,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
