//! What the handlers and the background tasks of one control plane process share.

use std::sync::Arc;
use std::time::Duration;

use restichub_db::Database;
use restichub_secrets::KekProvider;
use tokio::sync::{Notify, Semaphore};

use crate::agent_stream::registry::StreamRegistry;
use crate::alerts::sender::Sender;
use crate::audit_limit::AuditLimiter;
use crate::clock::{Clock, SystemClock};
use crate::config::{AuthConfig, TenancyConfig};
use crate::dashboard::cache::DashboardCache;
use crate::events::bus::{EventBus, EventLimits};
use crate::host_files::HostFiles;
use crate::job_signing::JobSigningService;
use crate::listener_stats::ListenerStats;
use crate::metrics::cache::SnapshotCache;
use crate::pki::CaStore;
use crate::progress_throttle::{ProgressThrottle, ProgressUpdate};
use crate::queue::agent_view::AgentView;
use crate::queue::config::QueueConfig;
use crate::rate_limit::{MAX_ENTRIES, RateLimiter};
use crate::supervisor::Supervisor;
use crate::trusted_proxies::TrustedProxies;

/// The longest time between two rotation requests of one agent (FR-ID-03).
pub const ROTATION_COOLDOWN: time::Duration = time::Duration::minutes(10);

/// The account create limit for each actor and tenant in one minute (threat T15).
pub const CREATE_USER_RATE: u32 = 20;

/// The account create limit for each tenant in one minute. An actor cannot bypass the limit by
/// minting many API tokens, so a second bucket counts the tenant (threat T15).
pub const CREATE_USER_TENANT_RATE: u32 = 60;

/// The snapshot list and tree page requests of one actor in one minute (ADR-0035). Each request
/// can start a job that reads a repository, so an actor cannot flood an agent with them.
pub const BROWSE_RATE: u32 = 60;

/// The test-send limit for each actor and tenant in one minute. Each test makes an outbound
/// connection to a target that the tenant chose (threat T29).
pub const TEST_SEND_RATE: u32 = 6;

/// The test-send limit for each tenant in one minute.
pub const TEST_SEND_TENANT_RATE: u32 = 20;

/// The most test sends that run at the same time in one control plane instance.
pub const TEST_SEND_CONCURRENCY: usize = 8;

/// The enrollment limit for each source IP address in one minute (FR-ID-05, AC-ID-05).
///
/// The 11th request from one address in one minute is refused with HTTP 429.
pub const ENROLL_IP_RATE: u32 = 10;

/// The enrollment limit for each enrollment token prefix in one minute (FR-ID-05).
pub const ENROLL_TOKEN_RATE: u32 = 10;

/// The type holds the configuration, the sign-in rate limiters, the account create limiters and the
/// clock. A `Debug` shows the configuration only.
#[derive(Clone)]
pub struct AuthState {
    pub config: AuthConfig,
    pub user_limiter: Arc<RateLimiter>,
    pub ip_limiter: Arc<RateLimiter>,
    pub resolved_limiter: Arc<RateLimiter>,
    pub create_user_limiter: Arc<RateLimiter>,
    pub create_user_tenant_limiter: Arc<RateLimiter>,
    pub test_send_limiter: Arc<RateLimiter>,
    pub test_send_tenant_limiter: Arc<RateLimiter>,
    pub test_send_semaphore: Arc<Semaphore>,
    pub enroll_ip_limiter: Arc<RateLimiter>,
    pub enroll_token_limiter: Arc<RateLimiter>,
    pub browse_limiter: Arc<RateLimiter>,
    pub clock: Arc<dyn Clock>,
    pub hash_semaphore: Arc<Semaphore>,
}

