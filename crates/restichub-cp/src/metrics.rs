//! The Prometheus endpoint (FR-MN-05, AC-MN-03).
//!
//! `GET /metrics` needs a credential with the Viewer role. The recommended scraper credential is an
//! API token with the Viewer role: it reads the metrics of its own tenant and nothing else, and it
//! cannot start a job. The endpoint is never public, because the identifiers of agents, plans and
//! repositories are tenant data.
//!
//! Each sample carries the label `tenant` with the tenant identifier. The identifier holds no
//! personal data, unlike a tenant name.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use restichub_db::metrics::{
    self as metrics_repo, DELAY_BUCKETS, DURATION_BUCKETS, MetricsSnapshot,
};
use restichub_db::{AgentId, TenantId};
use time::OffsetDateTime;

use crate::context::{Operation, RequestContext};
use crate::error::ApiError;
use crate::listener_stats::{ListenerStats, RefusalReason};
use crate::server::AppState;

const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// How long a snapshot of one tenant is reused. A scrape loop or a hostile client cannot make the
/// aggregate queries run more often than this.
pub const SNAPSHOT_TTL: time::Duration = time::Duration::seconds(15);

/// The last snapshot of each tenant. The agent state is not part of it: `agent_up` is read live.
#[derive(Debug)]
pub struct SnapshotCache {
    ttl: time::Duration,
    entries: Mutex<HashMap<TenantId, (OffsetDateTime, Arc<MetricsSnapshot>)>>,
}

impl SnapshotCache {
    pub fn new(ttl: time::Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn get(&self, tenant: TenantId, now: OffsetDateTime) -> Option<Arc<MetricsSnapshot>> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (taken, snapshot) = entries.get(&tenant)?;
        (now >= *taken && now - *taken < self.ttl).then(|| Arc::clone(snapshot))
    }

    fn put(&self, tenant: TenantId, now: OffsetDateTime, snapshot: Arc<MetricsSnapshot>) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(tenant, (now, snapshot));
    }
}

impl Default for SnapshotCache {
    fn default() -> Self {
        Self::new(SNAPSHOT_TTL)
    }
}

/// Renders the metrics of the tenant of the credential in the Prometheus text format.
#[utoipa::path(
    get,
    path = "/metrics",
    tags = ["system"],
    summary = "Prometheus metrics of the tenant.",
    description = "The text format of Prometheus. The credential needs the Viewer role; use an API token with the Viewer role for the scraper. Each sample has the label `tenant`.",
    security(("cookie" = []), ("bearer" = [])),
    responses(
        (status = 200, description = "The metrics.", content_type = "text/plain", body = String),
        crate::error::ProtectedResponses,
    )
)]
pub async fn metrics(
    State(state): State<AppState>,
    context: RequestContext,
) -> Result<Response, ApiError> {
    // The operation is tenant-only, so a Platform Admin session in the platform tenant gets 403.
    context.authorize(Operation::MetricsRead)?;
    let now = state.auth().clock.now();
    let snapshot = match state.metrics_cache().get(context.tenant_id, now) {
        Some(snapshot) => snapshot,
        None => {
            let fresh = Arc::new(
                context
                    .tenant_tx(&state, async |tx| Ok(metrics_repo::snapshot(tx).await?))
                    .await?,
            );
            state
                .metrics_cache()
                .put(context.tenant_id, now, Arc::clone(&fresh));
            fresh
        }
    };
    let registry = state.agent_registry();
    let mut body = render(context.tenant_id, &snapshot, |agent| {
        registry.is_online(agent)
    });
    // The listener serves every tenant, so in multi mode its counters would show the load of the
    // other tenants.
    if state.tenancy().mode.is_single() {
        render_listener(&mut body, context.tenant_id, state.listener_stats());
        family(
            &mut body,
            "restichub_background_pass_age_seconds",
            "gauge",
            "Seconds since the last completed pass or the start of the task.",
        );
        let tenant = context.tenant_id;
        for (task, age) in state.supervisor().pass_ages() {
            let _ = writeln!(
                body,
                "restichub_background_pass_age_seconds{{tenant=\"{tenant}\",task=\"{task}\"}} {}",
                age.as_secs_f64()
            );
        }
    }
    let mut response = body.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}

