//! The job model and the on-demand job dispatcher (FR-PR-01, FR-PR-03, FR-PR-05, FR-RP-02,
//! FR-RP-08, ADR-0003).
//!
//! An Admin initializes a repository or tests its access from the web API. The control plane builds
//! one job, validates it ([`ValidatedJob`], FR-PR-10), signs it with the current job signing key
//! (FR-PR-03, ADR-0030) and sends it to the agent over the open stream (FR-PR-05). The agent
//! receives the repository password and the backend credentials inside the signed bytes only
//! (ADR-0003).
//!
//! The row in the `jobs` table holds no secret. The dispatcher reads each secret with
//! [`SecretReader`], which writes the `secret_delivered` audit record in the same transaction
//! (AC-RP-03). The transaction commits before the control plane sends the value to the agent.
//!
//! An on-demand job holds no queue slot: an offline agent gives HTTP 409 `agent_offline` at once.
//! The scheduled jobs go through the queue of [`crate::queue`].
//!
//! The safety rule of an init: the job always holds a `test_access` step before the `init` step, and
//! the agent runs `init` only when `test_access` exited with restic code 10 (the repository does not
//! exist). Any other failure stops the job; a wrong password gives `config_error` and no init
//! (AC-RP-01). An initialized repository is never re-initialized: the control plane refuses the
//! action with HTTP 409.
//!
//! The agent result updates the job row. A successful `init` or a successful `test_access` sets
//! `repositories.initialized = true` (FR-RP-02), but only while the repository location still
//! matches the fingerprint stored with the job. A `not_initialized` result never clears
//! the flag: on an initialized repository it is a location mismatch, so the job fails with the typed
//! access error.
//!
//! One active job for each repository is enforced by a partial unique index ; a second job
//! gives HTTP 409. An overdue job moves to `expired` on read and in a periodic sweep.

mod access;
mod intake;
mod outcome;
pub mod repository_jobs;

