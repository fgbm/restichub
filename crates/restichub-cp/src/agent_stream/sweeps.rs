//! The periodic tasks over the open streams of this instance.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use restichub_db::agents as agent_repo;
use restichub_db::queue as queue_repo;
use restichub_db::{AgentId, Database, TenantId};
use uuid::Uuid;

use super::registry::StreamRegistry;
use crate::state::AppState;
use crate::supervisor::Supervisor;

/// How often each control plane instance checks the registry for the streams that it holds. A
/// revoke on another instance closes the stream within this time plus the query (FR-ID-04,
/// AC-ID-04).
pub const REVOCATION_SWEEP_INTERVAL: Duration = Duration::from_secs(2);

/// Batch period of the `last_seen_at` write. The stream writes at most once for each period.
pub const LAST_SEEN_INTERVAL: Duration = Duration::from_secs(30);

/// Closes the open streams that the registry no longer allows (FR-ID-04).
///
/// A revoke on another control plane instance reaches this instance only through the registry
/// row, so every instance checks the rows of its own streams. The check also catches a stream
/// whose serial a rotation on another instance replaced.
pub async fn sweep_revoked(state: &AppState) {
    let mut by_tenant: HashMap<TenantId, Vec<(AgentId, String)>> = HashMap::new();
    for (tenant, agent, serial) in state.agent_registry().open_streams() {
        by_tenant.entry(tenant).or_default().push((agent, serial));
    }
    for (tenant, streams) in by_tenant {
        let ids: Vec<Uuid> = streams.iter().map(|(agent, _)| agent.as_uuid()).collect();
        let serials: Vec<String> = streams.iter().map(|(_, serial)| serial.clone()).collect();
        let result = async {
            let mut tx = state.db().begin_tenant(tenant).await?;
            let stale = agent_repo::disallowed_streams(&mut tx, &ids, &serials).await?;
            let mut jobs = Vec::with_capacity(stale.len());
            for id in stale {
                let agent = AgentId::from_uuid(id);
                jobs.push((
                    agent,
                    queue_repo::cancellable_job_ids_for_agent(&mut tx, agent).await?,
                ));
            }
            tx.commit().await?;
            Ok::<_, restichub_db::DbError>(jobs)
        }
        .await;
        match result {
            Ok(closing) => {
                for (agent, jobs) in closing {
                    let Some((_, serial)) = streams.iter().find(|(id, _)| *id == agent) else {
                        continue;
                    };
                    state
                        .agent_registry()
                        .cancel_jobs_and_close_with_serial(agent, serial, &jobs);
                }
            }
            Err(error) => tracing::warn!(cause = ?error, "the revocation sweep failed"),
        }
    }
}

/// Starts the periodic revocation sweep of the streams of this instance (FR-ID-04).
pub fn spawn_revocation_sweep(state: AppState, interval: Duration) -> tokio::task::JoinHandle<()> {
    let supervisor = state.supervisor().clone();
    supervisor.spawn_periodic("revocation_sweep", interval, move |start, progress| {
        let state = state.clone();
        async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            start.skip_first_tick(&mut ticker).await;
            loop {
                ticker.tick().await;
                sweep_revoked(&state).await;
                if let Some(signing) = state.job_signing() {
                    signing.announce_remote_change(state.db()).await;
                }
                progress.completed();
            }
        }
    })
}

/// Flushes the buffered `last_seen_at` writes in one statement for each tenant.
///
/// A row that the guarded statement did not update is revoked, expired or no longer the enrolled
/// serial; the flush closes its stream.
pub async fn flush_last_seen(db: &Database, registry: &StreamRegistry, now: time::OffsetDateTime) {
    for (tenant, entries) in registry.take_last_seen() {
        let ids: Vec<Uuid> = entries.iter().map(|(agent, _)| agent.as_uuid()).collect();
        let serials: Vec<String> = entries.iter().map(|(_, serial)| serial.clone()).collect();
        let Some(mut tx) = db.begin_tenant_or_log(tenant, "last seen flush").await else {
            continue;
        };
        match agent_repo::touch_last_seen_batch(&mut tx, &ids, &serials, now).await {
            Ok(updated) => {
                let _ = tx.commit().await;
                let updated: HashSet<Uuid> = updated.into_iter().collect();
                let stale: Vec<(AgentId, String)> = entries
                    .into_iter()
                    .filter(|(agent, _)| !updated.contains(&agent.as_uuid()))
                    .collect();
                if !stale.is_empty() {
                    registry.close_many_with_serial(&stale);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "the last_seen batch failed");
            }
        }
    }
}

/// Starts the periodic flush of the buffered `last_seen_at` writes.
pub fn spawn_last_seen_flush(
    supervisor: &Supervisor,
    db: Database,
    registry: Arc<StreamRegistry>,
    clock: Arc<dyn crate::clock::Clock>,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    supervisor.spawn_periodic("last_seen_flush", interval, move |start, progress| {
        let (db, registry, clock) = (db.clone(), registry.clone(), clock.clone());
        async move {
            let mut ticker = tokio::time::interval(interval);
            start.skip_first_tick(&mut ticker).await;
            loop {
                ticker.tick().await;
                flush_last_seen(&db, &registry, clock.now()).await;
                progress.completed();
            }
        }
    })
}
