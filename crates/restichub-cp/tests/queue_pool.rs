//! A small database pool under the session authentication and the dispatcher (NFR-PERF-01,
//! FR-SC-03, FR-PR-03).
//!
//! A path that holds a transaction never waits for a second pool connection. Otherwise a pool of
//! one connection times out at once, and a busy pool locks up.

#![allow(clippy::expect_used)]

mod common;
mod queue_support;

use std::time::Duration;

use axum::http::StatusCode;
use restichub_cp::job_data::{WriteOutcome, handle_job_result_data};
use restichub_cp::jobs::handle_job_result;
use restichub_proto::agent::v1::{JobResult, JobStatus, StepResult, StepStatus};
use tokio::task::JoinSet;

use queue_support::{Env, decode_job_id, test_queue};

const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

async fn me(app: &axum::Router, cookie: &str) -> StatusCode {
    let (status, _, _) = common::send(
        app,
        common::request("GET", "/api/v1/auth/me", Some(cookie), None),
    )
    .await;
    status
}

#[tokio::test]
async fn nfr_perf_01_a_pool_of_one_authenticates_a_session_and_dispatches() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start_with_pool(db, test_queue(), 1, ACQUIRE_TIMEOUT).await;
    let cookie = common::session_cookie(env.db.database(), env.tenant, env.creator_id()).await;
    assert_eq!(me(&env.app, &cookie).await, StatusCode::OK);

    let mut agent = env.connect_agent("pool-one-host").await;
    let repository = env.create_repository(agent.id, "pw").await;
    let job = env.run_fresh_plan(repository, agent.id).await;
    env.pass().await;
    let signed = agent.job().await;
    assert_eq!(decode_job_id(&signed), job.to_string());
    assert_eq!(env.job_status(job).await, "sent");
    env.db.cleanup().await;
}

#[tokio::test]
async fn fr_pr_07_concurrent_copies_finish_once_after_the_pool_recovers() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start_with_pool(db, test_queue(), 1, ACQUIRE_TIMEOUT).await;
    let mut agent = env.connect_agent("pool-result").await;
    let repository = env.create_repository(agent.id, "pw").await;
    let job = env.run_fresh_plan(repository, agent.id).await;
    env.pass().await;
    let id = decode_job_id(&agent.job().await);
    agent.start(&env, &id).await;
    let result = JobResult {
        job_id: id.clone(),
        outcome: JobStatus::Succeeded as i32,
        status: StepStatus::Success as i32,
        steps_total: 1,
        steps_succeeded: 1,
        steps: vec![StepResult {
            job_id: id,
            step_id: "backup".into(),
            status: StepStatus::Success as i32,
            ..Default::default()
        }],
        ..Default::default()
    };
    let held = env
        .state
        .db()
        .begin_tenant(env.tenant)
        .await
        .expect("hold the only connection");
    let attempt = handle_job_result_data(&env.state, env.tenant, agent.id, &result);
    assert_eq!(
        tokio::time::timeout(ACQUIRE_TIMEOUT * 2, attempt)
            .await
            .expect("bounded wait"),
        WriteOutcome::Transient
    );
    held.commit().await.expect("release the connection");
    assert_eq!(env.job_status(job).await, "running");

    let mut copies = JoinSet::new();
    for _ in 0..8 {
        let state = env.state.clone();
        let result = result.clone();
        let tenant = env.tenant;
        let agent_id = agent.id;
        copies.spawn(async move {
            assert_eq!(
                handle_job_result_data(&state, tenant, agent_id, &result).await,
                WriteOutcome::Stored
            );
            handle_job_result(&state, tenant, agent_id, &result).await
        });
    }
    let mut stored = 0;
    while let Some(outcome) = copies.join_next().await {
        match outcome.expect("the copy task") {
            WriteOutcome::Stored => stored += 1,
            WriteOutcome::Ignored => {}
            WriteOutcome::Transient => panic!("the pool did not recover"),
        }
    }
    assert_eq!(stored, 1);
    assert_eq!(env.job_status(job).await, "succeeded");
    let mut tx = env.scoped().await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM job_steps WHERE job_id = $1")
        .bind(job)
        .fetch_one(&mut *tx)
        .await
        .expect("count the steps");
    assert_eq!(rows, 1);
    tx.commit().await.expect("commit");
    env.db.cleanup().await;
}

#[tokio::test]
async fn nfr_perf_01_concurrent_sessions_and_a_dispatch_fit_a_pool_of_two() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start_with_pool(db, test_queue(), 2, ACQUIRE_TIMEOUT).await;
    let mut agents = Vec::new();
    let mut jobs = Vec::new();
    for index in 0..3 {
        let agent = env.connect_agent(&format!("pool-two-host-{index}")).await;
        let repository = env.create_repository(agent.id, "pw").await;
        for _ in 0..4 {
            jobs.push(env.run_fresh_plan(repository, agent.id).await);
        }
        agents.push(agent);
    }
    let mut cookies = Vec::new();
    for _ in 0..4 {
        cookies.push(common::session_cookie(env.db.database(), env.tenant, env.creator_id()).await);
    }

    let mut requests = JoinSet::new();
    for index in 0..16 {
        let app = env.app.clone();
        let cookie = cookies[index % cookies.len()].clone();
        requests.spawn(async move { me(&app, &cookie).await });
    }
    let work = async {
        env.pass().await;
        let mut statuses = Vec::new();
        while let Some(status) = requests.join_next().await {
            statuses.push(status.expect("the request task"));
        }
        statuses
    };
    let statuses = tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .expect("the requests and the pass end in time");
    assert!(
        statuses.iter().all(|status| *status == StatusCode::OK),
        "{statuses:?}"
    );

    let mut delivered = Vec::new();
    for agent in &mut agents {
        delivered.extend(agent.jobs_within(Duration::from_secs(2)).await);
    }
    assert_eq!(delivered.len(), jobs.len(), "{delivered:?}");
    for job in jobs {
        assert_eq!(env.job_status(job).await, "sent");
    }
    env.db.cleanup().await;
}

/// A database error while the dispatcher reads the key set is transient: the job stays queued and
/// the next pass sends it. It never fails as `signing_failed`.
#[tokio::test]
async fn fr_sc_03_a_transient_signing_error_leaves_the_job_queued() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("signing-retry-host").await;
    let repository = env.create_repository(agent.id, "pw").await;
    let job = env.run_fresh_plan(repository, agent.id).await;

    sqlx::query("REVOKE SELECT ON signing_keys FROM restichub_app")
        .execute(env.db.owner_pool())
        .await
        .expect("cannot revoke the read of the signing keys");
    env.pass().await;
    assert_eq!(env.job_status(job).await, "queued");
    assert!(agent.try_job(Duration::from_millis(500)).await.is_none());

    sqlx::query("GRANT SELECT ON signing_keys TO restichub_app")
        .execute(env.db.owner_pool())
        .await
        .expect("cannot grant the read of the signing keys");
    env.pass().await;
    let signed = agent.job().await;
    assert_eq!(decode_job_id(&signed), job.to_string());
    assert_eq!(env.job_status(job).await, "sent");
    env.db.cleanup().await;
}
