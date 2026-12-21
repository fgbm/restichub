//! The loop of one open stream and its messages.

use std::time::Duration;

use restichub_db::agents as agent_repo;
use restichub_db::{AgentId, TenantId};
use restichub_proto::AgentCapability;
use restichub_proto::agent::v1::{
    AgentMessage, CertificateRejectReason, CertificateRejected, ControlMessage, Ping,
    VersionRejectReason, VersionRejected, agent_message, control_message,
};
use restichub_proto::version::{Version, VersionCheck};
use tokio::sync::{broadcast, mpsc, watch};
use tonic::Streaming;
use uuid::Uuid;

use super::identity::{PeerIdentity, hex, normalise_serial};
use super::sweeps::LAST_SEEN_INTERVAL;
use super::{HEARTBEAT_INTERVAL, HELLO_TIMEOUT, IDLE_CLOSE, now_nonce};
use crate::job_data::WriteOutcome;
use crate::job_signing::RotationEvent;
use crate::log_acks::LogAcks;
use crate::state::AppState;

/// How often the stream sends the waiting log acknowledgements, one for each job (FR-LG-07).
const LOG_ACK_INTERVAL: Duration = Duration::from_millis(200);

/// The wait between two requests of one stream, answered or refused. It spares the registry a
/// query for a request flood; the limit that holds is in the registry row (FR-ID-03). A short
/// certificate lifetime shortens the wait.
const CERTIFICATE_REQUEST_COOLDOWN: Duration = Duration::from_secs(30);

/// A quarter of the certificate lifetime, but not more than [`CERTIFICATE_REQUEST_COOLDOWN`].
fn certificate_request_cooldown(state: &AppState) -> Duration {
    let quarter = Duration::try_from(state.agent_cert_lifetime() / 4).unwrap_or_default();
    quarter.min(CERTIFICATE_REQUEST_COOLDOWN)
}

/// The largest accepted key identifier in a `KeyUpdateAck`.
const MAX_KEY_ID_LEN: usize = 64;

/// The most restore roots of one agent and the longest root that the control plane keeps.
const MAX_RESTORE_ROOTS: usize = 32;

const MAX_ROOT_CHARS: usize = 1_024;

/// Bounds the roots that an agent reported. A value that the control plane cannot show is dropped.
fn clean_roots(roots: &[String]) -> Vec<String> {
    roots
        .iter()
        .filter(|root| !root.is_empty() && root.chars().count() <= MAX_ROOT_CHARS)
        .filter(|root| !restichub_proto::validate::has_forbidden(root))
        .take(MAX_RESTORE_ROOTS)
        .cloned()
        .collect()
}

/// One registered stream: who it belongs to and how the rest of the control plane reaches it.
pub(super) struct StreamSession {
    pub identity: PeerIdentity,
    pub generation: u64,
    pub tx: mpsc::Sender<ControlMessage>,
    pub close_rx: watch::Receiver<bool>,
    pub rotation: Option<broadcast::Receiver<RotationEvent>>,
}

