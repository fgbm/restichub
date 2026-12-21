use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use restichub_db::TenantId;
use restichub_db::metrics::MetricsSnapshot;
use time::OffsetDateTime;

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

    pub(super) fn get(
        &self,
        tenant: TenantId,
        now: OffsetDateTime,
    ) -> Option<Arc<MetricsSnapshot>> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (taken, snapshot) = entries.get(&tenant)?;
        (now >= *taken && now - *taken < self.ttl).then(|| Arc::clone(snapshot))
    }

    pub(super) fn put(
        &self,
        tenant: TenantId,
        now: OffsetDateTime,
        snapshot: Arc<MetricsSnapshot>,
    ) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(tenant, (now, snapshot));
    }
}

impl Default for SnapshotCache {
    fn default() -> Self {
        Self::new(SNAPSHOT_TTL)
    }
}
