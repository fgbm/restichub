//! The public downloads of the packages, the install scripts and the restic release (ADR-0057).

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::{any, get};

use crate::client_ip::ClientIp;
use crate::error::ApiError;
use crate::host_files::RESTIC_DIR;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/download/{file}",
    tags = ["hosts"],
    summary = "An agent package or an install script for a host.",
    params(("file" = String, Path, description = "The name of the file.")),
    responses(
        (status = 200, description = "The file.", content_type = "application/octet-stream"),
        (status = 404, description = "No such file.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Too many downloads from this address.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "Too many downloads.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub async fn download(
    State(state): State<AppState>,
    ClientIp(client): ClientIp,
    UrlPath(file): UrlPath<String>,
) -> Result<Response, ApiError> {
    state.host_files().serve(&file, client).await
}

#[utoipa::path(
    get,
    path = "/download/restic/{file}",
    tags = ["hosts"],
    summary = "A file of the signed restic release.",
    params(("file" = String, Path, description = "The name of the file.")),
    responses(
        (status = 200, description = "The file.", content_type = "application/octet-stream"),
        (status = 404, description = "No such file.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Too many downloads from this address.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "Too many downloads.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub async fn download_restic(
    State(state): State<AppState>,
    ClientIp(client): ClientIp,
    UrlPath(file): UrlPath<String>,
) -> Result<Response, ApiError> {
    let name = format!("{RESTIC_DIR}/{file}");
    state.host_files().serve(&name, client).await
}

/// The route table serves the same handlers on the web origin.
pub fn agent_listener_routes() -> Router<AppState> {
    // The gRPC fallback of the listener would answer HTTP 200.
    let missing = || async { ApiError::not_found() };
    Router::new().route("/download/", any(missing)).nest(
        "/download",
        Router::new()
            .route("/{file}", get(download))
            .route("/restic/{file}", get(download_restic))
            .fallback(missing),
    )
}
