use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use restichub_db::{AgentId, JobId, TenantId};
use restichub_proto::AgentCapability;
use restichub_proto::agent::v1::{CancelJob, ControlMessage, control_message};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

/// The seconds that the agent waits before it kills the process tree of a cancelled job (FR-AG-10).
pub const CANCEL_GRACE_SECONDS: u32 = 30;

/// One open stream. The generation separates an older stream of the same agent from the new one, so
/// a reconnect removes only its own entry (FR-ID-08).
struct StreamEntry {
    generation: u64,
    pub(super) tenant: TenantId,
    /// The serial that the stream authenticated with, in lower-case hexadecimal. A confirmed
    /// rotation replaces it.
    pub(super) serial_hex: String,
    close: watch::Sender<bool>,
    out: mpsc::Sender<ControlMessage>,
    /// Set by the `AgentHello` of this connection. An entry without it is not online for the
    /// dispatcher (FR-PR-09).
    capabilities: Option<Vec<AgentCapability>>,
    /// Taken from the same hello as the capabilities (FR-RS-03).
    restore_roots: Vec<String>,
}

/// What a job send did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobSend {
    Sent,
    /// The agent holds no ready stream, or its buffer is full.
    Offline,
    /// The live connection lacks a capability that the message needs.
    CapabilityMissing,
}

/// The in-process registry of the live streams (ADR-0026, section Revocation; FR-ID-04).
///
/// A revoke closes the stream of an agent at once. A second stream for one agent closes the first.
/// The registry carries the acknowledgement run of a signing key rotation and the batch buffer of the
/// `last_seen_at` writes.
pub struct StreamRegistry {
    inner: Mutex<Inner>,
    next_generation: AtomicU64,
}

#[derive(Default)]
struct Inner {
    streams: HashMap<AgentId, StreamEntry>,
    ack: Option<AckRun>,
    /// The agents that reported activity since the last flush, with the serial to guard.
    last_seen: HashMap<TenantId, HashMap<AgentId, String>>,
    /// The last acknowledgement that arrived before its rotation was recorded, one per agent.
    pending_acks: HashMap<AgentId, String>,
}

/// One signing key rotation that waits for the acknowledgements.
struct AckRun {
    /// The old current key that retires when every expected agent acked.
    pending_id: Uuid,
    /// The new current key that the agents acknowledge.
    current_key_id: String,
    expected: HashSet<AgentId>,
    acked: HashSet<AgentId>,
}

impl Default for StreamRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for StreamRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StreamRegistry")
            .finish_non_exhaustive()
    }
}

