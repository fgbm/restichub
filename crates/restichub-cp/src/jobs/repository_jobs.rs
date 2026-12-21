//! The init and the test access of a repository (FR-RP-02).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use restichub_compiler::ValidatedJob;
use restichub_db::audit::{AuditAction, diff};
use restichub_db::jobs::{self as job_repo, NewJob};
use restichub_db::repositories as repo;
use restichub_db::{AgentId, JobId, JobKind, JobStatus, RepositoryId};
use restichub_proto::agent::v1::{
    ControlMessage, InitStep, Job as ProtoJob, Step, TestAccessStep, control_message, step,
};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;

use super::access::repository_access;
use super::{
    JOB_TIMEOUT_SECONDS, JobView, ensure_agent_active, planned_steps, repository_fingerprint,
    resolve_agent,
};
use crate::api_path::ApiPath;
use crate::clock::timestamp;
use crate::context::{Operation, RequestContext};
use crate::error::{ApiError, map_write_error};
use crate::json::ApiJson;
use crate::state::AppState;
use crate::values::{parse_id, parse_optional_id};

/// How long an on-demand job stays valid after the control plane issues it (ADR-0020).
const JOB_LIFETIME: time::Duration = time::Duration::minutes(30);

/// Timeout of one step of a repository job (FR-AG-05).
const STEP_TIMEOUT_SECONDS: u32 = 600;

/// The request body of an init or a test-access action.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct JobActionRequest {
    /// The agent that runs the job. An absent value uses the maintenance agent of the repository. A
    /// local-path repository needs an explicit or a maintenance agent.
    #[serde(default)]
    pub agent_id: Option<String>,
}

