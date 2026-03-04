use crate::db::client::DbClient;
use crate::services::{
    EditionService, LexiconService, ResourceService, SearchService, TextService,
};

pub struct AppState {
    pub db: DbClient,
    pub text_service: TextService,
    pub search_service: SearchService,
    pub edition_service: EditionService,
    pub lexicon_service: LexiconService,
    pub resource_service: ResourceService,
}

impl AppState {
    pub fn new() -> Self {
        let db = DbClient::new();
        Self {
            text_service: TextService::new(db.clone()),
            search_service: SearchService::new(db.clone()),
            lexicon_service: LexiconService::new(db.clone()),
            edition_service: EditionService::new(db.clone()),
            resource_service: ResourceService::new(db.clone()),
            db,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
