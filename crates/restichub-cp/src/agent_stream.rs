//! The gRPC agent stream (ADR-0008, ADR-0026, FR-ID-04, FR-ID-07, FR-PR-08).
//!
//! One [`AgentService::connect`] stream belongs to one agent. The control plane takes the agent
//! identity only from the client certificate (FR-PR-08): the SAN URI `restichub://tenant/<t>/agent/<a>`
//! and the certificate serial, both checked against the registry row of the tenant (ADR-0026). A
//! revoked or unknown agent is refused, and a revoke closes the open stream at once (FR-ID-04).
//!
//! The `ServerHello` and the fresh signing key set are queued before the stream is registered, so a
//! job that the registry delivers always follows them on the wire. The registry check and the
//! guarded `last_seen_at` write run before the registration, so a revoke that lands in the window
//! refuses the open. The stream sends a `Ping` each [`HEARTBEAT_INTERVAL`]; it closes when the
//! agent does not answer for [`IDLE_CLOSE`]. A `KeyUpdateAck` feeds the retirement of the old key
//! once every known online agent acknowledged the new set (ADR-0026). A `JobAck`, a `JobRejected`
//! and a `JobResult` update the job row ([`crate::jobs`]). A `StepProgress`, a `StepResult` and a
//! `LogChunk` feed the job detail and the job log ([`crate::job_data`]).

mod identity;
mod session;
mod sweeps;

pub mod registry;

use std::pin::Pin;
use std::time::Duration;

use restichub_proto::AgentCapability;
use restichub_proto::agent::v1::{
    AgentMessage, ControlMessage, ServerHello, SigningKeyUpdate,
    agent_service_server::{AgentService, AgentServiceServer},
    control_message,
};
use tokio::sync::{mpsc, watch};
use tokio_stream::Stream;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::job_signing::JobSigningService;
use crate::state::AppState;

pub use registry::{JobSend, StreamRegistry, cancel_jobs_and_close};

pub use identity::PeerInfo;
use identity::{check_registry, peer_identity, touch_connected};
use session::run_stream;
pub use sweeps::{
    LAST_SEEN_INTERVAL, REVOCATION_SWEEP_INTERVAL, flush_last_seen, spawn_last_seen_flush,
    spawn_revocation_sweep, sweep_revoked,
};

/// Application heartbeat period (FR-ID-07, spike P4).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// The stream closes when the agent does not answer for three ping intervals (FR-ID-07).
pub const IDLE_CLOSE: Duration = Duration::from_secs(3 * HEARTBEAT_INTERVAL.as_secs());

/// The agent must send its `AgentHello` within this time, or the stream closes (FR-PR-09).
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Control messages buffered for one agent.
/// The buffer of the messages that the control plane sends to one agent.
///
/// It holds the greeting and the whole bounded key chain, so the connect handler never blocks on a
/// full buffer before the response stream reaches the client.
const OUTBOUND_CHANNEL: usize = 128;

/// The gRPC service of the agent stream (ADR-0008).
#[derive(Clone)]
pub struct AgentStreamService {
    state: AppState,
}

impl AgentStreamService {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[tonic::async_trait]
impl AgentService for AgentStreamService {
    type ConnectStream = Pin<Box<dyn Stream<Item = Result<ControlMessage, Status>> + Send>>;

    async fn connect(
        &self,
        request: Request<Streaming<AgentMessage>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let info = request
            .extensions()
            .get::<PeerInfo>()
            .cloned()
            .ok_or_else(|| Status::unauthenticated("the connection holds no client identity"))?;
        let certs = info
            .certs
            .ok_or_else(|| Status::unauthenticated("no client certificate"))?;
        let leaf = certs
            .first()
            .ok_or_else(|| Status::unauthenticated("no client certificate"))?;
        let identity = peer_identity(leaf.as_ref())?;

        // Subscribe before the fresh key set, so a rotation in between is not lost.
        let rotation = self.state.job_signing().map(JobSigningService::subscribe);

        let now = self.state.auth().clock.now();
        // Check the registry before the registration: a refused connection must not touch the live
        // stream of the same agent (FR-ID-04).
        check_registry(self.state.db(), &identity, now).await?;

        let (tx, rx) = mpsc::channel::<ControlMessage>(OUTBOUND_CHANNEL);
        // Queue the ServerHello and the fresh key set before the stream is registered, so a job
        // that the registry delivers always follows them on the wire (FR-PR-09, ADR-0030).
        let hello = ControlMessage {
            payload: Some(control_message::Payload::ServerHello(ServerHello {
                protocol_version_major: restichub_proto::PROTOCOL_VERSION_MAJOR,
                protocol_version_minor: restichub_proto::PROTOCOL_VERSION_MINOR,
                accepted_capabilities: vec![AgentCapability::LogAckV1.as_str().to_owned()],
                control_plane_version: crate::agent_version::CONTROL_PLANE_VERSION.to_owned(),
            })),
        };
        let _ = tx.try_send(hello);

        // The whole key chain on every connect, so an agent that missed several rotations re-syncs
        // (ADR-0030). The agent applies the steps in order. The chain is bounded and the buffer
        // holds it, so the awaited send never blocks before the response stream reaches the client.
        for update in self.fresh_key_updates().await {
            let _ = tx
                .send(ControlMessage {
                    payload: Some(control_message::Payload::SigningKeyUpdate(update)),
                })
                .await;
        }

        // The guarded write re-checks the status, the serial and the expiry in one statement. A
        // revoke or an expiry in the window refuses the open, so no stream is registered (FR-ID-04).
        touch_connected(self.state.db(), &identity, now).await?;

        let (close_tx, close_rx) = watch::channel(false);
        let generation = self.state.agent_registry().open(
            identity.agent,
            identity.tenant,
            identity.serial_hex(),
            close_tx,
            tx.clone(),
        );

        let mut inbound = request.into_inner();
        let state = self.state.clone();
        let agent = identity.agent;
        let task_identity = identity.clone();
        tokio::spawn(async move {
            run_stream(
                state,
                task_identity,
                agent,
                generation,
                &mut inbound,
                tx,
                close_rx,
                rotation,
            )
            .await;
        });

        let outbound = ReceiverStream::new(rx).map(Ok::<_, Status>);
        Ok(Response::new(Box::pin(outbound)))
    }
}

impl AgentStreamService {
    /// Builds the key chain for a connecting agent (ADR-0030, FR-PR-11).
    ///
    /// The chain starts at the first key, so an agent that missed several rotations catches up. An
    /// agent that already holds the earlier keys skips those steps.
    async fn fresh_key_updates(&self) -> Vec<SigningKeyUpdate> {
        let Some(signing) = self.state.job_signing() else {
            return Vec::new();
        };
        match signing.key_chain(self.state.db()).await {
            Ok(chain) => chain,
            Err(error) => {
                tracing::warn!(%error, "cannot build the job signing key chain");
                Vec::new()
            }
        }
    }
}

/// A nonce for the heartbeat. The value is not secret.
fn now_nonce() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

/// Builds the `AgentServiceServer` of the listener.
pub fn agent_service(state: AppState) -> AgentServiceServer<AgentStreamService> {
    AgentServiceServer::new(AgentStreamService::new(state))
        .max_decoding_message_size(restichub_proto::MAX_MESSAGE_BYTES)
        .max_encoding_message_size(restichub_proto::MAX_MESSAGE_BYTES)
}
