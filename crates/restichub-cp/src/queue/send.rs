//! One selected job on its way to the agent: the signature, the stored bytes and the stream.

use std::sync::Arc;

use prost::Message as _;
use restichub_db::audit::{AuditAction, AuditEvent, diff};
use restichub_db::jobs::Job;
use restichub_db::queue as queue_repo;
use restichub_db::{AgentId, DbError, JobId, JobStatus, TenantId, TenantTx};
use restichub_proto::agent::v1::{ControlMessage, Job as ProtoJob, SignedJob, control_message};
use serde_json::json;
use time::OffsetDateTime;
use zeroize::Zeroizing;

use super::build::{self, BuildError};
use super::compat;
use crate::agent_stream::registry::JobSend;
use crate::delivery::{self, DeliveryError};
use crate::job_result_params::IncompatibleParams;
use crate::job_signing::{JobSigningError, KeySet};
use crate::state::AppState;

/// The result message of a job that the control plane could not sign.
const SIGNING_FAILED: &str = "signing_failed";

/// The result message of a sent job whose stored signed bytes are gone or unreadable.
const SIGNED_JOB_UNAVAILABLE: &str = "signed_job_unavailable";

/// One job that the pass committed as `sent` and that goes to the agent.
pub(super) struct Outgoing {
    pub id: JobId,
    pub agent: AgentId,
    pub signed: SignedJob,
    /// The capabilities that the live connection must hold at the moment of the send (FR-PR-09).
    pub required: Vec<restichub_proto::AgentCapability>,
    /// A redelivery keeps its lease when the send fails; the next lease expiry sends it again.
    pub redelivery: bool,
}

pub(super) enum Signer {
    Ready(Arc<KeySet>),
    /// The key set could not be read now. The jobs stay as they are and the next pass tries again.
    Retry,
    /// The installation holds no valid key set. A job that needs a new signature fails.
    Failed,
}

pub(super) async fn load_signer(state: &AppState) -> Signer {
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
pub(super) enum Prepared {
    Send(SignedJob, Vec<restichub_proto::AgentCapability>),
    Fail(&'static str, restichub_db::JobResultCode),
    /// An option of the profile needs a newer restic than the agent reports (AC-AG-09).
    Incompatible(IncompatibleParams),
    /// A database or a key error. The job stays as it is and the next pass tries again.
    Skip,
}

/// Builds, signs and stores the first send of a queued job (FR-PR-03).
pub(super) async fn first_send(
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
pub(super) async fn redeliver(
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

/// Puts the committed job on the stream of the agent (FR-PR-03).
pub(super) async fn send(state: &AppState, tenant: TenantId, item: Outgoing) {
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
