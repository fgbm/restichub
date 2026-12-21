use super::{JobKind, closed_set};

closed_set! {
    /// How many jobs the scheduler creates after a downtime, or after an agent was not active.
    pub enum MissedRunPolicy {
        /// One job for each missed fire time.
        RunAll = "run_all",
        /// One job for the latest missed fire time.
        LatestOnly = "latest_only",
        /// No job for a missed fire time.
        Skip = "skip",
    }
}

closed_set! {
    /// Why the scheduler could not process a plan or a maintenance schedule.
    // The user interface shows a text for each variant.
    pub enum ScheduleFailureReason {
        /// A database error stopped the pass. The scheduler tries again after a pause.
        DatabaseError = "database_error",
        /// The cron expression is not valid for this version of the control plane.
        InvalidCron = "invalid_cron",
        /// The time zone is not a known IANA name for this version of the control plane.
        UnknownTimeZone = "unknown_time_zone",
        /// The cron expression has no fire time within the search limit of the cron library.
        NoFireTime = "no_fire_time",
    }
}

impl ScheduleFailureReason {
    /// True when a retry cannot succeed: the user has to edit the schedule.
    pub fn is_permanent(self) -> bool {
        !matches!(self, Self::DatabaseError)
    }
}

closed_set! {
    /// The maintenance task of a repository schedule.
    pub enum MaintenanceTask {
        /// The `forget` steps of every profile, then one `prune` step.
        Retention = "retention",
        /// One `check` step, with the data subset of the first profile that sets one.
        Check = "check",
    }
}

impl MaintenanceTask {
    /// The retention cycle is one `forget` job that also holds the `prune` step. The check is a
    /// `check` job.
    pub fn job_kind(self) -> JobKind {
        match self {
            Self::Retention => JobKind::Forget,
            Self::Check => JobKind::Check,
        }
    }
}
