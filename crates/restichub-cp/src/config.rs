//! The configuration of the control plane (ADR-0023, section Configuration).
//!
//! The control plane reads a TOML file and the environment variables with the prefix
//! `RESTICHUB_`. The environment variables override the file values. The database password and
//! the key encryption key come from a file or from the environment, never from a command-line
//! argument.

pub(crate) mod error;

mod auth;
mod cli;
mod migration;
mod queue;
mod tenancy;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use restichub_secrets::{EnvReader, SecretString, SystemEnv, read_secret};
use serde::Deserialize;

use axum::http::Uri;

use crate::alerts::settings::{AlertsSettings, NotificationsSection, SmtpSection, WebhookSection};
use crate::queue::config::QueueConfig;
use crate::trusted_proxies::TrustedProxies;

pub use error::ConfigError;

pub use auth::AuthConfig;
use auth::{AuthSection, auth_config};
pub use cli::{Cli, Command, parse_args};
pub use migration::MigrationConfig;
use migration::split_url_password;
use queue::{QueueSection, queue_config};
pub use tenancy::{TenancyConfig, TenancyMode};
use tenancy::{TenancySection, tenancy_config};

pub const CONFIG_PATH_ENV: &str = "RESTICHUB_CONFIG";
pub const LISTEN_ADDR_ENV: &str = "RESTICHUB_LISTEN_ADDR";
pub const DATABASE_URL_ENV: &str = "RESTICHUB_DATABASE_URL";
pub const DATABASE_PASSWORD_FILE_ENV: &str = "RESTICHUB_DATABASE_PASSWORD_FILE";
pub const DATABASE_PASSWORD_ENV: &str = "RESTICHUB_DATABASE_PASSWORD";
/// The migration login is the owner of the installation database. It is optional. Without it the
/// control plane does not run the migrations.
pub const DATABASE_MIGRATION_URL_ENV: &str = "RESTICHUB_DATABASE_MIGRATION_URL";
pub const DATABASE_MIGRATION_PASSWORD_FILE_ENV: &str = "RESTICHUB_DATABASE_MIGRATION_PASSWORD_FILE";
pub const DATABASE_MIGRATION_PASSWORD_ENV: &str = "RESTICHUB_DATABASE_MIGRATION_PASSWORD";
/// The key encryption key (KEK) comes from this file or from the environment variable
/// `RESTICHUB_KEK` ([`restichub_secrets::KEK_ENV`]). If both are set, the start fails (ADR-0023,
/// section Secrets).
pub const KEK_FILE_ENV: &str = "RESTICHUB_KEK_FILE";
pub const LOG_FORMAT_ENV: &str = "RESTICHUB_LOG_FORMAT";
pub const LOG_LEVEL_ENV: &str = "RESTICHUB_LOG_LEVEL";
/// The value is a comma-separated list of networks, for example `10.0.0.0/8,192.168.0.0/16`.
pub const TRUSTED_PROXIES_ENV: &str = "RESTICHUB_TRUSTED_PROXIES";
pub const SESSION_IDLE_ENV: &str = "RESTICHUB_AUTH_SESSION_IDLE_SECS";
pub const SESSION_ABSOLUTE_ENV: &str = "RESTICHUB_AUTH_SESSION_ABSOLUTE_SECS";
pub const SIGN_IN_USER_RATE_ENV: &str = "RESTICHUB_AUTH_SIGN_IN_USER_RATE";
pub const SIGN_IN_IP_RATE_ENV: &str = "RESTICHUB_AUTH_SIGN_IN_IP_RATE";
pub const INSECURE_COOKIES_ENV: &str = "RESTICHUB_SERVER_INSECURE_COOKIES";
pub const MAX_CONCURRENT_HASHES_ENV: &str = "RESTICHUB_AUTH_MAX_CONCURRENT_HASHES";
/// The gRPC endpoint of the agent listener, reported to an agent at enrollment (ADR-0026).
pub const AGENT_ENDPOINT_ENV: &str = "RESTICHUB_AGENT_ENDPOINT";
/// The listen address of the agent listener (ADR-0026).
///
/// The listener serves the gRPC agent stream and the enrollment endpoint over TLS. The listener
/// does not start without the value.
pub const AGENT_LISTEN_ENV: &str = "RESTICHUB_AGENT_LISTEN";
/// An optional server certificate file for the agent listener (ADR-0026). Without it the listener
/// issues the certificate from the installation CA.
pub const AGENT_TLS_CERT_FILE_ENV: &str = "RESTICHUB_AGENT_TLS_CERT_FILE";
/// The private key file of [`AGENT_TLS_CERT_FILE_ENV`].
pub const AGENT_TLS_KEY_FILE_ENV: &str = "RESTICHUB_AGENT_TLS_KEY_FILE";
/// The largest number of established connections on the agent listener (ADR-0026).
///
/// Covers 2000 agents and a margin.
pub const AGENT_MAX_CONNECTIONS_ENV: &str = "RESTICHUB_AGENT_MAX_CONNECTIONS";
/// The largest number of open event streams of the web UI on the whole server (FR-UI-02).
pub const EVENTS_MAX_STREAMS_ENV: &str = "RESTICHUB_EVENTS_MAX_STREAMS";
/// The lifetime of an agent certificate in seconds (FR-ID-03). The agent rotates it at two thirds
/// of the lifetime.
pub const AGENT_CERT_LIFETIME_SECS_ENV: &str = "RESTICHUB_AGENT_CERT_LIFETIME_SECS";
/// The shortest agent certificate lifetime that the configuration accepts. A shorter lifetime
/// leaves the agent no time to rotate.
const MIN_AGENT_CERT_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// The longest agent certificate lifetime that the configuration accepts.
const MAX_AGENT_CERT_LIFETIME: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// The largest number of jobs that run on one agent (FR-SC-08).
pub const QUEUE_AGENT_LIMIT_ENV: &str = "RESTICHUB_QUEUE_AGENT_LIMIT";
/// The largest number of backups that run on one repository (FR-SC-04, FR-SC-08).
pub const QUEUE_REPOSITORY_LIMIT_ENV: &str = "RESTICHUB_QUEUE_REPOSITORY_LIMIT";
/// The largest number of jobs that run in one organization (FR-SC-08).
pub const QUEUE_GLOBAL_LIMIT_ENV: &str = "RESTICHUB_QUEUE_GLOBAL_LIMIT";
/// The seconds that the control plane waits for an acknowledgement before it sends a job again
/// (FR-PR-06).
pub const QUEUE_LEASE_SECS_ENV: &str = "RESTICHUB_QUEUE_LEASE_SECS";
/// The lock results after which a job goes to the dead-letter status (FR-SC-05).
pub const QUEUE_LOCK_RETRY_LIMIT_ENV: &str = "RESTICHUB_QUEUE_LOCK_RETRY_LIMIT";
/// The seconds before the first lock retry. The delay doubles for each retry (FR-SC-05).
pub const QUEUE_LOCK_RETRY_BASE_SECS_ENV: &str = "RESTICHUB_QUEUE_LOCK_RETRY_BASE_SECS";
/// The days for which the control plane keeps the text of a job log (FR-LG-02).
pub const LOG_RETENTION_DAYS_ENV: &str = "RESTICHUB_LOG_RETENTION_DAYS";
/// The directory of the files that a host downloads (ADR-0057). The control plane image sets it.
pub const DOWNLOAD_DIR_ENV: &str = "RESTICHUB_DOWNLOAD_DIR";
/// The audit records per minute that the refusals of one agent for one reason can write.
pub const AUDIT_REFUSAL_LIMIT_ENV: &str = "RESTICHUB_AUDIT_REFUSAL_LIMIT";
/// The tenancy mode: `single` or `multi` (ADR-0024).
pub const TENANCY_MODE_ENV: &str = "RESTICHUB_TENANCY_MODE";
/// The tenant that single mode uses and that the switch from multi mode expects.
pub const TENANCY_DEFAULT_TENANT_ENV: &str = "RESTICHUB_TENANCY_DEFAULT_TENANT";

