use std::path::Path;
use std::sync::Arc;

use crate::analytics::Analytics;
use crate::api::caching::build_tag;
use crate::api::compute::Compute;
use crate::artifacts::Artifacts;
use crate::config::CONFIG;
use crate::services::{
    DocumentService, EditionService, LexemeService, LexiconService, ResourceService, SearchService,
    TextService,
};

pub struct AppState {
    pub artifacts: Arc<Artifacts>,
    pub text_service: TextService,
    pub document_service: DocumentService,
    pub search_service: SearchService,
    pub edition_service: EditionService,
    pub lexicon_service: LexiconService,
    pub lexeme_service: LexemeService,
    pub resource_service: ResourceService,
    pub analytics: Analytics,
    pub compute: Compute,
    /// The ETag of every cacheable response (`crate::api::caching`).
    pub cache_tag: String,
}

impl AppState {
    pub fn new() -> Self {
        let mut state = Self::open(Path::new(&CONFIG.artifact_dir));
        if let Some(path) = &CONFIG.analytics_db {
            // Not fatal: a server that cannot count visitors should still serve them.
            match Analytics::open(path, CONFIG.analytics_max_bytes) {
                Ok(analytics) => state.analytics = analytics,
                Err(err) => tracing::error!(%err, path, "could not open the analytics database"),
            }
        }
        state
    }

    /// The state over one artifact directory, as `new` builds it from
    /// `ARTIFACT_DIR`.
    pub fn open(dir: &Path) -> Self {
        // Every endpoint reads the artifacts, so an unreadable directory is
        // fatal at startup rather than a stream of failed requests later.
        let artifacts = match Artifacts::open(dir) {
            Ok(loaded) => {
                tracing::info!(
                    artifact_dir = %dir.display(),
                    schema_version = loaded.schema_version,
                    family_edges = loaded.families.edges(),
                    document_chapters = loaded.documents.chapter_count(),
                    "Loaded serving artifacts"
                );
                Arc::new(loaded)
            }
            Err(err) => panic!(
                "the artifacts in ARTIFACT_DIR ({}) could not be loaded: {err}",
                dir.display()
            ),
        };
        // Rendering groups take about half a second to derive from the
        // alignment; do it now rather than on the first profile. The
        // lexemes' order, ten milliseconds, likewise before the first
        // headword is looked up by prefix.
        let warm = Arc::clone(&artifacts);
        std::thread::spawn(move || {
            warm.lexicon.warm();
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
            document_service: DocumentService::new(artifacts.clone()),
            search_service: SearchService::new(artifacts.clone(), dir),
            lexicon_service: LexiconService::new(artifacts.clone()),
            lexeme_service: LexemeService::new(artifacts.clone()),
            edition_service: EditionService::new(artifacts.clone()),
            resource_service: ResourceService::new(artifacts.clone()),
            analytics: Analytics::disabled(),
            compute: Compute::new(CONFIG.compute_permits, CONFIG.request_timeout * 3 / 8),
            cache_tag: build_tag(dir),
            artifacts,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