impl StreamRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            next_generation: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Registers a new stream for an agent and closes the previous one (FR-ID-08).
    pub(super) fn open(
        &self,
        agent: AgentId,
        tenant: TenantId,
        serial_hex: String,
        close: watch::Sender<bool>,
        out: mpsc::Sender<ControlMessage>,
    ) -> u64 {
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.lock();
        if let Some(previous) = inner.streams.insert(
            agent,
            StreamEntry {
                generation,
                tenant,
                serial_hex,
                close,
                out,
                capabilities: None,
                restore_roots: Vec::new(),
            },
        ) {
            let _ = previous.close.send(true);
        }
        generation
    }

    /// Records the hello facts of the live connection and makes the stream ready for the
    /// dispatcher. A newer stream of the agent keeps its own entry (FR-PR-09).
    pub(super) fn set_hello(
        &self,
        agent: AgentId,
        generation: u64,
        capabilities: Vec<AgentCapability>,
        restore_roots: Vec<String>,
    ) -> bool {
        let mut inner = self.lock();
        match inner.streams.get_mut(&agent) {
            Some(entry) if entry.generation == generation => {
                entry.capabilities = Some(capabilities);
                entry.restore_roots = restore_roots;
                true
            }
            _ => false,
        }
    }

    /// Reads the hello of the live connection. `None` when the agent is not online. The job builder
    /// reads it here and never from the stored agent row, because a downgraded agent keeps its
    /// identity (FR-PR-09).
    pub fn capabilities(&self, agent: AgentId) -> Option<Vec<AgentCapability>> {
        self.lock()
            .streams
            .get(&agent)
            .and_then(|entry| entry.capabilities.clone())
    }

    /// Roots of the live connection, or `None` when the agent is not online (FR-RS-03).
    pub fn restore_roots(&self, agent: AgentId) -> Option<Vec<String>> {
        let inner = self.lock();
        let entry = inner.streams.get(&agent)?;
        entry.capabilities.as_ref()?;
        Some(entry.restore_roots.clone())
    }

    /// Records the serial that a confirmed rotation made the enrolled one, so the sweep does not
    /// close the stream (ADR-0026).
    pub(super) fn set_serial(&self, agent: AgentId, generation: u64, serial_hex: String) {
        if let Some(entry) = self.lock().streams.get_mut(&agent)
            && entry.generation == generation
        {
            entry.serial_hex = serial_hex;
        }
    }

    /// The open streams with their tenant and serial, for the revocation sweep (FR-ID-04).
    pub(super) fn open_streams(&self) -> Vec<(TenantId, AgentId, String)> {
        self.lock()
            .streams
            .iter()
            .map(|(agent, entry)| (entry.tenant, *agent, entry.serial_hex.clone()))
            .collect()
    }

    /// Removes the entry of a stream, unless a newer stream replaced it (FR-ID-08).
    pub(super) fn remove(&self, agent: AgentId, generation: u64) {
        let mut inner = self.lock();
        if inner
            .streams
            .get(&agent)
            .is_some_and(|entry| entry.generation == generation)
        {
            inner.streams.remove(&agent);
        }
    }

    /// Closes the open stream of an agent at once (FR-ID-04).
    ///
    /// True when a stream was open.
    pub fn close_by_agent(&self, agent: AgentId) -> bool {
        self.lock()
            .streams
            .get(&agent)
            .map(|entry| entry.close.send(true).is_ok())
            .unwrap_or(false)
    }

    /// Closes the open streams that still hold the serial of the snapshot. The batch flush calls it
    /// for a revoked or an expired row (FR-ID-04, FR-ID-07). A confirmation that changed the serial
    /// after the snapshot keeps its stream, because the registry query saw the old serial.
    pub(super) fn close_many_with_serial(&self, streams: &[(AgentId, String)]) {
        let inner = self.lock();
        for (agent, serial) in streams {
            if let Some(entry) = inner.streams.get(agent)
                && entry.serial_hex == *serial
            {
                let _ = entry.close.send(true);
            }
        }
    }

    /// Like [`cancel_jobs_and_close`], for a stream that still holds the serial of the snapshot.
    /// The check and the sends share one lock, so a confirmation cannot slip in between and the
    /// agent gets no cancellation on a stream that stays (FR-ID-03, FR-ID-04).
    pub(super) fn cancel_jobs_and_close_with_serial(
        &self,
        agent: AgentId,
        serial: &str,
        jobs: &[JobId],
    ) -> bool {
        let inner = self.lock();
        let Some(entry) = inner.streams.get(&agent) else {
            return false;
        };
        if entry.serial_hex != serial {
            return false;
        }
        for job in jobs {
            let _ = entry.out.try_send(cancel_message(*job));
        }
        entry.close.send(true).is_ok()
    }

    /// Sends a control message to the open stream of an agent. False when the agent is offline.
    ///
    /// The queue dispatcher delivers `SignedJob` messages through this call.
    pub fn send_to_agent(&self, agent: AgentId, message: ControlMessage) -> bool {
        self.send_requiring(agent, message, &[]) == JobSend::Sent
    }

    /// Like [`Self::send_to_agent`], and refuses when the live connection lacks one of the
    /// capabilities. The check and the send share one lock, so a reconnect cannot slip in between
    /// (FR-PR-09).
    pub fn send_requiring(
        &self,
        agent: AgentId,
        message: ControlMessage,
        required: &[AgentCapability],
    ) -> JobSend {
        let inner = self.lock();
        let Some(entry) = inner.streams.get(&agent) else {
            return JobSend::Offline;
        };
        let Some(capabilities) = &entry.capabilities else {
            return JobSend::Offline;
        };
        if required.iter().any(|need| !capabilities.contains(need)) {
            return JobSend::CapabilityMissing;
        }
        if entry.out.try_send(message).is_ok() {
            JobSend::Sent
        } else {
            JobSend::Offline
        }
    }

    /// True when the agent holds an open stream at this moment.
    ///
    /// The on-demand job dispatcher checks it before it reads a secret, so an offline agent gives a
    /// clear error and no delivery record.
    pub fn is_online(&self, agent: AgentId) -> bool {
        self.lock()
            .streams
            .get(&agent)
            .is_some_and(|entry| entry.capabilities.is_some())
    }

    /// The agents that hold an open stream at this moment. The queue dispatcher sends to these only.
    pub fn online_agents(&self) -> Vec<AgentId> {
        self.lock()
            .streams
            .iter()
            .filter(|(_, entry)| entry.capabilities.is_some())
            .map(|(agent, _)| *agent)
            .collect()
    }

    /// Buffers one `last_seen_at` write. The flush task writes the buffer in one statement per tenant.
    pub fn mark_last_seen(&self, tenant: TenantId, agent: AgentId, serial_hex: String) {
        self.lock()
            .last_seen
            .entry(tenant)
            .or_default()
            .insert(agent, serial_hex);
    }

    /// Takes the buffered `last_seen_at` writes, grouped by tenant.
    pub(super) fn take_last_seen(&self) -> Vec<(TenantId, Vec<(AgentId, String)>)> {
        let mut inner = self.lock();
        std::mem::take(&mut inner.last_seen)
            .into_iter()
            .map(|(tenant, agents)| (tenant, agents.into_iter().collect()))
            .collect()
    }

    /// Records a signing key rotation and the agents that must acknowledge it (ADR-0026).
    ///
    /// The first stream that sees the rotation sets the expected set; a later stream of the same
    /// rotation changes nothing. An acknowledgement that arrived first is applied now. Returns the
    /// pending key id when the acknowledgements are already complete.
    pub(super) fn note_rotation(&self, pending_id: Uuid, current_key_id: &str) -> Option<Uuid> {
        let mut inner = self.lock();
        if inner
            .ack
            .as_ref()
            .is_some_and(|ack| ack.pending_id == pending_id)
        {
            return None;
        }
        let expected: HashSet<AgentId> = inner.streams.keys().copied().collect();
        let acked: HashSet<AgentId> = inner
            .pending_acks
            .iter()
            .filter(|(_, key_id)| key_id.as_str() == current_key_id)
            .map(|(agent, _)| *agent)
            .collect();
        inner
            .pending_acks
            .retain(|_, key_id| key_id.as_str() != current_key_id);
        if expected.is_subset(&acked) {
            inner.ack = None;
            return Some(pending_id);
        }
        inner.ack = Some(AckRun {
            pending_id,
            current_key_id: current_key_id.to_owned(),
            expected,
            acked,
        });
        None
    }

    /// Records one acknowledgement. Returns the pending key id when every expected agent acked.
    ///
    /// An acknowledgement that arrives before the rotation is recorded is kept for the rotation.
    pub(super) fn ack(&self, agent: AgentId, current_key_id: &str) -> Option<Uuid> {
        let mut inner = self.lock();
        if let Some(run) = inner.ack.as_mut()
            && run.current_key_id == current_key_id
        {
            run.acked.insert(agent);
            if run.expected.is_subset(&run.acked) {
                let pending = run.pending_id;
                inner.ack = None;
                return Some(pending);
            }
            return None;
        }
        inner.pending_acks.insert(agent, current_key_id.to_owned());
        None
    }

    #[cfg(test)]
    pub(super) fn pending_ack_count(&self) -> usize {
        self.lock().pending_acks.len()
    }
}

