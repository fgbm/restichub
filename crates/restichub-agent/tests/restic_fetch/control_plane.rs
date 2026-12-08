//! The restic download from the control plane (ADR-0057).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use restichub_agent::cli::{RegisterOptions, ResticOptions};
use restichub_agent::commands::{PreparedDirectories, provision_and_register};
use restichub_agent::http_get::HttpsClient;
use restichub_agent::openpgp::PublicKey;
use restichub_agent::restic_control_plane::ControlPlane;
use restichub_agent::restic_install::{Installer, supply};
use restichub_agent::restic_release::{Platform, ResticSource, Supply};
use restichub_agent::restic_store::Layout;

use crate::server::{Reply, TestServer};

const SUMS: &str = "/download/restic/SHA256SUMS";
const SIGNATURE: &str = "/download/restic/SHA256SUMS.asc";
const ARCHIVE: &str = "/download/restic/restic_0.20.0_linux_amd64.bz2";

fn data(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    std::fs::read(dir.join(name)).expect("fixture")
}

fn release(name: &str) -> Vec<u8> {
    data(&format!("control-plane-release/{name}"))
}

fn archive() -> Vec<u8> {
    data("signed-release/restic_0.19.1_linux_amd64.bz2")
}

fn base(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "restichub-agent-control-plane-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn installer(base: &Path) -> Installer<'static> {
    let armored = String::from_utf8(release("test-key.asc")).expect("key");
    let fingerprint = String::from_utf8(release("test-key.fingerprint")).expect("fingerprint");
    Installer {
        layout: Layout::new(base.join("bin"), base.join("config")),
        platform: Platform::new("linux", "amd64"),
        key: PublicKey::from_armored(&armored, fingerprint.trim()).expect("parse"),
        probe: &|_| Ok("0.20.0".to_owned()),
        source: ResticSource::ControlPlane,
    }
}

fn offer(path: &str) -> Reply {
    match path {
        SUMS => Reply::ok(release("0.20.0/SHA256SUMS")),
        SIGNATURE => Reply::ok(release("0.20.0/SHA256SUMS.asc")),
        ARCHIVE => Reply::ok(archive()),
        _ => Reply::status(404),
    }
}

fn supply_of(server: &TestServer, minimum: &str) -> Supply {
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(server.roots.clone())
        .with_no_client_auth();
    let control_plane = ControlPlane::new(&server.url(""), HttpsClient::direct(tls), minimum);
    Supply::ControlPlane(control_plane.expect("the control plane"))
}

