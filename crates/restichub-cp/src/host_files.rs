//! The agent packages, the install scripts and the restic release that a host downloads from the
//! control plane (ADR-0057).
//!
//! Anyone can start a download, so the transfers of the large files share a fixed number of slots,
//! and each transfer has a speed limit and a time limit (FR-IN-12, T39). A small file stays in
//! memory and needs no slot: the install scripts must be reachable while the slots are in use.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::{any, get};
use tokio::fs::File;
use tokio::io::AsyncReadExt as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_stream::wrappers::ReceiverStream;

use crate::client_ip::ClientIp;
use crate::error::ApiError;
use crate::rate_limit::ip_key;
use crate::server::AppState;

const RESTIC_DIR: &str = "restic";

const SMALL_FILE: u64 = 64 * 1024;
const CHUNK: usize = 64 * 1024;
const RETRY_AFTER_SECS: u64 = 10;

/// The bounds of the transfers of the large files (FR-IN-12).
#[derive(Debug, Clone, Copy)]
pub struct DownloadLimits {
    pub transfers: usize,
    pub transfers_per_client: usize,
    /// The speed of one transfer. `transfers` times this value bounds the total.
    pub bytes_per_second: u32,
    pub transfer_time: Duration,
}

impl Default for DownloadLimits {
    fn default() -> Self {
        Self {
            transfers: 8,
            transfers_per_client: 4,
            bytes_per_second: 1024 * 1024,
            transfer_time: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Debug)]
enum HostFile {
    Small(Bytes),
    Large { path: PathBuf, size: u64 },
}

type Counts = Arc<Mutex<HashMap<String, usize>>>;

/// A request names an entry of a list that the start reads, so no request becomes a file path.
#[derive(Debug)]
pub struct HostFiles {
    files: HashMap<String, HostFile>,
    limits: DownloadLimits,
    slots: Arc<Semaphore>,
    by_client: Counts,
    closed: watch::Sender<bool>,
}

impl Default for HostFiles {
    fn default() -> Self {
        Self::new(HashMap::new(), DownloadLimits::default())
    }
}

impl HostFiles {
    fn new(files: HashMap<String, HostFile>, limits: DownloadLimits) -> Self {
        Self {
            files,
            limits,
            slots: Arc::new(Semaphore::new(limits.transfers)),
            by_client: Counts::default(),
            closed: watch::Sender::new(false),
        }
    }

    /// Lists the files of `dir` and of its directory `restic`.
    pub fn load(dir: &Path, limits: DownloadLimits) -> io::Result<Self> {
        let mut files = HashMap::new();
        list(dir, "", &mut files)?;
        list(&dir.join(RESTIC_DIR), &format!("{RESTIC_DIR}/"), &mut files)?;
        Ok(Self::new(files, limits))
    }

    /// Stops the running transfers, which would hold the graceful shutdown.
    pub fn close(&self) {
        self.closed.send_replace(true);
    }

    pub(crate) fn has_update(&self, os: &str, arch: &str) -> bool {
        let name = format!("agent-update-{os}-{arch}");
        self.files.contains_key(&name) && self.files.contains_key(&format!("{name}.sig"))
    }

    async fn serve(&self, name: &str, client: IpAddr) -> Result<Response, ApiError> {
        let (size, body) = match self.files.get(name) {
            None => return Err(ApiError::not_found()),
            Some(HostFile::Small(bytes)) => (bytes.len() as u64, Body::from(bytes.clone())),
            Some(HostFile::Large { path, size }) => {
                let slot = self.take_slot(client)?;
                let file = File::open(path).await.map_err(|error| {
                    ApiError::internal(format!("cannot open {}: {error}", path.display()))
                })?;
                (*size, self.transfer(file, slot))
            }
        };
        let mut response = Response::new(body);
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type(name)),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Ok(response)
    }

    fn take_slot(&self, client: IpAddr) -> Result<Slot, ApiError> {
        let key = ip_key(client);
        let mut by_client = self
            .by_client
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let running = by_client.get(&key).copied().unwrap_or_default();
        if running >= self.limits.transfers_per_client {
            return Err(ApiError::rate_limited(RETRY_AFTER_SECS));
        }
        let Ok(permit) = Arc::clone(&self.slots).try_acquire_owned() else {
            return Err(ApiError::busy(RETRY_AFTER_SECS));
        };
        by_client.insert(key.clone(), running + 1);
        Ok(Slot {
            by_client: Arc::clone(&self.by_client),
            key,
            _permit: permit,
        })
    }

