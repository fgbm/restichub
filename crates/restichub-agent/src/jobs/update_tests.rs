#![allow(clippy::expect_used)]

use ed25519_dalek::{Signer as _, SigningKey};
use restichub_proto::{
    agent::v1::{
        AgentUpdateOutcome, AgentUpdateRequest, JobResult, SignedAgentUpdate, agent_message,
    },
    signing::{AGENT_UPDATE_CONTEXT, KeyRing},
};

use super::*;
use crate::identity::{StoredIdentity, StoredSigningKeys};

fn host(name: &str) -> (PathBuf, Jobs) {
    let dir = std::env::temp_dir().join(format!("restichub-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("create test directory");
    let jobs = Jobs::open("restic".into(), String::new(), dir.join("cache"), &dir)
        .expect("open the journal");
    (dir, jobs)
}

async fn answer(dir: &Path, jobs: &Jobs) -> AgentUpdateOutcome {
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut ring = KeyRing::new();
    ring.insert("key", key.verifying_key()).expect("key");
    let identity = StoredIdentity {
        agent_id: "host".to_owned(),
        tenant_id: "tenant".to_owned(),
        cp_url: String::new(),
        grpc_endpoint: None,
        key_pem: String::new(),
        certificate_der: Vec::new(),
        ca_chain_der: Vec::new(),
        signing_keys: StoredSigningKeys {
            keys: Vec::new(),
            signature: String::new(),
        },
    };
    let request = AgentUpdateRequest {
        agent_id: "host".to_owned(),
        tenant_id: "tenant".to_owned(),
        request_id: "00000000-0000-0000-0000-000000000001".to_owned(),
        issued_at_ms: now_timestamp().seconds * 1000,
        version: "999.0.0".to_owned(),
    }
    .encode_to_vec();
    let signed = SignedAgentUpdate {
        signature: key
            .sign(&[AGENT_UPDATE_CONTEXT, &request].concat())
            .to_bytes()
            .to_vec(),
        request,
        signer_key_id: "key".to_owned(),
    };
    let (tx, mut rx) = mpsc::channel(1);
    crate::update::accept(dir, &identity, &ring, &signed, jobs, &tx)
        .await
        .expect("answer the request");
    let Some(agent_message::Payload::UpdateResult(result)) =
        rx.recv().await.and_then(|message| message.payload)
    else {
        panic!("the agent must answer with an update result");
    };
    result.outcome()
}

#[tokio::test]
async fn ac_ag_16_a_running_job_refuses_the_update() {
    let (dir, jobs) = host("update-busy");
    lock(&jobs.running).insert("job-1".to_owned(), CancelHandle::new());
    assert_eq!(answer(&dir, &jobs).await, AgentUpdateOutcome::Busy);
    std::fs::remove_dir_all(dir).expect("remove test directory");
}

#[tokio::test]
async fn ac_ag_16_the_stored_result_of_a_finished_job_does_not_refuse_the_update() {
    let (dir, jobs) = host("update-idle");
    let mut expires_at = now_timestamp();
    expires_at.seconds += 86_400;
    {
        let mut journal = lock(&jobs.journal);
        journal.record_accepted("job-1", expires_at);
        let result = JobResult {
            job_id: "job-1".to_owned(),
            ..JobResult::default()
        };
        journal.record_completed("job-1", result);
    }
    assert_eq!(jobs.held_job_ids(), ["job-1"]);
    // The agent goes on to the update itself, which a test directory cannot start.
    assert_eq!(answer(&dir, &jobs).await, AgentUpdateOutcome::Failed);
    std::fs::remove_dir_all(dir).expect("remove test directory");
}
