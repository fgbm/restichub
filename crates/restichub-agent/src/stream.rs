//! The agent stream: the mTLS gRPC channel to the control plane (ADR-0026, ADR-0030, ADR-0033,
//! FR-ID-07, FR-ID-08, FR-PR-11).
//!
//! The agent opens one `AgentService.Connect` stream and keeps it open (FR-ID-07). The channel uses
//! mTLS: the client certificate is the stored leaf and its issuing CA, and the server is verified
//! only against the pinned installation root CA from the enrollment (ADR-0033); the system trust
//! store is never used. The endpoint must use `https` and must hold no userinfo.
//!
//! The agent answers each `Ping` with `Pong`, verifies each `SigningKeyUpdate` against the key ring
//! (ADR-0030) and answers with `KeyUpdateAck`. A dropped stream reconnects with exponential backoff
//! and full jitter, base 1 s and maximum 60 s (ADR-0026). The attempt grows unless the stream lived
//! at least one ping interval or answered a ping, so a server that closes at once is not hammered;
//! a stream that was working and then failed, such as on a control plane restart, resets it too.
//! An identity that the control plane refuses backs off at the maximum, and so does a protocol
//! version that the control plane refuses. A `SignedJob` is verified and run off this task
//! ([`crate::jobs`]), and a `CancelJob` stops the running job (FR-AG-10). The agent starts no job
//! on its own and holds no timer that starts one (ADR-0002).
//!
//! At two thirds of the certificate lifetime the agent asks for a new certificate over the open
//! stream ([`crate::rotation`], FR-ID-03). It stores the answer and keeps the stream on the old
//! certificate; the next connection uses the new one. A certificate that already expired cannot
//! rotate: the agent logs that it must register again.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hyper::Uri;
use restichub_proto::agent::v1::{
    AgentHello, AgentMessage, CertificateInstalled, CertificateRejectReason,
    CertificateSigningRequest, ControlMessage, KeyUpdateAck, Ping, Pong, ScriptInterpreter,
    ServerScriptsState, SigningKeyUpdate, VersionRejectReason, agent_message,
    agent_service_client::AgentServiceClient, control_message,
};
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity};

use crate::identity::{IdentityReplaced, StoredIdentity};
use crate::jobs::Jobs;
use crate::keys::{Applied, KeyState};
use crate::rotation::{self, PendingRotation};

/// The lower bound of the reconnect delay (ADR-0026).
pub const BACKOFF_BASE: Duration = Duration::from_secs(1);

/// The upper bound of the reconnect delay (ADR-0026).
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// The buffer of the messages that the agent sends to the control plane.
const OUTBOUND: usize = 16;

/// Reconnect delay with full jitter (ADR-0026, FR-ID-08).
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
    /// Fixed jitter for a deterministic test; `None` draws from the entropy source.
    pub fraction: Option<f64>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: BACKOFF_BASE,
            max: BACKOFF_MAX,
            fraction: None,
        }
    }
}

impl Backoff {
    /// The capped exponential value of one attempt (ADR-0026).
    fn cap(&self, attempt: u32) -> Duration {
        let shift = attempt.min(6);
        self.base.saturating_mul(1u32 << shift).min(self.max)
    }

    /// A wait of full jitter between zero and the capped exponential value (ADR-0026).
    #[must_use]
    pub fn delay(&self, attempt: u32) -> Duration {
        self.cap(attempt)
            .mul_f64(self.fraction.unwrap_or_else(random_fraction))
    }
}

/// A value in `[0, 1)` from the system entropy source. A failed read gives a fixed 0.5, so a
/// reconnect always waits a defined fraction of the cap (ADR-0026).
fn random_fraction() -> f64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(bytes) as f64) / (u64::MAX as f64)
}

/// The time budget of the connection and the heartbeat (FR-ID-07, FR-ID-08).
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// The interval between the heartbeat messages of the control plane (FR-ID-07).
    pub ping: Duration,
    /// The time budget of the TCP connect and, separately, of the TLS handshake.
    pub connect: Duration,
    /// How often the client pings over HTTP/2.
    pub keepalive_interval: Duration,
    /// How long the client waits for the HTTP/2 ping answer.
    pub keepalive_timeout: Duration,
    /// Idle time before the first probe of a silent connection.
    pub tcp_keepalive: Duration,
    /// The longest wait before the agent asks again after the control plane refused a rotation
    /// request or did not answer it. A short certificate lifetime shortens it (FR-ID-03).
    pub rotation_retry: Duration,
    /// The upper bound of a random delay before a request that is already due when the stream
    /// opens, so reconnects do not ask for a certificate each time (FR-ID-03).
    pub rotation_jitter: Duration,
    /// The clock that places the rotation at two thirds of the certificate lifetime. A test
    /// replaces it (FR-ID-03).
    pub now: fn() -> OffsetDateTime,
}

impl Timeouts {
    /// The inbound idle limit: three ping intervals without a message closes the stream (FR-ID-07).
    #[must_use]
    pub fn idle(&self) -> Duration {
        self.ping.saturating_mul(3)
    }
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(30),
            connect: Duration::from_secs(10),
            keepalive_interval: Duration::from_secs(30),
            keepalive_timeout: Duration::from_secs(20),
            tcp_keepalive: Duration::from_secs(60),
            // Longer than the cooldown of the control plane (10 minutes), so a retry is not refused.
            rotation_retry: Duration::from_secs(660),
            rotation_jitter: Duration::from_secs(60),
            now: OffsetDateTime::now_utc,
        }
    }
}

