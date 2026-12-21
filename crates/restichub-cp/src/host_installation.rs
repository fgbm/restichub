//! The installation settings of the hosts of an organization (FR-IN-11, ADR-0057).
//!
//! The web UI puts them into the commands that it shows. The control plane sends them to no agent.

use axum::Json;
use axum::extract::State;
use restichub_db::audit::{AuditAction, diff};
use restichub_db::host_installation::{self as repo, ResticSource};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::context::{Operation, RequestContext};
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::server::AppState;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostInstallation {
    pub restic_source: ResticSource,
}

/// Reads the installation settings of the hosts.
#[utoipa::path(
    get,
    path = "/api/v1/host-installation",
    tags = ["hosts"],
    security(("cookie" = []), ("bearer" = [])),
    responses(
        (status = 200, description = "The settings.", body = HostInstallation),
        crate::error::ProtectedResponses,
    )
)]
pub async fn get_host_installation(
    State(state): State<AppState>,
    context: RequestContext,
) -> Result<Json<HostInstallation>, ApiError> {
    context.authorize(Operation::HostInstallationRead)?;
    let restic_source = context
        .tenant_tx(&state, async |tx| Ok(repo::restic_source(tx).await?))
        .await?;
    Ok(Json(HostInstallation { restic_source }))
}

/// Changes the installation settings of the hosts.
#[utoipa::path(
    put,
    path = "/api/v1/host-installation",
    tags = ["hosts"],
    security(("cookie" = []), ("bearer" = [])),
    request_body = HostInstallation,
    responses(
        (status = 200, description = "The settings after the change.", body = HostInstallation),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
    )
)]
pub async fn put_host_installation(
    State(state): State<AppState>,
    context: RequestContext,
    ApiJson(body): ApiJson<HostInstallation>,
) -> Result<Json<HostInstallation>, ApiError> {
    context.authorize(Operation::HostInstallationWrite)?;
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    let before = HostInstallation {
        restic_source: repo::restic_source(&mut tx).await?,
    };
    repo::set_restic_source(&mut tx, body.restic_source).await?;
    let mut event = context.audit_event(
        AuditAction::HostInstallationUpdate,
        "host_installation",
        context.tenant_id.as_uuid(),
    );
    event.diff = Some(diff(
        Some(&serde_json::json!(before)),
        Some(&serde_json::json!(body)),
        &[],
    ));
    restichub_db::audit::insert(&mut tx, &event).await?;
    tx.commit().await?;
    Ok(Json(body))
}
