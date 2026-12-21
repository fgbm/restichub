//! The job messages of an agent: the acknowledgement, the refusal and the result (FR-PR-07).

use restichub_db::jobs::{self as job_repo, JobOutcome};
use restichub_db::queue as queue_repo;
use restichub_db::repositories as repo;
use restichub_db::{AgentId, JobId, JobKind, JobResultCode, JobStatus, RepositoryId, TenantId};
use restichub_proto::agent::v1::{
    CancelJob, ControlMessage, JobAck, JobRejected, JobResult, RejectReason, StepStatus,
    control_message,
};

use super::outcome::{INTERRUPTED_CODE, outcome_of};
use super::repository_fingerprint;
use crate::job_data::WriteOutcome;
use crate::queue::retry;
use crate::refusal_audit::{self, MessageRefusal};
use crate::state::AppState;

/// How long a job that a busy agent refused waits before it goes out again.
const BUSY_DELAY: time::Duration = time::Duration::seconds(10);

/// The stable error code of a location mismatch: a `not_initialized` result on an initialized
/// repository. The user interface translates it (NFR-DOC-04).
const ACCESS_ERROR_CODE: &str = "repository_missing_here";

/// The stable warning code of a `forget` step that selected no snapshot (FR-RP-08).
const FORGET_SELECTED_NOTHING: &str = "forget_selected_nothing";

/// Records a `JobAck` from the stream: the job moves to `running` (FR-PR-06).
///
/// The identity comes from the certificate, never from the message (FR-PR-08), so a message for
/// another agent changes no row.
pub async fn handle_job_ack(state: &AppState, tenant: TenantId, agent: AgentId, ack: &JobAck) {
    let Ok(job_id) = ack.job_id.parse::<JobId>() else {
        return;
    };
    let now = state.auth().clock.now();
    let Some(mut tx) = state
        .db()
        .begin_tenant_or_log(tenant, "job acknowledgement")
        .await
    else {
        return;
    };
    let job = match job_repo::get_for_update(&mut tx, job_id).await {
        Ok(Some(job)) => job,
        Ok(None) => {
            audit_foreign_job(
                state,
                tx,
                agent,
                job_id,
                "job_ack",
                MessageRefusal::UnknownJob,
            )
            .await;
            return;
        }
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "the acknowledgement could not read the job");
            return;
        }
    };
    if job.agent_id != agent {
        audit_foreign_job(
            state,
            tx,
            agent,
            job_id,
            "job_ack",
            MessageRefusal::ForeignJob,
        )
        .await;
        return;
    }
    if job.status == JobStatus::Sent
        && let Err(error) = job_repo::mark_running(&mut tx, job_id, now).await
    {
        tracing::warn!(job = %job_id, %error, "the acknowledgement could not update the job");
        return;
    }
    if let Err(error) = tx.commit().await {
        tracing::warn!(job = %job_id, %error, "the acknowledgement could not commit");
        return;
    }
    state
        .events()
        .job_status(tenant, job_id, agent, JobStatus::Running);
    // A cancel that raced the dispatch reached the agent before the job did, so the agent ignored
    // it. The acknowledgement of the flagged job gets the cancel again, also when the job already
    // ended: the agent runs it until it gets the cancel.
    if job.cancel_requested {
        state.agent_registry().send_to_agent(
            agent,
            ControlMessage {
                payload: Some(control_message::Payload::CancelJob(CancelJob {
                    job_id: job_id.to_string(),
                    grace_period_seconds: crate::agent_stream::registry::CANCEL_GRACE_SECONDS,
                })),
            },
        );
    }
}