/// The reconnect and timeout parameters of the connect loop.
#[derive(Debug, Clone, Copy, Default)]
pub struct StreamOptions {
    pub backoff: Backoff,
    pub timeouts: Timeouts,
}

/// Why one connection attempt ended (FR-ID-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disconnect {
    /// The stream ended. `healthy` is true when it lived at least one ping interval or answered a
    /// ping, so the reconnect attempt resets (FR-ID-08).
    Closed { healthy: bool },
    /// The control plane refused the identity: the agent is revoked or unknown. Back off at the
    /// maximum (FR-ID-04).
    Refused,
    /// The control plane refused the protocol version of the agent (FR-PR-09). Back off at the
    /// maximum: only an update of the agent or of the control plane helps.
    Incompatible,
    /// A registration stored the identity of another agent (FR-ID-03).
    Replaced,
}

/// Runs the connect loop with the operating system shutdown signal (FR-AG-01, FR-ID-08).
///
/// The systemd unit sends SIGTERM and the Windows service sends a stop control; both reach the
/// blocking `shutdown` channel, so the loop stops gracefully. A stop also cancels the running jobs
/// the way a cancel does, so restic removes its repository lock before the process ends (FR-AG-10,
/// AC-AG-06).
///
/// # Errors
///
/// Returns an error when the signal handler cannot be installed.
pub async fn serve(
    identity: &StoredIdentity,
    dir: &Path,
    keys: &mut KeyState,
    restic_version: &str,
    jobs: &Jobs,
    shutdown: Option<Receiver<()>>,
) -> Result<()> {
    let (stop_tx, mut stop_rx) = watch::channel(false);
    spawn_shutdown(shutdown, stop_tx)?;
    let result = run(
        identity,
        dir,
        keys,
        restic_version,
        jobs,
        StreamOptions::default(),
        &mut stop_rx,
    )
    .await;
    if *stop_rx.borrow() {
        jobs.stop_running(crate::jobs::STOP_DRAIN).await;
    }
    result
}

/// Bridges the blocking shutdown channel to the async stop signal.
fn spawn_shutdown(shutdown: Option<Receiver<()>>, stop: watch::Sender<bool>) -> Result<()> {
    let receiver = match shutdown {
        Some(receiver) => receiver,
        None => {
            let (sender, receiver) = std::sync::mpsc::channel();
            ctrlc::set_handler(move || {
                let _ = sender.send(());
            })
            .context("cannot install the signal handler")?;
            receiver
        }
    };
    std::thread::spawn(move || {
        if receiver.recv().is_ok() {
            tracing::info!("the agent stops: a stop signal arrived");
        }
        let _ = stop.send(true);
    });
    Ok(())
}

/// Keeps the agent connected until `stop` becomes true (FR-ID-07, FR-ID-08).
///
/// # Errors
///
/// Returns [`IdentityReplaced::Agent`] when a registration stored the identity of another agent,
/// so the service starts again with it, and [`crate::commands::UnsafeIdentity`] (Windows:
/// `ExposedWhileRunning`) when another account could change the identity that a reconnect
/// loads. A failed connection is retried.
pub async fn run(
    identity: &StoredIdentity,
    dir: &Path,
    keys: &mut KeyState,
    restic_version: &str,
    jobs: &Jobs,
    options: StreamOptions,
    stop: &mut watch::Receiver<bool>,
) -> Result<()> {
    let mut attempt = 0_u32;
    let mut rotated: Option<StoredIdentity> = None;
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        let active = rotated.as_ref().unwrap_or(identity);
        warn_when_expired(active, options.timeouts.now);
        let cp_url = active.cp_url.as_str();
        let (refused, healthy) = match connect_once(
            active,
            dir,
            keys,
            restic_version,
            jobs,
            options.timeouts,
            stop,
        )
        .await
        {
            Ok(Disconnect::Refused) => {
                tracing::warn!(
                    agent_id = %identity.agent_id,
                    "the control plane refused the agent identity; check that the agent is enrolled and not revoked"
                );
                crate::connection::record_failure(
                    dir,
                    cp_url,
                    "the control plane refused the agent identity; check that the agent is enrolled and not revoked",
                );
                (true, false)
            }
            // The stream already logged the reason (FR-PR-09).
            Ok(Disconnect::Incompatible) => {
                crate::connection::record_failure(
                    dir,
                    cp_url,
                    "the control plane refused the protocol version of the agent; update the agent or the control plane",
                );
                (true, false)
            }
            Ok(Disconnect::Closed { healthy }) => {
                crate::connection::record_closed(dir, cp_url);
                (false, healthy)
            }
            // The service manager starts the agent again, and the new process loads the new
            // identity. A clean exit or exit code 78 would keep it stopped.
            Ok(Disconnect::Replaced) => {
                tracing::error!(
                    agent_id = %identity.agent_id,
                    "a registration stored the identity of another agent; the agent stops so that the service starts again with it"
                );
                return Err(IdentityReplaced::Agent.into());
            }
            Err(error) => {
                tracing::warn!(agent_id = %identity.agent_id, %error, "the agent stream stopped");
                crate::connection::record_failure(dir, cp_url, &format!("{error:#}"));
                (false, false)
            }
        };
        match after_stream(dir, rotated.as_ref().unwrap_or(identity), stop).await? {
            AfterStream::Stop => return Ok(()),
            AfterStream::Reconnect(Some(fresh)) => rotated = Some(*fresh),
            AfterStream::Reconnect(None) => {}
        }
        let delay = if refused {
            options.backoff.max
        } else {
            options.backoff.delay(attempt)
        };
        attempt = if refused {
            attempt.saturating_add(1)
        } else {
            next_attempt(attempt, healthy)
        };
        let current = rotated.as_ref().unwrap_or(identity);
        tokio::select! {
            waited = wait_before_retry(dir, current, delay, refused) => waited?,
            result = stop.changed() => {
                if result.is_err() || *stop.borrow() {
                    return Ok(());
                }
            }
        }
    }
}