const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:8080";
const DEFAULT_LOG_LEVEL: &str = "info";
const DEFAULT_MAX_CONNECTIONS: u32 = 10;
const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
/// Covers 2000 agents and a margin (ADR-0026).
const DEFAULT_AGENT_MAX_CONNECTIONS: usize = 2200;
const DEFAULT_EVENTS_MAX_STREAMS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

/// The configuration of the control plane at run time.
///
/// A `Debug` of this type shows no secret. The field `database_password` hides the value, and the
/// field `database_url` holds no password.
#[derive(Debug)]
pub struct Config {
    pub listen_addr: SocketAddr,
    /// Holds no password.
    pub database_url: String,
    pub database_password: Option<SecretString>,
    pub database_max_connections: u32,
    pub database_acquire_timeout: Duration,
    pub log_format: LogFormat,
    pub log_level: String,
    pub trusted_proxies: TrustedProxies,
    pub auth: AuthConfig,
    pub secrets: SecretsConfig,
    pub tenancy: TenancyConfig,
    /// Reported to an agent at enrollment; the address of the agent listener (ADR-0026).
    pub agent_endpoint: Option<String>,
    /// The listen address of the agent listener (ADR-0026). The listener is absent without it.
    pub agent_listen_addr: Option<SocketAddr>,
    /// The configured server certificate file of the agent listener. Absent uses the CA.
    pub agent_tls_cert_file: Option<PathBuf>,
    /// The configured server key file of the agent listener.
    pub agent_tls_key_file: Option<PathBuf>,
    /// The largest number of established connections on the agent listener (ADR-0026).
    pub agent_max_connections: usize,
    /// The largest number of open event streams of the web UI (FR-UI-02).
    pub events_max_streams: usize,
    /// The lifetime of an agent certificate (FR-ID-03).
    pub agent_cert_lifetime: Duration,
    /// The limits and the retry settings of the job queue (FR-SC-08).
    pub queue: QueueConfig,
    /// The days for which the control plane keeps the text of a job log. At least one.
    pub log_retention_days: u32,
    /// The audit records per minute that the refusals of one agent for one reason can write. At
    /// least one.
    pub audit_refusal_limit: u32,
    /// The directory of the files that a host downloads (ADR-0057). Without it there are no files.
    pub download_dir: Option<PathBuf>,
    /// The public origin, the SMTP server and the webhook policy (ADR-0036).
    pub alerts: Arc<AlertsSettings>,
}

