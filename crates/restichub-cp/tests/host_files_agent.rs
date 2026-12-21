//! The real agent downloads restic from the agent listener (ADR-0057).

#![allow(clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use restichub_agent::identity::{StoredIdentity, StoredSigningKeys, generate_key_and_csr};
use restichub_agent::openpgp::PublicKey;
use restichub_agent::restic_control_plane::ControlPlane;
use restichub_agent::restic_release::Platform;
use restichub_cp::agent_listener::{
    ListenerLimits, der_to_pem, serve_listener, server_cert_sans, tls_config_from_issued,
};
use restichub_cp::host_files::{DownloadLimits, HostFiles};
use restichub_cp::pki::{AGENT_CERT_LIFETIME, CaService, CaStore};
use time::OffsetDateTime;
use uuid::Uuid;

const ARCHIVE: &str = "restic_0.20.0_linux_amd64.bz2";

fn fixture(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../restichub-agent/testdata");
    std::fs::read(dir.join(name)).expect("the fixture")
}

fn download_directory() -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("restichub-host-files-mtls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let restic = dir.join("restic");
    std::fs::create_dir_all(&restic).expect("the directory");
    for name in ["SHA256SUMS", "SHA256SUMS.asc"] {
        let bytes = fixture(&format!("control-plane-release/0.20.0/{name}"));
        std::fs::write(restic.join(name), bytes).expect("a release file");
    }
    let archive = fixture("signed-release/restic_0.19.1_linux_amd64.bz2");
    std::fs::write(restic.join(ARCHIVE), archive).expect("the archive");
    dir
}

fn release_key() -> PublicKey {
    let armored =
        String::from_utf8(fixture("control-plane-release/test-key.asc")).expect("the key");
    let fingerprint = String::from_utf8(fixture("control-plane-release/test-key.fingerprint"))
        .expect("the fingerprint");
    PublicKey::from_armored(&armored, fingerprint.trim()).expect("a public key")
}

fn identity(ca: &CaStore, endpoint: &str) -> StoredIdentity {
    let (generated, csr) = generate_key_and_csr().expect("a key");
    let issued = ca
        .issue_agent_certificate_at(
            Uuid::now_v7(),
            Uuid::now_v7(),
            &csr,
            OffsetDateTime::now_utc(),
            AGENT_CERT_LIFETIME,
        )
        .expect("a certificate");
    StoredIdentity {
        agent_id: String::new(),
        tenant_id: String::new(),
        cp_url: String::new(),
        grpc_endpoint: Some(endpoint.to_owned()),
        key_pem: generated.key_pem,
        certificate_der: issued.cert_der,
        ca_chain_der: issued.chain_der,
        signing_keys: StoredSigningKeys {
            keys: Vec::new(),
            signature: String::new(),
        },
    }
}

#[tokio::test]
async fn ac_in_12_the_agent_gets_restic_from_the_agent_listener() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let dir = download_directory();
    let files = HostFiles::load(&dir, DownloadLimits::default()).expect("the files");
    let (state, ca) = common::pki_state(db.database()).await;
    let state = state.with_host_files(files);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let addr = listener.local_addr().expect("an address");
    let issued = CaService::new(common::test_kek())
        .issue_server_certificate(&ca, &server_cert_sans(None, addr))
        .expect("the server certificate");
    let root = ca.root().cert_der.clone();
    let tls = tls_config_from_issued(&issued, &root).expect("the TLS configuration");
    let server = tokio::spawn(serve_listener(
        listener,
        state,
        tls,
        ListenerLimits::default(),
        std::future::pending(),
    ));
    let url = format!("https://localhost:{}", addr.port());
    let root_file = dir.join("root.pem");
    std::fs::write(&root_file, der_to_pem("CERTIFICATE", &root)).expect("the root file");

    for control_plane in [
        ControlPlane::for_identity(&identity(&ca, &url)).expect("a registered host"),
        ControlPlane::for_enrollment(&url, Some(&root_file)).expect("a new host"),
    ] {
        let files = control_plane
            .fetch(Platform::new("linux", "amd64"), &release_key())
            .await
            .expect("the release");
        assert_eq!(files.archive_name, ARCHIVE);
        assert_eq!(
            files.archive,
            fixture("signed-release/restic_0.19.1_linux_amd64.bz2")
        );
    }

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
    db.cleanup().await;
}