enum AfterStream {
    Stop,
    /// Connect again, with the identity that a rotation stored during the stream if there is one.
    Reconnect(Option<Box<StoredIdentity>>),
}

/// A stop comes before the identity check, so a stopping service reports no refusal.
async fn after_stream(
    dir: &Path,
    active: &StoredIdentity,
    stop: &watch::Receiver<bool>,
) -> Result<AfterStream> {
    if *stop.borrow() {
        return Ok(AfterStream::Stop);
    }
    Ok(AfterStream::Reconnect(
        fresher_identity(dir, active).await?.map(Box::new),
    ))
}

/// How often a refused agent looks for an identity that a registration stored in the meantime.
const IDENTITY_POLL: Duration = Duration::from_secs(2);

/// Sleeps for `delay`. After a refusal it also ends early when the identity file holds a newer
/// certificate: the control plane closes the stream of a re-registered host before the register
/// command has stored the new identity (FR-ID-10).
async fn wait_before_retry(
    dir: &Path,
    current: &StoredIdentity,
    delay: Duration,
    refused: bool,
) -> Result<()> {
    if !refused {
        tokio::time::sleep(delay).await;
        return Ok(());
    }
    let mut waited = Duration::ZERO;
    while waited < delay {
        let step = IDENTITY_POLL.min(delay - waited);
        tokio::time::sleep(step).await;
        waited += step;
        if fresher_identity(dir, current).await?.is_some() {
            return Ok(());
        }
    }
    Ok(())
}

/// Reads the identity that a rotation stored, when it holds a newer certificate of the same agent
/// (FR-ID-03).
///
/// # Errors
///
/// Returns [`crate::commands::UnsafeIdentity`] when another account could change the identity, so
/// the service stops with the exit code 78 (T20). On Windows it returns [`ExposedWhileRunning`]
/// instead. A file that a save is writing only waits.
async fn fresher_identity(dir: &Path, active: &StoredIdentity) -> Result<Option<StoredIdentity>> {
    if !StoredIdentity::exists(dir) {
        return Ok(None);
    }
    let stored = match load_off_runtime(dir).await {
        Ok(stored) => stored,
        #[cfg(windows)]
        Err(error) if crate::commands::needs_administrator(&error) => {
            let exposed = ExposedWhileRunning {
                cause: format!("{error:#}"),
            };
            tracing::error!("{exposed}");
            return Err(exposed.into());
        }
        #[cfg(not(windows))]
        Err(error) if crate::commands::needs_administrator(&error) => {
            tracing::error!("{error:#}");
            return Err(error);
        }
        Err(_) => return Ok(None),
    };
    let same_agent = stored.agent_id == active.agent_id && stored.tenant_id == active.tenant_id;
    let newer = match (stored.certificate_expiry(), active.certificate_expiry()) {
        (Ok(stored), Ok(active)) => stored > active,
        _ => false,
    };
    Ok((same_agent && newer).then_some(stored))
}

/// Another account got an access to the identity while the service ran (ADR-0049, T20).
///
/// The service manager restarts the service after this error, and the start removes the entry of
/// a local administrator or stops with the exit code 78. The exit code 78 here would keep the
/// service stopped, and the heal would not run until the next boot.
#[cfg(windows)]
#[derive(Debug)]
pub struct ExposedWhileRunning {
    cause: String,
}

#[cfg(windows)]
impl std::fmt::Display for ExposedWhileRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the agent stops so that the service starts again and checks its folders: {}",
            self.cause
        )
    }
}

#[cfg(windows)]
impl std::error::Error for ExposedWhileRunning {}

/// Logs that an expired certificate cannot connect (FR-ID-03). The rotation needs a valid
/// certificate, so the agent has to register again.
fn warn_when_expired(identity: &StoredIdentity, now: fn() -> OffsetDateTime) {
    if let Ok(expiry) = identity.certificate_expiry()
        && expiry <= now()
    {
        tracing::error!(
            agent_id = %identity.agent_id,
            %expiry,
            "the agent certificate is expired and cannot rotate; register the agent again with a new enrollment token"
        );
    }
}

/// How the reconnect counter moves after one stream ends. A healthy stream resets it; a stream
/// that closed at once or failed grows it (FR-ID-08).
fn next_attempt(attempt: u32, healthy: bool) -> u32 {
    if healthy {
        0
    } else {
        attempt.saturating_add(1)
    }
}

