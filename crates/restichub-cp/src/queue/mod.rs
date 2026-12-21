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
mod send;
pub mod stale;

use std::sync::Arc;

use restichub_db::jobs::{self as job_repo, Job, JobOutcome};
use restichub_db::queue as queue_repo;
use restichub_db::{AgentId, DbError, JobStatus, TenantId, TenantStatus, TenantTx, tenants};
use time::OffsetDateTime;

use crate::clock::Clock;
use crate::job_result_params::INCOMPATIBLE_CODE;
use crate::state::AppState;
pub use agent_view::{AgentView, RECONNECT_GRACE};
use config::PASS_STATEMENT_TIMEOUT;
pub use config::QueueConfig;
use send::{Outgoing, Prepared, Signer, first_send, load_signer, redeliver, send};

/// The largest number of waiting jobs of one agent that a tenant pass looks at.
const BATCH_PER_AGENT: i64 = 100;

/// The result message of a job that never got an acknowledgement.
const NOT_ACKNOWLEDGED: &str = "not_acknowledged";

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
