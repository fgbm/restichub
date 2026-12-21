//! Server-Sent Events for the web UI (FR-UI-02, ADR-0009).
//!
//! The control plane publishes a small event for a change of a job, a log, a host or an alert. The
//! endpoint `GET /api/v1/events` sends the events of the tenant of the session to the browser. An
//! event holds identifiers and a status only, never a secret, a log line or a path. The UI reads the
//! data again from the REST API after an event.
//!
//! The bus keeps no history. A client that reconnects, with or without `Last-Event-ID`, receives a
//! `resync` event first and reads the state again. The same event follows a lag of the receiver.

pub mod bus;

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use restichub_db::Role;
use restichub_db::audit::Actor;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use crate::context::{Credential, Operation, RequestContext, minimum_role};
use crate::error::ApiError;
use crate::state::AppState;

pub use bus::{EventBus, EventLimits};
use bus::{EventKind, Opener, Published};

const OUTBOX_CAPACITY: usize = 64;

impl EventKind {
    fn operation(self) -> Operation {
        match self {
            Self::JobProgress | Self::JobStatus | Self::JobLog => Operation::JobsRead,
            Self::HostOnline | Self::HostOffline => Operation::AgentsRead,
            Self::AlertChanged => Operation::AlertsRead,
        }
    }
}

fn sse_event(published: &Published) -> SseEvent {
    SseEvent::default()
        .id(published.id.to_string())
        .event(published.kind.name())
        .json_data(&published.payload)
        .unwrap_or_else(|_| SseEvent::default().event(published.kind.name()))
}

fn resync_event() -> SseEvent {
    SseEvent::default().event("resync").data("{}")
}

/// Streams the events of the tenant of the session.
///
/// The stream sends a `resync` event first, then one event for each change that the role of the
/// reader may see. A comment line keeps the connection alive. The stream ends after a fixed
/// lifetime; the browser reconnects with its cookie.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    tags = ["system"],
    security(("cookie" = []), ("bearer" = [])),
    responses(
        (
            status = 200,
            description = "A `text/event-stream` body. The events are `resync`, `job.progress`, `job.status`, `job.log`, `host.online`, `host.offline` and `alert.changed`. The data of an event holds identifiers and a status only; the client reads the REST API for the rest. The stream ends after at most 15 minutes, and earlier when the session, the token, the account, the role or the tenant no longer gives the access. The client reconnects and reads the state again after the first `resync` event.",
            content_type = "text/event-stream",
            body = String
        ),
        (status = 429, description = "The session, the token, the address, the tenant or the server has too many open streams.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
    )
)]
pub async fn events(
    State(state): State<AppState>,
    context: RequestContext,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    context.authorize(Operation::EventsRead)?;
    let bus = state.events_shared();
    let limits = bus.limits;
    let opener = Opener {
        tenant: context.tenant_id,
        holder: match (context.session_id, &context.actor) {
            (Some(session), _) => Some((session.as_uuid(), limits.per_session)),
            (None, Actor::ApiToken(token)) => Some((token.as_uuid(), limits.per_token)),
            (None, _) => None,
        },
        ip: context.source_ip,
    };
    let (slot, mut receiver) = bus
        .admit(opener)
        .ok_or_else(|| ApiError::rate_limited(limits.heartbeat.as_secs().max(1)))?;
    let credential = Credential::of(&state, &headers);
    let lifetime = lifetime_of(&state, &context, limits.max_lifetime);
    let (outbox, inbox) = mpsc::channel::<Result<SseEvent, Infallible>>(OUTBOX_CAPACITY);
    let mut shutdown = bus.shutdown.subscribe();
    let role = context.role;
    tokio::spawn(async move {
        let _slot = slot;
        let deadline = tokio::time::sleep(lifetime);
        tokio::pin!(deadline);
        let mut recheck =
            tokio::time::interval_at(tokio::time::Instant::now() + limits.recheck, limits.recheck);
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut next = Some(resync_event());
        loop {
            if let Some(event) = next.take() {
                // The send waits for a client that does not read, so the deadline, the shutdown and
                // a send timeout bound it.
                let sent = tokio::select! {
                    () = &mut deadline => return,
                    () = closed(&mut shutdown) => return,
                    sent = tokio::time::timeout(limits.send_timeout, outbox.send(Ok(event))) => sent,
                };
                if !matches!(sent, Ok(Ok(()))) {
                    return;
                }
            }
            next = tokio::select! {
                () = &mut deadline => return,
                () = closed(&mut shutdown) => return,
                () = outbox.closed() => return,
                _ = recheck.tick() => {
                    if !access_remains(&state, credential.as_ref(), &context, role).await {
                        return;
                    }
                    None
                }
                received = receiver.recv() => match received {
                    Ok(published) => {
                        if may_read(role, published.kind) {
                            Some(sse_event(&published))
                        } else {
                            None
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => Some(resync_event()),
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            };
        }
    });
    let mut response = Sse::new(ReceiverStream::new(inbox))
        .keep_alive(KeepAlive::new().interval(limits.heartbeat))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    // Tells nginx not to buffer the stream.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

async fn closed(shutdown: &mut watch::Receiver<bool>) {
    // An error means that the bus is gone, which also ends the stream.
    let _ = shutdown.wait_for(|closed| *closed).await;
}

/// False when the credential, the account, the role or the tenant no longer gives the access that
/// the stream was opened with. A failure of the database keeps the stream.
async fn access_remains(
    state: &AppState,
    credential: Option<&Credential>,
    opened: &RequestContext,
    role: Role,
) -> bool {
    let Some(credential) = credential else {
        return true;
    };
    match credential.recheck(state).await {
        Ok(now) => now.tenant_id == opened.tenant_id && now.role == role,
        Err(error) => !error.is_unauthenticated(),
    }
}

fn lifetime_of(state: &AppState, context: &RequestContext, maximum: Duration) -> Duration {
    let Some(expires) = context.session_expires_at else {
        return maximum;
    };
    let left = expires - state.auth().clock.now();
    Duration::try_from(left)
        .unwrap_or(Duration::ZERO)
        .min(maximum)
}

fn may_read(role: Role, kind: EventKind) -> bool {
    role.allows(minimum_role(kind.operation()))
}
