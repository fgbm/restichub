//! The files that a host downloads from the control plane (ADR-0057).

#![allow(clippy::expect_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt as _;
use restichub_cp::agent_listener::agent_router;
use restichub_cp::host_files::{DownloadLimits, HostFiles};
use restichub_cp::server::router;
use restichub_cp::state::AppState;
use restichub_cp::trusted_proxies::TrustedProxies;
use restichub_db::{Database, DatabaseConfig};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tower::ServiceExt as _;

const PACKAGE: &str = "restichub-agent-linux-amd64.tar.gz";
const SCRIPT: &str = "agent-install.sh";
const PACKAGE_SIZE: usize = 2 * 1024 * 1024;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "restichub-host-files-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("restic")).expect("the directory");
        std::fs::write(dir.join(SCRIPT), "main() { :; }\n").expect("the script");
        std::fs::write(dir.join(PACKAGE), package()).expect("the package");
        std::fs::write(dir.join("restic/SHA256SUMS"), "aa  restic_0.20.0\n").expect("the sums");
        Self(dir)
    }

    fn files(&self, limits: DownloadLimits) -> HostFiles {
        HostFiles::load(&self.0, limits).expect("the files")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn package() -> Vec<u8> {
    (0..PACKAGE_SIZE).map(|index| (index % 251) as u8).collect()
}

fn state(files: HostFiles) -> AppState {
    let config = DatabaseConfig {
        url: "postgres://restichub@127.0.0.1:1/restichub".to_owned(),
        max_connections: 1,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: None,
    };
    let database = Database::connect_lazy(&config, None).expect("the database");
    AppState::new(database)
        .with_trusted_proxies(TrustedProxies::parse(["127.0.0.1"]).expect("the proxy"))
        .with_host_files(files)
}

fn fast() -> DownloadLimits {
    DownloadLimits {
        bytes_per_second: u32::MAX,
        ..DownloadLimits::default()
    }
}

async fn send(app: &Router, method: Method, uri: &str) -> Response<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .expect("a request");
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))));
    app.clone().oneshot(request).await.expect("a response")
}

fn header_of(response: &Response<Body>, name: header::HeaderName) -> Option<&str> {
    response.headers().get(name)?.to_str().ok()
}

#[tokio::test]
async fn ac_in_06_each_file_is_served_without_a_sign_in() {
    let dir = Directory::new("served");
    let state = state(dir.files(fast()));
    for app in [router(state.clone()), agent_router(state.clone())] {
        for (path, expected, content_type) in [
            (
                format!("/download/{PACKAGE}"),
                package(),
                "application/octet-stream",
            ),
            (
                format!("/download/{SCRIPT}"),
                b"main() { :; }\n".to_vec(),
                "text/plain; charset=utf-8",
            ),
            (
                "/download/restic/SHA256SUMS".to_owned(),
                b"aa  restic_0.20.0\n".to_vec(),
                "text/plain; charset=utf-8",
            ),
        ] {
            let response = send(&app, Method::GET, &path).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                header_of(&response, header::CONTENT_TYPE),
                Some(content_type)
            );
            assert_eq!(
                header_of(&response, header::CONTENT_LENGTH),
                Some(expected.len().to_string().as_str())
            );
            let body = response.into_body().collect().await.expect("a body");
            assert!(body.to_bytes() == expected, "{path}");
        }
    }
}

#[tokio::test]
async fn ac_in_06_every_other_path_is_not_found() {
    let dir = Directory::new("unknown");
    let secret = dir.0.with_extension("secret");
    std::fs::write(&secret, "outside").expect("the file outside");
    let outside = secret
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a name");
    let state = state(dir.files(fast()));
    for app in [router(state.clone()), agent_router(state.clone())] {
        for path in [
            "/download",
            "/download/",
            "/download/nothing",
            "/download/nothing.sh",
            "/download/restic",
            "/download/restic/",
            "/download/restic/nothing",
            "/download/restic/deeper/SHA256SUMS",
            "/download/..%2F..%2Fetc%2Fpasswd",
            "/download/restic/..%2Fagent-install.sh",
            &format!("/download/..%2F{outside}"),
        ] {
            let response = send(&app, Method::GET, path).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(
                header_of(&response, header::CONTENT_TYPE),
                Some("application/problem+json"),
                "{path}"
            );
        }
    }
    let _ = std::fs::remove_file(secret);
}

#[tokio::test]
async fn ac_in_06_a_write_is_refused() {
    let dir = Directory::new("write");
    let state = state(dir.files(fast()));
    for app in [router(state.clone()), agent_router(state.clone())] {
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            for path in [
                format!("/download/{SCRIPT}"),
                "/download/restic/new".to_owned(),
            ] {
                let response = send(&app, method.clone(), &path).await;
                assert_eq!(
                    response.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path}"
                );
            }
        }
    }
}