/// Records a `JobRejected` from the stream: the job fails with the typed reason (FR-PR-03).
///
/// A rejection frees the repository, so the control plane can start the next job. A rejection that
/// names no job of the agent only leaves an audit record (AC-PR-01). The identity comes from the
/// certificate, never from the message (FR-PR-08), so a rejection for another agent or tenant
/// changes no row.
pub async fn handle_job_rejected(
    state: &AppState,
    tenant: TenantId,
    agent: AgentId,
    rejected: &JobRejected,
) {
    let Ok(job_id) = rejected.job_id.parse::<JobId>() else {
        // The agent names no job when it cannot trust the signature, so this is the trace of a
        // forged or damaged job (T3).
        tracing::warn!(
            %agent,
            reason = reject_reason_code(rejected.reason),
            "the agent rejected a job that it could not identify"
        );
        audit_rejection(state, tenant, agent, reject_reason_code(rejected.reason)).await;
        return;
    };
    let now = state.auth().clock.now();
    let Some(mut tx) = state
        .db()
        .begin_tenant_or_log(tenant, "job rejection")
        .await
    else {
        return;
    };
    let job = match job_repo::get_for_update(&mut tx, job_id).await {
        Ok(Some(job)) => job,
        Ok(None) => {
            let reason = reject_reason_code(rejected.reason);
            let audited =
                refusal_audit::rejection_of_unknown_job(state, &mut tx, agent, job_id, reason)
                    .await;
            commit_audit(tx, audited, agent, "the rejection of an unknown job").await;
            return;
        }
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "the rejection could not read the job");
            return;
        }
    };
    if job.agent_id != agent {
        audit_foreign_job(
            state,
            tx,
            agent,
            job_id,
            "job_rejected",
            MessageRefusal::ForeignJob,
        )
        .await;
        return;
    }
    if job.status.is_terminal() {
        return;
    }
    // A busy agent only defers the job: it stays `sent` and the control plane delivers it again
    // after a short delay. The refusal is not a delivery (ADR-0020).
    if rejected.reason == RejectReason::Busy as i32 {
        tracing::info!(job = %job_id, "the agent is busy and defers the job");
        if let Err(error) = queue_repo::defer_busy(&mut tx, job_id, now + BUSY_DELAY).await {
            tracing::warn!(job = %job_id, %error, "the busy refusal could not defer the job");
            return;
        }
        if let Err(error) = tx.commit().await {
            tracing::warn!(job = %job_id, %error, "the busy refusal could not commit");
        }
        return;
    }
    let reason = reject_reason_code(rejected.reason);
    tracing::warn!(job = %job_id, reason, "the agent rejected the job");
    let outcome = JobOutcome {
        status: JobStatus::Failed,
        result_code: JobResultCode::Failed,
        result_message: Some(reason.to_owned()),
        result_params: None,
    };
    if let Err(error) = job_repo::finish(&mut tx, job_id, &outcome, now).await {
        tracing::warn!(job = %job_id, %error, "the rejection could not update the job");
        return;
    }
    if let Err(error) = refusal_audit::rejection(state, &mut tx, agent, Some(job_id), reason).await
    {
        tracing::warn!(job = %job_id, %error, "the rejection could not be audited");
        return;
    }
    if let Err(error) = tx.commit().await {
        tracing::warn!(job = %job_id, %error, "the rejection could not commit");
        return;
    }
    state
        .events()
        .job_status(tenant, job_id, agent, JobStatus::Failed);
    state.wake_dispatcher();
}

/// Audits and commits the message of an agent for a job that the agent does not own (AC-PR-05).
async fn audit_foreign_job(
    state: &AppState,
    mut tx: restichub_db::TenantTx<'_>,
    agent: AgentId,
    job: JobId,
    kind: &str,
    refusal: MessageRefusal,
) {
    let audited = refusal_audit::refused_message(state, &mut tx, agent, job, kind, refusal).await;
    commit_audit(tx, audited, agent, "a foreign message").await;
}

/// Audits a rejection that names no job of the agent (AC-PR-01).
async fn audit_rejection(state: &AppState, tenant: TenantId, agent: AgentId, reason: &'static str) {
    let Some(mut tx) = state
        .db()
        .begin_tenant_or_log(tenant, "rejection audit")
        .await
    else {
        return;
    };
    let audited = refusal_audit::rejection(state, &mut tx, agent, None, reason).await;
    commit_audit(tx, audited, agent, "the rejection").await;
}

async fn commit_audit(
    tx: restichub_db::TenantTx<'_>,
    audited: Result<(), restichub_db::DbError>,
    agent: AgentId,
    what: &str,
) {
    match audited {
        Ok(()) => {
            if let Err(error) = tx.commit().await {
                tracing::warn!(%agent, %error, "the audit of {what} could not commit");
            }
        }
        Err(error) => tracing::warn!(%agent, %error, "{what} could not be audited"),
    }
}

