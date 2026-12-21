use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use restichub_db::TenantId;
use restichub_db::dashboard as repo;
use time::{Duration, OffsetDateTime};

/// The time for which the database facts of a tenant are reused. A page that refreshes often
/// then costs one read of the plans and jobs for each period, not for each request.
pub const FACTS_TTL: Duration = Duration::seconds(15);

/// What the overview reads from the database.
pub(super) struct Facts {
    pub(super) agents: Vec<repo::AgentFacts>,
    pub(super) plans: Vec<repo::RpoPlan>,
    pub(super) repositories: Vec<repo::RepositoryLockFacts>,
    pub(super) failed: Vec<repo::FailedJob>,
    pub(super) open_total: i64,
    pub(super) newest: Vec<restichub_db::alerts::Alert>,
}

/// The last facts of each tenant. The cache keeps one entry for each tenant; a request after the
/// time-to-live replaces it.
#[derive(Debug)]
pub struct DashboardCache {
    ttl: Duration,
    entries: Mutex<HashMap<TenantId, Entry>>,
}

/// `version` grows at each `forget`, so facts read before a `forget` never go into the cache.
#[derive(Debug, Default)]
struct Entry {
    version: u64,
    facts: Option<(OffsetDateTime, Arc<Facts>)>,
}

pub(super) enum Lookup {
    Hit(Arc<Facts>),
    /// Carries the version that the `put` of the fresh facts must still find.
    Miss(u64),
}

impl std::fmt::Debug for Facts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Facts").finish_non_exhaustive()
    }
}

impl DashboardCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn get(&self, tenant: TenantId, now: OffsetDateTime) -> Lookup {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get(&tenant) else {
            return Lookup::Miss(0);
        };
        match &entry.facts {
            Some((taken, facts)) if now >= *taken && now - *taken < self.ttl => {
                Lookup::Hit(Arc::clone(facts))
            }
            _ => Lookup::Miss(entry.version),
        }
    }

    pub(super) fn put(
        &self,
        tenant: TenantId,
        version: u64,
        now: OffsetDateTime,
        facts: Arc<Facts>,
    ) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.entry(tenant).or_default();
        if entry.version == version {
            entry.facts = Some((now, facts));
        }
    }

    /// Drops the facts of a tenant, so the next read on this instance shows a host state change at
    /// once. Another instance shows it after its time-to-live.
    pub fn forget(&self, tenant: TenantId) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.entry(tenant).or_default();
        entry.version += 1;
        entry.facts = None;
    }
}

impl Default for DashboardCache {
    fn default() -> Self {
        Self::new(FACTS_TTL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Arc<Facts> {
        Arc::new(Facts {
            agents: Vec::new(),
            plans: Vec::new(),
            repositories: Vec::new(),
            failed: Vec::new(),
            open_total: 0,
            newest: Vec::new(),
        })
    }

    #[test]
    fn ac_mn_09_a_forget_during_a_miss_keeps_the_stale_facts_out_of_the_cache() {
        let cache = DashboardCache::new(Duration::seconds(15));
        let tenant = TenantId::new();
        let now = OffsetDateTime::now_utc();
        let Lookup::Miss(version) = cache.get(tenant, now) else {
            panic!("an empty cache must miss");
        };
        cache.forget(tenant);
        cache.put(tenant, version, now, facts());
        assert!(matches!(cache.get(tenant, now), Lookup::Miss(_)));

        let Lookup::Miss(version) = cache.get(tenant, now) else {
            panic!("the cache must still miss");
        };
        cache.put(tenant, version, now, facts());
        assert!(matches!(cache.get(tenant, now), Lookup::Hit(_)));
    }
}
