//! The Restore endpoints: the snapshot list, the tree of a snapshot and the restore itself
//! (FR-RS-01 to FR-RS-04, ADR-0003, ADR-0035).
//!
//! An Operator starts three kinds of job. A `snapshots` job fills the list, an `ls` job reads one
//! directory of a snapshot, and a `restore` job writes the files on the target agent. The row of
//! each job holds the typed request ([`JobRequest`]); the queue builds the step and signs the job
//! (ADR-0010). The data of a restore goes from the repository to the target agent, never through
//! the control plane (ADR-0003). The target agent gets the secrets of this repository for this job
//! only, and each delivery writes a `secret_delivered` audit record (AC-PR-03, ADR-0017).
//!
//! A browse job answers a person who waits, so the API returns at once and the screen asks again
//! for the result. A directory page that a finished job listed lately comes from the stored copy
//! and starts no job (AC-RS-02). A repository of another tenant gives HTTP 404 (AC-TN-01).

mod input;
mod view;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use restichub_db::agents as agents_repo;
use restichub_db::audit::{AuditAction, diff};
use restichub_db::jobs::{self as job_repo, NewJob};
use restichub_db::queue as queue_repo;
use restichub_db::repositories as repo;
use restichub_db::restore::{self as restore_repo, JobRequest, LsRequest, SnapshotsRequest};
use restichub_db::{AgentId, JobId, JobKind, RepositoryId};
use restichub_proto::AgentCapability;
use restichub_proto::restore_path::{PathFlavor, components, is_within};
use serde::Deserialize;
use serde_json::json;
use utoipa::IntoParams;

use crate::api_path::ApiPath;
use crate::context::{Operation, RequestContext};
use crate::error::{ApiError, map_write_error};
use crate::jobs::{JobView, ensure_agent_active, resolve_agent};
use crate::json::ApiJson;
use crate::list_query::ApiQuery;
use crate::state::AppState;
use crate::validation::Reason;
use crate::values::{parse_id, parse_optional_id, parse_time};

pub use input::{LsQueryRequest, RestoreBody, SnapshotsQuery};
use input::{checked_list, checked_ls, checked_restore};
pub use view::{LsView, SnapshotsView};
use view::{ls_view, snapshots_view};

/// How long a browse job waits in the queue before it expires. A person waits for it.
const BROWSE_LIFETIME: time::Duration = time::Duration::minutes(2);

/// How long a restore waits in the queue for its agent.
const RESTORE_LIFETIME: time::Duration = time::Duration::hours(1);

/// The browse jobs that wait or run on one agent. A further request gets HTTP 429, so a person
/// cannot fill the queue of an agent that a backup needs.
const MAX_PENDING_BROWSE: i64 = 8;

/// A page of a tree that a finished job listed within this time answers a new request.
const PAGE_CACHE: time::Duration = time::Duration::minutes(10);

/// The nodes of a page when the request names no limit (AC-RS-02).
const DEFAULT_PAGE: u64 = 1_000;

/// Query of a snapshot list read.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct SnapshotsParams {
    /// Identifier that an earlier POST returned. Without it the call returns the newest stored list.
    pub job: Option<String>,
    /// Keep the snapshots made at this time or later. The control plane applies it.
    #[param(format = DateTime)]
    pub from: Option<String>,
    /// Keep the snapshots made at this time or earlier. The control plane applies it.
    #[param(format = DateTime)]
    pub to: Option<String>,
}

/// Query of a tree page read.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct LsParams {
    /// Identifier that the POST of the page returned. The call needs it.
    pub job: Option<String>,
}

