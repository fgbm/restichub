#![allow(clippy::expect_used)]
mod common;
mod queue_support;

use axum::http::StatusCode;
use prost::Message as _;
use queue_support::{Env, eventually, next_message, test_queue};
use restichub_cp::{agent_version::CONTROL_PLANE_VERSION, host_files::HostFiles, server::router};
use restichub_proto::agent::v1::{
    AgentMessage, AgentUpdateOutcome, AgentUpdateRequest, AgentUpdateResult, agent_message,
    control_message,
};
use serde_json::json;

#[tokio::test]
async fn ac_ag_16_only_an_admin_can_request_one_update_and_the_result_is_audited() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let env = Env::start(db, test_queue()).await;
    let mut agent = env.connect_agent("update").await;
    let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
    std::fs::create_dir_all(dir.join("restic")).expect("create host files");
    for suffix in ["", ".sig"] {
        std::fs::write(
            dir.join(format!("agent-update-linux-x86_64{suffix}")),
            b"test",
        )
        .expect("write fixture");
    }
    let files = HostFiles::load(&dir, Default::default()).expect("read fixtures");
    let app = router(env.state.clone().with_host_files(files));
    let mut tx = env.scoped().await;
    sqlx::query("UPDATE agents SET agent_version='0.0.1', arch='x86_64' WHERE id=$1")
        .bind(agent.id)
        .execute(&mut *tx)
        .await
        .expect("set old version");
    tx.commit().await.expect("commit fixture");
    let path = format!("/api/v1/agents/{}/update", agent.id);
    let send = |token: &str| {
        common::send(
            &app,
            common::bearer_request(
                "POST",
                &path,
                token,
                Some(json!({"version":CONTROL_PLANE_VERSION})),
            ),
        )
    };
    assert_eq!(send(&env.operator).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&env.admin).await.0, StatusCode::ACCEPTED);
    assert_eq!(send(&env.admin).await.0, StatusCode::CONFLICT);
    let message = next_message(&mut agent.inbound).await;
    let Some(control_message::Payload::AgentUpdate(signed)) = message.payload else {
        panic!("expected an update")
    };
    let request = AgentUpdateRequest::decode(signed.request.as_slice()).expect("decode request");
    assert_eq!(request.version, CONTROL_PLANE_VERSION);
    assert_eq!(request.agent_id, agent.id.to_string());
    assert_eq!(request.tenant_id, env.tenant.to_string());
    let result = AgentUpdateResult {
        request_id: request.request_id.clone(),
        outcome: AgentUpdateOutcome::RolledBack as i32,
    };
    agent
        .tx
        .send(AgentMessage {
            payload: Some(agent_message::Payload::UpdateResult(result)),
        })
        .await
        .expect("report result");
    eventually(||async {
        let mut tx=env.scoped().await;
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM audit_log WHERE object_id=$1 AND action='agent_update' AND diff::text LIKE $2")
            .bind(agent.id).bind(format!("%{}%",request.request_id)).fetch_one(&mut *tx).await.expect("read audit")==2
    }).await;
    std::fs::remove_dir_all(dir).expect("remove fixtures");
    env.db.cleanup().await;
}
