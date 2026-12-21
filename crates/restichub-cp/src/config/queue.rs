use std::time::Duration;

use restichub_secrets::EnvReader;
use serde::Deserialize;

use super::error::ConfigError;
use super::{
    QUEUE_AGENT_LIMIT_ENV, QUEUE_GLOBAL_LIMIT_ENV, QUEUE_LEASE_SECS_ENV,
    QUEUE_LOCK_RETRY_BASE_SECS_ENV, QUEUE_LOCK_RETRY_LIMIT_ENV, QUEUE_REPOSITORY_LIMIT_ENV, number,
};
use crate::queue::config::QueueConfig;

/// The shortest lease that the configuration accepts.
const MIN_QUEUE_LEASE: Duration = Duration::from_secs(15);

/// The longest lease that the configuration accepts. A larger value is far beyond any real need;
/// the bound keeps the date arithmetic of the dispatcher in range.
const MAX_QUEUE_LEASE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QueueSection {
    agent_limit: Option<usize>,
    repository_limit: Option<usize>,
    global_limit: Option<usize>,
    lease_secs: Option<u64>,
    lock_retry_limit: Option<u32>,
    lock_retry_base_secs: Option<u64>,
}

/// Reads the queue settings. A limit below one is raised to one, so the queue never stalls.
pub(super) fn queue_config(
    env: &dyn EnvReader,
    file: Option<&QueueSection>,
) -> Result<QueueConfig, ConfigError> {
    let defaults = QueueConfig::default();
    let section = file.cloned().unwrap_or_default();
    let secs = |name: &'static str, file: Option<u64>, default: Duration| {
        number(env, name, file).map(|value| value.map(Duration::from_secs).unwrap_or(default))
    };
    Ok(QueueConfig {
        agent_limit: number(env, QUEUE_AGENT_LIMIT_ENV, section.agent_limit)?
            .unwrap_or(defaults.agent_limit)
            .max(1),
        repository_limit: number(env, QUEUE_REPOSITORY_LIMIT_ENV, section.repository_limit)?
            .unwrap_or(defaults.repository_limit)
            .max(1),
        global_limit: number(env, QUEUE_GLOBAL_LIMIT_ENV, section.global_limit)?
            .unwrap_or(defaults.global_limit)
            .max(1),
        lease: lease(secs(
            QUEUE_LEASE_SECS_ENV,
            section.lease_secs,
            defaults.lease,
        )?)?,
        lock_retry_limit: number(env, QUEUE_LOCK_RETRY_LIMIT_ENV, section.lock_retry_limit)?
            .unwrap_or(defaults.lock_retry_limit)
            .max(1),
        lock_retry_base: secs(
            QUEUE_LOCK_RETRY_BASE_SECS_ENV,
            section.lock_retry_base_secs,
            defaults.lock_retry_base,
        )?,
        ..defaults
    })
}

/// A short lease makes the queue send a job again before the agent can acknowledge it.
pub(super) fn lease(value: Duration) -> Result<Duration, ConfigError> {
    if value < MIN_QUEUE_LEASE || value > MAX_QUEUE_LEASE {
        return Err(ConfigError::Invalid {
            name: QUEUE_LEASE_SECS_ENV,
            reason: format!(
                "the lease must be from {} to {} seconds",
                MIN_QUEUE_LEASE.as_secs(),
                MAX_QUEUE_LEASE.as_secs()
            ),
        });
    }
    Ok(value)
}