/// Runs the message loop of one stream: the heartbeat, the `last_seen_at` batch, the inbound
/// messages and the rotation delivery (FR-ID-07, ADR-0026).
///
/// The stream closes when the agent sends nothing for [`IDLE_CLOSE`]. `last_seen_at` is
/// buffered only for a stream that reported activity since the last tick.
pub(super) async fn run_stream(
    state: AppState,
    session: StreamSession,
    inbound: &mut Streaming<AgentMessage>,
) {
    let StreamSession {
        mut identity,
        generation,
        tx,
        mut close_rx,
        mut rotation,
    } = session;
    let agent = identity.agent;
    // The dispatcher ignores the stream until the hello told which capabilities this connection
    // has (FR-PR-09).
    let hello = tokio::select! {
        message = tokio::time::timeout(HELLO_TIMEOUT, inbound.message()) => match message {
            Ok(Ok(Some(AgentMessage {
                payload: Some(agent_message::Payload::AgentHello(hello)),
            }))) => Some(hello),
            _ => None,
        },
        _ = close_rx.changed() => None,
    };
    let Some(hello) = hello else {
        state.agent_registry().remove(agent, generation);
        return;
    };
    let capabilities = AgentCapability::parse_list(&hello.capabilities);
    let restore_roots = clean_roots(&hello.restore_roots);
    let scripts = crate::scripts::from_hello(&hello, &capabilities);
    // The registry keeps the facts of a refused hello too, so the Hosts screen can mark the agent
    // as unsupported (FR-PR-09).
    crate::agents::record_hello_facts(
        &state,
        identity.tenant,
        agent,
        &hello,
        &capabilities,
        &restore_roots,
        &scripts,
    )
    .await;
    let version = Version {
        major: hello.protocol_version_major,
        minor: hello.protocol_version_minor,
    };
    if let Some(reason) = refusal_reason(Version::CURRENT.check_agent(version)) {
        tracing::warn!(
            %agent,
            agent_major = version.major,
            agent_minor = version.minor,
            "the agent protocol version is refused"
        );
        let _ = tx.try_send(ControlMessage {
            payload: Some(control_message::Payload::VersionRejected(VersionRejected {
                reason: reason as i32,
                server_protocol_version_major: Version::CURRENT.major,
                server_protocol_version_minor: Version::CURRENT.minor,
                minimum_protocol_version_minor: Version::CURRENT.minimum_minor(),
            })),
        });
        state.agent_registry().remove(agent, generation);
        return;
    }
    if !state.agent_registry().set_hello(
        agent,
        generation,
        capabilities.clone(),
        restore_roots.clone(),
    ) {
        return;
    }
    let stream = Uuid::now_v7();
    let mut open_pending = open_stream(&state, identity.tenant, agent, stream).await;
    // An older agent sends no list, so its silence says nothing about its jobs (ADR-0039).
    if AgentCapability::JobLimitsV1.is_listed(&hello.capabilities) {
        crate::queue::stale::fail_unlisted_running(
            &state,
            identity.tenant,
            agent,
            &hello.held_job_ids,
        )
        .await;
    }

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_seen = tokio::time::interval(LAST_SEEN_INTERVAL);
    last_seen.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick of `interval` fires at once. Skip it.
    heartbeat.tick().await;
    last_seen.tick().await;
    let mut last_activity = tokio::time::Instant::now();
    let mut last_request: Option<tokio::time::Instant> = None;
    let mut log_acks = LogAcks::new(capabilities.contains(&AgentCapability::LogAckV1));
    let mut ack_flush = tokio::time::interval(LOG_ACK_INTERVAL);
    ack_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut active = false;

    loop {
        tokio::select! {
            message = inbound.message() => match message {
                Ok(Some(message)) => {
                    last_activity = tokio::time::Instant::now();
                    active = true;
                    let reconnect = handle_message(
                        &state,
                        &mut identity,
                        generation,
                        &tx,
                        &mut last_request,
                        &mut log_acks,
                        message,
                    )
                    .await;
                    if reconnect || log_acks.take_reconnect() {
                        break;
                    }
                }
                Ok(None) | Err(_) => break,
            },
            _ = ack_flush.tick(), if log_acks.has_waiting() => {
                log_acks.flush(&tx);
            }
            _ = heartbeat.tick() => {
                if last_activity.elapsed() >= IDLE_CLOSE {
                    break;
                }
                let nonce = now_nonce();
                let ping = ControlMessage {
                    payload: Some(control_message::Payload::Ping(Ping { nonce })),
                };
                if tx.try_send(ping).is_err() {
                    break;
                }
            }
            _ = last_seen.tick() => {
                if open_pending {
                    open_pending = open_stream(&state, identity.tenant, agent, stream).await;
                }
                if active {
                    state.agent_registry().mark_last_seen(
                        identity.tenant,
                        agent,
                        identity.serial_hex(),
                    );
                    active = false;
                }
            }
            event = recv_rotation(&mut rotation) => {
                if let Some(event) = event {
                    deliver_rotation(&state, agent, event).await;
                }
            }
            result = close_rx.changed() => {
                if result.is_err() || *close_rx.borrow() {
                    break;
                }
            }
        }
    }
    crate::refusal_audit::flush_summaries(&state, identity.tenant, agent).await;
    // The removal and this drop release the outbound senders, so the response stream ends before
    // the database write (FR-ID-04).
    state.agent_registry().remove(agent, generation);
    drop(tx);
    if record_stream(&state, identity.tenant, agent, stream, false).await == StreamWrite::Written {
        state.events().host(identity.tenant, agent, false);
    }
}