/// Creates a queued job with its request for the repository, after the checks of the agent.
///
/// The repository must be initialized and the agent must be active, online and able to run the
/// step kind. The job is not sent here: the dispatcher builds, signs and sends it (ADR-0010).
async fn create_job(
    state: &AppState,
    context: &RequestContext,
    repository_id: RepositoryId,
    explicit_agent: Option<AgentId>,
    kind: JobKind,
    request: &JobRequest,
    check_cache: Option<&LsRequest>,
) -> Result<Created, ApiError> {
    let now = state.auth().clock.now();
    let job_id = JobId::new();
    let created_by = crate::secrets::actor_user(&context.actor);
    let lifetime = if kind == JobKind::Restore {
        RESTORE_LIFETIME
    } else {
        BROWSE_LIFETIME
    };

    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    let Some(repository) = repo::get_for_update(&mut tx, repository_id).await? else {
        return Err(ApiError::not_found());
    };
    if !repository.initialized {
        return Err(ApiError::conflict());
    }
    if let Some(page) = check_cache
        && let Some(listing) =
            restore_repo::cached_page(&mut tx, repository_id, page, now - PAGE_CACHE).await?
    {
        tx.commit().await?;
        return Ok(Created::Cached(listing));
    }
    let agent_id = resolve_agent(&repository, explicit_agent, kind)?;
    ensure_agent_active(&mut tx, agent_id).await?;
    require_ready_agent(state, agent_id, kind)?;
    if let JobRequest::Restore(restore) = request {
        let os = agents_repo::get(&mut tx, agent_id)
            .await?
            .map(|agent| agent.os)
            .unwrap_or_default();
        check_restore_target(state, agent_id, &os, &restore.target)?;
    } else {
        check_browse_rate(state, context)?;
        restore_repo::lock_agent(&mut tx, agent_id).await?;
        if let Some(pending) = restore_repo::find_pending(
            &mut tx,
            kind.as_str(),
            agent_id,
            repository_id,
            request,
            now,
        )
        .await?
            && let Some(detail) = queue_repo::get_detail(&mut tx, pending).await?
        {
            tx.commit().await?;
            return Ok(Created::Job(Box::new(detail)));
        }
        if restore_repo::count_pending_browse(&mut tx, agent_id, now).await? >= MAX_PENDING_BROWSE {
            return Err(ApiError::rate_limited(5));
        }
    }

    job_repo::create(
        &mut tx,
        &NewJob {
            id: job_id,
            kind,
            agent_id,
            repository_id: Some(repository_id),
            plan_id: None,
            fire_time: None,
            expires_at: Some(now + lifetime),
            location_fingerprint: None,
            created_by,
        },
    )
    .await
    .map_err(map_write_error)?;
    restore_repo::insert_request(&mut tx, job_id, request).await?;
    if !matches!(request, JobRequest::Restore(_)) {
        // The listing sends the repository keys to this agent, so the record names it.
        let mut event = context.audit_event(AuditAction::BrowseStart, "job", job_id.as_uuid());
        event.diff = Some(diff(
            None,
            Some(&json!({
                "repository_id": repository_id.to_string(),
                "agent_id": agent_id.to_string(),
                "kind": kind.as_str(),
                "explicit_agent": explicit_agent.is_some(),
            })),
            &[],
        ));
        restichub_db::audit::insert(&mut tx, &event).await?;
    }
    if let JobRequest::Restore(restore) = request {
        let mut event = context.audit_event(AuditAction::RestoreStart, "job", job_id.as_uuid());
        event.diff = Some(diff(
            None,
            Some(&json!({
                "repository_id": repository_id.to_string(),
                "agent_id": agent_id.to_string(),
                "snapshot_id": restore.snapshot_id,
                "target": restore.target,
                "includes": restore.includes.len(),
                "excludes": restore.excludes.len(),
                "overwrite": restore.overwrite,
                "dry_run": restore.dry_run,
                "verify": restore.verify,
            })),
            &[],
        ));
        restichub_db::audit::insert(&mut tx, &event).await?;
    }
    let detail = queue_repo::get_detail(&mut tx, job_id).await?;
    tx.commit().await?;
    state.wake_dispatcher();
    state.events().job_status(
        context.tenant_id,
        job_id,
        agent_id,
        restichub_db::JobStatus::Queued,
    );
    let Some(detail) = detail else {
        return Err(ApiError::internal("the job is not found after the create"));
    };
    Ok(Created::Job(Box::new(detail)))
}