/// Opens one stream and serves the control messages until it ends (FR-ID-07, FR-PR-11).
///
/// A transport failure after the stream opened ends the attempt with [`Disconnect::Closed`], so a
/// healthy stream that a control plane restart dropped resets the reconnect attempt (FR-ID-08).
///
/// # Errors
///
/// Returns an error only when the channel cannot be built or the first message cannot be sent. A
/// refusal of the identity is `Ok(Disconnect::Refused)`, not an error.
pub async fn connect_once(
    identity: &StoredIdentity,
    dir: &Path,
    keys: &mut KeyState,
    restic_version: &str,
    jobs: &Jobs,
    timeouts: Timeouts,
    stop: &mut watch::Receiver<bool>,
) -> Result<Disconnect> {
    let channel = tokio::select! {
        channel = channel(identity, timeouts) => channel?,
        Ok(_) = stop.wait_for(|stopped| *stopped) => return Ok(Disconnect::Closed { healthy: false }),
    };
    let mut client = AgentServiceClient::new(channel)
        .max_decoding_message_size(restichub_proto::MAX_MESSAGE_BYTES)
        .max_encoding_message_size(restichub_proto::MAX_MESSAGE_BYTES);
    let (tx, rx) = mpsc::channel::<AgentMessage>(OUTBOUND);
    let response = match client.connect(ReceiverStream::new(rx)).await {
        Ok(response) => response,
        Err(status) if refused(status.code()) => return Ok(Disconnect::Refused),
        Err(status) => return Err(anyhow::anyhow!("the stream did not open: {status}")),
    };
    let mut inbound = response.into_inner();
    send_hello(
        &tx,
        restic_version,
        jobs.restore_roots(),
        jobs.held_job_ids(),
        jobs.script_report().await,
    )
    .await?;
    // The results go through this stream now, and a result that a dropped stream lost reaches the
    // control plane (ADR-0020).
    jobs.attach(&tx);
    jobs.send_stored_results().await;
    let started = tokio::time::Instant::now();
    let mut pinged = false;
    let mut upkeep = Upkeep::new(identity, timeouts);
    loop {
        let received = tokio::select! {
            received = tokio::time::timeout(timeouts.idle(), inbound.message()) => received,
            () = &mut upkeep.timer, if upkeep.armed => {
                upkeep.request(&tx, timeouts).await;
                continue;
            }
            result = stop.changed() => {
                if result.is_err() || *stop.borrow() {
                    return Ok(Disconnect::Closed { healthy: pinged || started.elapsed() >= timeouts.ping });
                }
                continue;
            }
        };
        let message = match received {
            Ok(Ok(message)) => message,
            // An error after the stream opened is the transport failure of a stream that was
            // working: a control plane restart or a deploy. A stream that lived one ping interval or
            // answered a ping is healthy, so the reconnect attempt resets (FR-ID-08).
            Ok(Err(status)) => {
                tracing::warn!(%status, "the agent stream failed");
                return Ok(Disconnect::Closed {
                    healthy: pinged || started.elapsed() >= timeouts.ping,
                });
            }
            // No message for three ping intervals: the control plane is silent, so reconnect
            // (FR-ID-07).
            Err(_) => {
                tracing::warn!("the control plane sent no message for three ping intervals");
                return Ok(Disconnect::Closed { healthy: false });
            }
        };
        let Some(message) = message else {
            return Ok(Disconnect::Closed {
                healthy: pinged || started.elapsed() >= timeouts.ping,
            });
        };
        if matches!(message.payload, Some(control_message::Payload::Ping(_))) {
            pinged = true;
        }
        match handle_control(
            identity,
            keys,
            dir,
            jobs,
            &tx,
            &mut upkeep,
            timeouts,
            message,
        )
        .await
        {
            Ok(Handled::Go) => {}
            Ok(Handled::Stop(disconnect)) => return Ok(disconnect),
            Err(error) => {
                tracing::warn!(%error, "the agent stream stopped");
                return Ok(Disconnect::Closed {
                    healthy: pinged || started.elapsed() >= timeouts.ping,
                });
            }
        }
    }
}

/// What the stream does after one control message.
enum Handled {
    Go,
    Stop(Disconnect),
}

/// The certificate rotation state of one connection (FR-ID-03).
struct Upkeep {
    /// The not-before and not-after times of the newest certificate. A rotation moves them, so the
    /// next request comes at two thirds of the new lifetime.
    validity: Option<(OffsetDateTime, OffsetDateTime)>,
    /// The certificate on disk that the next rotation replaces.
    certificate_der: Vec<u8>,
    pending: Option<PendingRotation>,
    timer: std::pin::Pin<Box<tokio::time::Sleep>>,
    armed: bool,
    reported_update: Option<String>,
}

impl Upkeep {
    fn new(identity: &StoredIdentity, timeouts: Timeouts) -> Self {
        let validity = match identity.certificate_validity() {
            Ok(validity) => Some(validity),
            Err(error) => {
                tracing::warn!(%error, "cannot read the certificate validity; the agent does not rotate");
                None
            }
        };
        let mut upkeep = Self {
            validity,
            certificate_der: identity.certificate_der.clone(),
            pending: None,
            timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
            armed: false,
            reported_update: None,
        };
        upkeep.arm_at_due(timeouts);
        upkeep
    }

    /// Waits until two thirds of the lifetime have passed.
    fn arm_at_due(&mut self, timeouts: Timeouts) {
        let Some((not_before, not_after)) = self.validity else {
            self.armed = false;
            return;
        };
        let wait: Duration = (rotation::rotation_due(not_before, not_after) - (timeouts.now)())
            .try_into()
            .unwrap_or(Duration::ZERO);
        let wait = if wait.is_zero() {
            jitter_below(timeouts.rotation_jitter)
        } else {
            wait
        };
        self.timer
            .as_mut()
            .reset(tokio::time::Instant::now() + wait);
        self.armed = true;
    }

    /// Waits for the retry interval after a refusal or a failure.
    fn arm_retry(&mut self, timeouts: Timeouts) {
        self.pending = None;
        self.timer
            .as_mut()
            .reset(tokio::time::Instant::now() + retry_pause(self.validity, timeouts));
        self.armed = true;
    }

