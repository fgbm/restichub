#![allow(clippy::expect_used)]

mod common;
mod queue_support;

use queue_support::{Env, test_queue};
use restichub_cp::job_data::{WriteOutcome, handle_job_result_data, handle_step_result};
use restichub_db::job_steps::MAX_STEPS_PER_JOB;
use restichub_db::{AgentId, JobKind};
use restichub_proto::agent::v1::{
    ForgetResult, JobResult, SnapshotList, StepResult, StepStatus, step_result::Output,
};
use uuid::Uuid;

async fn running(env: &Env, agent: AgentId, repository: Uuid, kind: JobKind) -> Uuid {
    let job = env.enqueue(kind, agent, repository, None).await;
    let mut tx = env.scoped().await;
    sqlx::query("UPDATE jobs SET status = 'running', started_at = now() WHERE id = $1")
        .bind(job)
        .execute(&mut *tx)
        .await
        .expect("start the job");
    tx.commit().await.expect("commit");
    job
}

async fn deliver(env: &Env, agent: AgentId, job: Uuid, steps: Vec<StepResult>) {
    let result = JobResult {
        job_id: job.to_string(),
        steps,
        ..JobResult::default()
    };
    assert_eq!(
        handle_job_result_data(&env.state, env.tenant, agent, &result).await,
        WriteOutcome::Stored
    );
}

#[tokio::test]
async fn ac_pr_07_only_the_final_result_arrives_and_repeats() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("copy").await;
    agent.wait_until_served().await;
    let repo = env.create_repository(agent.id, "pw").await;
    let job = running(&env, agent.id, repo, JobKind::Forget).await;
    let step = StepResult {
        job_id: job.to_string(),
        step_id: "forget".to_owned(),
        status: StepStatus::Success as i32,
        output: Some(Output::ForgetResult(ForgetResult::default())),
        ..StepResult::default()
    };
    let interrupted = StepResult {
        step_id: "prune".to_owned(),
        status: StepStatus::Failed as i32,
        possible_stale_lock: true,
        output: None,
        ..step.clone()
    };
    for _ in 0..2 {
        deliver(&env, agent.id, job, vec![step.clone(), interrupted.clone()]).await;
    }
    let mut tx = env.scoped().await;
    let flags: (bool, bool, i64) = sqlx::query_as(
        "SELECT empty_forget_reported, stale_lock_since IS NOT NULL, \
        (SELECT count(*) FROM job_steps WHERE job_id = $1) FROM jobs WHERE id = $1",
    )
    .bind(job)
    .fetch_one(&mut *tx)
    .await
    .expect("read the flags");
    assert_eq!(flags, (true, true, 2));
    sqlx::query("UPDATE jobs SET status = 'failed', finished_at = now(), stale_lock_since = NULL WHERE id = $1")
        .bind(job).execute(&mut *tx).await.expect("clear the mark");
    tx.commit().await.expect("commit");
    deliver(&env, agent.id, job, vec![interrupted]).await;
    let mut tx = env.scoped().await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT stale_lock_since IS NULL FROM jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&mut *tx)
            .await
            .expect("read the mark")
    );
    tx.commit().await.expect("commit");
    env.db.cleanup().await;
}

#[tokio::test]
async fn ac_rs_01_the_final_result_stores_only_the_listing_of_its_job() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("listing").await;
    agent.wait_until_served().await;
    let repo = env.create_repository(agent.id, "pw").await;
    let job = running(&env, agent.id, repo, JobKind::Snapshots).await;
    let mut step = StepResult {
        job_id: Uuid::new_v4().to_string(),
        step_id: "snapshots".to_owned(),
        status: StepStatus::Success as i32,
        output: Some(Output::SnapshotList(SnapshotList::default())),
        ..StepResult::default()
    };
    for expected in [0_i64, 1, 1] {
        deliver(&env, agent.id, job, vec![step.clone()]).await;
        let mut tx = env.scoped().await;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM job_listings WHERE job_id = $1")
            .bind(job)
            .fetch_one(&mut *tx)
            .await
            .expect("read the listing");
        tx.commit().await.expect("commit");
        assert_eq!(count, expected);
        step.job_id = job.to_string();
    }
    env.db.cleanup().await;
}