/// Sends a cancellation for each running job of an agent and closes its stream (FR-ID-04,
/// AC-ID-04).
///
/// The messages are queued before the close, and the response stream drains its buffer before it
/// ends, so the agent gets the cancellations first. True when a stream was open.
pub fn cancel_jobs_and_close(registry: &StreamRegistry, agent: AgentId, jobs: &[JobId]) -> bool {
    for job in jobs {
        let _ = registry.send_to_agent(agent, cancel_message(*job));
    }
    registry.close_by_agent(agent)
}

fn cancel_message(job: JobId) -> ControlMessage {
    ControlMessage {
        payload: Some(control_message::Payload::CancelJob(CancelJob {
            job_id: job.to_string(),
            grace_period_seconds: crate::agent_stream::registry::CANCEL_GRACE_SECONDS,
        })),
    }
}

#[cfg(test)]
mod tests {
    use restichub_db::{AgentId, JobId, TenantId};
    use uuid::Uuid;

    use super::StreamRegistry;

    #[test]
    fn a_second_stream_closes_the_first() {
        let registry = StreamRegistry::new();
        let agent = AgentId::new();
        let (close_a, mut a) = tokio::sync::watch::channel(false);
        let (tx_a, _rx_a) = tokio::sync::mpsc::channel(1);
        registry.open(agent, TenantId::new(), String::new(), close_a, tx_a);
        let (close_b, _b) = tokio::sync::watch::channel(false);
        let (tx_b, _rx_b) = tokio::sync::mpsc::channel(1);
        let generation = registry.open(agent, TenantId::new(), String::new(), close_b, tx_b);
        assert!(*a.borrow_and_update(), "the first stream must close");
        assert!(registry.online_agents().is_empty(), "no hello yet");
        assert!(registry.set_hello(agent, generation, Vec::new(), Vec::new()));
        assert_eq!(registry.online_agents(), vec![agent]);
        assert!(registry.close_by_agent(agent));
    }