    /// Sends the certificate signing request with a new key pair (FR-ID-03).
    async fn request(&mut self, tx: &mpsc::Sender<AgentMessage>, timeouts: Timeouts) {
        match rotation::begin() {
            Ok((pending, csr_der)) => {
                let message = AgentMessage {
                    payload: Some(agent_message::Payload::CertificateSigningRequest(
                        CertificateSigningRequest { csr_der },
                    )),
                };
                if tx.send(message).await.is_ok() {
                    tracing::info!("the agent asked for a new certificate");
                    self.pending = Some(pending);
                    // No answer within the retry interval means the request or the answer got lost.
                    self.arm_retry_keep_pending(timeouts);
                    return;
                }
                self.arm_retry(timeouts);
            }
            Err(error) => {
                tracing::warn!(%error, "cannot prepare the certificate request");
                self.arm_retry(timeouts);
            }
        }
    }

    fn arm_retry_keep_pending(&mut self, timeouts: Timeouts) {
        self.timer
            .as_mut()
            .reset(tokio::time::Instant::now() + retry_pause(self.validity, timeouts));
        self.armed = true;
    }
}

/// The wait before the next rotation request. A quarter of the lifetime and one minute bound it,
/// so a lost answer leaves time for a retry before a short-lived certificate expires (FR-ID-03).
fn retry_pause(validity: Option<(OffsetDateTime, OffsetDateTime)>, timeouts: Timeouts) -> Duration {
    let Some((not_before, not_after)) = validity else {
        return timeouts.rotation_retry;
    };
    let lifetime: Duration = (not_after - not_before)
        .try_into()
        .unwrap_or(Duration::ZERO);
    timeouts
        .rotation_retry
        .min(lifetime / 4 + Duration::from_secs(60))
}

/// A random duration below `max`. Zero when `max` is zero or the random source fails.
fn jitter_below(max: Duration) -> Duration {
    let millis = u64::try_from(max.as_millis()).unwrap_or(u64::MAX);
    let mut bytes = [0_u8; 8];
    if millis == 0 || getrandom::fill(&mut bytes).is_err() {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::from_le_bytes(bytes) % millis)
}

/// Matches the status codes of a revoked or an unknown agent (FR-ID-04).
fn refused(code: tonic::Code) -> bool {
    matches!(
        code,
        tonic::Code::Unauthenticated | tonic::Code::PermissionDenied
    )
}

