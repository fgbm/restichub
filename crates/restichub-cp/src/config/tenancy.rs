use restichub_secrets::EnvReader;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::error::ConfigError;
use super::{TENANCY_DEFAULT_TENANT_ENV, TENANCY_MODE_ENV};

const DEFAULT_TENANT_NAME: &str = "default";

/// The mode changes the API surface and the user interface. It never changes the storage model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TenancyMode {
    #[default]
    Single,
    Multi,
}

impl TenancyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multi => "multi",
        }
    }

    pub fn is_single(self) -> bool {
        matches!(self, Self::Single)
    }

    /// `None` on an unknown string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "single" => Some(Self::Single),
            "multi" => Some(Self::Multi),
            _ => None,
        }
    }
}

/// The tenancy mode of the process and the name of the tenant that single mode uses (ADR-0024).
#[derive(Debug, Clone)]
pub struct TenancyConfig {
    pub mode: TenancyMode,
    /// The tenant that single mode uses and that the switch from multi mode expects.
    pub default_tenant: String,
}

impl TenancyConfig {
    pub fn single(default_tenant: impl Into<String>) -> Self {
        Self {
            mode: TenancyMode::Single,
            default_tenant: default_tenant.into(),
        }
    }

    pub fn multi() -> Self {
        Self {
            mode: TenancyMode::Multi,
            default_tenant: DEFAULT_TENANT_NAME.to_owned(),
        }
    }
}

impl Default for TenancyConfig {
    fn default() -> Self {
        Self::single(DEFAULT_TENANT_NAME)
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TenancySection {
    mode: Option<TenancyMode>,
    default_tenant: Option<String>,
}

/// Reads the tenancy settings (ADR-0024).
///
/// Environment values override the file. The mode default is `single`. The name of the default
/// tenant obeys the tenant name rule, so the reserved name `platform` is refused.
pub(super) fn tenancy_config(
    env: &dyn EnvReader,
    tenancy: Option<&TenancySection>,
) -> Result<TenancyConfig, ConfigError> {
    let mode = match env.get(TENANCY_MODE_ENV) {
        Some(value) => TenancyMode::parse(&value).ok_or_else(|| ConfigError::Invalid {
            name: "tenancy.mode",
            reason: format!("`{value}` is not `single` or `multi`"),
        })?,
        None => tenancy.and_then(|section| section.mode).unwrap_or_default(),
    };
    let default_tenant = env
        .get(TENANCY_DEFAULT_TENANT_ENV)
        .or_else(|| tenancy.and_then(|section| section.default_tenant.clone()))
        .unwrap_or_else(|| DEFAULT_TENANT_NAME.to_owned());
    let default_tenant =
        crate::validation::validate_tenant_name("tenancy.default_tenant", &default_tenant)
            .map_err(|error| ConfigError::Invalid {
                name: "tenancy.default_tenant",
                reason: error.reason.as_str().to_owned(),
            })?;
    Ok(TenancyConfig {
        mode,
        default_tenant,
    })
}