/// Writes the exposition text for one tenant. `online` tells whether an agent holds a stream.
pub fn render(
    tenant: TenantId,
    snapshot: &MetricsSnapshot,
    online: impl Fn(AgentId) -> bool,
) -> String {
    let tenant = tenant.to_string();
    let mut out = String::new();

    family(
        &mut out,
        "restichub_last_success_timestamp_seconds",
        "gauge",
        "Unix time of the last successful backup of a plan.",
    );
    for (plan, time) in &snapshot.last_success {
        let _ = writeln!(
            out,
            "restichub_last_success_timestamp_seconds{{tenant=\"{tenant}\",plan=\"{plan}\"}} {}",
            time.unix_timestamp()
        );
    }

    family(
        &mut out,
        "restichub_job_duration_seconds",
        "histogram",
        "Duration of the jobs that ran, by kind.",
    );
    for (kind, histogram) in &snapshot.durations {
        for (bound, count) in DURATION_BUCKETS.iter().zip(&histogram.buckets) {
            let _ = writeln!(
                out,
                "restichub_job_duration_seconds_bucket{{tenant=\"{tenant}\",kind=\"{kind}\",le=\"{bound}\"}} {count}"
            );
        }
        let _ = writeln!(
            out,
            "restichub_job_duration_seconds_bucket{{tenant=\"{tenant}\",kind=\"{kind}\",le=\"+Inf\"}} {}",
            histogram.count
        );
        let _ = writeln!(
            out,
            "restichub_job_duration_seconds_sum{{tenant=\"{tenant}\",kind=\"{kind}\"}} {}",
            histogram.sum_seconds
        );
        let _ = writeln!(
            out,
            "restichub_job_duration_seconds_count{{tenant=\"{tenant}\",kind=\"{kind}\"}} {}",
            histogram.count
        );
    }

    family(
        &mut out,
        "restichub_job_dispatch_delay_seconds",
        "histogram",
        "Time from the moment a job may run to its first send to the agent.",
    );
    let delay = &snapshot.dispatch_delay;
    for (bound, count) in DELAY_BUCKETS.iter().zip(&delay.buckets) {
        let _ = writeln!(
            out,
            "restichub_job_dispatch_delay_seconds_bucket{{tenant=\"{tenant}\",le=\"{bound}\"}} {count}"
        );
    }
    let _ = writeln!(
        out,
        "restichub_job_dispatch_delay_seconds_bucket{{tenant=\"{tenant}\",le=\"+Inf\"}} {}",
        delay.count
    );
    let _ = writeln!(
        out,
        "restichub_job_dispatch_delay_seconds_sum{{tenant=\"{tenant}\"}} {}",
        delay.sum_seconds
    );
    let _ = writeln!(
        out,
        "restichub_job_dispatch_delay_seconds_count{{tenant=\"{tenant}\"}} {}",
        delay.count
    );

    family(
        &mut out,
        "restichub_jobs_total",
        "counter",
        "Jobs that reached a final status.",
    );
    for (status, count) in &snapshot.jobs_total {
        let _ = writeln!(
            out,
            "restichub_jobs_total{{tenant=\"{tenant}\",status=\"{}\"}} {count}",
            status.as_str()
        );
    }

    family(
        &mut out,
        "restichub_agent_up",
        "gauge",
        "1 when the agent holds an open stream, else 0.",
    );
    for agent in &snapshot.agents {
        let _ = writeln!(
            out,
            "restichub_agent_up{{tenant=\"{tenant}\",agent=\"{agent}\"}} {}",
            u8::from(online(*agent))
        );
    }

    family(
        &mut out,
        "restichub_repo_lock_held",
        "gauge",
        "1 when a job of the repository reported a held lock and has not ended, else 0.",
    );
    for (repository, held) in &snapshot.repo_lock_held {
        let _ = writeln!(
            out,
            "restichub_repo_lock_held{{tenant=\"{tenant}\",repository=\"{repository}\"}} {}",
            u8::from(*held)
        );
    }

    family(
        &mut out,
        "restichub_plan_schedule_failed",
        "gauge",
        "1 for a plan whose last scheduler pass failed. A plan without a failure has no sample.",
    );
    for plan in &snapshot.plan_schedule_failed {
        let _ = writeln!(
            out,
            "restichub_plan_schedule_failed{{tenant=\"{tenant}\",plan=\"{plan}\"}} 1"
        );
    }

    family(
        &mut out,
        "restichub_maintenance_schedule_failed",
        "gauge",
        "1 for a maintenance schedule whose last scheduler pass failed. A schedule without a failure has no sample.",
    );
    for (repository, task) in &snapshot.maintenance_schedule_failed {
        let _ = writeln!(
            out,
            "restichub_maintenance_schedule_failed{{tenant=\"{tenant}\",repository=\"{repository}\",task=\"{}\"}} 1",
            task.as_str()
        );
    }
    out
}

/// Appends the process counters of the agent listener.
pub fn render_listener(out: &mut String, tenant: TenantId, stats: &ListenerStats) {
    family(
        out,
        "restichub_agent_connections_refused_total",
        "counter",
        "Agent connections that the listener closed at a connection or handshake limit, by reason.",
    );
    for reason in RefusalReason::ALL {
        let _ = writeln!(
            out,
            "restichub_agent_connections_refused_total{{tenant=\"{tenant}\",reason=\"{}\"}} {}",
            reason.as_str(),
            stats.refused(reason)
        );
    }

    family(
        out,
        "restichub_agent_accept_errors_total",
        "counter",
        "Errors of the agent listener when it accepted a connection, for example too many open files.",
    );
    let _ = writeln!(
        out,
        "restichub_agent_accept_errors_total{{tenant=\"{tenant}\"}} {}",
        stats.accept_errors()
    );
}

fn family(out: &mut String, name: &str, kind: &str, help: &str) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} {kind}");
}
