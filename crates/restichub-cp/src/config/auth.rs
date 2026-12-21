use std::time::Duration;

use restichub_secrets::EnvReader;
use serde::Deserialize;

use super::error::{ConfigError, boolean};
use super::{
    INSECURE_COOKIES_ENV, MAX_CONCURRENT_HASHES_ENV, SESSION_ABSOLUTE_ENV, SESSION_IDLE_ENV,
    SIGN_IN_IP_RATE_ENV, SIGN_IN_USER_RATE_ENV, ServerConfig, number,
};

/// The longest session lifetime that the configuration accepts. A larger value is far beyond any
/// real need; the bound keeps the date arithmetic of the sign-in in range.
const MAX_SESSION_LIFETIME: Duration = Duration::from_secs(365 * 24 * 60 * 60);

const DEFAULT_SESSION_IDLE: Duration = Duration::from_secs(30 * 60);

const DEFAULT_SESSION_ABSOLUTE: Duration = Duration::from_secs(12 * 60 * 60);

const DEFAULT_SIGN_IN_USER_RATE: u32 = 10;

const DEFAULT_SIGN_IN_IP_RATE: u32 = 30;

/// Local authentication configuration (ADR-0023, section Local authentication).
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub session_idle: Duration,
    pub session_absolute: Duration,
    /// Sign-in attempts for each `(tenant, username)` pair in one minute.
    pub sign_in_user_rate: u32,
    /// Sign-in attempts for each source IP address in one minute.
    pub sign_in_ip_rate: u32,
    /// Turns off the `Secure` attribute and the `__Host-` prefix of the session cookie.
    ///
    /// The value is for local development over plain HTTP. It is a loud risk.
    pub insecure_cookies: bool,
    /// The largest number of concurrent password hashes.
    ///
    /// The default is the number of available CPUs. Argon2id uses about 19 MiB of memory for each
    /// hash, so the semaphore bounds the memory of the process.
    pub max_concurrent_hashes: u32,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            session_idle: DEFAULT_SESSION_IDLE,
            session_absolute: DEFAULT_SESSION_ABSOLUTE,
            sign_in_user_rate: DEFAULT_SIGN_IN_USER_RATE,
            sign_in_ip_rate: DEFAULT_SIGN_IN_IP_RATE,
            insecure_cookies: false,
            max_concurrent_hashes: default_max_concurrent_hashes(),
        }
    }
}

fn default_max_concurrent_hashes() -> u32 {
    std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or(4)
        .max(1)
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuthSection {
    session_idle_secs: Option<u64>,
    session_absolute_secs: Option<u64>,
    sign_in_user_rate: Option<u32>,
    sign_in_ip_rate: Option<u32>,
    max_concurrent_hashes: Option<u32>,
}

/// Reads the local authentication settings.
///
/// Environment values override the file.
pub(super) fn auth_config(
    env: &dyn EnvReader,
    auth: Option<&AuthSection>,
    server: Option<&ServerConfig>,
) -> Result<AuthConfig, ConfigError> {
    let defaults = AuthConfig::default();
    let session_idle_secs = number(
        env,
        SESSION_IDLE_ENV,
        auth.and_then(|a| a.session_idle_secs),
    )?
    .unwrap_or(defaults.session_idle.as_secs());
    let session_absolute_secs = number(
        env,
        SESSION_ABSOLUTE_ENV,
        auth.and_then(|a| a.session_absolute_secs),
    )?
    .unwrap_or(defaults.session_absolute.as_secs());
    let sign_in_user_rate = number(
        env,
        SIGN_IN_USER_RATE_ENV,
        auth.and_then(|a| a.sign_in_user_rate),
    )?
    .unwrap_or(defaults.sign_in_user_rate);
    let sign_in_ip_rate = number(
        env,
        SIGN_IN_IP_RATE_ENV,
        auth.and_then(|a| a.sign_in_ip_rate),
    )?
    .unwrap_or(defaults.sign_in_ip_rate);
    let insecure_cookies = boolean(
        env,
        INSECURE_COOKIES_ENV,
        server.and_then(|s| s.insecure_cookies),
    )?
    .unwrap_or(false);
    let max_concurrent_hashes = number(
        env,
        MAX_CONCURRENT_HASHES_ENV,
        auth.and_then(|a| a.max_concurrent_hashes),
    )?
    .unwrap_or(defaults.max_concurrent_hashes)
    .max(1);
    if session_idle_secs == 0 || session_absolute_secs == 0 {
        return Err(ConfigError::Invalid {
            name: "auth.session_idle_secs",
            reason: "the value must be at least 1".to_owned(),
        });
    }
    for (name, secs) in [
        (SESSION_IDLE_ENV, session_idle_secs),
        (SESSION_ABSOLUTE_ENV, session_absolute_secs),
    ] {
        if secs > MAX_SESSION_LIFETIME.as_secs() {
            return Err(ConfigError::Invalid {
                name,
                reason: format!(
                    "the session lifetime must be at most {} seconds",
                    MAX_SESSION_LIFETIME.as_secs()
                ),
            });
        }
    }
    Ok(AuthConfig {
        session_idle: Duration::from_secs(session_idle_secs),
        session_absolute: Duration::from_secs(session_absolute_secs),
        sign_in_user_rate,
        sign_in_ip_rate,
        insecure_cookies,
        max_concurrent_hashes,
    })
}
