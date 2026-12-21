use super::closed_set;

closed_set! {
    /// What a job does: a backup, a restore, an initialization or an access test, a listing of a
    /// repository, or a maintenance step.
    pub enum JobKind {
        /// Creates a new restic repository when the repository does not exist (FR-RP-02).
        Init = "init",
        /// Reads the repository configuration (FR-RP-02).
        TestAccess = "test_access",
        /// Creates one snapshot of the selected paths on the agent.
        Backup = "backup",
        /// Tests the repository structure.
        Check = "check",
        /// Applies the retention policy.
        Forget = "forget",
        /// Removes unused data.
        Prune = "prune",
        /// Restores a snapshot.
        Restore = "restore",
        /// Removes stale locks.
        Unlock = "unlock",
        /// Removes every lock of a repository. Only an Admin action starts it (FR-SC-06).
        UnlockAll = "unlock_all",
        /// Lists the snapshots of a repository for the Restore screen (FR-RS-01).
        Snapshots = "snapshots",
        /// Lists one directory of a snapshot for the Restore screen (FR-RS-02).
        Ls = "ls",
        /// A job that does not fit any other kind of the closed set.
        Other = "other",
    }
}

/// The kinds that share the repository ([`JobKind::shares_repository`]), as the SQL list of a
/// predicate. The partial unique index `jobs_active_repository` counts the same kinds, so a change
/// here also needs a migration that rebuilds the index.
macro_rules! shared_kinds {
    () => {
        "'backup', 'snapshots', 'ls', 'restore'"
    };
}
pub(crate) use shared_kinds;

/// The kinds whose success proves that the repository holds no lock ([`JobKind::holds_exclusive_lock`]),
/// as the SQL list of a predicate.
macro_rules! exclusive_lock_kinds {
    () => {
        "'check', 'forget', 'prune', 'unlock', 'unlock_all'"
    };
}
pub(crate) use exclusive_lock_kinds;

impl JobKind {
    /// True for a kind that runs next to another job on its repository (FR-SC-04).
    pub fn shares_repository(self) -> bool {
        matches!(
            self,
            Self::Backup | Self::Snapshots | Self::Ls | Self::Restore
        )
    }

    /// True for a kind that runs alone on its repository (FR-SC-04).
    ///
    /// An exclusive kind starts only when no job runs on the repository, and no job starts while it
    /// runs. The other kinds share the repository up to the limit of the queue.
    pub fn is_exclusive(self) -> bool {
        matches!(
            self,
            Self::Init | Self::Check | Self::Forget | Self::Prune | Self::Unlock | Self::UnlockAll
        )
    }

    /// True for a kind whose success proves that the repository holds no lock (FR-SC-06).
    ///
    /// `check`, `forget` and `prune` take the exclusive lock of restic, so a success proves that no
    /// lock held the repository. `unlock` and `unlock_all` take no lock; they remove the locks, so
    /// their success proves the same. A kind that shares the repository runs next to a lock, so its
    /// success proves nothing.
    pub fn holds_exclusive_lock(self) -> bool {
        matches!(
            self,
            Self::Check | Self::Forget | Self::Prune | Self::Unlock | Self::UnlockAll
        )
    }

    /// True for a kind that runs once for a repository (ADR-0050).
    ///
    /// A person starts a `restore` and a `test_access`, and an Administrator starts an `init` and an
    /// `unlock_all`. The control plane starts an `unlock` after an agent loss. The maintenance
    /// schedule repeats `check`, `forget` and `prune`, so their alerts close at their next success
    /// (ADR-0036).
    pub fn is_one_time(self) -> bool {
        matches!(
            self,
            Self::Restore | Self::TestAccess | Self::Init | Self::Unlock | Self::UnlockAll
        )
    }

    /// True for a job that answers a person who waits in the Restore screen. It does not wait
    /// behind the jobs of its agent, because a long backup would hold the screen for hours.
    pub fn is_interactive(self) -> bool {
        matches!(self, Self::Snapshots | Self::Ls)
    }
}

closed_set! {
    /// Where a job is between the queue and its result.
    ///
    /// `queued` is the state before the send and `sent` the state after it, until the agent
    /// acknowledges the job.
    pub enum JobStatus {
        /// The row exists; the control plane did not send the job.
        Queued = "queued",
        /// The control plane sent the job to the agent over the stream.
        Sent = "sent",
        /// The agent acknowledged the job and runs it (FR-PR-06).
        Running = "running",
        /// The job finished and every step reported success to the control plane.
        Succeeded = "succeeded",
        /// The job finished and at least one step reported a failure.
        Failed = "failed",
        /// The job expired before the agent ran it, so the control plane discards it (FR-SC-07).
        Expired = "expired",
        /// The repository stayed locked after the last retry, so the queue gave up (FR-SC-05).
        DeadLetter = "dead_letter",
    }
}

impl JobStatus {
    /// True for a terminal status. A job in a terminal status never changes again.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Expired | Self::DeadLetter
        )
    }
}

closed_set! {
    /// The final outcome of a job, as one of the values below.
    // The value comes from the `outcome` field of the `JobResult` message.
    pub enum JobResultCode {
        /// Every step succeeded.
        Succeeded = "succeeded",
        /// A step failed, so the job result carries the status of that step.
        Failed = "failed",
        /// The repository password or the backend credentials are wrong (AC-RP-01).
        ConfigError = "config_error",
        /// The repository does not exist. A test_access job reports it (FR-RP-02).
        NotInitialized = "not_initialized",
        /// The repository is not at the stored location on this host. A `not_initialized` result on an
        /// initialized repository gives this code: the path, the mount or the host changed.
        AccessError = "access_error",
        /// The control plane cancelled the job (FR-AG-10).
        Cancelled = "cancelled",
        /// Every step finished, but restic reported warnings (exit code 3).
        SucceededWithWarnings = "succeeded_with_warnings",
        /// A lock on the repository stopped the job (restic exit code 11, FR-SC-05).
        RepositoryLocked = "repository_locked",
        /// An option of the profile needs a newer restic than the agent has (AC-AG-09).
        Incompatible = "incompatible",
    }
}

closed_set! {
    /// The kind of a planned step, as the job detail shows it.
    pub enum PlannedKind {
        Backup = "backup",
        /// A step of an allow-list hook in a job that ran before ADR-0040. The history keeps the row.
        Hook = "hook",
        Script = "script",
        /// A step of another kind: the job detail needs no more.
        Other = "other",
    }
}

closed_set! {
    /// Position of a script in the job.
    pub enum PlannedPhase {
        Before = "before",
        After = "after",
        OnSuccess = "on_success",
        OnError = "on_error",
        Finally = "finally",
    }
}

closed_set! {
    /// How one step of a job ended. The agent maps the restic exit code to it.
    pub enum StepStatus {
        Success = "success",
        Warning = "warning",
        Retry = "retry",
        ConfigError = "config_error",
        Cancelled = "cancelled",
        Failed = "failed",
        Skipped = "skipped",
    }
}

closed_set! {
    /// Where a log line came from: a restic stream or the agent itself.
    pub enum LogStream {
        Stdout = "stdout",
        Stderr = "stderr",
        Agent = "agent",
    }
}

closed_set! {
    /// The level that the control plane derives for a job log line.
    pub enum LogLevel {
        Info = "info",
        Warn = "warn",
        Error = "error",
    }
}