struct Server {
    addr: SocketAddr,
    state: AppState,
    _dir: Directory,
}

impl Server {
    async fn start(name: &str, limits: DownloadLimits) -> Self {
        let dir = Directory::new(name);
        let state = state(dir.files(limits));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let addr = listener.local_addr().expect("an address");
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self {
            addr,
            state,
            _dir: dir,
        }
    }

    /// Sends a request as `client` and reads the head of the answer only.
    async fn open(&self, client: &str, path: &str) -> (u16, String, TcpStream) {
        let mut stream = TcpStream::connect(self.addr).await.expect("a connection");
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: cp.test\r\nX-Forwarded-For: {client}\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("the request is sent");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.expect("a response head"));
        }
        let head = String::from_utf8(head).expect("a text head");
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|status| status.parse().ok())
            .expect("a status");
        (status, head.to_ascii_lowercase(), stream)
    }

    async fn package(&self, client: &str) -> (u16, String, TcpStream) {
        self.open(client, &format!("/download/{PACKAGE}")).await
    }

    async fn package_until_ok(&self, client: &str) -> TcpStream {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (status, _, stream) = self.package(client).await;
            if status == 200 {
                return stream;
            }
            assert!(Instant::now() < deadline, "the slot stays taken");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// So slow that a transfer holds its slot until its time limit.
fn slow(transfer_time: Duration) -> DownloadLimits {
    DownloadLimits {
        transfers: 3,
        transfers_per_client: 2,
        bytes_per_second: 64 * 1024,
        transfer_time,
    }
}

#[tokio::test]
async fn ac_in_14_a_download_above_the_limit_is_told_to_wait() {
    let server = Server::start("limit", slow(Duration::from_secs(60))).await;
    let mut running = Vec::new();
    for client in ["192.0.2.1", "192.0.2.1", "192.0.2.2"] {
        let (status, _, stream) = server.package(client).await;
        assert_eq!(status, 200);
        running.push(stream);
    }
    let (status, head, _) = server.package("192.0.2.1").await;
    assert_eq!(status, 429);
    assert!(head.contains("\r\nretry-after: 10\r\n"), "{head}");
    let (status, head, _) = server.package("192.0.2.3").await;
    assert_eq!(status, 503);
    assert!(head.contains("\r\nretry-after: 10\r\n"), "{head}");

    let (status, ..) = server
        .open("192.0.2.1", &format!("/download/{SCRIPT}"))
        .await;
    assert_eq!(status, 200, "an install script needs no slot");
    let (status, ..) = server.open("192.0.2.1", "/healthz").await;
    assert_eq!(status, 200);

    drop(running);
    server.package_until_ok("192.0.2.3").await;
}

#[tokio::test]
async fn ac_in_14_a_client_that_stops_reading_loses_its_slot() {
    let server = Server::start("stalled", slow(Duration::from_secs(1))).await;
    let mut stalled = Vec::new();
    for client in ["192.0.2.1", "192.0.2.2", "192.0.2.3"] {
        stalled.push(server.package(client).await.2);
    }
    assert_eq!(server.package("192.0.2.4").await.0, 503);
    server.package_until_ok("192.0.2.4").await;

    let mut rest = Vec::new();
    let _ = stalled[0].read_to_end(&mut rest).await;
    assert!(rest.len() < PACKAGE_SIZE, "the transfer is cut off");
}

#[tokio::test]
async fn ac_in_14_one_transfer_keeps_its_speed_limit() {
    let limits = DownloadLimits {
        bytes_per_second: 4 * 1024 * 1024,
        ..DownloadLimits::default()
    };
    let server = Server::start("speed", limits).await;
    let started = Instant::now();
    let (status, _, mut stream) = server.package("192.0.2.1").await;
    assert_eq!(status, 200);
    let mut body = Vec::new();
    stream.read_to_end(&mut body).await.expect("a body");
    assert!(body == package());
    assert!(started.elapsed() > Duration::from_millis(400));
}

#[tokio::test]
async fn ac_in_14_a_flood_of_addresses_leaves_the_count_empty() {
    let server = Server::start("flood", slow(Duration::from_millis(300))).await;
    for index in 0..200 {
        let _ = server.package(&format!("198.51.100.{index}")).await;
    }
    for _ in 0..3 {
        server.package_until_ok("192.0.2.9").await;
    }
}

#[tokio::test]
async fn ac_in_14_a_shutdown_stops_the_transfers() {
    let server = Server::start("shutdown", slow(Duration::from_secs(60))).await;
    let (_, _, mut stream) = server.package("192.0.2.1").await;
    server.state.host_files().close();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest))
        .await
        .expect("the transfer ends")
        .ok();
    assert!(rest.len() < PACKAGE_SIZE);
}