/// Secret handling configuration (ADR-0023, section Secrets).
#[derive(Debug, Clone, Default)]
pub struct SecretsConfig {
    /// The path of the file that holds the key encryption key (KEK).
    ///
    /// If the path is not set, the KEK comes from the environment variable `RESTICHUB_KEK`. If both
    /// are set, the start fails.
    pub kek_file: Option<PathBuf>,
}

/// Validates the reported listener address as an `https` URL with a host (ADR-0033).
///
/// The control plane reports this address to an agent at enrollment and the agent dials it, so a
/// plain `http` or a URL without a host must never reach the enrollment response.
fn agent_endpoint(value: &str) -> Result<String, ConfigError> {
    let uri: Uri = value.parse().map_err(|_| ConfigError::Invalid {
        name: "agent_endpoint",
        reason: format!("`{value}` is not a URL"),
    })?;
    if uri.scheme_str() != Some("https") {
        return Err(ConfigError::Invalid {
            name: "agent_endpoint",
            reason: format!("`{value}` must use the `https` scheme"),
        });
    }
    let Some(authority) = uri.authority() else {
        return Err(ConfigError::Invalid {
            name: "agent_endpoint",
            reason: format!("`{value}` holds no host"),
        });
    };
    // The agent refuses a userinfo in the endpoint (ADR-0033), so the control plane never reports
    // one to an agent.
    if authority.as_str().contains('@') {
        return Err(ConfigError::Invalid {
            name: "agent_endpoint",
            reason: format!("`{value}` must not hold a userinfo"),
        });
    }
    Ok(value.to_owned())
}