/// Serves one control message from the control plane (FR-ID-07, FR-PR-03, FR-PR-11, FR-AG-10).
///
/// The identity comes from the certificate, never from a message (FR-PR-08). A signed job is
/// verified with the key ring and run off this task; a cancellation stops the running job.
#[allow(clippy::too_many_arguments)]
async fn handle_control(
    identity: &StoredIdentity,
    keys: &mut KeyState,
    dir: &Path,
    jobs: &Jobs,
    tx: &mpsc::Sender<AgentMessage>,
    upkeep: &mut Upkeep,
    timeouts: Timeouts,
    message: ControlMessage,
) -> Result<Handled> {
    match message.payload {
        Some(control_message::Payload::ServerHello(hello)) => {
            tracing::info!(
                major = hello.protocol_version_major,
                minor = hello.protocol_version_minor,
                control_plane_version = %hello.control_plane_version,
                "the control plane greeted the agent"
            );
            // Only the greeting proves that the control plane accepts the protocol version, so
            // `register` does not report a connection before it (FR-IN-07).
            crate::connection::record_connected(dir, &identity.cp_url);
            crate::update::report(dir, tx, &mut upkeep.reported_update).await;
            // A control plane that lists the capability acknowledges log chunks, so the agent
            // keeps the log in its spool until the acknowledgement (FR-LG-07). The drain task
            // sends it, so this loop never waits for the log.
            jobs.greeted(
                restichub_proto::AgentCapability::LogAckV1.is_listed(&hello.accepted_capabilities),
            );
        }
        Some(control_message::Payload::LogAck(ack)) => jobs.log_ack(&ack),
        Some(control_message::Payload::VersionRejected(rejected)) => {
            let reason = VersionRejectReason::try_from(rejected.reason).unwrap_or_default();
            tracing::error!(
                ?reason,
                agent_major = restichub_proto::PROTOCOL_VERSION_MAJOR,
                agent_minor = restichub_proto::PROTOCOL_VERSION_MINOR,
                control_plane_major = rejected.server_protocol_version_major,
                control_plane_minor = rejected.server_protocol_version_minor,
                minimum_minor = rejected.minimum_protocol_version_minor,
                "the control plane does not accept the protocol version of this agent; update the agent or the control plane so that both speak the same major version"
            );
            return Ok(Handled::Stop(Disconnect::Incompatible));
        }
        Some(control_message::Payload::Ping(ping)) => {
            let _ = tx.send(pong(&ping)).await;
            crate::update::report(dir, tx, &mut upkeep.reported_update).await;
        }
        Some(control_message::Payload::AgentUpdate(signed)) => {
            if let Err(error) =
                crate::update::accept(dir, identity, keys.ring(), &signed, jobs, tx).await
            {
                tracing::warn!(%error, "the agent refused an update");
            }
        }
        Some(control_message::Payload::SignedJob(signed)) => {
            jobs.handle(signed, keys.ring(), &identity.agent_id, &identity.tenant_id)
                .await;
        }
        Some(control_message::Payload::CancelJob(cancel)) => {
            jobs.cancel(&cancel.job_id);
        }
        Some(control_message::Payload::SigningKeyUpdate(update)) => match keys.apply(&update) {
            Ok(Applied::Changed) => {
                // The chain is durable before the acknowledgement (ADR-0030). A write error keeps
                // the stream and the in-memory ring, but the agent does not acknowledge the update,
                // so the control plane keeps the old key until a later attempt persists the chain.
                match keys.persist(dir) {
                    Ok(()) => {
                        let _ = tx.send(ack(&update)).await;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "cannot write the job signing key chain; the agent does not acknowledge the update"
                        );
                    }
                }
            }
            Ok(Applied::Unchanged) => {
                // The ring already holds the key and the revocations; the chain file is unchanged.
                let _ = tx.send(ack(&update)).await;
            }
            Ok(Applied::Skipped) => {
                tracing::debug!(
                    signer = %update.signer_key_id,
                    "a key update step of an earlier rotation arrived; the agent already applied it"
                );
            }
            Err(error) => {
                tracing::warn!(%error, "the signing key update was refused");
            }
        },
        Some(control_message::Payload::CertificateIssued(issued)) => {
            let Some(pending) = upkeep.pending.take() else {
                tracing::warn!("a certificate arrived without a request; the agent ignores it");
                return Ok(Handled::Go);
            };
            let now = (timeouts.now)();
            match install(
                identity,
                dir,
                &upkeep.certificate_der,
                &pending,
                &issued,
                now,
            )
            .await
            {
                Ok(serial) => {
                    upkeep.certificate_der.clone_from(&issued.certificate_der);
                    tracing::info!(
                        "the agent stored a rotated certificate; the next connection uses it"
                    );
                    let _ = tx
                        .send(AgentMessage {
                            payload: Some(agent_message::Payload::CertificateInstalled(
                                CertificateInstalled {
                                    certificate_serial: serial,
                                },
                            )),
                        })
                        .await;
                    upkeep.validity = load_off_runtime(dir)
                        .await
                        .and_then(|stored| stored.certificate_validity())
                        .ok();
                    upkeep.arm_at_due(timeouts);
                }
                Err(error) => match error.downcast_ref::<IdentityReplaced>() {
                    Some(IdentityReplaced::Agent) => {
                        return Ok(Handled::Stop(Disconnect::Replaced));
                    }
                    Some(IdentityReplaced::Certificate) => {
                        tracing::warn!(
                            %error,
                            "the agent dropped the rotated certificate; the next connection uses the stored one"
                        );
                        return Ok(Handled::Stop(Disconnect::Closed { healthy: false }));
                    }
                    None => {
                        tracing::warn!(%error, "the agent refused the rotated certificate");
                        upkeep.arm_retry(timeouts);
                    }
                },
            }
        }
        Some(control_message::Payload::CertificateRejected(rejected)) => {
            let reason = CertificateRejectReason::try_from(rejected.reason).unwrap_or_default();
            tracing::warn!(?reason, "the control plane refused the certificate request");
            upkeep.arm_retry(timeouts);
        }
        None => {}
    }
    Ok(Handled::Go)
}

/// Checks the issued certificate and stores it (FR-ID-03). Returns the serial for the
/// confirmation.
async fn install(
    identity: &StoredIdentity,
    dir: &Path,
    replaced_der: &[u8],
    pending: &PendingRotation,
    issued: &restichub_proto::agent::v1::CertificateIssued,
    now: OffsetDateTime,
) -> Result<Vec<u8>> {
    let rotated = rotation::accept(identity, pending, issued, now)?;
    let dir = dir.to_path_buf();
    let agent_id = identity.agent_id.clone();
    let replaced_der = replaced_der.to_vec();
    // The identity lock can wait for up to a minute.
    let rotated = tokio::task::spawn_blocking(move || {
        StoredIdentity::install_rotation(&dir, &agent_id, &replaced_der, &rotated).map(|()| rotated)
    })
    .await??;
    rotation::serial_of(&rotated.certificate_der)
}

/// The identity lock can wait for up to a minute, so the load leaves the runtime worker free.
///
/// Another account can change the files after the start check, so every load checks again (T20).
async fn load_off_runtime(dir: &Path) -> Result<StoredIdentity> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        crate::commands::check_identity(&dir)?;
        StoredIdentity::load(&dir)
    })
    .await?
}

/// Answers a heartbeat with the echoed nonce (FR-ID-07).
#[must_use]
pub fn pong(ping: &Ping) -> AgentMessage {
    AgentMessage {
        payload: Some(agent_message::Payload::Pong(Pong { nonce: ping.nonce })),
    }
}

/// The acknowledgement of one accepted key update (FR-PR-11).
fn ack(update: &SigningKeyUpdate) -> AgentMessage {
    AgentMessage {
        payload: Some(agent_message::Payload::KeyUpdateAck(KeyUpdateAck {
            key_id: update.signer_key_id.clone(),
        })),
    }
}

