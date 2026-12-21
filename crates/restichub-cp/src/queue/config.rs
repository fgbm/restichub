use std::time::Duration;

use super::select::Limits;

/// The longest time that one statement of a tenant pass may run.
///
/// A pass that passes it fails and the dispatcher continues with the next tenant, so one slow
/// tenant does not stop every dispatch (AC-NFR-01).
pub(super) const PASS_STATEMENT_TIMEOUT: time::Duration = time::Duration::seconds(10);

/// The settings of the queue (FR-SC-03, FR-SC-05, FR-SC-08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueConfig {
    /// How often the dispatcher looks at the queue. A manual run wakes it at once.
    pub interval: Duration,
    /// How long the control plane waits for the acknowledgement before it sends the job again.
    pub lease: Duration,
    /// The largest number of jobs that run on one agent.
    pub agent_limit: usize,
    /// The largest number of backups that run on one repository.
    pub repository_limit: usize,
    /// The largest number of jobs that run in one organization.
    pub global_limit: usize,
    /// The job goes to the dead-letter status when it reaches this many lock results.
    pub lock_retry_limit: u32,
    /// The delay before the first lock retry. It doubles for each retry.
    pub lock_retry_base: Duration,
    /// The job fails when the control plane sent it this many times without an acknowledgement.
    pub max_deliveries: u32,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            lease: Duration::from_secs(60),
            agent_limit: 2,
            repository_limit: 4,
            global_limit: 100,
            lock_retry_limit: 5,
            lock_retry_base: Duration::from_secs(30),
            max_deliveries: 5,
        }
    }
}

impl QueueConfig {
    pub(super) fn limits(&self) -> Limits {
        Limits {
            agent: self.agent_limit.max(1),
            repository: self.repository_limit.max(1),
            global: self.global_limit.max(1),
        }
    }
}