#[tokio::test]
async fn ac_in_12_the_control_plane_gives_the_release_and_the_host_keeps_the_source() {
    let dir = base("install");
    let server = TestServer::start(offer).await;
    let installer = installer(&dir);
    let record = installer
        .ensure(&supply_of(&server, "0.20.0"))
        .await
        .expect("install");
    assert_eq!(record.version, "0.20.0");
    assert_eq!(record.source, ResticSource::ControlPlane);
    assert_eq!(
        installer.layout.verify_installed().expect("intact").source,
        ResticSource::ControlPlane
    );
    assert_eq!(server.paths(), [SIGNATURE, SUMS, ARCHIVE]);

    installer
        .ensure(&supply_of(&server, "0.20.0"))
        .await
        .expect("the installed restic stays");
    assert_eq!(server.paths().len(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ac_in_12_another_source_is_kept_without_a_download() {
    let dir = base("switch");
    let server = TestServer::start(offer).await;
    let mut installer = installer(&dir);
    let supply = supply_of(&server, "0.20.0");
    installer.ensure(&supply).await.expect("install");
    let requests = server.paths().len();

    installer.source = ResticSource::GitHub;
    let record = installer.ensure(&supply).await.expect("the switch");
    assert_eq!(record.source, ResticSource::GitHub);
    assert_eq!(
        installer.layout.verify_installed().expect("intact"),
        record,
        "the record on the disk holds the new source"
    );
    assert_eq!(server.paths().len(), requests);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac_in_12_a_record_from_before_the_option_means_github() {
    let dir = base("old-record");
    let layout = Layout::new(dir.join("bin"), dir.clone());
    std::fs::write(
        layout.record_path(),
        format!(r#"{{"version":"0.19.1","sha256":"{}"}}"#, "a".repeat(64)),
    )
    .expect("record");
    assert_eq!(
        layout.read_record().expect("record").source,
        ResticSource::GitHub
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac_in_12_only_the_selected_source_is_prepared() {
    let options = ResticOptions::default();
    let github = supply(&options, ResticSource::GitHub, || {
        panic!("the control plane is not the source")
    });
    assert!(!matches!(github, Ok(Supply::ControlPlane(_))));
    let failed = supply(&options, ResticSource::ControlPlane, || {
        anyhow::bail!("no identity")
    });
    let error = failed.err().expect("the source fails");
    assert_eq!(error.to_string(), "no identity");
}

#[tokio::test]
async fn ac_in_12_a_failed_control_plane_is_named_and_the_token_stays_unused() {
    let dir = base("token");
    let server = TestServer::start(|_| Reply::status(404)).await;
    let installer = installer(&dir);
    let options = RegisterOptions {
        url: Some(server.url("")),
        token: Some("re_test".to_owned()),
        no_service: true,
        ..RegisterOptions::default()
    };
    let (config, cache) = (dir.join("config"), dir.join("cache"));
    let prepared =
        PreparedDirectories::prepare(&options, &config, &cache).expect("the directories are ready");
    let supply = supply_of(&server, "0.20.0");
    let error = provision_and_register(&options, &prepared, &installer, &supply)
        .await
        .expect_err("no restic");
    let text = format!("{error:#}");
    assert!(text.contains("the token is not used"), "{text}");
    assert!(
        text.contains(&format!(
            "from the control plane https://localhost:{}",
            server.port
        )),
        "{text}"
    );
    assert_eq!(server.paths(), [SIGNATURE], "no enrollment request");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ac_in_12_a_redirect_to_another_server_is_refused() {
    let dir = base("redirect");
    let other = TestServer::start(offer).await;
    let target = other.url("");
    let server = TestServer::start(move |path| Reply::redirect(&format!("{target}{path}"))).await;
    let error = installer(&dir)
        .ensure(&supply_of(&server, "0.20.0"))
        .await
        .expect_err("a redirect");
    assert!(format!("{error:#}").contains("redirect"), "{error:#}");
    assert!(other.paths().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Installs from a control plane that answers with `reply`, and expects a refusal.
async fn refused(name: &str, reply: impl Fn(&str) -> Reply + Send + Sync + 'static) -> String {
    let dir = base(name);
    let server = TestServer::start(reply).await;
    let installer = installer(&dir);
    let error = installer
        .ensure(&supply_of(&server, "0.20.0"))
        .await
        .expect_err("a refusal");
    assert!(!installer.layout.has_record());
    assert!(!installer.layout.binary_path().exists());
    let _ = std::fs::remove_dir_all(&dir);
    format!("{error:#}")
}

#[tokio::test]
async fn ac_in_13_a_changed_archive_is_refused() {
    let error = refused("changed-archive", |path| match path {
        ARCHIVE => Reply::ok(b"evil".to_vec()),
        path => offer(path),
    })
    .await;
    assert!(
        error.contains("does not match the signed SHA256SUMS"),
        "{error}"
    );
}

#[tokio::test]
async fn ac_in_13_a_changed_list_is_refused_before_the_archive() {
    let error = refused("changed-list", |path| match path {
        SUMS => {
            let mut sums = release("0.20.0/SHA256SUMS");
            sums.extend_from_slice(b"\n");
            Reply::ok(sums)
        }
        ARCHIVE => panic!("the archive of a list that is not signed"),
        path => offer(path),
    })
    .await;
    assert!(error.contains("signature"), "{error}");
}

#[tokio::test]
async fn ac_in_13_a_signature_of_another_key_is_refused() {
    let error = refused("another-key", |path| match path {
        SUMS => Reply::ok(data("signed-release/SHA256SUMS")),
        SIGNATURE => Reply::ok(data("signed-release/SHA256SUMS.asc")),
        path => offer(path),
    })
    .await;
    assert!(error.contains("signature"), "{error}");
}

#[tokio::test]
async fn ac_in_13_a_signed_release_older_than_the_pin_is_refused() {
    let error = refused("older", |path| match path {
        SUMS => Reply::ok(release("0.19.1/SHA256SUMS")),
        SIGNATURE => Reply::ok(release("0.19.1/SHA256SUMS.asc")),
        path => offer(path),
    })
    .await;
    assert!(
        error.contains("restic 0.19.1 is older than 0.20.0"),
        "{error}"
    );
}

#[tokio::test]
async fn ac_in_13_an_installed_restic_stays_after_a_refusal() {
    let dir = base("stays");
    let good = TestServer::start(offer).await;
    let installer = installer(&dir);
    installer
        .ensure(&supply_of(&good, "0.20.0"))
        .await
        .expect("install");
    let before = std::fs::read(installer.layout.binary_path()).expect("binary");

    let bad = TestServer::start(|path| match path {
        ARCHIVE => Reply::ok(b"evil".to_vec()),
        path => offer(path),
    })
    .await;
    installer
        .update(&supply_of(&bad, "0.20.0"))
        .await
        .expect_err("a changed archive");
    assert_eq!(
        std::fs::read(installer.layout.binary_path()).expect("binary"),
        before
    );
    installer.layout.verify_installed().expect("intact");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ac_in_14_a_busy_control_plane_delays_the_download() {
    let dir = base("busy");
    let refusals = Arc::new(AtomicUsize::new(0));
    let seen = refusals.clone();
    let server = TestServer::start(move |path| {
        if path == ARCHIVE {
            let busy = match seen.fetch_add(1, Ordering::SeqCst) {
                0 => Some(429),
                1 => Some(503),
                _ => None,
            };
            if let Some(status) = busy {
                return Reply {
                    headers: vec![("retry-after", "1".to_owned())],
                    ..Reply::status(status)
                };
            }
        }
        offer(path)
    })
    .await;
    installer(&dir)
        .ensure(&supply_of(&server, "0.20.0"))
        .await
        .expect("the download after the wait");
    assert_eq!(refusals.load(Ordering::SeqCst), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ac_in_12_a_control_plane_without_the_files_is_explained() {
    for (name, status) in [("missing", 404), ("grpc", 200)] {
        let error = refused(name, move |_| Reply::status(status)).await;
        assert!(error.contains("does not offer SHA256SUMS.asc"), "{error}");
    }
}