/// Builds the mTLS connection to the listener (ADR-0026, ADR-0033).
///
/// The client certificate is the stored leaf and its issuing CA. The server is verified only against
/// the pinned installation root CA from the enrollment, never the system trust store.
async fn channel(identity: &StoredIdentity, timeouts: Timeouts) -> Result<Channel> {
    let endpoint = identity
        .grpc_endpoint
        .as_deref()
        .context("the identity holds no gRPC endpoint")?;
    let uri: Uri = endpoint
        .parse()
        .context("the gRPC endpoint is not a valid URL")?;
    let host = endpoint_host(&uri)?;
    let root = identity
        .ca_chain_der
        .last()
        .context("the identity holds no root CA")?;
    let tls = ClientTlsConfig::new()
        .ca_certificate(Certificate::from_pem(crate::pem::encode(
            "CERTIFICATE",
            root,
        )))
        .identity(Identity::from_pem(
            client_chain_pem(identity),
            identity.key_pem.clone(),
        ))
        .domain_name(host)
        // The connect timeout bounds only the TCP connect. A control plane that cannot accept
        // leaves the connection in the listen backlog, where the TCP connect succeeds.
        .timeout(timeouts.connect);
    let channel = Endpoint::from_shared(endpoint.to_owned())
        .context("the gRPC endpoint is not a valid URL")?
        .tls_config(tls)
        .context("cannot build the client TLS configuration")?
        .connect_timeout(timeouts.connect)
        .http2_keep_alive_interval(timeouts.keepalive_interval)
        .keep_alive_timeout(timeouts.keepalive_timeout)
        .tcp_keepalive(Some(timeouts.tcp_keepalive))
        .tcp_nodelay(true)
        .connect()
        .await
        .context("cannot connect to the control plane")?;
    Ok(channel)
}

/// The stored leaf and its issuers in PEM, without the pinned root.
fn client_chain_pem(identity: &StoredIdentity) -> String {
    let mut pem = crate::pem::encode("CERTIFICATE", &identity.certificate_der);
    let issuing = identity.ca_chain_der.len().saturating_sub(1);
    for der in &identity.ca_chain_der[..issuing] {
        pem.push_str(&crate::pem::encode("CERTIFICATE", der));
    }
    pem
}

/// The server name of an `https` URL. A non-`https` scheme and a userinfo are refused (ADR-0033).
///
/// # Errors
///
/// Returns an error when the scheme is not `https`, when the authority holds a userinfo, or when
/// the host is absent.
fn endpoint_host(uri: &Uri) -> Result<String> {
    if uri.scheme_str() != Some("https") {
        bail!("the gRPC endpoint must use the `https` scheme");
    }
    let authority = uri.authority().context("the gRPC endpoint holds no host")?;
    if authority.as_str().contains('@') {
        bail!("the gRPC endpoint must not hold a userinfo");
    }
    let host = authority.host();
    let host = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty() {
        bail!("the gRPC endpoint holds no host");
    }
    Ok(host.to_owned())
}