use restichub_db::jobs::Job;
use restichub_db::queue::JobDetail;
use restichub_db::repositories::Repository;
use restichub_db::{
    AgentId, AgentStatus, BackendKind, JobKind, JobResultCode, JobStatus, agents as agents_repo,
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::error::ApiError;
use crate::job_result_params::IncompatibleParams;
use crate::repositories::stored_location;
use crate::validation::Reason;
use crate::values::format_time;

pub(crate) use access::{delivered_secrets, repository_access};
pub use intake::{handle_job_ack, handle_job_rejected, handle_job_result};
pub use repository_jobs::{JobActionRequest, init_repository, test_access_repository};

/// Timeout of the full job (FR-AG-05).
pub(crate) const JOB_TIMEOUT_SECONDS: u32 = 900;

/// One job with its lifecycle.
#[derive(Debug, Serialize, ToSchema)]
pub struct JobView {
    pub id: String,
    pub kind: JobKind,
    /// Null for a job that touches no repository.
    pub repository_id: Option<String>,
    pub agent_id: String,
    pub status: JobStatus,
    /// Null until the job finishes.
    pub result_code: Option<JobResultCode>,
    /// A machine-readable error code from the agent. The user interface translates it. It never
    /// holds a secret.
    pub result_message: Option<String>,
    /// The typed values behind `result_message`: the user interface builds its text from them.
    /// Null when the message needs none.
    pub result_params: Option<IncompatibleParams>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
    /// Null until the job finishes.
    #[schema(format = DateTime)]
    pub finished_at: Option<String>,
    /// The end of the acceptance window of the signed job: the agent refuses the job after this
    /// time. It is not a limit of the run. Null when the job holds no expiry.
    #[schema(format = DateTime)]
    pub expires_at: Option<String>,
    /// Null for an on-demand job and for a job whose plan was deleted.
    pub plan_id: Option<String>,
    /// Null in a response that joins no display names.
    pub plan_name: Option<String>,
    /// Null in a response that joins no display names.
    pub agent_hostname: Option<String>,
    /// Null in a response that joins no display names.
    pub repository_name: Option<String>,
    /// Null until the agent starts the job.
    #[schema(format = DateTime)]
    pub started_at: Option<String>,
    /// The earliest time at which the queue sends the job.
    #[schema(format = DateTime)]
    pub run_at: String,
    /// Lock retries so far (restic exit code 11).
    pub attempt: i32,
}

impl From<&JobDetail> for JobView {
    fn from(detail: &JobDetail) -> Self {
        let mut view = Self::from(&detail.job);
        view.plan_name = detail.plan_name.clone();
        view.agent_hostname = detail.agent_hostname.clone();
        view.repository_name = detail.repository_name.clone();
        view
    }
}

impl From<&Job> for JobView {
    fn from(job: &Job) -> Self {
        Self {
            id: job.id.to_string(),
            kind: job.kind,
            repository_id: job.repository_id.map(|id| id.to_string()),
            agent_id: job.agent_id.to_string(),
            status: job.status,
            result_code: job.result_code,
            result_message: job.result_message.clone(),
            result_params: job
                .result_params
                .as_ref()
                .and_then(IncompatibleParams::from_value),
            created_at: format_time(job.created_at),
            updated_at: format_time(job.updated_at),
            finished_at: job.finished_at.map(format_time),
            expires_at: job.expires_at.map(format_time),
            plan_id: job.plan_id.map(|id| id.to_string()),
            plan_name: None,
            agent_hostname: None,
            repository_name: None,
            started_at: job.started_at.map(format_time),
            run_at: format_time(job.run_at),
            attempt: job.attempt,
        }
    }
}

/// The steps of a signed job with their kind, name and phase, for the job detail (FR-HK-11). The
/// name of a script is the name its author gave; no body and no value leaves with it.
pub(crate) fn planned_steps(
    steps: &[restichub_proto::agent::v1::Step],
) -> Vec<restichub_db::job_steps::PlannedStep> {
    use restichub_db::{PlannedKind, PlannedPhase};
    use restichub_proto::agent::v1::{HookPhase, step};
    let phase = |wire: i32| match HookPhase::try_from(wire) {
        Ok(HookPhase::Before) => Some(PlannedPhase::Before),
        Ok(HookPhase::After) => Some(PlannedPhase::After),
        Ok(HookPhase::OnSuccess) => Some(PlannedPhase::OnSuccess),
        Ok(HookPhase::OnError) => Some(PlannedPhase::OnError),
        Ok(HookPhase::Finally) => Some(PlannedPhase::Finally),
        _ => None,
    };
    steps
        .iter()
        .map(|planned| {
            let (kind, name, step_phase, content_sha256) = match planned.kind.as_ref() {
                Some(step::Kind::Backup(_)) => {
                    (Some(PlannedKind::Backup), String::new(), None, None)
                }
                Some(step::Kind::Script(script)) => (
                    Some(PlannedKind::Script),
                    script.name.clone(),
                    phase(script.phase),
                    Some(crate::scripts::body_hash(&script.body)),
                ),
                Some(_) => (Some(PlannedKind::Other), String::new(), None, None),
                None => (None, String::new(), None, None),
            };
            restichub_db::job_steps::PlannedStep {
                step_id: planned.step_id.clone(),
                kind,
                name,
                phase: step_phase,
                content_sha256,
            }
        })
        .collect()
}

/// Resolves the target agent (FR-RP-08).
///
/// An init and a local-path test-access run only on the maintenance agent: an init belongs to the
/// host that owns the repository, and a local path lives on one host. A test-access of an S3 or
/// rest repository defaults to the maintenance agent and accepts another explicit agent.
pub(crate) fn resolve_agent(
    repository: &Repository,
    explicit: Option<AgentId>,
    kind: JobKind,
) -> Result<AgentId, ApiError> {
    let maintenance_only = kind == JobKind::Init || repository.backend == BackendKind::Local;
    if maintenance_only {
        let maintenance = repository
            .maintenance_agent_id
            .ok_or_else(|| ApiError::invalid_field("agent_id", Reason::Empty))?;
        if let Some(agent) = explicit {
            ensure_repository_host(repository, agent)?;
            if agent != maintenance {
                return Err(ApiError::invalid_field("agent_id", Reason::Unknown));
            }
        }
        return Ok(maintenance);
    }
    explicit
        .or(repository.maintenance_agent_id)
        .ok_or_else(|| ApiError::invalid_field("agent_id", Reason::Empty))
}

/// Refuses an agent other than the host of a local repository: restic reads the path on the disk
/// of that host only, so a backup, a restore or a browse elsewhere cannot work.
pub(crate) fn ensure_repository_host(
    repository: &Repository,
    agent: AgentId,
) -> Result<(), ApiError> {
    if repository.backend == BackendKind::Local && repository.maintenance_agent_id != Some(agent) {
        return Err(ApiError::invalid_field(
            "agent_id",
            Reason::NotRepositoryHost,
        ));
    }
    Ok(())
}

/// A hex SHA-256 of the repository location. It holds no secret.
fn location_fingerprint(location: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::digest(location.as_bytes());
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The fingerprint of the repository location and, for a local backend, of its maintenance agent
/// (ADR-0021, FR-RP-08).
///
/// A local path lives on one host, so the maintenance agent is part of the location. A change of
/// either gives a different fingerprint, and the control plane then refuses to set `initialized`.
fn repository_fingerprint(repository: &Repository) -> String {
    let mut material = stored_location(repository);
    if repository.backend == BackendKind::Local {
        material.push('\u{1f}');
        match repository.maintenance_agent_id {
            Some(agent) => material.push_str(&agent.to_string()),
            None => material.push_str("none"),
        }
    }
    location_fingerprint(&material)
}

/// Refuses an agent that is absent, of another tenant, or revoked (FR-RP-08).
pub(crate) async fn ensure_agent_active(
    tx: &mut restichub_db::TenantTx<'_>,
    agent: AgentId,
) -> Result<(), ApiError> {
    let Some(row) = agents_repo::get(tx, agent).await? else {
        return Err(ApiError::invalid_field("agent_id", Reason::Unknown));
    };
    if row.status != AgentStatus::Active {
        return Err(ApiError::invalid_field("agent_id", Reason::Unknown));
    }
    Ok(())
}