/// Reads the agent certificate lifetime and keeps it between the bounds (FR-ID-03).
fn agent_cert_lifetime(env: &dyn EnvReader, file: Option<u64>) -> Result<Duration, ConfigError> {
    let Some(seconds) = number(env, AGENT_CERT_LIFETIME_SECS_ENV, file)? else {
        return Ok(Duration::from_secs(
            crate::pki::AGENT_CERT_LIFETIME
                .whole_seconds()
                .unsigned_abs(),
        ));
    };
    let lifetime = Duration::from_secs(seconds);
    if !(MIN_AGENT_CERT_LIFETIME..=MAX_AGENT_CERT_LIFETIME).contains(&lifetime) {
        return Err(ConfigError::Invalid {
            name: AGENT_CERT_LIFETIME_SECS_ENV,
            reason: format!(
                "the value must be between {} and {} seconds",
                MIN_AGENT_CERT_LIFETIME.as_secs(),
                MAX_AGENT_CERT_LIFETIME.as_secs()
            ),
        });
    }
    Ok(lifetime)
}

impl Config {
    pub fn load(cli: &Cli) -> Result<Self, ConfigError> {
        Self::load_with(cli, &SystemEnv)
    }
    /// Loads the configuration from a given environment. A test uses this function.
    ///
    /// The precedence is: the default value, then the configuration file, then the environment.
    pub fn load_with(cli: &Cli, env: &dyn EnvReader) -> Result<Self, ConfigError> {
        let file_path = cli
            .config_path
            .clone()
            .or_else(|| env.get(CONFIG_PATH_ENV).map(PathBuf::from));
        let file = match file_path {
            Some(path) => FileConfig::from_path(&path)?,
            None => FileConfig::default(),
        };

        let listen_addr = listen_addr(
            env.get(LISTEN_ADDR_ENV)
                .or(file.listen_addr)
                .unwrap_or_else(|| DEFAULT_LISTEN_ADDR.to_owned()),
        )?;

        let log_format = log_format(env.get(LOG_FORMAT_ENV).or(file.log_format).as_deref())?;

        let log_level = env
            .get(LOG_LEVEL_ENV)
            .or(file.log_level)
            .unwrap_or_else(|| DEFAULT_LOG_LEVEL.to_owned());

        let trusted_proxies = trusted_proxies(env, file.server.as_ref())?;
        let auth = auth_config(env, file.auth.as_ref(), file.server.as_ref())?;
        let secrets = secrets_config(env, file.secrets.as_ref());
        let tenancy = tenancy_config(env, file.tenancy.as_ref())?;
        let agent_endpoint = match env.get(AGENT_ENDPOINT_ENV).or(file.agent_endpoint) {
            Some(value) => Some(agent_endpoint(&value)?),
            None => None,
        };
        let agent_listen_addr = match env.get(AGENT_LISTEN_ENV).or(file.agent_listen) {
            Some(value) => Some(value.parse().map_err(|_| ConfigError::Invalid {
                name: "agent_listen",
                reason: format!("`{value}` is not a socket address"),
            })?),
            None => None,
        };
        let agent_tls_cert_file = env
            .get(AGENT_TLS_CERT_FILE_ENV)
            .map(PathBuf::from)
            .or(file.agent_tls_cert_file);
        let agent_tls_key_file = env
            .get(AGENT_TLS_KEY_FILE_ENV)
            .map(PathBuf::from)
            .or(file.agent_tls_key_file);
        let agent_max_connections =
            number(env, AGENT_MAX_CONNECTIONS_ENV, file.agent_max_connections)?
                .unwrap_or(DEFAULT_AGENT_MAX_CONNECTIONS)
                .max(1);
        let events_max_streams = number(env, EVENTS_MAX_STREAMS_ENV, file.events_max_streams)?
            .unwrap_or(DEFAULT_EVENTS_MAX_STREAMS)
            .max(1);

        let agent_cert_lifetime = agent_cert_lifetime(env, file.agent_cert_lifetime_secs)?;

        let queue = queue_config(env, file.queue.as_ref())?;
        let log_retention_days = number(env, LOG_RETENTION_DAYS_ENV, file.log_retention_days)?
            .unwrap_or(crate::log_store::DEFAULT_RETENTION_DAYS)
            .max(1);
        if log_retention_days > crate::log_store::MAX_RETENTION_DAYS {
            return Err(ConfigError::Invalid {
                name: LOG_RETENTION_DAYS_ENV,
                reason: format!(
                    "the value is above {} days",
                    crate::log_store::MAX_RETENTION_DAYS
                ),
            });
        }

        let audit_refusal_limit = number(env, AUDIT_REFUSAL_LIMIT_ENV, file.audit_refusal_limit)?
            .unwrap_or(crate::audit_limit::DEFAULT_LIMIT)
            .max(1);

        let download_dir = env
            .get(DOWNLOAD_DIR_ENV)
            .map(PathBuf::from)
            .or(file.download_dir);

        let alerts = Arc::new(AlertsSettings::load(
            env,
            file.public_origin,
            file.smtp.as_ref(),
            file.webhook.as_ref(),
            file.notifications.as_ref(),
        )?);

        let database_url = env
            .get(DATABASE_URL_ENV)
            .or(file.database_url)
            .ok_or_else(|| ConfigError::Invalid {
                name: "database_url",
                reason: "the value is not set".to_owned(),
            })?;

        let password_file = env
            .get(DATABASE_PASSWORD_FILE_ENV)
            .map(PathBuf::from)
            .or(file.database_password_file);

        let (database_url, url_password) = split_url_password(&database_url);
        if password_file.is_some() && url_password.is_some() {
            return Err(ConfigError::PasswordFileWithUrlPassword);
        }

        let password = if password_file.is_some() || env.get(DATABASE_PASSWORD_ENV).is_some() {
            Some(read_secret(
                password_file.as_deref(),
                DATABASE_PASSWORD_ENV,
                env,
            )?)
        } else {
            None
        };

        let database_password = match (password, url_password) {
            (Some(password), None) => Some(password),
            (None, Some(password)) => Some(SecretString::new(password)),
            (Some(_), Some(_)) => {
                return Err(ConfigError::Invalid {
                    name: "database_url",
                    reason: "a password is set in the URL and in the environment".to_owned(),
                });
            }
            (None, None) => None,
        };

        Ok(Self {
            listen_addr,
            database_url,
            database_password,
            database_max_connections: file
                .database_max_connections
                .unwrap_or(DEFAULT_MAX_CONNECTIONS),
            database_acquire_timeout: file
                .database_acquire_timeout_secs
                .map(Duration::from_secs)
                .unwrap_or(DEFAULT_ACQUIRE_TIMEOUT),
            log_format,
            log_level,
            trusted_proxies,
            auth,
            secrets,
            tenancy,
            agent_endpoint,
            agent_listen_addr,
            agent_tls_cert_file,
            agent_tls_key_file,
            agent_max_connections,
            events_max_streams,
            agent_cert_lifetime,
            queue,
            log_retention_days,
            audit_refusal_limit,
            download_dir,
            alerts,
        })
    }
}