/// Sends the first message of the agent: the identity and the capabilities (FR-PR-09).
async fn send_hello(
    tx: &mpsc::Sender<AgentMessage>,
    restic_version: &str,
    restore_roots: Vec<String>,
    held_job_ids: Vec<String>,
    (server_scripts_state, script_interpreters): (ServerScriptsState, Vec<ScriptInterpreter>),
) -> Result<()> {
    let hello = AgentMessage {
        payload: Some(agent_message::Payload::AgentHello(AgentHello {
            protocol_version_major: restichub_proto::PROTOCOL_VERSION_MAJOR,
            protocol_version_minor: restichub_proto::PROTOCOL_VERSION_MINOR,
            agent_version: restichub_common::BUILD_VERSION.to_owned(),
            restic_version: restic_version.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            capabilities: restichub_proto::AgentCapability::ALL
                .iter()
                .filter(|capability| {
                    **capability != restichub_proto::AgentCapability::AgentUpdateV1
                        || crate::update::available()
                })
                .map(|capability| capability.as_str().to_owned())
                .collect(),
            restore_roots,
            held_job_ids,
            server_scripts_state: server_scripts_state as i32,
            script_interpreters: script_interpreters
                .into_iter()
                .map(|kind| kind as i32)
                .collect(),
            ..AgentHello::default()
        })),
    };
    tx.send(hello).await.context("cannot send AgentHello")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::{
        Backoff, Timeouts, endpoint_host, jitter_below, next_attempt, pong, refused, retry_pause,
        send_hello,
    };
    use crate::rotation::rotation_due;
    use restichub_proto::agent::v1::{Ping, ServerScriptsState, agent_message};
    use std::time::Duration;
    use time::OffsetDateTime;

    #[test]
    fn m2_a_stream_that_closes_at_once_grows_the_delay() {
        let backoff = Backoff::default();
        let mut attempt = 0;
        for _ in 0..5 {
            // A stream that closed at once is not healthy, so the attempt grows.
            attempt = next_attempt(attempt, false);
        }
        assert_eq!(attempt, 5);
        assert!(backoff.cap(attempt) > backoff.cap(0));
        // Reset the attempt when the stream was healthy.
        assert_eq!(next_attempt(attempt, true), 0);
    }

    #[test]
    fn fr_id_03_the_rotation_jitter_stays_below_its_bound() {
        assert_eq!(jitter_below(Duration::ZERO), Duration::ZERO);
        let max = Duration::from_secs(60);
        for _ in 0..50 {
            assert!(jitter_below(max) < max);
        }
    }

    #[test]
    fn fr_id_03_the_retry_after_a_lost_answer_lands_by_the_expiry_of_a_short_certificate() {
        let not_before = OffsetDateTime::UNIX_EPOCH;
        let not_after = not_before + time::Duration::minutes(12);
        let timeouts = Timeouts::default();

        let pause = retry_pause(Some((not_before, not_after)), timeouts);

        assert_eq!(pause, Duration::from_secs(4 * 60));
        let retry_at =
            rotation_due(not_before, not_after) + time::Duration::try_from(pause).expect("a pause");
        assert!(retry_at <= not_after);
        // The cap holds for a long lifetime and when the validity is unknown.
        let long = not_before + time::Duration::days(30);
        assert_eq!(
            retry_pause(Some((not_before, long)), timeouts),
            timeouts.rotation_retry
        );
        assert_eq!(retry_pause(None, timeouts), timeouts.rotation_retry);
    }

    #[test]
    fn the_backoff_cap_grows_and_stays_bounded() {
        let backoff = Backoff::default();
        for attempt in 0..20 {
            assert!(backoff.cap(attempt) <= backoff.max, "attempt {attempt}");
        }
        assert!(backoff.delay(0) <= backoff.base);
    }

    #[test]
    fn m1_the_endpoint_must_be_https_without_a_userinfo() {
        let host = endpoint_host(&"https://agents.example:8443".parse().expect("uri"))
            .expect("a valid endpoint");
        assert_eq!(host, "agents.example");
        let host = endpoint_host(&"https://[2001:db8::1]:8443".parse().expect("uri"))
            .expect("an IPv6 endpoint");
        assert_eq!(host, "2001:db8::1");
        assert!(endpoint_host(&"http://agents.example".parse().expect("uri")).is_err());
        assert!(endpoint_host(&"https://user:pass@agents.example".parse().expect("uri")).is_err());
    }

    #[test]
    fn ac_id_07_a_ping_is_answered_with_the_nonce() {
        let message = pong(&Ping { nonce: 42 });
        let Some(agent_message::Payload::Pong(pong)) = message.payload else {
            panic!("the answer must be a Pong");
        };
        assert_eq!(pong.nonce, 42);
    }

    #[test]
    fn only_a_refused_identity_backs_off_at_the_maximum() {
        assert!(refused(tonic::Code::Unauthenticated));
        assert!(refused(tonic::Code::PermissionDenied));
        assert!(!refused(tonic::Code::Internal));
        assert!(!refused(tonic::Code::Unavailable));
    }

    #[tokio::test]
    async fn fr_pr_09_the_hello_announces_the_forget_all_tags_capability() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        send_hello(
            &tx,
            "0.19.0",
            vec!["/var/lib/restichub-restore".to_owned()],
            Vec::new(),
            (ServerScriptsState::Disabled, Vec::new()),
        )
        .await
        .expect("the hello is sent");
        let message = rx.recv().await.expect("a message");
        let Some(agent_message::Payload::AgentHello(hello)) = message.payload else {
            panic!("the first message must be an AgentHello");
        };
        assert!(restichub_proto::AgentCapability::ForgetAllTags.is_listed(&hello.capabilities));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fr_ag_04_a_reconnect_refuses_an_identity_that_another_account_could_change() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!(
            "restichub-agent-reconnect-identity-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let identity = crate::identity::tests::sample();
        identity.save(&dir).expect("cannot save the identity");
        super::fresher_identity(&dir, &identity)
            .await
            .expect("a protected identity passes");

        let metadata = dir.join(crate::identity::METADATA_FILE);
        std::fs::set_permissions(&metadata, std::fs::Permissions::from_mode(0o666))
            .expect("cannot open the file");
        let error = super::fresher_identity(&dir, &identity)
            .await
            .expect_err("a file that every account can change");
        assert!(crate::commands::needs_administrator(&error), "{error:#}");
        assert!(format!("{error:#}").contains("identity.json"), "{error:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ac_ag_15_a_stop_comes_before_the_identity_check() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!(
            "restichub-agent-stop-identity-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let identity = crate::identity::tests::sample();
        identity.save(&dir).expect("cannot save the identity");
        std::fs::set_permissions(
            dir.join(crate::identity::METADATA_FILE),
            std::fs::Permissions::from_mode(0o666),
        )
        .expect("cannot open the file");
        let (stop, receiver) = tokio::sync::watch::channel(false);
        assert!(
            super::after_stream(&dir, &identity, &receiver)
                .await
                .is_err(),
            "a running agent refuses the identity"
        );
        stop.send(true).expect("cannot send the stop");
        let next = super::after_stream(&dir, &identity, &receiver)
            .await
            .expect("a stopping agent reports no refusal");
        assert!(matches!(next, super::AfterStream::Stop));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ac_ag_15_an_exposure_while_the_service_runs_restarts_the_service() {
        let dir = crate::winsec::tests::temp("stream-exposure");
        let identity = crate::identity::tests::sample();
        identity.save(&dir).expect("cannot save the identity");
        crate::winsec::tests::grant(&dir, "(OI)(CI)(F)").expect("cannot add the entry");
        let error = super::fresher_identity(&dir, &identity)
            .await
            .expect_err("an open identity directory");
        assert!(
            error.downcast_ref::<super::ExposedWhileRunning>().is_some(),
            "{error:#}"
        );
        // The exit code 78 would keep the service stopped, so the start would not heal.
        assert!(!crate::commands::needs_administrator(&error), "{error:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fr_rs_03_the_hello_reports_the_restore_roots() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        send_hello(
            &tx,
            "0.19.0",
            vec!["/srv/restore".to_owned()],
            Vec::new(),
            (ServerScriptsState::Disabled, Vec::new()),
        )
        .await
        .expect("the hello is sent");
        let message = rx.recv().await.expect("a message");
        let Some(agent_message::Payload::AgentHello(hello)) = message.payload else {
            panic!("the first message must be an AgentHello");
        };
        assert_eq!(hello.restore_roots, vec!["/srv/restore".to_owned()]);
    }
}
