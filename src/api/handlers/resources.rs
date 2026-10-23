use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Resource, ResourcesResponse};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct ResourceParams {
    pub resource_type: Option<String>,
}

/// List available resources
#[utoipa::path(
    get,
    path = "/v1/resources",
    params(
        ("resource_type" = Option<String>, Query, description = "Filter by resource type (e.g., lexicon)")
    ),
    responses(
        (status = 200, description = "List of resources", body = ResourcesResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_resources(
    State(state): State<Arc<AppState>>,
    Query(params): Query<ResourceParams>,
) -> Result<Json<ResourcesResponse>, AppError> {
    let rows = state
        .resource_service
        .get_resources(params.resource_type.as_deref())
        .await?;

    let resources = rows
        .into_iter()
        .map(|r| Resource {
            resource_slug: r.resource_slug,
            resource_type: r.resource_type,
            resource_title: r.title,
            shortname: r.shortname,
            description: None,
            license: None,
            copyright_holders: None,
            publication_year: None,
        })
        .collect();

    Ok(Json(ResourcesResponse { resources }))
}

/// Get resource details by slug
#[utoipa::path(
    get,
    path = "/v1/resources/{slug}",
    params(
        ("slug" = String, Path, description = "Resource slug (e.g., lexicon.sdbg)")
    ),
    responses(
        (status = 200, description = "Detailed resource metadata", body = Resource),
        (status = 404, description = "Resource not found", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_resource(
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
) -> Result<Json<Resource>, AppError> {
    let r = state
        .resource_service
        .get_resource_by_slug(&slug)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Resource {} not found", slug)))?;

    Ok(Json(Resource {
        resource_slug: r.resource_slug,
        resource_type: r.resource_type,
        resource_title: r.title,
        shortname: r.shortname,
        description: if r.description.is_empty() {
            None
        } else {
            Some(r.description)
        },
        license: if r.license.is_empty() {
            None
        } else {
            Some(r.license)
        },
        copyright_holders: if r.copyright_holders.is_empty() {
            None
        } else {
            Some(r.copyright_holders)
        },
        publication_year: if r.publication_year == 0 {
            None
        } else {
            Some(r.publication_year)
        },
    }))
}
