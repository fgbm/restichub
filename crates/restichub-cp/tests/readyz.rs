//! Database tests for the readiness endpoint and the migrations.
//!
//! The tests read `RESTICHUB_TEST_DATABASE_URL`. If the variable is not set, the helper prints a
//! message and the tests do nothing.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use restichub_cp::server::router;
use restichub_cp::state::AppState;
use restichub_cp::supervisor::{Policy, Supervisor};
use restichub_db::test_util::test_database;
use std::time::Duration;
use tower::ServiceExt;

async fn ready(app: axum::Router) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let request = Request::builder().uri("/readyz").body(Body::empty())?;
    Ok(app.oneshot(request).await?.status())
}

#[tokio::test]
async fn ac_nfr_11_readyz_is_ready_with_a_database() -> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = test_database().await else {
        return Ok(());
    };
    let app = router(AppState::new(database.database().clone()));
    assert_eq!(ready(app).await?, StatusCode::OK);
    database.cleanup().await;
    Ok(())
}

#[tokio::test]
async fn ac_nfr_11_readyz_fails_while_a_background_task_is_failing()
-> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = test_database().await else {
        return Ok(());
    };
    let supervisor = Supervisor::with_policy(Policy {
        initial_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(10),
        stable_after: Duration::from_secs(60),
    });
    let app =
        router(AppState::new(database.database().clone()).with_supervisor(supervisor.clone()));
    assert_eq!(ready(app.clone()).await?, StatusCode::OK);

    supervisor.spawn_loop("broken_loop", |_| async { panic!("the loop breaks") });
    tokio::time::timeout(Duration::from_secs(10), async {
        while supervisor.failing().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;

    assert_eq!(ready(app).await?, StatusCode::SERVICE_UNAVAILABLE);
    database.cleanup().await;
    Ok(())
}

#[tokio::test]
async fn ac_nfr_11_a_failed_tenant_query_fails_the_scheduler_pass()
-> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = test_database().await else {
        return Ok(());
    };
    let state = AppState::new(database.database().clone());
    let mut tx = state.db().begin_platform().await?;
    restichub_db::tenants::create(&mut tx, "scheduled").await?;
    tx.commit().await?;
    let pass = || restichub_cp::scheduler::run_once(state.db(), state.auth().clock.as_ref());
    pass().await?;
    sqlx::query("ALTER TABLE plans RENAME TO unavailable_plans")
        .execute(database.owner_pool())
        .await?;
    assert!(state.db().is_ready().await);
    pass()
        .await
        .expect_err("the scheduler cannot read the plans");
    sqlx::query("ALTER TABLE unavailable_plans RENAME TO plans")
        .execute(database.owner_pool())
        .await?;
    sqlx::query("ALTER TABLE maintenance_schedules RENAME TO unavailable_schedules")
        .execute(database.owner_pool())
        .await?;
    pass()
        .await
        .expect_err("the scheduler cannot read the maintenance schedules");
    sqlx::query("ALTER TABLE unavailable_schedules RENAME TO maintenance_schedules")
        .execute(database.owner_pool())
        .await?;
    pass().await?;
    database.cleanup().await;
    Ok(())
}

#[tokio::test]
async fn ac_nfr_11_readyz_recovers_after_a_blocked_scheduler_pass()
-> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = test_database().await else {
        return Ok(());
    };
    let state = AppState::new(database.database().clone());
    let app = router(state.clone());
    let mut blocker = database.owner_pool().begin().await?;
    sqlx::query("LOCK TABLE tenants IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let scheduler = restichub_cp::scheduler::spawn(
        state.supervisor(),
        state.db().clone(),
        state.auth().clock.clone(),
        Duration::from_millis(100),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted AND relation = 'tenants'::regclass
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&mut *blocker)
        .await?
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    assert_eq!(ready(app.clone()).await?, StatusCode::OK);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert!(state.db().is_ready().await);
    assert_eq!(state.supervisor().failing(), ["scheduler"]);
    assert_eq!(ready(app.clone()).await?, StatusCode::SERVICE_UNAVAILABLE);

    blocker.commit().await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !state.supervisor().failing().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(ready(app).await?, StatusCode::OK);
    scheduler.abort();
    database.cleanup().await;
    Ok(())
}

#[tokio::test]
async fn the_migrations_create_the_platform_tenant() -> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = test_database().await else {
        return Ok(());
    };
    let mut transaction = database.database().begin_platform().await?;
    let tenants = restichub_db::tenants::list(&mut transaction).await?;
    transaction.commit().await?;
    assert!(
        tenants
            .iter()
            .any(|tenant| tenant.id == restichub_db::PLATFORM_TENANT_ID)
    );
    database.cleanup().await;
    Ok(())
}
