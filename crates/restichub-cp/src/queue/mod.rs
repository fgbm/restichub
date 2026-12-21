//! The persistent job queue and its dispatcher (FR-SC-03 to FR-SC-09, FR-PR-03, FR-PR-06,
//! ADR-0010).
//!
//! The scheduler and the manual run write `queued` rows into the `jobs` table. The dispatcher looks
//! at the tenants one by one, selects the rows that may start, builds and signs each job and sends
//! it to the online agent over the stream. The agent never holds a schedule (ADR-0002).
//!
//! The pass of one tenant runs in one transaction under a tenant advisory lock, so two control plane
//! instances never count the limits against each other. The rows are locked with
//! `FOR UPDATE SKIP LOCKED`. The transaction builds and signs each job, marks it `sent`, stores the
//! signed bytes encrypted, starts its lease and reads the secrets; it commits before the control
//! plane sends the first byte (AC-RP-03). The pass reads the job signing key set before the
//! transaction and signs in memory: it never waits for a second pool connection while it holds the
//! lock. A job without an acknowledgement goes out again when its
//! lease expires (AC-PR-04). The redelivery sends the stored signed bytes and builds nothing, and
//! the agent journal dedupes by `job_id` (ADR-0020).
//!
//! A suspended tenant dispatches nothing, and its agents stay connected (AC-TN-03).

pub mod agent_view;
pub mod build;
mod compat;
pub mod config;
pub mod maintenance;
pub mod restore;
pub mod retry;
pub mod select;
pub mod stale;

use std::sync::Arc;

use prost::Message as _;
use restichub_db::audit::{AuditAction, AuditEvent, diff};
use restichub_db::jobs::{self as job_repo, Job, JobOutcome};
use restichub_db::queue as queue_repo;
use restichub_db::{AgentId, DbError, JobId, JobStatus, TenantId, TenantStatus, TenantTx, tenants};
use restichub_proto::agent::v1::{ControlMessage, Job as ProtoJob, SignedJob, control_message};
use serde_json::json;
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::agent_stream::registry::JobSend;
use crate::clock::Clock;
use crate::delivery::{self, DeliveryError};
use crate::job_result_params::{INCOMPATIBLE_CODE, IncompatibleParams};
use crate::job_signing::{JobSigningError, KeySet};
use crate::state::AppState;
pub use agent_view::{AgentView, RECONNECT_GRACE};
use build::BuildError;
use config::PASS_STATEMENT_TIMEOUT;
pub use config::QueueConfig;

/// The largest number of waiting jobs of one agent that a tenant pass looks at.
const BATCH_PER_AGENT: i64 = 100;

/// The result message of a job that never got an acknowledgement.
const NOT_ACKNOWLEDGED: &str = "not_acknowledged";

/// The result message of a job that the control plane could not sign.
const SIGNING_FAILED: &str = "signing_failed";

/// The result message of a sent job whose stored signed bytes are gone or unreadable.
const SIGNED_JOB_UNAVAILABLE: &str = "signed_job_unavailable";

const SAVEPOINT: &str = "queue_job";

/// Runs one dispatcher pass over every active tenant.
///
/// The clock is injectable, so a test drives the lease, the backoff and the stale lock wait without
/// a sleep.
pub async fn run_once(state: &AppState, now: OffsetDateTime) -> Result<(), DbError> {
    let online = state.agent_registry().online_agents();
    run_with_online(state, now, &online).await
}