    /// A task and not the body holds the slot: the server does not poll the body of a client that
    /// stopped reading, so the body could not see its own deadline.
    fn transfer(&self, file: File, slot: Slot) -> Body {
        let (tx, rx) = mpsc::channel(1);
        let mut closed = self.closed.subscribe();
        let limits = self.limits;
        tokio::spawn(async move {
            let _slot = slot;
            // A transfer that ends early breaks the announced length, so the client sees an error.
            tokio::select! {
                Ok(_) = closed.wait_for(|closed| *closed) => {}
                _ = tokio::time::timeout(
                    limits.transfer_time,
                    send_file(file, tx, limits.bytes_per_second),
                ) => {}
            }
        });
        Body::from_stream(ReceiverStream::new(rx))
    }
}

async fn send_file(mut file: File, tx: mpsc::Sender<io::Result<Vec<u8>>>, bytes_per_second: u32) {
    let pause = Duration::from_secs_f64(CHUNK as f64 / f64::from(bytes_per_second.max(1)));
    let mut tick = tokio::time::interval(pause);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let mut chunk = Vec::with_capacity(CHUNK);
        let read = (&mut file)
            .take(CHUNK as u64)
            .read_to_end(&mut chunk)
            .await
            .map(|_| chunk);
        match read {
            Ok(chunk) if chunk.is_empty() => return,
            read => {
                let failed = read.is_err();
                if tx.send(read).await.is_err() || failed {
                    return;
                }
            }
        }
    }
}

/// One running transfer of a client.
struct Slot {
    by_client: Counts,
    key: String,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut by_client = self
            .by_client
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(count) = by_client.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                by_client.remove(&self.key);
            }
        }
    }
}

fn list(dir: &Path, prefix: &str, files: &mut HashMap<String, HostFile>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        let name = entry.file_name();
        let (true, Some(name)) = (metadata.is_file(), name.to_str()) else {
            continue;
        };
        let file = if metadata.len() <= SMALL_FILE {
            HostFile::Small(std::fs::read(entry.path())?.into())
        } else {
            HostFile::Large {
                path: entry.path(),
                size: metadata.len(),
            }
        };
        files.insert(format!("{prefix}{name}"), file);
    }
    Ok(())
}

/// `Invoke-WebRequest` of Windows PowerShell 5.1 gives the text of a script only for a text type.
fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.') {
        Some((_, "gz" | "zip" | "bz2")) => "application/octet-stream",
        _ => "text/plain; charset=utf-8",
    }
}

#[utoipa::path(
    get,
    path = "/download/{file}",
    tags = ["hosts"],
    summary = "An agent package or an install script for a host.",
    params(("file" = String, Path, description = "The name of the file.")),
    responses(
        (status = 200, description = "The file.", content_type = "application/octet-stream"),
        (status = 404, description = "No such file.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Too many downloads from this address.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "Too many downloads.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub async fn download(
    State(state): State<AppState>,
    ClientIp(client): ClientIp,
    UrlPath(file): UrlPath<String>,
) -> Result<Response, ApiError> {
    state.host_files().serve(&file, client).await
}

#[utoipa::path(
    get,
    path = "/download/restic/{file}",
    tags = ["hosts"],
    summary = "A file of the signed restic release.",
    params(("file" = String, Path, description = "The name of the file.")),
    responses(
        (status = 200, description = "The file.", content_type = "application/octet-stream"),
        (status = 404, description = "No such file.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Too many downloads from this address.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "Too many downloads.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub async fn download_restic(
    State(state): State<AppState>,
    ClientIp(client): ClientIp,
    UrlPath(file): UrlPath<String>,
) -> Result<Response, ApiError> {
    let name = format!("{RESTIC_DIR}/{file}");
    state.host_files().serve(&name, client).await
}

/// The route table serves the same handlers on the web origin.
pub fn agent_listener_routes() -> Router<AppState> {
    // The gRPC fallback of the listener would answer HTTP 200.
    let missing = || async { ApiError::not_found() };
    Router::new().route("/download/", any(missing)).nest(
        "/download",
        Router::new()
            .route("/{file}", get(download))
            .route("/restic/{file}", get(download_restic))
            .fallback(missing),
    )
}
