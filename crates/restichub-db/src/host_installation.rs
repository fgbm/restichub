//! How the hosts of an organization are installed (FR-IN-11, ADR-0057).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::DbError;
use crate::tx::TenantTx;

/// Where the install commands of the organization tell a host to get restic.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ResticSource {
    #[default]
    Github,
    ControlPlane,
}

impl ResticSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::ControlPlane => "control_plane",
        }
    }
}

pub async fn restic_source(tx: &mut TenantTx<'_>) -> Result<ResticSource, DbError> {
    let source = sqlx::query_scalar("SELECT restic_source FROM host_installation")
        .fetch_optional(tx.as_conn())
        .await
        .map_err(DbError::Query)?;
    Ok(source.unwrap_or_default())
}

pub async fn set_restic_source(tx: &mut TenantTx<'_>, source: ResticSource) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO host_installation (tenant_id, restic_source) VALUES ($1, $2) \
         ON CONFLICT (tenant_id) DO UPDATE \
         SET restic_source = EXCLUDED.restic_source, updated_at = now()",
    )
    .bind(tx.tenant())
    .bind(source.as_str())
    .execute(tx.as_conn())
    .await
    .map_err(DbError::Query)?;
    Ok(())
}
