use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use restichub_db::{AgentId, JobId, JobStatus, TenantId};
use serde::Serialize;
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

const CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub struct EventLimits {
    pub per_session: usize,
    pub per_token: usize,
    pub per_tenant: usize,
    pub per_ip: usize,
    pub global: usize,
    /// A stream ends after this time, so the client signs in again with its cookie.
    pub max_lifetime: Duration,
    pub heartbeat: Duration,
    /// How often an open stream checks its credential, the role and the tenant again. A stream ends
    /// when the access is gone.
    pub recheck: Duration,
    /// A client that does not read for this time loses its stream.
    pub send_timeout: Duration,
}

impl Default for EventLimits {
    fn default() -> Self {
        Self {
            per_session: 4,
            per_token: 4,
            per_tenant: 200,
            per_ip: 100,
            global: 2000,
            max_lifetime: Duration::from_secs(15 * 60),
            heartbeat: Duration::from_secs(15),
            recheck: Duration::from_secs(30),
            send_timeout: Duration::from_secs(10),
        }
    }
}

/// What changed. The kind decides the operation that a reader needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum EventKind {
    #[serde(rename = "job.progress")]
    JobProgress,
    #[serde(rename = "job.status")]
    JobStatus,
    #[serde(rename = "job.log")]
    JobLog,
    #[serde(rename = "host.online")]
    HostOnline,
    #[serde(rename = "host.offline")]
    HostOffline,
    #[serde(rename = "alert.changed")]
    AlertChanged,
}

impl EventKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::JobProgress => "job.progress",
            Self::JobStatus => "job.status",
            Self::JobLog => "job.log",
            Self::HostOnline => "host.online",
            Self::HostOffline => "host.offline",
            Self::AlertChanged => "alert.changed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Payload {
    #[serde(skip_serializing_if = "Option::is_none")]
    job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub(super) struct Published {
    pub(super) id: u64,
    pub(super) kind: EventKind,
    pub(super) payload: Payload,
}

/// The in-process event bus (single control plane process, ADR-0002).
///
/// Each tenant has its own channel, so a burst of one tenant cannot make the streams of another
/// tenant lag (ADR-0006).
#[derive(Debug)]
pub struct EventBus {
    next_id: AtomicU64,
    pub(super) limits: EventLimits,
    pub(super) shutdown: watch::Sender<bool>,
    open: Mutex<Open>,
}

#[derive(Debug, Default)]
struct Open {
    total: usize,
    by_tenant: HashMap<TenantId, usize>,
    by_holder: HashMap<Uuid, usize>,
    by_ip: HashMap<IpAddr, usize>,
    channels: HashMap<TenantId, broadcast::Sender<Arc<Published>>>,
}

/// Who opens a stream, for the limits.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Opener {
    pub tenant: TenantId,
    /// The session or the API token, with its limit.
    pub holder: Option<(Uuid, usize)>,
    pub ip: Option<IpAddr>,
}

impl EventBus {
    pub fn new(limits: EventLimits) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            limits,
            shutdown: watch::channel(false).0,
            open: Mutex::new(Open::default()),
        }
    }

    /// Ends every open stream and refuses new ones, for the shutdown of the server.
    pub fn close(&self) {
        self.shutdown.send_replace(true);
    }

    fn publish(&self, tenant: TenantId, kind: EventKind, payload: Payload) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let open = self.open.lock().unwrap_or_else(|error| error.into_inner());
        // A tenant with no open stream has no channel: nobody listens.
        if let Some(sender) = open.channels.get(&tenant) {
            let _ = sender.send(Arc::new(Published { id, kind, payload }));
        }
    }

    pub fn job_progress(&self, tenant: TenantId, job: JobId) {
        self.publish(tenant, EventKind::JobProgress, job_payload(job));
    }

    pub fn job_log(&self, tenant: TenantId, job: JobId) {
        self.publish(tenant, EventKind::JobLog, job_payload(job));
    }

    pub fn job_status(&self, tenant: TenantId, job: JobId, agent: AgentId, status: JobStatus) {
        self.publish(
            tenant,
            EventKind::JobStatus,
            Payload {
                job_id: Some(job.to_string()),
                agent_id: Some(agent.to_string()),
                status: Some(status.as_str()),
            },
        );
    }

    pub fn host(&self, tenant: TenantId, agent: AgentId, online: bool) {
        let kind = if online {
            EventKind::HostOnline
        } else {
            EventKind::HostOffline
        };
        self.publish(
            tenant,
            kind,
            Payload {
                job_id: None,
                agent_id: Some(agent.to_string()),
                status: None,
            },
        );
    }

    pub fn alert_changed(&self, tenant: TenantId) {
        self.publish(
            tenant,
            EventKind::AlertChanged,
            Payload {
                job_id: None,
                agent_id: None,
                status: None,
            },
        );
    }

    pub(super) fn admit(
        self: &Arc<Self>,
        opener: Opener,
    ) -> Option<(Slot, broadcast::Receiver<Arc<Published>>)> {
        if *self.shutdown.borrow() {
            return None;
        }
        let limits = &self.limits;
        let mut open = self.open.lock().unwrap_or_else(|error| error.into_inner());
        if open.total >= limits.global
            || at_limit(&open.by_tenant, &opener.tenant, limits.per_tenant)
            || opener
                .holder
                .is_some_and(|(holder, limit)| at_limit(&open.by_holder, &holder, limit))
            || opener
                .ip
                .is_some_and(|ip| at_limit(&open.by_ip, &ip, limits.per_ip))
        {
            return None;
        }
        open.total += 1;
        *open.by_tenant.entry(opener.tenant).or_default() += 1;
        if let Some((holder, _)) = opener.holder {
            *open.by_holder.entry(holder).or_default() += 1;
        }
        if let Some(ip) = opener.ip {
            *open.by_ip.entry(ip).or_default() += 1;
        }
        let receiver = open
            .channels
            .entry(opener.tenant)
            .or_insert_with(|| broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe();
        Some((
            Slot {
                bus: Arc::clone(self),
                opener,
            },
            receiver,
        ))
    }

    pub fn open_streams(&self, tenant: TenantId) -> usize {
        let open = self.open.lock().unwrap_or_else(|error| error.into_inner());
        open.by_tenant.get(&tenant).copied().unwrap_or(0)
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(EventLimits::default())
    }
}

fn job_payload(job: JobId) -> Payload {
    Payload {
        job_id: Some(job.to_string()),
        agent_id: None,
        status: None,
    }
}

/// One admitted stream. The drop gives the slot back.
pub(super) struct Slot {
    bus: Arc<EventBus>,
    opener: Opener,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self
            .bus
            .open
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        open.total -= 1;
        release(&mut open.by_tenant, self.opener.tenant);
        if let Some((holder, _)) = self.opener.holder {
            release(&mut open.by_holder, holder);
        }
        if let Some(ip) = self.opener.ip {
            release(&mut open.by_ip, ip);
        }
        if !open.by_tenant.contains_key(&self.opener.tenant) {
            open.channels.remove(&self.opener.tenant);
        }
    }
}

fn at_limit<K: std::hash::Hash + Eq>(map: &HashMap<K, usize>, key: &K, limit: usize) -> bool {
    map.get(key).copied().unwrap_or(0) >= limit
}

fn release<K: std::hash::Hash + Eq>(map: &mut HashMap<K, usize>, key: K) {
    if let Some(count) = map.get_mut(&key) {
        *count -= 1;
        if *count == 0 {
            map.remove(&key);
        }
    }
}
