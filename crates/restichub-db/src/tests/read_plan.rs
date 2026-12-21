//! The plans of the reads that a time window limits (NFR-PERF-01).
//!
//! Under Row-Level Security, PostgreSQL uses a condition as an index bound only when it cannot leak
//! a row of another tenant. A window on an expression, for example on `COALESCE`, stays a filter:
//! the query gives the same rows and reads the whole history of the tenant.

use sqlx::{AssertSqlSafe, Row as _};

use super::queue_plan::seed_queue;
use super::*;
use crate::dashboard::{LATEST_JOBS_SQL, RECENT_FAILED_SQL};
use crate::test_util::test_database;

async fn plan_of(
    tx: &mut TenantTx<'_>,
    types: &str,
    sql: &str,
    values: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "PREPARE read_plan({types}) AS {sql}"
    )))
    .execute(tx.as_conn())
    .await?;
    let rows = sqlx::raw_sql(AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) EXECUTE read_plan({values})"
    )))
    .fetch_all(tx.as_conn())
    .await?;
    sqlx::raw_sql("DEALLOCATE read_plan")
        .execute(tx.as_conn())
        .await?;
    Ok(rows
        .iter()
        .map(|row| row.get::<String, _>(0))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[tokio::test]
async fn nfr_perf_01_the_job_windows_are_index_bounds_under_row_level_security() -> TestResult {
    let Some(db) = test_database().await else {
        return Ok(());
    };
    let (_, tenant) = two_tenants(db.database()).await?;
    seed_tenant(db.database(), tenant).await?;
    seed_queue(db.database(), tenant).await?;
    sqlx::query("ANALYZE jobs").execute(db.owner_pool()).await?;

    let mut tx = db.database().begin_tenant(tenant).await?;
    let window = "now() - interval '1 day'";
    let latest = plan_of(&mut tx, "timestamptz", LATEST_JOBS_SQL, window).await?;
    let failed = plan_of(
        &mut tx,
        "timestamptz, bigint",
        RECENT_FAILED_SQL,
        &format!("{window}, 10"),
    )
    .await?;
    tx.commit().await?;

    for plan in [latest, failed] {
        assert!(
            !plan.contains("Seq Scan on jobs"),
            "the query scans the table: {plan}"
        );
        assert!(
            !plan
                .lines()
                .any(|line| line.contains("Filter:") && line.contains("finished_at")),
            "the window is a filter and not an index bound: {plan}"
        );
    }

    db.cleanup().await;
    Ok(())
}
