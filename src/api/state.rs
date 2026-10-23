use std::path::Path;
use std::sync::Arc;

use crate::artifacts::Artifacts;
use crate::config::CONFIG;
use crate::services::{
    EditionService, LexemeService, LexiconService, ResourceService, SearchService, TextService,
};

pub struct AppState {
    pub artifacts: Arc<Artifacts>,
    pub text_service: TextService,
    pub search_service: SearchService,
    pub edition_service: EditionService,
    pub lexicon_service: LexiconService,
    pub lexeme_service: LexemeService,
    pub resource_service: ResourceService,
}

impl AppState {
    pub fn new() -> Self {
        // Every endpoint reads the artifacts, so an unreadable directory is
        // fatal at startup rather than a stream of failed requests later.
        let dir = CONFIG.artifact_dir.as_str();
        let artifacts = match Artifacts::open(Path::new(dir)) {
            Ok(loaded) => {
                tracing::info!(
                    artifact_dir = dir,
                    schema_version = loaded.schema_version,
                    family_edges = loaded.families.edges(),
                    "Loaded serving artifacts"
                );
                Arc::new(loaded)
            }
            Err(err) => panic!("the artifacts in ARTIFACT_DIR ({dir}) could not be loaded: {err}"),
        };
        // Rendering groups take about half a second to derive from the
        // alignment; do it now rather than on the first profile.
        let warm = Arc::clone(&artifacts);
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let groups = warm.rendering_groups();
            tracing::info!(
                editions = groups.edition_count(),
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                "Derived rendering groups"
            );
        });

        Self {
            text_service: TextService::new(artifacts.clone()),
            search_service: SearchService::new(artifacts.clone()),
            lexicon_service: LexiconService::new(artifacts.clone()),
            lexeme_service: LexemeService::new(artifacts.clone()),
            edition_service: EditionService::new(artifacts.clone()),
            resource_service: ResourceService::new(artifacts.clone()),
            artifacts,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