/// Refuses a restore target that the agent would refuse, before a job exists (FR-RS-03).
///
/// The roots come from the live connection. The agent checks the target again, resolves links and
/// protects its own files, so this check is only the early answer.
fn check_restore_target(
    state: &AppState,
    agent: AgentId,
    os: &str,
    target: &str,
) -> Result<(), ApiError> {
    let flavor = PathFlavor::from_os(os);
    if components(flavor, target).is_none() {
        return Err(ApiError::invalid_field("target", Reason::InvalidFormat));
    }
    let Some(roots) = state.agent_registry().restore_roots(agent) else {
        return Err(ApiError::agent_offline());
    };
    if roots.iter().any(|root| is_within(flavor, target, root)) {
        Ok(())
    } else {
        Err(ApiError::restore_target_denied())
    }
}

/// Limits the snapshot list and tree page requests of one actor (ADR-0035).
fn check_browse_rate(state: &AppState, context: &RequestContext) -> Result<(), ApiError> {
    let actor = match &context.actor {
        restichub_db::audit::Actor::User(id) => format!("user:{id}"),
        restichub_db::audit::Actor::ApiToken(id) => format!("api_token:{id}"),
        other => other.actor_type().to_owned(),
    };
    let key = format!("browse:{}:{actor}", context.tenant_id);
    match state
        .auth()
        .browse_limiter
        .check(&key, std::time::Instant::now())
    {
        Ok(()) => Ok(()),
        Err(wait) => Err(ApiError::rate_limited(wait.as_secs().max(1))),
    }
}

enum Created {
    Job(Box<queue_repo::JobDetail>),
    Cached(restore_repo::Listing),
}

/// Refuses an agent that is offline, or that is too old for the step kind (FR-PR-09).
///
/// The dispatcher checks the capability again at the send, because the agent can reconnect with
/// another version in between.
fn require_ready_agent(state: &AppState, agent: AgentId, kind: JobKind) -> Result<(), ApiError> {
    let Some(capabilities) = state.agent_registry().capabilities(agent) else {
        return Err(ApiError::agent_offline());
    };
    let needs_restore = matches!(kind, JobKind::Ls | JobKind::Restore);
    if needs_restore && !capabilities.contains(&AgentCapability::RestoreV1) {
        return Err(ApiError::agent_capability_missing());
    }
    Ok(())
}

