use crate::{AgentId, DbError, tx::TenantTx};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum UpdateStatus {
    Pending,
    Installed,
    RolledBack,
    Failed,
    Busy,
}

pub async fn start(
    tx: &mut TenantTx<'_>,
    id: AgentId,
    request: Uuid,
    now: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query("UPDATE agents SET update_request_id = $2, update_started_at = $3, update_status = 'pending' WHERE id = $1")
        .bind(id).bind(request).bind(now).execute(tx.as_conn()).await.map_err(DbError::Query)?;
    Ok(())
}

pub async fn finish(
    tx: &mut TenantTx<'_>,
    id: AgentId,
    request: Uuid,
    status: UpdateStatus,
) -> Result<bool, DbError> {
    let result = sqlx::query("UPDATE agents SET update_status = $3 WHERE id = $1 AND update_request_id = $2 AND update_status = 'pending'")
        .bind(id).bind(request).bind(status).execute(tx.as_conn()).await.map_err(DbError::Query)?;
    Ok(result.rows_affected() == 1)
}