/// Like [`run_once`], with the set of online agents that the caller took earlier. An agent can
/// leave between the snapshot and the build of its job (FR-PR-09).
pub async fn run_with_online(
    state: &AppState,
    now: OffsetDateTime,
    online: &[AgentId],
) -> Result<(), DbError> {
    let tenant_list = {
        let read = async {
            let mut tx = state.db().begin_platform().await?;
            let list = tenants::list(&mut tx).await?;
            tx.commit().await?;
            Ok::<_, DbError>(list)
        }
        .await;
        match read {
            Ok(list) => list,
            Err(error) => {
                state.agent_view().all_failed(now);
                return Err(error);
            }
        }
    };
    for tenant in tenant_list {
        // A suspended tenant dispatches nothing; its agents stay connected (AC-TN-03).
        if tenant.status != TenantStatus::Active {
            continue;
        }
        state.agent_view().passed(tenant.id, now);
        let recovered = stale::recover_tenant(state, tenant.id, now, online).await;
        if let Err(error) = &recovered {
            if error.is_statement_timeout() {
                state.agent_view().timed_out(tenant.id, now);
            } else {
                tracing::warn!(tenant = %tenant.id, %error, "the stale lock pass of a tenant failed");
            }
        }
        let dispatched = dispatch_tenant(state, tenant.id, now, online).await;
        if let Err(error) = &dispatched {
            if error.is_statement_timeout() {
                state.agent_view().timed_out(tenant.id, now);
            } else {
                tracing::warn!(tenant = %tenant.id, %error, "the dispatch pass of a tenant failed");
            }
        }
        if recovered.is_err() || dispatched.is_err() {
            state.agent_view().failed(tenant.id, now);
        }
    }
    Ok(())
}

/// One job that the pass committed as `sent` and that goes to the agent.
struct Outgoing {
    id: JobId,
    agent: AgentId,
    signed: SignedJob,
    /// The capabilities that the live connection must hold at the moment of the send (FR-PR-09).
    required: Vec<restichub_proto::AgentCapability>,
    /// A redelivery keeps its lease when the send fails; the next lease expiry sends it again.
    redelivery: bool,
}

async fn dispatch_tenant(
    state: &AppState,
    tenant: TenantId,
    now: OffsetDateTime,
    online: &[AgentId],
) -> Result<(), DbError> {
    let config = state.queue_config();
    let signer = if online.is_empty() {
        Signer::Retry
    } else {
        load_signer(state).await
    };
    let mut tx = state.db().begin_tenant(tenant).await?;
    tx.statement_timeout(PASS_STATEMENT_TIMEOUT).await?;
    tx.force_custom_plan().await?;
    queue_repo::fail_for_revoked_agents(&mut tx, now).await?;
    if !queue_repo::try_lock_tenant(&mut tx).await? {
        return tx.commit().await;
    }
    // A cancelled job that never got an acknowledgement ends with its lease, also while no agent
    // is online.
    queue_repo::cancel_unacknowledged(&mut tx, now).await?;
    if online.is_empty() {
        return tx.commit().await;
    }
    let waiting = queue_repo::dispatchable(&mut tx, now, online, BATCH_PER_AGENT).await?;
    if waiting.is_empty() {
        return tx.commit().await;
    }
    let in_flight = queue_repo::in_flight(&mut tx).await?;
    let chosen: Vec<Job> = select::select(&waiting, &in_flight, &config.limits())
        .into_iter()
        .cloned()
        .collect();

    let lease = time::Duration::try_from(config.lease).unwrap_or(time::Duration::MINUTE);
    let mut outgoing = Vec::new();
    for job in chosen {
        // A job that went out too often without an acknowledgement fails.
        if job.status == JobStatus::Sent
            && u32::try_from(job.deliveries).unwrap_or(u32::MAX) >= config.max_deliveries
        {
            fail(
                &mut tx,
                &job,
                NOT_ACKNOWLEDGED,
                restichub_db::JobResultCode::Failed,
                now,
            )
            .await?;
            continue;
        }
        tx.savepoint(SAVEPOINT).await?;
        let prepared = if job.status == JobStatus::Sent {
            redeliver(state, &signer, &mut tx, &job, now, now + lease).await
        } else {
            first_send(state, &signer, &mut tx, &job, now, now + lease).await
        };
        match prepared? {
            Prepared::Send(signed, required) => {
                tx.release_savepoint(SAVEPOINT).await?;
                outgoing.push(Outgoing {
                    id: job.id,
                    agent: job.agent_id,
                    signed,
                    required,
                    redelivery: job.status == JobStatus::Sent,
                });
            }
            Prepared::Fail(code, result_code) => {
                // The rollback also removes the secret delivery records of the failed job.
                tx.rollback_to_savepoint(SAVEPOINT).await?;
                tracing::warn!(job = %job.id, reason = code, "the queue fails a job");
                fail(&mut tx, &job, code, result_code, now).await?;
            }
            Prepared::Incompatible(params) => {
                tx.rollback_to_savepoint(SAVEPOINT).await?;
                tracing::warn!(job = %job.id, ?params, "the queue fails an incompatible job");
                let outcome = JobOutcome {
                    status: JobStatus::Failed,
                    result_code: restichub_db::JobResultCode::Incompatible,
                    result_message: Some(INCOMPATIBLE_CODE.to_owned()),
                    result_params: Some(params.to_value()),
                };
                job_repo::finish(&mut tx, job.id, &outcome, now).await?;
            }
            Prepared::Skip => {
                tx.rollback_to_savepoint(SAVEPOINT).await?;
            }
        }
    }
    // The commit comes before the send: the delivery records and the lease are durable first.
    tx.commit().await?;

    for item in outgoing {
        send(state, tenant, item).await;
    }
    Ok(())
}