/// The stable code of a `RejectReason`. The user interface translates it (NFR-DOC-04).
fn reject_reason_code(reason: i32) -> &'static str {
    match RejectReason::try_from(reason) {
        Ok(RejectReason::BadSignature) => "bad_signature",
        Ok(RejectReason::UnknownKey) => "unknown_key",
        Ok(RejectReason::WrongAgent) => "wrong_agent",
        Ok(RejectReason::WrongTenant) => "wrong_tenant",
        Ok(RejectReason::Expired) => "expired",
        Ok(RejectReason::Replay) => "replay",
        Ok(RejectReason::UnsupportedStep) => "unsupported_step",
        Ok(RejectReason::UnsupportedResticVersion) => "unsupported_restic_version",
        Ok(RejectReason::Malformed) => "malformed",
        Ok(RejectReason::LifetimeTooLong) => "lifetime_too_long",
        Ok(RejectReason::NotYetValid) => "not_yet_valid",
        Ok(RejectReason::Busy) => "busy",
        Ok(RejectReason::Internal) => "internal_error",
        Ok(RejectReason::RestoreTargetDenied) => "restore_target_denied",
        Ok(RejectReason::ServerScriptsDisabled) => "server_scripts_disabled",
        Ok(RejectReason::InvalidScript) => "invalid_script",
        Ok(RejectReason::RepositoryPathDenied) => "repository_path_denied",
        Ok(RejectReason::Unspecified) | Err(_) => "rejected",
    }
}