/// Each field is optional so that the environment can override it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    listen_addr: Option<String>,
    database_url: Option<String>,
    database_password_file: Option<PathBuf>,
    database_migration_url: Option<String>,
    database_migration_password_file: Option<PathBuf>,
    database_max_connections: Option<u32>,
    database_acquire_timeout_secs: Option<u64>,
    log_format: Option<String>,
    log_level: Option<String>,
    server: Option<ServerConfig>,
    auth: Option<AuthSection>,
    secrets: Option<SecretsSection>,
    tenancy: Option<TenancySection>,
    agent_endpoint: Option<String>,
    agent_listen: Option<String>,
    agent_tls_cert_file: Option<PathBuf>,
    agent_tls_key_file: Option<PathBuf>,
    agent_max_connections: Option<usize>,
    events_max_streams: Option<usize>,
    agent_cert_lifetime_secs: Option<u64>,
    queue: Option<QueueSection>,
    log_retention_days: Option<u32>,
    audit_refusal_limit: Option<u32>,
    download_dir: Option<PathBuf>,
    public_origin: Option<String>,
    smtp: Option<SmtpSection>,
    webhook: Option<WebhookSection>,
    notifications: Option<NotificationsSection>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerConfig {
    trusted_proxies: Option<Vec<String>>,
    insecure_cookies: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsSection {
    kek_file: Option<PathBuf>,
}

impl FileConfig {
    fn from_path(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::ParseFile {
            path: path.to_path_buf(),
            source,
        })
    }
}