enum Signer {
    Ready(Arc<KeySet>),
    /// The key set could not be read now. The jobs stay as they are and the next pass tries again.
    Retry,
    /// The installation holds no valid key set. A job that needs a new signature fails.
    Failed,
}

async fn load_signer(state: &AppState) -> Signer {
    let Some(signing) = state.job_signing() else {
        tracing::error!("the server holds no job signing key set");
        return Signer::Retry;
    };
    match signing.key_set(state.db()).await {
        Ok(set) => Signer::Ready(set),
        Err(JobSigningError::Database(error)) => {
            tracing::warn!(%error, "the queue could not read the job signing key set");
            Signer::Retry
        }
        Err(error) => {
            tracing::warn!(%error, "the queue could not load the job signing key set");
            Signer::Failed
        }
    }
}

/// What the pass does with one selected job.
enum Prepared {
    Send(SignedJob, Vec<restichub_proto::AgentCapability>),
    Fail(&'static str, restichub_db::JobResultCode),
    /// An option of the profile needs a newer restic than the agent reports (AC-AG-09).
    Incompatible(IncompatibleParams),
    /// A database or a key error. The job stays as it is and the next pass tries again.
    Skip,
}

/// Builds, signs and stores the first send of a queued job (FR-PR-03).
async fn first_send(
    state: &AppState,
    signer: &Signer,
    tx: &mut TenantTx<'_>,
    job: &Job,
    now: OffsetDateTime,
    lease_until: OffsetDateTime,
) -> Result<Prepared, DbError> {
    let built = match build::build(state, tx, job, now).await {
        Ok(built) => built,
        Err(BuildError::Refused(refusal)) => {
            return Ok(Prepared::Fail(refusal.code(), refusal.result_code()));
        }
        Err(BuildError::Incompatible(params)) => return Ok(Prepared::Incompatible(params)),
        Err(BuildError::Transient(cause)) => {
            tracing::warn!(job = %job.id, %cause, "the queue could not build a job");
            return Ok(Prepared::Skip);
        }
    };
    let Some(provider) = state.kek() else {
        tracing::error!("the server holds no key provider");
        return Ok(Prepared::Skip);
    };
    let signed = match signer {
        Signer::Ready(set) => set.sign_job(built.job.job()),
        Signer::Retry => return Ok(Prepared::Skip),
        Signer::Failed => {
            tracing::warn!(job = %job.id, "the queue could not sign a job");
            return Ok(Prepared::Fail(
                SIGNING_FAILED,
                restichub_db::JobResultCode::Failed,
            ));
        }
    };
    let bytes = Zeroizing::new(signed.encode_to_vec());
    let sealed = match delivery::seal_signed_job(tx, provider, job.id, &bytes).await {
        Ok(sealed) => sealed,
        Err(DeliveryError::Database(error)) => return Err(error),
        Err(error) => {
            tracing::warn!(job = %job.id, %error, "the queue could not store a signed job");
            return Ok(Prepared::Skip);
        }
    };
    let stored = queue_repo::StoredSignedJob {
        key_version: sealed.key_version,
        nonce: sealed.nonce,
        ciphertext: sealed.ciphertext,
        signer_key_id: Some(signed.signer_key_id.clone()),
        secrets: built.secrets,
    };
    let timeout = Some(i32::try_from(built.job.job().timeout_seconds).unwrap_or(i32::MAX))
        .filter(|seconds| *seconds > 0);
    let stall = Some(i32::try_from(built.job.job().stall_timeout_seconds).unwrap_or(i32::MAX))
        .filter(|seconds| *seconds > 0);
    // The row can change between the select and this update, for example when the scheduler
    // replaces the job. The rollback of the savepoint removes the secret delivery records.
    if !queue_repo::mark_dispatched(tx, job.id, now, lease_until, timeout, stall, &stored).await? {
        return Ok(Prepared::Skip);
    }
    let required = compat::required_capabilities(&built.job.job().steps);
    restichub_db::job_steps::plan_described(
        tx,
        job.id,
        &crate::jobs::planned_steps(&built.job.job().steps),
    )
    .await?;
    Ok(Prepared::Send(signed, required))
}

/// Sends the stored signed bytes of a `sent` job again, without a rebuild (ADR-0020).
///
/// The job carries its secrets again, so each delivery writes the `secret_delivered` records
/// (AC-RP-03).
async fn redeliver(
    state: &AppState,
    signer: &Signer,
    tx: &mut TenantTx<'_>,
    job: &Job,
    now: OffsetDateTime,
    lease_until: OffsetDateTime,
) -> Result<Prepared, DbError> {
    let Some(provider) = state.kek() else {
        tracing::error!("the server holds no key provider");
        return Ok(Prepared::Skip);
    };
    let Some(stored) = queue_repo::signed_job(tx, job.id).await? else {
        return Ok(Prepared::Fail(
            SIGNED_JOB_UNAVAILABLE,
            restichub_db::JobResultCode::Failed,
        ));
    };
    let bytes = match delivery::open_signed_job(tx, provider, job.id, &stored).await {
        Ok(bytes) => bytes,
        Err(DeliveryError::Database(error)) => return Err(error),
        Err(error) => {
            tracing::warn!(job = %job.id, %error, "the queue could not open a stored signed job");
            return Ok(Prepared::Fail(
                SIGNED_JOB_UNAVAILABLE,
                restichub_db::JobResultCode::Failed,
            ));
        }
    };
    let signed = match SignedJob::decode(bytes.as_slice()) {
        Ok(signed) => signed,
        Err(error) => {
            tracing::warn!(job = %job.id, %error, "a stored signed job does not decode");
            return Ok(Prepared::Fail(
                SIGNED_JOB_UNAVAILABLE,
                restichub_db::JobResultCode::Failed,
            ));
        }
    };
    let signed = match resign_if_retired(state, signer, tx, job, signed, &stored).await? {
        Resigned::Current(signed) => signed,
        Resigned::Skip => return Ok(Prepared::Skip),
    };
    // The stored job may carry a field that only a newer agent reads. The agent may have come back
    // from an older release since the first send (FR-PR-09).
    let required = match ProtoJob::decode(signed.job.as_slice()) {
        Ok(stored_job) => compat::required_capabilities(&stored_job.steps),
        Err(error) => {
            tracing::warn!(job = %job.id, %error, "a stored job does not decode");
            return Ok(Prepared::Fail(
                SIGNED_JOB_UNAVAILABLE,
                restichub_db::JobResultCode::Failed,
            ));
        }
    };
    // The agent went offline after the dispatcher took its snapshot. The lease stays and the next
    // pass decides.
    let Some(live) = state.agent_registry().capabilities(job.agent_id) else {
        return Ok(Prepared::Skip);
    };
    if required.iter().any(|need| !live.contains(need)) {
        let refusal = build::Refusal::AgentCapabilityMissing;
        return Ok(Prepared::Fail(refusal.code(), refusal.result_code()));
    }
    if let Some(repository) = job.repository_id {
        for secret in &stored.secrets {
            restichub_db::audit::insert_secret_delivered(
                tx,
                *secret,
                job.agent_id.as_uuid(),
                job.id.as_uuid(),
                repository.as_uuid(),
            )
            .await?;
        }
    }
    queue_repo::mark_redelivered(tx, job.id, now, lease_until).await?;
    Ok(Prepared::Send(signed, required))
}

enum Resigned {
    Current(SignedJob),
    Skip,
}

/// Signs a stored job again when its signer key is retired, and stores the new bytes. A redelivery
/// never sends a blob of a retired or a compromised key (ADR-0030).
async fn resign_if_retired(
    state: &AppState,
    signer: &Signer,
    tx: &mut TenantTx<'_>,
    job: &Job,
    signed: SignedJob,
    stored: &queue_repo::StoredSignedJob,
) -> Result<Resigned, DbError> {
    let Some(provider) = state.kek() else {
        tracing::error!("the server holds no key provider");
        return Ok(Resigned::Skip);
    };
    // Without a readable key set the retired keys are unknown, so the job waits for the next pass.
    let Signer::Ready(set) = signer else {
        return Ok(Resigned::Skip);
    };
    if !set.revoked_key_ids().contains(&signed.signer_key_id) {
        return Ok(Resigned::Current(signed));
    }
    let fresh = set.sign_job_bytes(signed.job.clone());
    let bytes = Zeroizing::new(fresh.encode_to_vec());
    let sealed = match delivery::seal_signed_job(tx, provider, job.id, &bytes).await {
        Ok(sealed) => sealed,
        Err(DeliveryError::Database(error)) => return Err(error),
        Err(error) => {
            tracing::warn!(job = %job.id, %error, "the queue could not store a signed job again");
            return Ok(Resigned::Skip);
        }
    };
    let replacement = queue_repo::StoredSignedJob {
        key_version: sealed.key_version,
        nonce: sealed.nonce,
        ciphertext: sealed.ciphertext,
        signer_key_id: Some(fresh.signer_key_id.clone()),
        secrets: stored.secrets.clone(),
    };
    queue_repo::replace_signed_job(tx, job.id, &replacement).await?;
    let mut event = AuditEvent::new(AuditAction::JobResigned, "job");
    event.object_id = Some(job.id.as_uuid());
    // The audit diff masks a field name with "key"; a signer identifier is public.
    event.diff = Some(diff(
        None,
        Some(&json!({
            "old_signer": signed.signer_key_id,
            "new_signer": fresh.signer_key_id,
        })),
        &[],
    ));
    restichub_db::audit::insert(tx, &event).await?;
    tracing::info!(job = %job.id, "the queue signed a stored job again with the current key");
    Ok(Resigned::Current(fresh))
}

async fn fail(
    tx: &mut TenantTx<'_>,
    job: &Job,
    message: &str,
    result_code: restichub_db::JobResultCode,
    now: OffsetDateTime,
) -> Result<(), DbError> {
    let outcome = JobOutcome {
        status: JobStatus::Failed,
        result_code,
        result_message: Some(message.to_owned()),
        result_params: None,
    };
    job_repo::finish(tx, job.id, &outcome, now).await?;
    Ok(())
}

/// Puts the committed job on the stream of the agent (FR-PR-03).
async fn send(state: &AppState, tenant: TenantId, item: Outgoing) {
    let sent = state.agent_registry().send_requiring(
        item.agent,
        ControlMessage {
            payload: Some(control_message::Payload::SignedJob(item.signed)),
        },
        &item.required,
    );
    // The agent left between the select and the send, or it came back with fewer capabilities. A
    // first send returns to the queue and the next pass builds it again; a redelivery keeps its
    // lease and the next lease expiry checks it again.
    if sent == JobSend::Sent {
        state
            .events()
            .job_status(tenant, item.id, item.agent, JobStatus::Sent);
    } else if !item.redelivery {
        revert(state, tenant, item.id).await;
    }
}

async fn revert(state: &AppState, tenant: TenantId, job: JobId) {
    let result = async {
        let mut tx = state.db().begin_tenant(tenant).await?;
        queue_repo::revert_dispatch(&mut tx, job).await?;
        tx.commit().await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%job, %error, "the queue could not return a job after a failed send");
    }
}

/// Starts the dispatcher loop. A wake from [`AppState::wake_dispatcher`] runs a pass at once.
pub fn spawn(state: AppState, clock: Arc<dyn Clock>) -> tokio::task::JoinHandle<()> {
    let supervisor = state.supervisor().clone();
    supervisor.spawn_periodic(
        "dispatcher",
        state.queue_config().interval,
        move |_, progress| {
            let (state, clock) = (state.clone(), clock.clone());
            async move {
                let wake = state.dispatch_wake();
                let mut ticker = tokio::time::interval(state.queue_config().interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = ticker.tick() => {}
                        _ = wake.notified() => {}
                    }
                    if let Err(error) = run_once(&state, clock.now()).await {
                        tracing::warn!(%error, "the dispatcher pass failed");
                    } else {
                        progress.completed();
                    }
                }
            }
        },
    )
}
