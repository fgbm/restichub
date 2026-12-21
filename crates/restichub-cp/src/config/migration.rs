use std::path::PathBuf;

use restichub_secrets::{EnvReader, SecretString, SystemEnv, read_secret};

use super::cli::Cli;
use super::error::ConfigError;
use super::{
    CONFIG_PATH_ENV, DATABASE_MIGRATION_PASSWORD_ENV, DATABASE_MIGRATION_PASSWORD_FILE_ENV,
    DATABASE_MIGRATION_URL_ENV, FileConfig,
};

/// The command reads only the migration URL and the migration password. The server path does not
/// accept migration credentials.
#[derive(Debug)]
pub struct MigrationConfig {
    /// Holds no password.
    pub url: String,
    pub password: Option<SecretString>,
}

impl MigrationConfig {
    pub fn load(cli: &Cli) -> Result<Self, ConfigError> {
        Self::load_with(cli, &SystemEnv)
    }

    pub fn load_with(cli: &Cli, env: &dyn EnvReader) -> Result<Self, ConfigError> {
        let file_path = cli
            .config_path
            .clone()
            .or_else(|| env.get(CONFIG_PATH_ENV).map(PathBuf::from));
        let file = match file_path {
            Some(path) => FileConfig::from_path(&path)?,
            None => FileConfig::default(),
        };
        let url = env
            .get(DATABASE_MIGRATION_URL_ENV)
            .or(file.database_migration_url)
            .ok_or_else(|| ConfigError::Invalid {
                name: "database_migration_url",
                reason: "the value is not set".to_owned(),
            })?;
        let password_file = env
            .get(DATABASE_MIGRATION_PASSWORD_FILE_ENV)
            .map(PathBuf::from)
            .or(file.database_migration_password_file);
        let (url, url_password) = split_url_password(&url);
        if password_file.is_some() && url_password.is_some() {
            return Err(ConfigError::MigrationPasswordFileWithUrlPassword);
        }
        let password =
            if password_file.is_some() || env.get(DATABASE_MIGRATION_PASSWORD_ENV).is_some() {
                Some(read_secret(
                    password_file.as_deref(),
                    DATABASE_MIGRATION_PASSWORD_ENV,
                    env,
                )?)
            } else {
                None
            };
        let password = match (password, url_password) {
            (Some(password), None) => Some(password),
            (None, Some(password)) => Some(SecretString::new(password)),
            (Some(_), Some(_)) => {
                return Err(ConfigError::Invalid {
                    name: "database_migration_url",
                    reason: "a password is set in the URL and in the environment".to_owned(),
                });
            }
            (None, None) => None,
        };
        Ok(Self { url, password })
    }
}

/// Removes the password from a URL and returns the URL and the password.
///
/// The control plane keeps the password out of `Debug` output. The function returns the URL
/// without a change if the URL holds no password.
pub(super) fn split_url_password(url: &str) -> (String, Option<String>) {
    let Some(scheme_end) = url.find("://") else {
        return (url.to_owned(), None);
    };
    let authority_start = scheme_end + 3;
    let rest = &url[authority_start..];
    let Some(at) = rest.find('@') else {
        return (url.to_owned(), None);
    };
    let userinfo = &rest[..at];
    let Some(colon) = userinfo.find(':') else {
        return (url.to_owned(), None);
    };
    let user = &userinfo[..colon];
    let password = &userinfo[colon + 1..];
    if password.is_empty() {
        return (url.to_owned(), None);
    }
    let without_password = format!("{}{user}{}", &url[..authority_start], &rest[at..]);
    (without_password, Some(password.to_owned()))
}