/// Initializes a repository from a selected agent (FR-RP-02).
///
/// The job runs `test_access` first and `init` after it, so the agent never re-initializes an
/// existing repository. An offline agent gives HTTP 409 `agent_offline`.
#[utoipa::path(
    post,
    path = "/api/v1/repositories/{id}/init",
    tags = ["repositories"],
    summary = "Initializes a repository from an agent.",
    description = "The control plane sends the repository password and the backend credentials with the signed job only. An offline agent gives HTTP 409 `agent_offline`.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = JobActionRequest,
    responses(
        (status = 202, description = "The job is sent to the agent.", body = JobView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The agent is offline.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn init_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<JobActionRequest>,
) -> Result<(StatusCode, Json<JobView>), ApiError> {
    context.authorize(Operation::RepositoriesWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let agent_id = parse_optional_id::<AgentId>("agent_id", body.agent_id.as_deref())?;
    let job =
        create_repository_job(&state, &context, repository_id, agent_id, JobKind::Init).await?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Tests the access to a repository from a selected agent (FR-RP-02).
///
/// The job runs `restic cat config`, which is read-only. A missing repository gives the typed result
/// `not_initialized`, not an error. A wrong password gives `config_error`.
#[utoipa::path(
    post,
    path = "/api/v1/repositories/{id}/test-access",
    tags = ["repositories"],
    summary = "Tests the access to a repository from an agent.",
    description = "The job runs `restic cat config`. A missing repository gives the typed result `not_initialized`. An offline agent gives HTTP 409 `agent_offline`.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = JobActionRequest,
    responses(
        (status = 202, description = "The job is sent to the agent.", body = JobView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The agent is offline.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn test_access_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<JobActionRequest>,
) -> Result<(StatusCode, Json<JobView>), ApiError> {
    context.authorize(Operation::RepositoriesWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let agent_id = parse_optional_id::<AgentId>("agent_id", body.agent_id.as_deref())?;
    let job = create_repository_job(
        &state,
        &context,
        repository_id,
        agent_id,
        JobKind::TestAccess,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Builds, signs and sends one repository job (FR-PR-03, FR-PR-05).
async fn create_repository_job(
    state: &AppState,
    context: &RequestContext,
    repository_id: RepositoryId,
    explicit_agent: Option<AgentId>,
    kind: JobKind,
) -> Result<JobView, ApiError> {
    let now = state.auth().clock.now();
    let expires_at = now + JOB_LIFETIME;
    let job_id = JobId::new();
    let created_by = crate::secrets::actor_user(&context.actor);

    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    // The read locks the row: a concurrent delete cannot remove the repository between the read and
    // the job create. A repository of another tenant gives HTTP 404 (AC-TN-01).
    let Some(repository) = repo::get_for_update(&mut tx, repository_id).await? else {
        return Err(ApiError::not_found());
    };
    // An initialized repository is never re-initialized.
    if kind == JobKind::Init && repository.initialized {
        return Err(ApiError::conflict());
    }
    let agent_id = resolve_agent(&repository, explicit_agent, kind)?;
    ensure_agent_active(&mut tx, agent_id).await?;
    // The MVP holds no queue for an on-demand job. The check comes before the secret read, so an
    // offline agent writes no delivery record.
    if !state.agent_registry().is_online(agent_id) {
        return Err(ApiError::agent_offline());
    }

    let fingerprint = repository_fingerprint(&repository);
    // One active job for each repository. The partial unique index carries the
    // invariant, so a second job gives HTTP 409.
    job_repo::create(
        &mut tx,
        &NewJob {
            id: job_id,
            kind,
            agent_id,
            repository_id: Some(repository_id),
            plan_id: None,
            fire_time: None,
            expires_at: Some(expires_at),
            location_fingerprint: Some(fingerprint),
            created_by,
        },
    )
    .await
    .map_err(map_write_error)?;

    let provider = state
        .kek()
        .ok_or_else(|| ApiError::internal("the server holds no key encryption key provider"))?;
    let access = repository_access(&mut tx, provider, &repository, agent_id, job_id).await?;
    let proto_job = ProtoJob {
        job_id: job_id.to_string(),
        tenant_id: context.tenant_id.to_string(),
        agent_id: agent_id.to_string(),
        issued_at: Some(timestamp(now)),
        expires_at: Some(timestamp(expires_at)),
        timeout_seconds: JOB_TIMEOUT_SECONDS,
        stall_timeout_seconds: 0,
        repositories: vec![access],
        steps: repository_steps(kind, &repository_id.to_string()),
    };
    // The control plane validates before it signs the job (FR-PR-10, ADR-0021).
    let validated = ValidatedJob::new(proto_job).map_err(|rejection| {
        ApiError::internal(format!(
            "the control plane built a job that does not validate: {:?}",
            rejection.reason
        ))
    })?;

    let mut event = context.audit_event(AuditAction::JobRun, "job", job_id.as_uuid());
    event.diff = Some(diff(
        None,
        Some(&json!({
            "kind": kind.as_str(),
            "repository_id": repository_id.to_string(),
            "agent_id": agent_id.to_string(),
        })),
        &[],
    ));
    restichub_db::audit::insert(&mut tx, &event).await?;
    restichub_db::job_steps::plan_described(
        &mut tx,
        job_id,
        &planned_steps(&validated.job().steps),
    )
    .await?;
    tx.commit().await?;

    let signing = state
        .job_signing()
        .ok_or_else(|| ApiError::internal("the server holds no job signing key set"))?;
    let signed = match signing.sign_job(state.db(), validated.job()).await {
        Ok(signed) => signed,
        Err(error) => {
            // A signing failure must not leave the job queued forever.
            let mut tx = state.db().begin_tenant(context.tenant_id).await?;
            let _ = job_repo::mark_refused(&mut tx, job_id, "signing_failed", now).await;
            let _ = tx.commit().await;
            return Err(ApiError::from(error));
        }
    };

    let sent = state.agent_registry().send_to_agent(
        agent_id,
        ControlMessage {
            payload: Some(control_message::Payload::SignedJob(signed)),
        },
    );

    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    if sent {
        job_repo::mark_sent(
            &mut tx,
            job_id,
            now,
            i32::try_from(JOB_TIMEOUT_SECONDS).unwrap_or(i32::MAX),
        )
        .await?;
    } else {
        job_repo::mark_refused(&mut tx, job_id, "agent_offline", now).await?;
    }
    let job = job_repo::get(&mut tx, job_id).await?;
    tx.commit().await?;

    state.events().job_status(
        context.tenant_id,
        job_id,
        agent_id,
        if sent {
            JobStatus::Sent
        } else {
            JobStatus::Failed
        },
    );
    if !sent {
        return Err(ApiError::agent_offline());
    }
    let Some(job) = job else {
        return Err(ApiError::internal("the job is not found after the send"));
    };
    Ok(JobView::from(&job))
}

/// The ordered steps that the agent runs for one repository job (FR-RP-02).
///
/// A `test_access` step always comes first. An `init` job adds the `init` step after it, so the
/// agent runs `init` only when the repository does not exist. A bare init never leaves the control
/// plane.
fn repository_steps(kind: JobKind, repository_id: &str) -> Vec<Step> {
    let mut steps = vec![Step {
        step_id: "test-access".to_owned(),
        timeout_seconds: STEP_TIMEOUT_SECONDS,
        kind: Some(step::Kind::TestAccess(TestAccessStep {
            repository_id: repository_id.to_owned(),
        })),
    }];
    if kind == JobKind::Init {
        steps.push(Step {
            step_id: "init".to_owned(),
            timeout_seconds: STEP_TIMEOUT_SECONDS,
            kind: Some(step::Kind::Init(InitStep {
                repository_id: repository_id.to_owned(),
            })),
        });
    }
    steps
}
