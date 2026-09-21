use std::path::Path;
use std::sync::Arc;

use crate::artifacts::Artifacts;
use crate::config::CONFIG;
use crate::db::client::DbClient;
use crate::services::{
    EditionService, LexemeService, LexiconService, ResourceService, SearchService, TextService,
};

pub struct AppState {
    pub db: DbClient,
    pub artifacts: Option<Arc<Artifacts>>,
    pub text_service: TextService,
    pub search_service: SearchService,
    pub edition_service: EditionService,
    pub lexicon_service: LexiconService,
    pub lexeme_service: LexemeService,
    pub resource_service: ResourceService,
}

impl AppState {
    pub fn new() -> Self {
        let db = DbClient::new();

        // Opt-in: without ARTIFACT_DIR the server behaves exactly as before.
        // A present-but-unreadable directory is fatal rather than silently
        // falling back, so a bad mount cannot masquerade as a slow deploy.
        let artifacts = match CONFIG.artifact_dir.as_deref() {
            None => None,
            Some(dir) => match Artifacts::open(Path::new(dir)) {
                Ok(loaded) => {
                    tracing::info!(
                        artifact_dir = dir,
                        schema_version = loaded.schema_version,
                        family_edges = loaded.families.edges(),
                        "Loaded serving artifacts"
                    );
                    let loaded = Arc::new(loaded);
                    // Rendering groups take about half a second to derive from
                    // the alignment; do it now rather than on the first profile.
                    let warm = Arc::clone(&loaded);
                    std::thread::spawn(move || {
                        let started = std::time::Instant::now();
                        let groups = warm.rendering_groups();
                        tracing::info!(
                            editions = groups.edition_count(),
                            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                            "Derived rendering groups"
                        );
                    });
                    Some(loaded)
                }
                Err(err) => panic!("ARTIFACT_DIR is set but the artifacts could not be loaded: {err}"),
            },
        };

        Self {
            text_service: TextService::with_artifacts(db.clone(), artifacts.clone()),
            search_service: SearchService::with_artifacts(db.clone(), artifacts.clone()),
            lexicon_service: LexiconService::with_artifacts(db.clone(), artifacts.clone()),
            lexeme_service: LexemeService::with_artifacts(artifacts.clone()),
            edition_service: EditionService::with_artifacts(db.clone(), artifacts.clone()),
            resource_service: ResourceService::with_artifacts(db.clone(), artifacts.clone()),
            artifacts,
            db,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