/// Records the open stream and announces the host once the row holds it. `true` while the write
/// must be retried.
async fn open_stream(state: &AppState, tenant: TenantId, agent: AgentId, stream: Uuid) -> bool {
    match record_stream(state, tenant, agent, stream, true).await {
        StreamWrite::Written => {
            state.events().host(tenant, agent, true);
            false
        }
        StreamWrite::Superseded => false,
        StreamWrite::Failed => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamWrite {
    Written,
    /// A newer stream holds the row, or the agent is no longer active.
    Superseded,
    Failed,
}

/// Writes the stream fact that the host screens, the list filter and the dashboard read (ADR-0044).
async fn record_stream(
    state: &AppState,
    tenant: TenantId,
    agent: AgentId,
    stream: Uuid,
    open: bool,
) -> StreamWrite {
    let written = async {
        let mut tx = state.db().begin_tenant(tenant).await?;
        let changed = if open {
            agent_repo::set_stream_open(&mut tx, agent, stream).await?
        } else {
            agent_repo::set_stream_closed(&mut tx, agent, stream).await?
        };
        tx.commit().await?;
        Ok::<_, restichub_db::DbError>(changed)
    }
    .await;
    match written {
        Ok(true) => {
            state.dashboard_cache().forget(tenant);
            StreamWrite::Written
        }
        Ok(false) => StreamWrite::Superseded,
        Err(error) => {
            tracing::warn!(%agent, open, cause = ?error, "cannot record the stream state");
            StreamWrite::Failed
        }
    }
}

/// Waits for a rotation event. It never resolves when the task is not subscribed or the sender
/// stopped.
async fn recv_rotation(
    rotation: &mut Option<broadcast::Receiver<RotationEvent>>,
) -> Option<RotationEvent> {
    let Some(receiver) = rotation.as_mut() else {
        std::future::pending::<()>().await;
        return None;
    };
    match receiver.recv().await {
        Ok(event) => Some(event),
        // A lagging receiver misses an event; the pending retirement still holds the 7-day bound.
        Err(broadcast::error::RecvError::Lagged(_)) => None,
        Err(broadcast::error::RecvError::Closed) => {
            std::future::pending::<()>().await;
            None
        }
    }
}

/// Delivers the fresh key set after a rotation and records the acknowledgement run (ADR-0026).
///
/// The delivery uses the stored step of the new next key, so it is the same signed message that a
/// later re-sync delivers (ADR-0030).
async fn deliver_rotation(state: &AppState, agent: AgentId, event: RotationEvent) {
    let Some(signing) = state.job_signing() else {
        return;
    };
    let Ok(update) = signing.current_step(state.db()).await else {
        return;
    };
    if let Some(pending_key_id) = event.pending_key_id
        && let Some(pending) = state
            .agent_registry()
            .note_rotation(pending_key_id, &event.current_key_id)
    {
        retire(state, pending);
    }
    let message = ControlMessage {
        payload: Some(control_message::Payload::SigningKeyUpdate(update)),
    };
    // The delivering stream may be superseded between the event and this call.
    let _ = state.agent_registry().send_to_agent(agent, message);
}

/// Handles one inbound message (FR-PR-08, ADR-0026).
///
/// The identity comes from the certificate, never from the message. An acknowledgement is accepted
/// only for the current key identifier of the signing service and within the length bound, so a
/// flood of other identifiers cannot grow the registry.
///
/// True when the connection must close so that the agent sends its stored result again after the
/// reconnect (FR-PR-07). A step result of a job that still runs is in no journal, so it does not
/// come back.
async fn handle_message(
    state: &AppState,
    identity: &mut PeerIdentity,
    generation: u64,
    tx: &mpsc::Sender<ControlMessage>,
    last_request: &mut Option<tokio::time::Instant>,
    log_acks: &mut LogAcks,
    message: AgentMessage,
) -> bool {
    match message.payload {
        Some(agent_message::Payload::UpdateResult(result)) => {
            if let Err(error) =
                crate::agent_update::record(state, identity.tenant, identity.agent, result).await
            {
                tracing::warn!(%error, "cannot record the agent update result");
                return true;
            }
        }
        Some(agent_message::Payload::KeyUpdateAck(ack)) => {
            if ack.key_id.len() > MAX_KEY_ID_LEN {
                return false;
            }
            let Some(signing) = state.job_signing() else {
                return false;
            };
            if signing.current_key_id(state.db()).await.as_deref() != Some(ack.key_id.as_str()) {
                return false;
            }
            if let Some(pending) = state.agent_registry().ack(identity.agent, &ack.key_id) {
                retire(state, pending);
            }
        }
        Some(agent_message::Payload::CertificateSigningRequest(request)) => {
            if last_request.is_some_and(|at| at.elapsed() < certificate_request_cooldown(state)) {
                reject_certificate(tx, CertificateRejectReason::TooEarly);
                return false;
            }
            *last_request = Some(tokio::time::Instant::now());
            let now = state.auth().clock.now();
            let payload = match crate::rotation::issue(
                state,
                identity.tenant,
                identity.agent,
                &identity.presented,
                &request.csr_der,
                now,
            )
            .await
            {
                Ok((issued, next)) => {
                    identity.issued = Some(next);
                    control_message::Payload::CertificateIssued(issued)
                }
                Err(reason) => {
                    tracing::info!(agent = %identity.agent, ?reason, "the certificate rotation is refused");
                    control_message::Payload::CertificateRejected(CertificateRejected {
                        reason: reason as i32,
                    })
                }
            };
            let _ = tx.try_send(ControlMessage {
                payload: Some(payload),
            });
        }
        Some(agent_message::Payload::CertificateInstalled(installed)) => {
            let serial = normalise_serial(&installed.certificate_serial).to_vec();
            let now = state.auth().clock.now();
            match crate::rotation::confirm(state, identity.tenant, identity.agent, &serial, now)
                .await
            {
                Ok(true) => {
                    // The open stream keeps running under the new serial; the old certificate is
                    // refused for every later connection (ADR-0026).
                    state
                        .agent_registry()
                        .set_serial(identity.agent, generation, hex(&serial));
                    if let Some(next) = identity.issued.take()
                        && next.serial == serial
                    {
                        identity.presented = next;
                    }
                    identity.serial = serial;
                }
                Ok(false) => {
                    tracing::info!(agent = %identity.agent, "the certificate confirmation names no pending certificate");
                }
                Err(error) => {
                    tracing::warn!(agent = %identity.agent, cause = ?error, "the certificate confirmation failed");
                }
            }
        }
        // The first message was the hello. Capabilities do not change within a connection.
        Some(agent_message::Payload::AgentHello(_)) => {}
        Some(agent_message::Payload::Pong(_)) => {}
        Some(agent_message::Payload::JobAck(ack)) => {
            crate::jobs::handle_job_ack(state, identity.tenant, identity.agent, &ack).await;
        }
        Some(agent_message::Payload::JobRejected(rejected)) => {
            crate::jobs::handle_job_rejected(state, identity.tenant, identity.agent, &rejected)
                .await;
        }
        Some(agent_message::Payload::JobResult(result)) => {
            if refused_before(state, identity.agent, &result.job_id) {
                return false;
            }
            // A result that the database did not take closes the stream, so the agent sends its
            // stored results again after the reconnect (ADR-0020, FR-PR-07).
            let stored = crate::job_data::handle_job_result_data(
                state,
                identity.tenant,
                identity.agent,
                &result,
            )
            .await;
            if stored == WriteOutcome::Transient {
                return true;
            }
            return crate::jobs::handle_job_result(state, identity.tenant, identity.agent, &result)
                .await
                == WriteOutcome::Transient;
        }
        Some(agent_message::Payload::StepResult(result)) => {
            if refused_before(state, identity.agent, &result.job_id) {
                return false;
            }
            let stored = crate::job_data::handle_step_result(
                state,
                identity.tenant,
                identity.agent,
                &result,
            )
            .await;
            return stored == WriteOutcome::Transient;
        }
        Some(agent_message::Payload::StepProgress(progress)) => {
            crate::job_data::handle_progress(state, identity.tenant, identity.agent, &progress)
                .await;
        }
        Some(agent_message::Payload::LogChunk(chunk)) => {
            if !log_acks.admits(&chunk.job_id) {
                return false;
            }
            let outcome =
                crate::job_data::handle_log_chunk(state, identity.tenant, identity.agent, &chunk)
                    .await;
            log_acks.record(&chunk, outcome);
        }
        None => {}
    }
    false
}

/// Whether the control plane refused a message for this job and still remembers the refusal.
///
/// The handlers write nothing for a refused job, so a repeat of a result stays away from the
/// database (AC-PR-05).
fn refused_before(state: &AppState, agent: AgentId, job_id: &str) -> bool {
    job_id
        .parse()
        .is_ok_and(|job_id| crate::job_data::refused_before(state, agent, job_id))
}

fn reject_certificate(tx: &mpsc::Sender<ControlMessage>, reason: CertificateRejectReason) {
    let _ = tx.try_send(ControlMessage {
        payload: Some(control_message::Payload::CertificateRejected(
            CertificateRejected {
                reason: reason as i32,
            },
        )),
    });
}

fn refusal_reason(check: VersionCheck) -> Option<VersionRejectReason> {
    match check {
        VersionCheck::Compatible => None,
        VersionCheck::MajorMismatch => Some(VersionRejectReason::MajorMismatch),
        VersionCheck::MinorTooOld => Some(VersionRejectReason::MinorTooOld),
    }
}

/// Retires the old key after every known online agent acknowledged the new set (ADR-0026).
fn retire(state: &AppState, pending: Uuid) {
    let Some(signing) = state.job_signing() else {
        return;
    };
    let signing = signing.clone();
    let db = state.db().clone();
    let now = state.auth().clock.now();
    tokio::spawn(async move {
        if let Err(error) = signing.retire_acknowledged(&db, pending, now).await {
            tracing::warn!(%error, "the acknowledged key retirement failed");
        }
    });
}
