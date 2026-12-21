use std::path::PathBuf;

use restichub_secrets::EnvReader;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("the argument `{0}` is not known")]
    UnknownArgument(String),
    #[error("the argument `--config` needs a path")]
    ConfigPathMissing,
    #[error("the argument `--expected-key-id` needs a key identifier")]
    ExpectedKeyIdMissing,
    #[error("the command `compromise-signing-key` needs the argument `--expected-key-id`")]
    ExpectedKeyIdRequired,
    #[error("cannot read the configuration file `{path}`")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot parse the configuration file `{path}`")]
    ParseFile {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("the parameter `{name}` is not valid: {reason}")]
    Invalid { name: &'static str, reason: String },
    #[error(
        "the parameter `database_url` holds a password, but `database_password_file` is also set"
    )]
    PasswordFileWithUrlPassword,
    #[error(
        "the parameter `database_migration_url` holds a password, but `database_migration_password_file` is also set"
    )]
    MigrationPasswordFileWithUrlPassword,
    #[error(transparent)]
    Secret(#[from] restichub_secrets::SecretError),
}

pub(crate) fn boolean(
    env: &dyn EnvReader,
    name: &'static str,
    file: Option<bool>,
) -> Result<Option<bool>, ConfigError> {
    match env.get(name) {
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(Some(true)),
            "0" | "false" | "no" | "off" => Ok(Some(false)),
            _ => Err(ConfigError::Invalid {
                name,
                reason: format!("`{value}` is not a boolean"),
            }),
        },
        None => Ok(file),
    }
}