/// Records a `JobResult` from the stream: it updates the job and the repository state (FR-RP-02).
///
/// A successful `init` or a successful `test_access` sets `repositories.initialized = true`, but
/// only while the repository location still matches the job. A `not_initialized` result
/// never clears the flag : on an initialized repository it is a location mismatch, so the
/// job fails with the typed access error. The identity comes from the certificate (FR-PR-08).
pub async fn handle_job_result(
    state: &AppState,
    tenant: TenantId,
    agent: AgentId,
    result: &JobResult,
) -> WriteOutcome {
    let Ok(job_id) = result.job_id.parse::<JobId>() else {
        return WriteOutcome::Ignored;
    };
    let now = state.auth().clock.now();
    let Some(mut tx) = state.db().begin_tenant_or_log(tenant, "job result").await else {
        return WriteOutcome::Transient;
    };
    let job = match job_repo::get_for_update(&mut tx, job_id).await {
        Ok(Some(job)) => job,
        Ok(None) => return WriteOutcome::Ignored,
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "the job result could not read the job");
            return WriteOutcome::Transient;
        }
    };
    // `handle_job_result_data` runs first for the same message: it audits the job of another
    // agent, and a repeat of a refused job never reaches this call.
    if job.agent_id != agent {
        return WriteOutcome::Ignored;
    }
    if job.status.is_terminal() {
        return WriteOutcome::Ignored;
    }
    let Some(outcome) = outcome_of(result, job.kind) else {
        tracing::warn!(job = %job_id, "the job result holds an unknown outcome");
        return WriteOutcome::Ignored;
    };
    // The row lock above waits for a progress write in flight. Deleting here, in the same
    // transaction as the status change, leaves no progress on a job that is not running.
    if let Err(error) = restichub_db::job_steps::delete_progress(&mut tx, job_id).await {
        tracing::warn!(job = %job_id, %error, "the job result could not remove the progress");
        return WriteOutcome::Transient;
    }
    // Restic exit code 11 is a held lock, not a failure: the job returns to the queue as a new job
    // or, after the last retry, to the dead-letter status (FR-SC-05). The agent reports the lock on
    // the step, and the job result of a stopped job has the status `failed`, so the step result
    // marks the row (see `queue::stale::StepMarks`).
    let lock_held = outcome.result_code == JobResultCode::RepositoryLocked
        || (job.lock_reported && outcome.result_code == JobResultCode::Failed)
        || result.status == StepStatus::Retry as i32;
    // A cancel ends the retry chain: a flagged job never returns to the queue.
    if lock_held && !job.cancel_requested && retry::is_retryable(job.kind) {
        if let Err(error) = retry::apply_lock(&mut tx, state.queue_config(), &job, now).await {
            tracing::warn!(job = %job_id, %error, "the lock result could not update the job");
            return WriteOutcome::Transient;
        }
        if let Err(error) = tx.commit().await {
            tracing::warn!(job = %job_id, %error, "the lock result could not commit");
            return WriteOutcome::Transient;
        }
        state
            .events()
            .job_status(tenant, job_id, agent, JobStatus::Queued);
        state.wake_dispatcher();
        return WriteOutcome::Stored;
    }
    let outcome = if lock_held && job.cancel_requested {
        JobOutcome {
            status: JobStatus::Failed,
            result_code: JobResultCode::Cancelled,
            result_message: None,
            result_params: None,
        }
    } else {
        outcome
    };
    // A `not_initialized` result on an initialized repository is a location mismatch, not a normal
    // result: the job fails with the typed access error and the flag stays.
    let outcome = match (outcome.result_code, job.repository_id) {
        (JobResultCode::NotInitialized, Some(repository_id)) => {
            match repo::get(&mut tx, repository_id).await {
                Ok(Some(repository)) if repository.initialized => JobOutcome {
                    status: JobStatus::Failed,
                    result_code: JobResultCode::AccessError,
                    result_message: Some(ACCESS_ERROR_CODE.to_owned()),
                    result_params: None,
                },
                Ok(_) => outcome,
                Err(error) => {
                    tracing::warn!(job = %job_id, %error, "the job result could not read the repository");
                    return WriteOutcome::Transient;
                }
            }
        }
        _ => outcome,
    };
    // A `forget` that selects no snapshot may hide a wrong filter, so the job succeeds with a warning
    // (FR-RP-08).
    let outcome = if job.empty_forget_reported && outcome.result_code == JobResultCode::Succeeded {
        JobOutcome {
            status: JobStatus::Succeeded,
            result_code: JobResultCode::SucceededWithWarnings,
            result_message: Some(FORGET_SELECTED_NOTHING.to_owned()),
            result_params: None,
        }
    } else {
        outcome
    };
    // After a lost acknowledgement the journal cannot tell whether restic held a lock.
    // Start the full wait at receipt of the interrupted backup (FR-SC-06).
    if job.kind == JobKind::Backup
        && matches!(job.status, JobStatus::Sent | JobStatus::Running)
        && outcome.result_code == JobResultCode::Cancelled
        && outcome.result_message.as_deref() == Some(INTERRUPTED_CODE)
        && let Err(error) = queue_repo::note_stale_lock(&mut tx, job_id, now).await
    {
        tracing::warn!(job = %job_id, %error, "the interrupted backup could not mark the lock");
        return WriteOutcome::Transient;
    }
    if let Err(error) = job_repo::finish(&mut tx, job_id, &outcome, now).await {
        tracing::warn!(job = %job_id, %error, "the job result could not update the job");
        return WriteOutcome::Transient;
    }
    // A job without a fingerprint makes no claim about the location: only an init and a test_access
    // carry one (ADR-0021, FR-RP-08).
    if matches!(
        outcome.result_code,
        JobResultCode::Succeeded | JobResultCode::SucceededWithWarnings
    ) && let Some(repository_id) = job.repository_id
        && let Some(fingerprint) = job.location_fingerprint.as_deref()
        && let Err(error) = apply_initialized(&mut tx, repository_id, fingerprint).await
    {
        tracing::warn!(job = %job_id, %error, "the initialized flag could not be stored");
        return WriteOutcome::Transient;
    }
    if let Err(error) = tx.commit().await {
        tracing::warn!(job = %job_id, %error, "the job result could not commit");
        return WriteOutcome::Transient;
    }
    state
        .events()
        .job_status(tenant, job_id, agent, outcome.status);
    // A finished job frees its slot, so the queue may start the next job.
    state.wake_dispatcher();
    WriteOutcome::Stored
}

/// Sets `repositories.initialized = true` while the location still matches the job.
///
/// A failed statement aborts the transaction of the caller: its commit then stores nothing and
/// still reports success.
async fn apply_initialized(
    tx: &mut restichub_db::TenantTx<'_>,
    repository_id: RepositoryId,
    fingerprint: &str,
) -> Result<(), restichub_db::DbError> {
    let Some(repository) = repo::get(tx, repository_id).await? else {
        return Ok(());
    };
    if repository_fingerprint(&repository) != fingerprint {
        // The location changed between the job and its result: the flag belongs to another
        // location, so the control plane does not set it.
        tracing::warn!(
            repository = %repository_id,
            "the repository location changed since the job started; the initialized flag stays"
        );
        return Ok(());
    }
    repo::set_initialized(tx, repository_id, true).await?;
    Ok(())
}