#[tokio::test]
async fn ac_sc_06_prune_marks_a_lock_even_after_the_step_limit() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("retention").await;
    agent.wait_until_served().await;
    let repo = env.create_repository(agent.id, "pw").await;
    for live in [true, false] {
        for count in [
            MAX_STEPS_PER_JOB - 1,
            MAX_STEPS_PER_JOB,
            MAX_STEPS_PER_JOB + 1,
        ] {
            let job = running(&env, agent.id, repo, JobKind::Forget).await;
            let mut steps: Vec<_> = (1..=count)
                .map(|index| StepResult {
                    job_id: job.to_string(),
                    step_id: format!("forget-{index}"),
                    status: StepStatus::Success as i32,
                    ..StepResult::default()
                })
                .collect();
            let prune = StepResult {
                job_id: job.to_string(),
                step_id: "prune".into(),
                status: StepStatus::Failed as i32,
                possible_stale_lock: true,
                ..StepResult::default()
            };
            if live {
                for step in &steps {
                    let outcome = handle_step_result(&env.state, env.tenant, agent.id, step).await;
                    assert_ne!(outcome, WriteOutcome::Transient);
                }
                let outcome = handle_step_result(&env.state, env.tenant, agent.id, &prune).await;
                assert_eq!(outcome, WriteOutcome::Stored);
            } else {
                steps.push(prune);
                deliver(&env, agent.id, job, steps).await;
            }
            let mut tx = env.scoped().await;
            let flags: (bool, i64) = sqlx::query_as(
                "SELECT stale_lock_since IS NOT NULL, \
                (SELECT count(*) FROM job_steps WHERE job_id = $1) FROM jobs WHERE id = $1",
            )
            .bind(job)
            .fetch_one(&mut *tx)
            .await
            .expect("read the mark and the number of steps");
            assert_eq!(
                flags,
                (true, MAX_STEPS_PER_JOB),
                "live={live}, forget={count}"
            );
            sqlx::query("UPDATE jobs SET status = 'failed', finished_at = now() WHERE id = $1")
                .bind(job)
                .execute(&mut *tx)
                .await
                .expect("end the exclusive job");
            tx.commit().await.expect("commit");
        }
    }
    env.db.cleanup().await;
}

#[tokio::test]
async fn fr_pr_07_a_failed_lock_mark_rolls_back_the_step_until_redelivery() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("retry").await;
    agent.wait_until_served().await;
    let repo = env.create_repository(agent.id, "pw").await;
    let job = running(&env, agent.id, repo, JobKind::Backup).await;
    let step = StepResult {
        job_id: job.to_string(),
        step_id: "backup".to_owned(),
        status: StepStatus::Failed as i32,
        possible_stale_lock: true,
        ..StepResult::default()
    };
    sqlx::query("ALTER TABLE jobs ADD CONSTRAINT refuse_mark CHECK (stale_lock_since IS NULL)")
        .execute(env.db.owner_pool())
        .await
        .expect("refuse the lock mark");
    let outcome =
        restichub_cp::job_data::handle_step_result(&env.state, env.tenant, agent.id, &step).await;
    assert_eq!(outcome, WriteOutcome::Transient);
    let mut tx = env.scoped().await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM job_steps WHERE job_id = $1")
        .bind(job)
        .fetch_one(&mut *tx)
        .await
        .expect("count the steps");
    assert_eq!(rows, 0);
    tx.commit().await.expect("commit");

    sqlx::query("ALTER TABLE jobs DROP CONSTRAINT refuse_mark")
        .execute(env.db.owner_pool())
        .await
        .expect("allow the lock mark");
    deliver(&env, agent.id, job, vec![step]).await;
    let mut tx = env.scoped().await;
    let marked: bool = sqlx::query_scalar(
        "SELECT stale_lock_since IS NOT NULL FROM jobs JOIN job_steps ON job_steps.job_id = jobs.id WHERE jobs.id = $1",
    )
    .bind(job)
    .fetch_one(&mut *tx)
    .await
    .expect("read the step and the lock mark");
    assert!(marked);
    tx.commit().await.expect("commit");
    env.db.cleanup().await;
}