fn listen_addr(value: String) -> Result<SocketAddr, ConfigError> {
    value.parse().map_err(|_| ConfigError::Invalid {
        name: "listen_addr",
        reason: format!("`{value}` is not a socket address"),
    })
}

fn log_format(value: Option<&str>) -> Result<LogFormat, ConfigError> {
    match value {
        None | Some("text") => Ok(LogFormat::Text),
        Some("json") => Ok(LogFormat::Json),
        Some(value) => Err(ConfigError::Invalid {
            name: "log_format",
            reason: format!("`{value}` is not `text` or `json`"),
        }),
    }
}

/// Reads the trusted proxy list (ADR-0023, section Audit log).
///
/// Environment values override the file. The environment value is a comma-separated list.
fn trusted_proxies(
    env: &dyn EnvReader,
    server: Option<&ServerConfig>,
) -> Result<TrustedProxies, ConfigError> {
    let entries: Vec<String> = match env.get(TRUSTED_PROXIES_ENV) {
        Some(value) => value
            .split(',')
            .map(|entry| entry.trim().to_owned())
            .collect(),
        None => server
            .and_then(|server| server.trusted_proxies.clone())
            .unwrap_or_default(),
    };
    TrustedProxies::parse(entries.iter().map(String::as_str)).map_err(|reason| {
        ConfigError::Invalid {
            name: "server.trusted_proxies",
            reason,
        }
    })
}

/// Reads the secret handling settings.
///
/// Environment values override the file. The function does not reject both sources: the KEK provider
/// [`restichub_secrets::load_kek_provider`] refuses a file and the environment variable at the same
/// time with a clear cause.
fn secrets_config(env: &dyn EnvReader, secrets: Option<&SecretsSection>) -> SecretsConfig {
    let kek_file = env
        .get(KEK_FILE_ENV)
        .map(PathBuf::from)
        .or_else(|| secrets.and_then(|section| section.kek_file.clone()));
    SecretsConfig { kek_file }
}

fn number<T: std::str::FromStr>(
    env: &dyn EnvReader,
    name: &'static str,
    file: Option<T>,
) -> Result<Option<T>, ConfigError> {
    match env.get(name) {
        Some(value) => match value.trim().parse::<T>() {
            Ok(parsed) => Ok(Some(parsed)),
            Err(_) => Err(ConfigError::Invalid {
                name,
                reason: format!("`{value}` is not a number"),
            }),
        },
        None => Ok(file),
    }
}

#[cfg(test)]
mod tests;
