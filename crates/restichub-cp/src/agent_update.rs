use crate::values::parse_id;
use crate::{
    agent_stream::JobSend,
    agent_version::{AgentVersionStatus, CONTROL_PLANE_VERSION},
    api_path::ApiPath,
    context::{Operation, RequestContext},
    error::ApiError,
    json::ApiJson,
    server::AppState,
};
use axum::{extract::State, http::StatusCode};
use restichub_db::{
    AgentId, AgentStatus, DbError, TenantId,
    agent_update::{self, UpdateStatus},
    agents,
    audit::{self, Actor, AuditAction, AuditEvent, diff},
};
use restichub_proto::{
    AgentCapability,
    agent::v1::{
        AgentUpdateOutcome, AgentUpdateRequest, AgentUpdateResult, ControlMessage, control_message,
    },
};
use serde::Deserialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAgentRequest {
    pub version: String,
}

pub(crate) fn status(agent: &agents::Agent, now: OffsetDateTime) -> Option<UpdateStatus> {
    if agent.update_status == Some(UpdateStatus::Pending)
        && agent
            .update_started_at
            .is_some_and(|start| now - start > time::Duration::minutes(20))
    {
        return Some(UpdateStatus::Failed);
    }
    agent.update_status
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/update",
    tags = ["hosts"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the agent.")),
    request_body = UpdateAgentRequest,
    responses(
        (status = 202, description = "The control plane sent the update request."),
        crate::error::ProtectedResponses,
        (status = 404, description = "The agent is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The agent cannot start this update.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn update_agent(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<UpdateAgentRequest>,
) -> Result<StatusCode, ApiError> {
    context.authorize(Operation::AgentsWrite)?;
    let id = parse_id::<AgentId>("id", &id)?;
    let now = state.auth().clock.now();
    let request = Uuid::now_v7();
    let tenant = context.tenant_id;
    let keys = match state.job_signing() {
        Some(signing) => Some(signing.key_set(state.db()).await?),
        None => None,
    };
    let mut tx = state.db().begin_tenant(tenant).await?;
    let agent = agents::get_for_update(&mut tx, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let view = crate::agents::AgentView::new(&agent, now, state.host_files());
    if body.version != CONTROL_PLANE_VERSION
        || agent.status != AgentStatus::Active
        || !view.online
        || !view.supports_update
        || !matches!(view.version_status, AgentVersionStatus::UpdateAvailable)
        || view.update_status == Some(UpdateStatus::Pending)
    {
        return Err(ApiError::conflict());
    }
    let keys = keys.ok_or_else(ApiError::service_unavailable)?;
    let signed = keys.sign_update(&AgentUpdateRequest {
        request_id: request.to_string(),
        tenant_id: tenant.to_string(),
        agent_id: id.to_string(),
        version: body.version.clone(),
        issued_at_ms: now.unix_timestamp() * 1000 + i64::from(now.millisecond()),
    });
    let mut event = context.audit_event(AuditAction::AgentUpdate, "agent", id.as_uuid());
    event.diff = Some(diff(
        None,
        Some(&serde_json::json!({"request_id":request,"target_version":body.version})),
        &[],
    ));
    agent_update::start(&mut tx, id, request, now).await?;
    audit::insert(&mut tx, &event).await?;
    tx.commit().await?;
    let message = ControlMessage {
        payload: Some(control_message::Payload::AgentUpdate(signed)),
    };
    if state
        .agent_registry()
        .send_requiring(id, message, &[AgentCapability::AgentUpdateV1])
        != JobSend::Sent
    {
        finish(
            &state,
            tenant,
            id,
            request,
            UpdateStatus::Failed,
            Actor::System,
        )
        .await?;
        return Err(ApiError::conflict());
    }
    Ok(StatusCode::ACCEPTED)
}

pub(crate) async fn record(
    state: &AppState,
    tenant: TenantId,
    id: AgentId,
    result: AgentUpdateResult,
) -> Result<(), DbError> {
    let Ok(request) = Uuid::parse_str(&result.request_id) else {
        return Ok(());
    };
    let status = match result.outcome() {
        AgentUpdateOutcome::Installed => UpdateStatus::Installed,
        AgentUpdateOutcome::RolledBack => UpdateStatus::RolledBack,
        AgentUpdateOutcome::Failed => UpdateStatus::Failed,
        AgentUpdateOutcome::Busy => UpdateStatus::Busy,
        AgentUpdateOutcome::Unspecified => return Ok(()),
    };
    finish(
        state,
        tenant,
        id,
        request,
        status,
        Actor::Agent(id.as_uuid()),
    )
    .await
}

async fn finish(
    state: &AppState,
    tenant: TenantId,
    id: AgentId,
    request: Uuid,
    status: UpdateStatus,
    actor: Actor,
) -> Result<(), DbError> {
    let mut tx = state.db().begin_tenant(tenant).await?;
    if agent_update::finish(&mut tx, id, request, status).await? {
        let mut event = AuditEvent::new(AuditAction::AgentUpdate, "agent");
        event.actor = actor;
        event.object_id = Some(id.as_uuid());
        event.diff = Some(diff(
            None,
            Some(&serde_json::json!({"request_id":request,"update_status":status})),
            &[],
        ));
        audit::insert(&mut tx, &event).await?;
    }
    tx.commit().await
}