/// Starts a job that lists the snapshots of a repository (FR-RS-01).
#[utoipa::path(
    post,
    path = "/api/v1/repositories/{id}/snapshots",
    tags = ["repositories"],
    summary = "Lists the snapshots of a repository.",
    description = "An agent with access to the repository runs `restic snapshots` with the filters. Ask `GET /api/v1/repositories/{id}/snapshots?job=` for the result. An offline agent gives HTTP 409 `agent_offline`, and an agent without the capability gives HTTP 409 `agent_capability_missing`.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = SnapshotsQuery,
    responses(
        (status = 202, description = "The job is queued.", body = SnapshotsView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The repository is not initialized, or the agent is offline.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn start_snapshots(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<SnapshotsQuery>,
) -> Result<(StatusCode, Json<SnapshotsView>), ApiError> {
    context.authorize(Operation::JobsWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let agent = parse_optional_id::<AgentId>("agent_id", body.agent_id.as_deref())?;
    let request = SnapshotsRequest {
        hosts: checked_list("hosts", &body.hosts, false)?,
        tags: checked_list("tags", &body.tags, true)?,
        paths: checked_list("paths", &body.paths, false)?,
    };
    let created = create_job(
        &state,
        &context,
        repository_id,
        agent,
        JobKind::Snapshots,
        &JobRequest::Snapshots(request.clone()),
        None,
    )
    .await?;
    let Created::Job(detail) = created else {
        return Err(ApiError::internal("a snapshot list has no cache"));
    };
    let view = snapshots_view(
        Some(&detail.job),
        Some(&request),
        None,
        (None, None),
        state.auth().clock.now(),
    )?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

/// Reads the snapshot list of a job, or the newest stored list (FR-RS-01).
#[utoipa::path(
    get,
    path = "/api/v1/repositories/{id}/snapshots",
    tags = ["repositories"],
    summary = "Reads a snapshot list.",
    description = "With `job` the call returns the state and the result of that job. Without it the call returns the newest stored list of the repository with its age. The dates `from` and `to` filter the list.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository."), SnapshotsParams),
    responses(
        (status = 200, description = "The snapshot list.", body = SnapshotsView),
        (status = 400, description = "A query parameter is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository or the job is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn get_snapshots(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiQuery(params): ApiQuery<SnapshotsParams>,
) -> Result<Json<SnapshotsView>, ApiError> {
    context.authorize(Operation::JobsRead)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let from = parse_time("from", params.from.as_deref())?;
    let to = parse_time("to", params.to.as_deref())?;
    let job_id = params
        .job
        .as_deref()
        .map(|job| parse_id::<JobId>("job", job))
        .transpose()?;
    let now = state.auth().clock.now();
    let persisted = match job_id {
        Some(job_id) => {
            Some(crate::job_expiry::end_overdue(&state, context.tenant_id, job_id, now).await)
        }
        None => None,
    };
    let view = context
        .tenant_tx(&state, async |tx| {
            if repo::get(tx, repository_id).await?.is_none() {
                return Err(ApiError::not_found());
            }
            let (job, listing) = match job_id {
                Some(job_id) => {
                    let Some(mut job) = job_repo::get(tx, job_id).await? else {
                        return Err(ApiError::not_found());
                    };
                    if job.repository_id != Some(repository_id) || job.kind != JobKind::Snapshots {
                        return Err(ApiError::not_found());
                    }
                    if persisted == Some(false) {
                        job_repo::project_expiry(&mut job, now);
                    }
                    let listing = restore_repo::get_listing(tx, job_id).await?;
                    (Some(job), listing)
                }
                None => {
                    let listing = restore_repo::latest_snapshots(tx, repository_id).await?;
                    let job = match &listing {
                        Some(listing) => job_repo::get(tx, listing.job_id).await?,
                        None => None,
                    };
                    (job, listing)
                }
            };
            let request = match &job {
                Some(job) => match restore_repo::get_request(tx, job.id).await? {
                    Some(JobRequest::Snapshots(request)) => Some(request),
                    _ => None,
                },
                None => None,
            };
            snapshots_view(
                job.as_ref(),
                request.as_ref(),
                listing.as_ref(),
                (from, to),
                now,
            )
        })
        .await?;
    Ok(Json(view))
}

/// Starts a job that lists one directory of a snapshot (FR-RS-02).
#[utoipa::path(
    post,
    path = "/api/v1/repositories/{id}/ls",
    tags = ["repositories"],
    summary = "Lists one directory of a snapshot.",
    description = "An agent with access to the repository runs `restic ls` for one directory and returns one page of its entries. A page that a job listed in the last ten minutes comes from the stored copy with HTTP 200 and starts no job. Ask `GET /api/v1/repositories/{id}/ls?job=` for the result of a new job.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = LsQueryRequest,
    responses(
        (status = 200, description = "A stored page answers the request.", body = LsView),
        (status = 202, description = "The job is queued.", body = LsView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The repository is not initialized, the agent is offline, or the agent is too old.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn start_ls(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<LsQueryRequest>,
) -> Result<(StatusCode, Json<LsView>), ApiError> {
    context.authorize(Operation::JobsWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let agent = parse_optional_id::<AgentId>("agent_id", body.agent_id.as_deref())?;
    let request = checked_ls(&body)?;
    let created = create_job(
        &state,
        &context,
        repository_id,
        agent,
        JobKind::Ls,
        &JobRequest::Ls(request.clone()),
        Some(&request),
    )
    .await?;
    match created {
        Created::Cached(listing) => {
            let view = ls_view(None, &request, Some(&listing), true)?;
            Ok((StatusCode::OK, Json(view)))
        }
        Created::Job(detail) => {
            let view = ls_view(Some(&detail.job), &request, None, false)?;
            Ok((StatusCode::ACCEPTED, Json(view)))
        }
    }
}

/// Reads the result of a tree page job (FR-RS-02).
#[utoipa::path(
    get,
    path = "/api/v1/repositories/{id}/ls",
    tags = ["repositories"],
    summary = "Reads a page of a snapshot tree.",
    description = "The call returns the state and the entries of the page job. Ask again while the state is `pending`.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository."), LsParams),
    responses(
        (status = 200, description = "The page.", body = LsView),
        (status = 400, description = "A query parameter is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository or the job is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn get_ls(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiQuery(params): ApiQuery<LsParams>,
) -> Result<Json<LsView>, ApiError> {
    context.authorize(Operation::JobsWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let now = state.auth().clock.now();
    let job_id = params
        .job
        .as_deref()
        .map(|job| parse_id::<JobId>("job", job))
        .transpose()?;
    let persisted = match job_id {
        Some(job_id) => {
            Some(crate::job_expiry::end_overdue(&state, context.tenant_id, job_id, now).await)
        }
        None => None,
    };
    let view = context
        .tenant_tx(&state, async |tx| {
            if repo::get(tx, repository_id).await?.is_none() {
                return Err(ApiError::not_found());
            }
            let job_id = job_id.ok_or_else(|| ApiError::invalid_field("job", Reason::Empty))?;
            let Some(mut job) = job_repo::get(tx, job_id).await? else {
                return Err(ApiError::not_found());
            };
            if job.repository_id != Some(repository_id) || job.kind != JobKind::Ls {
                return Err(ApiError::not_found());
            }
            if persisted == Some(false) {
                job_repo::project_expiry(&mut job, now);
            }
            let Some(JobRequest::Ls(request)) = restore_repo::get_request(tx, job_id).await? else {
                return Err(ApiError::not_found());
            };
            let listing = restore_repo::get_listing(tx, job_id).await?;
            ls_view(Some(&job), &request, listing.as_ref(), false)
        })
        .await?;
    Ok(Json(view))
}

/// Starts a restore of a snapshot on a selected agent (FR-RS-03, FR-RS-04).
#[utoipa::path(
    post,
    path = "/api/v1/repositories/{id}/restore",
    tags = ["restore"],
    summary = "Restores a snapshot.",
    description = "The target agent reads the repository directly and writes the files to the target directory. The data does not go through the control plane. The agent gets the secrets of this repository for this job only. An offline agent gives HTTP 409 `agent_offline`, and an agent without the capability `restore-v1` gives HTTP 409 `agent_capability_missing`.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = RestoreBody,
    responses(
        (status = 202, description = "The job is queued.", body = JobView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The repository is not initialized, the agent is offline, or the agent is too old.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn start_restore(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<RestoreBody>,
) -> Result<(StatusCode, Json<JobView>), ApiError> {
    context.authorize(Operation::JobsWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let agent = parse_optional_id::<AgentId>("agent_id", body.agent_id.as_deref())?;
    let request = checked_restore(&body)?;
    let created = create_job(
        &state,
        &context,
        repository_id,
        agent,
        JobKind::Restore,
        &JobRequest::Restore(request),
        None,
    )
    .await?;
    let Created::Job(detail) = created else {
        return Err(ApiError::internal("a restore has no cache"));
    };
    Ok((StatusCode::ACCEPTED, Json(JobView::from(&*detail))))
}