impl std::fmt::Debug for AuthState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthState")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl AuthState {
    pub fn new(config: AuthConfig) -> Self {
        let window = Duration::from_secs(60);
        let user_limiter = RateLimiter::new(config.sign_in_user_rate, window, MAX_ENTRIES);
        let ip_limiter = RateLimiter::new(config.sign_in_ip_rate, window, MAX_ENTRIES);
        let resolved_limiter = RateLimiter::new(config.sign_in_user_rate, window, 0);
        let create_user_limiter = RateLimiter::new(CREATE_USER_RATE, window, MAX_ENTRIES);
        let create_user_tenant_limiter =
            RateLimiter::new(CREATE_USER_TENANT_RATE, window, MAX_ENTRIES);
        let test_send_limiter = RateLimiter::new(TEST_SEND_RATE, window, MAX_ENTRIES);
        let test_send_tenant_limiter = RateLimiter::new(TEST_SEND_TENANT_RATE, window, MAX_ENTRIES);
        let enroll_ip_limiter = RateLimiter::new(ENROLL_IP_RATE, window, MAX_ENTRIES);
        let enroll_token_limiter = RateLimiter::new(ENROLL_TOKEN_RATE, window, MAX_ENTRIES);
        let browse_limiter = RateLimiter::new(BROWSE_RATE, window, MAX_ENTRIES);
        let hash_semaphore = Arc::new(Semaphore::new(config.max_concurrent_hashes as usize));
        Self {
            config,
            user_limiter: Arc::new(user_limiter),
            ip_limiter: Arc::new(ip_limiter),
            resolved_limiter: Arc::new(resolved_limiter),
            create_user_limiter: Arc::new(create_user_limiter),
            create_user_tenant_limiter: Arc::new(create_user_tenant_limiter),
            test_send_limiter: Arc::new(test_send_limiter),
            test_send_tenant_limiter: Arc::new(test_send_tenant_limiter),
            test_send_semaphore: Arc::new(Semaphore::new(TEST_SEND_CONCURRENCY)),
            enroll_ip_limiter: Arc::new(enroll_ip_limiter),
            enroll_token_limiter: Arc::new(enroll_token_limiter),
            browse_limiter: Arc::new(browse_limiter),
            clock: Arc::new(SystemClock),
            hash_semaphore,
        }
    }

    pub fn with_bucket_cap(mut self, cap: usize) -> Self {
        let window = Duration::from_secs(60);
        self.user_limiter = Arc::new(RateLimiter::new(self.config.sign_in_user_rate, window, cap));
        self.ip_limiter = Arc::new(RateLimiter::new(self.config.sign_in_ip_rate, window, cap));
        self.create_user_limiter = Arc::new(RateLimiter::new(CREATE_USER_RATE, window, cap));
        self
    }

    /// Replaces the per-tenant account create bucket, so a test can reach its limit quickly.
    pub fn with_create_user_tenant_rate(mut self, capacity: u32) -> Self {
        let window = Duration::from_secs(60);
        self.create_user_tenant_limiter = Arc::new(RateLimiter::new(capacity, window, MAX_ENTRIES));
        self
    }

    /// Replaces the browse bucket, so a test can reach its limit quickly.
    pub fn with_browse_rate(mut self, capacity: u32) -> Self {
        let window = Duration::from_secs(60);
        self.browse_limiter = Arc::new(RateLimiter::new(capacity, window, MAX_ENTRIES));
        self
    }

    /// Replaces the test-send buckets and the concurrency bound, so a test can reach a limit quickly.
    pub fn with_test_send_limits(mut self, actor: u32, tenant: u32, concurrency: usize) -> Self {
        let window = Duration::from_secs(60);
        self.test_send_limiter = Arc::new(RateLimiter::new(actor, window, MAX_ENTRIES));
        self.test_send_tenant_limiter = Arc::new(RateLimiter::new(tenant, window, MAX_ENTRIES));
        self.test_send_semaphore = Arc::new(Semaphore::new(concurrency));
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

#[derive(Debug, Clone)]
pub struct AppState {
    db: Database,
    trusted_proxies: TrustedProxies,
    auth: AuthState,
    kek: Option<Arc<dyn KekProvider>>,
    tenancy: TenancyConfig,
    ca: Option<Arc<CaStore>>,
    job_signing: Option<JobSigningService>,
    agent_endpoint: Option<String>,
    agent_cert_lifetime: time::Duration,
    agent_registry: Arc<StreamRegistry>,
    queue: QueueConfig,
    dispatch_wake: Arc<Notify>,
    log_retention_days: u32,
    audit_limiter: Arc<AuditLimiter>,
    metrics_cache: Arc<SnapshotCache>,
    listener_stats: Arc<ListenerStats>,
    dashboard_cache: Arc<DashboardCache>,
    events: Arc<EventBus>,
    sender: Option<Sender>,
    progress_throttle: Arc<ProgressThrottle<ProgressUpdate>>,
    agent_view: Arc<AgentView>,
    supervisor: Supervisor,
    host_files: Arc<HostFiles>,
}

impl AppState {
    /// Creates the application state with the default authentication settings.
    ///
    /// The state holds no key encryption key provider. A test that creates a tenant calls
    /// [`AppState::with_kek`]. The production server always sets the provider. The tenancy mode is
    /// single, the default of the configuration; the production server sets it from the
    /// configuration with [`AppState::with_tenancy`].
    pub fn new(db: Database) -> Self {
        Self::with_auth(db, AuthState::new(AuthConfig::default()))
    }

    pub fn with_auth(db: Database, auth: AuthState) -> Self {
        Self {
            db,
            trusted_proxies: TrustedProxies::default(),
            auth,
            kek: None,
            tenancy: TenancyConfig::default(),
            ca: None,
            job_signing: None,
            agent_endpoint: None,
            agent_cert_lifetime: crate::pki::AGENT_CERT_LIFETIME,
            agent_registry: Arc::new(StreamRegistry::new()),
            queue: QueueConfig::default(),
            dispatch_wake: Arc::new(Notify::new()),
            log_retention_days: crate::log_store::DEFAULT_RETENTION_DAYS,
            audit_limiter: Arc::new(AuditLimiter::new(crate::audit_limit::DEFAULT_LIMIT)),
            metrics_cache: Arc::new(SnapshotCache::default()),
            listener_stats: Arc::default(),
            dashboard_cache: Arc::new(DashboardCache::default()),
            events: Arc::new(EventBus::default()),
            sender: None,
            progress_throttle: Arc::default(),
            agent_view: Arc::default(),
            supervisor: Supervisor::default(),
            host_files: Arc::default(),
        }
    }

    pub fn with_trusted_proxies(mut self, trusted_proxies: TrustedProxies) -> Self {
        self.trusted_proxies = trusted_proxies;
        self
    }

    /// The server loads the provider at start and passes it here. The provider wraps the data
    /// encryption key of a new tenant (ADR-0023, section Secrets).
    pub fn with_kek(mut self, kek: Arc<dyn KekProvider>) -> Self {
        self.kek = Some(kek);
        self
    }

    /// The server passes the tenancy configuration of the process here (ADR-0024).
    pub fn with_tenancy(mut self, tenancy: TenancyConfig) -> Self {
        self.tenancy = tenancy;
        self
    }

    /// The server passes the loaded certificate authority, the job signing key set and the gRPC
    /// endpoint here, so the enrollment endpoint can issue the agent certificate and return the
    /// signed key set (ADR-0026, FR-ID-02).
    pub fn with_pki(
        mut self,
        ca: Arc<CaStore>,
        job_signing: JobSigningService,
        agent_endpoint: Option<String>,
    ) -> Self {
        self.ca = Some(ca);
        self.job_signing = Some(job_signing);
        self.agent_endpoint = agent_endpoint;
        self
    }

    /// The server passes the lifetime of a rotated agent certificate here (FR-ID-03).
    pub fn with_agent_cert_lifetime(mut self, lifetime: std::time::Duration) -> Self {
        self.agent_cert_lifetime =
            time::Duration::try_from(lifetime).unwrap_or(crate::pki::AGENT_CERT_LIFETIME);
        self
    }

    /// The lifetime of an agent certificate that the control plane issues (FR-ID-03).
    pub fn agent_cert_lifetime(&self) -> time::Duration {
        self.agent_cert_lifetime
    }

    /// The time between two rotation requests of one agent, answered or refused. A quarter of a
    /// short certificate lifetime shortens it (FR-ID-03).
    pub fn rotation_cooldown(&self) -> time::Duration {
        std::cmp::min(self.agent_cert_lifetime / 4, ROTATION_COOLDOWN)
    }

    /// The server passes the supervisor that started its background tasks, so `/readyz` reports a
    /// failing task (NFR-OPS-02).
    pub fn with_supervisor(mut self, supervisor: Supervisor) -> Self {
        self.supervisor = supervisor;
        self
    }

    pub fn supervisor(&self) -> &Supervisor {
        &self.supervisor
    }

    /// The server passes the files that a host downloads here (ADR-0057).
    pub fn with_host_files(mut self, files: HostFiles) -> Self {
        self.host_files = Arc::new(files);
        self
    }

    pub fn host_files(&self) -> &Arc<HostFiles> {
        &self.host_files
    }

    /// The server passes the settings of the job queue here (FR-SC-08).
    pub fn with_queue(mut self, queue: QueueConfig) -> Self {
        self.queue = queue;
        self
    }

    /// The server passes the days for which the control plane keeps the log text. A finished job
    /// takes log and step writes for the same time (FR-LG-02).
    pub fn with_log_retention_days(mut self, days: u32) -> Self {
        self.log_retention_days = days;
        self
    }

    /// The server passes the audit records per minute that the refusals of one agent for one
    /// reason can write.
    pub fn with_audit_refusal_limit(mut self, limit: u32) -> Self {
        self.audit_limiter = Arc::new(AuditLimiter::new(limit));
        self
    }

    pub fn audit_limiter(&self) -> &AuditLimiter {
        &self.audit_limiter
    }

    /// The server passes the alert sender here. It serves the test button of a channel and the
    /// link base of the messages (ADR-0036).
    pub fn with_sender(mut self, sender: Sender) -> Self {
        self.sender = Some(sender);
        self
    }

    /// Sets the time for which a metrics snapshot of a tenant is reused. A test sets zero.
    pub fn with_metrics_ttl(mut self, ttl: time::Duration) -> Self {
        self.metrics_cache = Arc::new(SnapshotCache::new(ttl));
        self
    }

    /// Sets the time for which the dashboard facts of a tenant are reused. A test sets zero.
    pub fn with_dashboard_ttl(mut self, ttl: time::Duration) -> Self {
        self.dashboard_cache = Arc::new(DashboardCache::new(ttl));
        self
    }

    /// Sets the limits of the event streams. A test sets a short heartbeat or a low limit.
    pub fn with_event_limits(mut self, limits: EventLimits) -> Self {
        self.events = Arc::new(EventBus::new(limits));
        self
    }

    pub fn events(&self) -> &EventBus {
        &self.events
    }

    pub fn events_shared(&self) -> Arc<EventBus> {
        Arc::clone(&self.events)
    }

    pub fn dashboard_cache(&self) -> &DashboardCache {
        &self.dashboard_cache
    }

    /// Absent only in a test that does not set it.
    pub fn sender(&self) -> Option<&Sender> {
        self.sender.as_ref()
    }

    pub fn log_retention_days(&self) -> u32 {
        self.log_retention_days
    }

    pub fn progress_throttle(&self) -> &ProgressThrottle<ProgressUpdate> {
        &self.progress_throttle
    }

    pub fn metrics_cache(&self) -> &SnapshotCache {
        &self.metrics_cache
    }

    pub fn listener_stats(&self) -> &Arc<ListenerStats> {
        &self.listener_stats
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn trusted_proxies(&self) -> &TrustedProxies {
        &self.trusted_proxies
    }

    pub fn auth(&self) -> &AuthState {
        &self.auth
    }

    pub fn tenancy(&self) -> &TenancyConfig {
        &self.tenancy
    }

    /// The provider is absent only in a test that does not set it.
    pub fn kek(&self) -> Option<&dyn KekProvider> {
        self.kek.as_deref()
    }

    /// The certificate authority is absent only in a test that does not set it.
    pub fn ca(&self) -> Option<&CaStore> {
        self.ca.as_deref()
    }

    /// The job signing service is absent only in a test that does not set it.
    pub fn job_signing(&self) -> Option<&JobSigningService> {
        self.job_signing.as_ref()
    }

    /// The gRPC endpoint that the enrollment response reports to the agent.
    pub fn agent_endpoint(&self) -> Option<&str> {
        self.agent_endpoint.as_deref()
    }

    /// The in-process map of the live streams (ADR-0026).
    pub fn agent_registry(&self) -> &StreamRegistry {
        &self.agent_registry
    }

    pub fn queue_config(&self) -> &QueueConfig {
        &self.queue
    }

    /// Asks the dispatcher for a pass now. A manual run and a finished job call it.
    pub fn wake_dispatcher(&self) {
        self.dispatch_wake.notify_one();
    }

    /// The signal that the dispatcher loop waits on.
    pub fn dispatch_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.dispatch_wake)
    }

    /// The shared registry, for the batch flush of the `last_seen_at` writes.
    pub fn agent_registry_shared(&self) -> Arc<StreamRegistry> {
        Arc::clone(&self.agent_registry)
    }

    /// How long the control plane has seen the online agents without a break (AC-PR-07).
    pub fn agent_view(&self) -> &AgentView {
        &self.agent_view
    }

    /// The shared view, for the alert loop of AC-ID-06.
    pub fn agent_view_shared(&self) -> Arc<AgentView> {
        Arc::clone(&self.agent_view)
    }
}
