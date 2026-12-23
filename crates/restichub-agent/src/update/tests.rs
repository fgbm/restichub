#![allow(clippy::expect_used)]
use super::*;
use crate::{identity::StoredSigningKeys, journal::FileJournal};
use ed25519_dalek::{Signer as _, SigningKey};
use restichub_proto::{agent::v1::JobResult, signing::JobJournal as _};

#[test]
fn ac_ag_16_the_release_signature_binds_the_version_platform_and_binary() {
    let key = SigningKey::from_bytes(&[9; 32]);
    let public = key.verifying_key();
    let manifest = format!(
        "restichub-update-v1\n1.2.3+abc\n{}\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
        artifact()
    );
    let signature = key.sign(manifest.as_bytes()).to_bytes();
    check_image(&public, "1.2.3+abc", b"abc", &signature).expect("valid image");
    assert!(check_image(&public, "1.2.3+abc", b"abd", &signature).is_err());
    assert!(check_image(&public, "1.2.4+abc", b"abc", &signature).is_err());
    let other = key
        .sign(manifest.replace(&artifact(), "other").as_bytes())
        .to_bytes();
    assert!(check_image(&public, "1.2.3+abc", b"abc", &other).is_err());
    let untrusted = SigningKey::from_bytes(&[7; 32])
        .sign(manifest.as_bytes())
        .to_bytes();
    assert!(check_image(&public, "1.2.3+abc", b"abc", &untrusted).is_err());
}

#[test]
fn ac_ag_16_only_a_newer_release_can_replace_the_agent() {
    newer("1.0.0-rc.11", "1.0.0-rc.9+abc").expect("newer release");
    assert!(newer("1.0.0+xyz", "1.0.0+abc").is_err());
    assert!(newer("1.0.0-rc.10", "1.0.0").is_err());
    assert!(newer("invalid", "1.0.0").is_err());
}

#[tokio::test]
async fn ac_ag_16_the_stored_result_of_a_finished_job_does_not_refuse_the_update() {
    let dir = std::env::temp_dir().join(format!("restichub-update-idle-{}", std::process::id()));
    fs::create_dir(&dir).expect("create test directory");
    let mut journal =
        FileJournal::load(dir.join(crate::journal::JOURNAL_FILE)).expect("empty journal");
    let tomorrow = prost_types::Timestamp {
        seconds: OffsetDateTime::now_utc().unix_timestamp() + 86_400,
        nanos: 0,
    };
    journal.record_accepted("job-1", tomorrow);
    journal.record_completed(
        "job-1",
        JobResult {
            job_id: "job-1".to_owned(),
            ..JobResult::default()
        },
    );
    journal.persist().expect("write the journal");
    let jobs = Jobs::open("restic".into(), String::new(), dir.join("cache"), &dir)
        .expect("open the journal");
    assert_eq!(jobs.held_job_ids(), ["job-1"]);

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
        issued_at_ms: now_ms(),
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
    accept(&dir, &identity, &ring, &signed, &jobs, &tx)
        .await
        .expect("answer the request");
    let Some(agent_message::Payload::UpdateResult(result)) =
        rx.recv().await.and_then(|message| message.payload)
    else {
        panic!("the agent must answer with an update result");
    };
    // The agent goes on to the update itself, which a test directory cannot start.
    assert_eq!(result.outcome(), Outcome::Failed);
    fs::remove_dir_all(dir).expect("remove test directory");
}

#[test]
fn ac_ag_16_the_signed_request_has_one_address_and_one_use() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut ring = KeyRing::new();
    ring.insert("key", key.verifying_key()).expect("key");
    let request = AgentUpdateRequest {
        agent_id: "host".to_owned(),
        tenant_id: "tenant".to_owned(),
        request_id: "00000000-0000-0000-0000-000000000001".to_owned(),
        issued_at_ms: 1000,
        version: "1.2.3".to_owned(),
    }
    .encode_to_vec();
    let input = [AGENT_UPDATE_CONTEXT, &request].concat();
    let mut signed = SignedAgentUpdate {
        signature: key.sign(&input).to_bytes().to_vec(),
        request,
        signer_key_id: "key".to_owned(),
    };
    let valid = verify(&signed, &ring, "host", "tenant", 1000).expect("valid request");
    assert!(verify(&signed, &ring, "other", "tenant", 1000).is_err());
    assert!(verify(&signed, &ring, "host", "other", 1000).is_err());
    assert!(verify(&signed, &ring, "host", "tenant", 121001).is_err());
    signed.signature[0] ^= 1;
    assert!(verify(&signed, &ring, "host", "tenant", 1000).is_err());
    let dir = std::env::temp_dir().join(format!("restichub-update-{}", std::process::id()));
    fs::create_dir(&dir).expect("create test directory");
    reserve(&dir, &valid).expect("first request");
    assert!(reserve(&dir, &valid).is_err());
    fs::remove_dir_all(dir).expect("remove test directory");
}

struct Service<'a> {
    dir: &'a Path,
    connect: bool,
    running: std::cell::Cell<bool>,
}

impl ServiceManager for Service<'_> {
    fn install_and_start(&self, _: &Path) -> Result<()> {
        unreachable!()
    }
    fn state(&self) -> Result<crate::service::ServiceState> {
        unreachable!()
    }
    fn stop(&self) -> Result<()> {
        self.running.set(false);
        Ok(())
    }
    fn restart(&self) -> Result<()> {
        assert!(!self.running.replace(true));
        if self.connect {
            crate::connection::record_connected(self.dir, "https://cp.test");
        }
        Ok(())
    }
}

#[test]
fn ac_ag_16_swap_requires_a_fresh_connection_and_a_restart_recovers_an_interrupted_swap() {
    let dir = std::env::temp_dir().join(format!("restichub-swap-{}", std::process::id()));
    fs::create_dir(&dir).expect("create test directory");
    let previous = dir.join("previous.bin");
    let exe = dir.join("agent");
    let trust = dir.join("server_scripts");
    fs::write(&trust, b"disabled").expect("trust mode");
    for expected in [Outcome::Installed, Outcome::RolledBack, Outcome::Failed] {
        let service = Service {
            dir: &dir,
            connect: expected == Outcome::Installed,
            running: true.into(),
        };
        fs::write(&exe, b"old").expect("original");
        let outcome = transaction(
            &previous,
            &exe,
            &service,
            || {
                ensure!(expected != Outcome::Failed, "bad signature");
                Ok(b"new".to_vec())
            },
            || {
                assert_eq!(fs::read(&exe)?, b"new");
                Ok(())
            },
            &dir,
            Duration::ZERO,
        )
        .expect("complete transaction");
        assert_eq!(outcome, expected);
        assert!(service.running.get());
        assert_eq!(
            fs::read(&exe).expect("read image"),
            if expected == Outcome::Installed {
                b"new"
            } else {
                b"old"
            }
        );
        assert!(!previous.exists());
        assert_eq!(fs::read(&trust).expect("trust"), b"disabled");
    }
    fs::write(&previous, b"previous").expect("recovery image");
    let service = Service {
        dir: &dir,
        connect: false,
        running: false.into(),
    };
    let result = transaction(
        &previous,
        &exe,
        &service,
        || unreachable!(),
        || unreachable!(),
        &dir,
        Duration::ZERO,
    )
    .expect("recovery");
    assert_eq!(result, Outcome::RolledBack);
    assert_eq!(fs::read(&exe).expect("restored image"), b"previous");
    fs::remove_dir_all(dir).expect("remove fixtures");
}