    /// FR-ID-03: a confirmation that lands between the snapshot and the registry query keeps the
    /// stream alive and sends no cancellation.
    #[test]
    fn fr_id_03_a_confirmation_after_the_snapshot_keeps_the_stream() {
        let registry = StreamRegistry::new();
        let agent = AgentId::new();
        let (close, mut closed) = tokio::sync::watch::channel(false);
        let (tx, mut out) = tokio::sync::mpsc::channel(4);
        let generation = registry.open(agent, TenantId::new(), "aa".to_owned(), close, tx);
        let snapshot = registry.open_streams();
        assert_eq!(snapshot[0].2, "aa");

        registry.set_serial(agent, generation, "bb".to_owned());
        let jobs = [JobId::new()];
        assert!(!registry.cancel_jobs_and_close_with_serial(agent, "aa", &jobs));
        registry.close_many_with_serial(&[(agent, "aa".to_owned())]);
        assert!(!*closed.borrow_and_update(), "the stream must stay open");
        assert!(out.try_recv().is_err(), "no cancellation may be sent");

        assert!(registry.cancel_jobs_and_close_with_serial(agent, "bb", &jobs));
        assert!(*closed.borrow_and_update());
        assert!(
            out.try_recv().is_ok(),
            "the cancellation precedes the close"
        );
    }

    #[test]
    fn an_acknowledgement_before_the_rotation_is_applied() {
        let registry = StreamRegistry::new();
        let agent = AgentId::new();
        let (close, _rx) = tokio::sync::watch::channel(false);
        let (tx, _out) = tokio::sync::mpsc::channel(1);
        registry.open(agent, TenantId::new(), String::new(), close, tx);
        // The acknowledgement arrives before the rotation is recorded.
        assert!(registry.ack(agent, "key-2").is_none());
        let pending = Uuid::now_v7();
        assert_eq!(registry.note_rotation(pending, "key-2"), Some(pending));
    }

    /// Many acknowledgements keep at most one pending entry for each agent.
    #[test]
    fn many_acknowledgements_keep_one_pending_entry_for_each_agent() {
        let registry = StreamRegistry::new();
        let agent = AgentId::new();
        for index in 0..10_000u32 {
            registry.ack(agent, &format!("key-{index}"));
        }
        assert_eq!(registry.pending_ack_count(), 1);
    }
}
