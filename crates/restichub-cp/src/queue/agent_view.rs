use std::collections::HashMap;

use restichub_db::TenantId;
use time::OffsetDateTime;

use super::config::PASS_STATEMENT_TIMEOUT;

/// How long the control plane waits before it judges a running job by the absence of its agent, and
/// before it judges the absence of an agent for the alert "Host offline" (AC-PR-07, AC-ID-06).
///
/// The agent repeats a stored result at every connection, so a job that still runs is not lost. The
/// agent waits at most `BACKOFF_MAX` of 60 s between two attempts (`restichub-agent`,
/// `stream::BACKOFF_MAX`), so the wait holds twice that delay.
pub const RECONNECT_GRACE: time::Duration = time::Duration::minutes(2);

/// How long the run of failed passes of a tenant may last before the control plane warns about it.
/// A pass of one tenant that keeps failing keeps every absence test of that tenant off (see
/// [`AgentView`]), so the warning tells the operator why no absence arrives. The run ends only
/// after passes that read the agents for the whole [`RECONNECT_GRACE`], and the warning repeats at
/// this interval while the run continues.
const LONG_GRACE_WARN: time::Duration = time::Duration::minutes(15);

/// How often the warning about a pass that passed the statement timeout repeats for a tenant.
const TIMEOUT_WARN: time::Duration = time::Duration::minutes(15);

/// When the control plane may judge an agent by its absence (AC-PR-07, AC-ID-06).
///
/// The registry of the online agents starts empty, and a database outage hides every agent, so a
/// running job looks lost and a host looks silent while its agent is still on its way back. The
/// wait starts again with the first pass that read the agents after the start of the process or
/// after a pass that could not read them.
///
/// The wait is kept for each tenant. A pass that fails in the tenant of one organization must not
/// hide a host of another organization for as long as it fails. The dispatcher, the stale lock
/// recovery and the alert evaluation read the wait of the tenant; the alert evaluation holds no
/// timer of its own.
#[derive(Debug, Default)]
pub struct AgentView {
    tenants: std::sync::Mutex<HashMap<TenantId, TenantGrace>>,
}

/// The wait of one tenant, and the run of failed passes that keeps it running.
#[derive(Debug, Default, Clone, Copy)]
struct TenantGrace {
    /// The first pass that read the agents again, while the wait runs.
    reading_since: Option<OffsetDateTime>,
    /// The first failed pass of the run that the current wait belongs to.
    failing_since: Option<OffsetDateTime>,
    /// When the warning about the current run of failures last went out.
    warned_at: Option<OffsetDateTime>,
    /// When the warning about a statement timeout last went out.
    timeout_warned_at: Option<OffsetDateTime>,
}

impl TenantGrace {
    fn passed(&mut self, now: OffsetDateTime) {
        let since = *self.reading_since.get_or_insert(now);
        if now < since + RECONNECT_GRACE {
            return;
        }
        // The agents were readable for the whole wait, so the run of failures has ended.
        self.failing_since = None;
        self.warned_at = None;
    }

    fn failed(&mut self, now: OffsetDateTime) -> Option<OffsetDateTime> {
        self.reading_since = None;
        let failing_since = *self.failing_since.get_or_insert(now);
        let warn = now >= failing_since + LONG_GRACE_WARN
            && self
                .warned_at
                .is_none_or(|warned| now >= warned + LONG_GRACE_WARN);
        if !warn {
            return None;
        }
        self.warned_at = Some(now);
        Some(failing_since)
    }

    /// Warns about a pass that a statement timeout ended, at most once per `TIMEOUT_WARN`, so a
    /// tenant that stays slow does not fill the log.
    fn timed_out(&mut self, tenant: TenantId, now: OffsetDateTime) {
        let warn = self
            .timeout_warned_at
            .is_none_or(|warned| now >= warned + TIMEOUT_WARN);
        if warn {
            tracing::warn!(
                tenant = %tenant,
                seconds = PASS_STATEMENT_TIMEOUT.whole_seconds(),
                "the pass of a tenant passed the statement timeout, so its agent_lost, timed_out \
                 and Host offline checks stay off until a pass succeeds"
            );
            self.timeout_warned_at = Some(now);
        }
    }
}

fn warn_long_grace(tenant: TenantId, failing_since: OffsetDateTime, now: OffsetDateTime) {
    tracing::warn!(
        tenant = %tenant,
        minutes = (now - failing_since).whole_minutes(),
        "the pass of a tenant keeps failing, so the control plane judges no absent agent there"
    );
}

impl AgentView {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<TenantId, TenantGrace>> {
        self.tenants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Records a pass that read the agents of the tenant. The run of failed passes of the tenant
    /// ends only after a pass that found the agents readable for the whole wait.
    pub fn passed(&self, tenant: TenantId, now: OffsetDateTime) {
        self.lock().entry(tenant).or_default().passed(now);
    }

    /// Records that a pass of the tenant could not read or write. The wait of that tenant starts
    /// again with its next pass, and a warning goes out when the tenant stays in it.
    pub fn failed(&self, tenant: TenantId, now: OffsetDateTime) {
        if let Some(since) = self.lock().entry(tenant).or_default().failed(now) {
            warn_long_grace(tenant, since, now);
        }
    }

    /// Records that a pass could not read the list of the tenants. The wait of every tenant starts
    /// again with its next pass.
    pub fn all_failed(&self, now: OffsetDateTime) {
        for (tenant, grace) in self.lock().iter_mut() {
            if let Some(since) = grace.failed(now) {
                warn_long_grace(*tenant, since, now);
            }
        }
    }

    /// Records a pass that a statement timeout ended, and warns at most once per `TIMEOUT_WARN`
    /// for the tenant.
    pub fn timed_out(&self, tenant: TenantId, now: OffsetDateTime) {
        self.lock()
            .entry(tenant)
            .or_default()
            .timed_out(tenant, now);
    }

    /// True when the control plane read the agents of the tenant for at least [`RECONNECT_GRACE`].
    pub fn judges_absence(&self, tenant: TenantId, now: OffsetDateTime) -> bool {
        self.lock()
            .get(&tenant)
            .and_then(|grace| grace.reading_since)
            .is_some_and(|since| now >= since + RECONNECT_GRACE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_start() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).expect("a valid time")
    }

    fn tenant() -> TenantId {
        TenantId::new()
    }

    #[test]
    fn ac_pr_07_the_absence_of_an_agent_counts_only_after_the_reconnect_grace() {
        let view = AgentView::default();
        let start = at_start();
        let tenant = tenant();
        assert!(
            !view.judges_absence(tenant, start + time::Duration::hours(1)),
            "no pass has read the agents of the tenant"
        );
        view.passed(tenant, start);
        assert!(!view.judges_absence(tenant, start), "the grace runs");
        assert!(!view.judges_absence(tenant, start + RECONNECT_GRACE - time::Duration::SECOND));
        assert!(view.judges_absence(tenant, start + RECONNECT_GRACE));
        assert!(
            view.judges_absence(tenant, start + time::Duration::hours(3)),
            "a later pass keeps the start"
        );
    }

    #[test]
    fn ac_pr_07_a_failed_pass_starts_the_reconnect_grace_again() {
        let view = AgentView::default();
        let start = at_start();
        let tenant = tenant();
        view.passed(tenant, start);
        let back = start + time::Duration::hours(1);
        assert!(view.judges_absence(tenant, back));

        view.failed(tenant, back);
        assert!(
            !view.judges_absence(tenant, back),
            "the view is not reliable again"
        );
        view.passed(tenant, back);
        assert!(
            !view.judges_absence(tenant, back),
            "the grace counts from here"
        );
        assert!(view.judges_absence(tenant, back + RECONNECT_GRACE));
    }

    #[test]
    fn ac_pr_07_a_failed_pass_of_one_tenant_keeps_the_grace_of_another() {
        let view = AgentView::default();
        let start = at_start();
        let (first, second) = (tenant(), tenant());
        view.passed(first, start);
        view.passed(second, start);
        let back = start + time::Duration::hours(1);
        assert!(view.judges_absence(first, back));
        assert!(view.judges_absence(second, back));

        view.failed(second, back);
        assert!(!view.judges_absence(second, back));
        assert!(
            view.judges_absence(first, back),
            "the failure of one tenant does not hide the agents of another"
        );

        let later = back + time::Duration::hours(3);
        view.failed(second, later);
        assert!(!view.judges_absence(second, later));
        view.passed(second, later);
        assert!(
            !view.judges_absence(second, later),
            "the next pass that reads the agents starts the grace again"
        );
        assert!(view.judges_absence(second, later + RECONNECT_GRACE));
    }

    /// Runs the dispatcher passes of one tenant in their production order, and returns the number
    /// of warnings that the control plane wrote.
    fn passes(
        grace: &mut TenantGrace,
        from: OffsetDateTime,
        to: OffsetDateTime,
        step: time::Duration,
    ) -> u32 {
        let mut warnings = 0;
        let mut now = from;
        while now < to {
            grace.passed(now);
            if grace.failed(now).is_some() {
                warnings += 1;
            }
            now += step;
        }
        warnings
    }

    #[test]
    fn ac_pr_07_a_tenant_in_the_grace_warns_once_after_the_long_grace() {
        let mut grace = TenantGrace::default();
        let start = at_start();
        let warnings = passes(
            &mut grace,
            start,
            start + time::Duration::minutes(16),
            time::Duration::seconds(2),
        );
        assert_eq!(
            warnings, 1,
            "the pass of the tenant failed at every turn for 16 minutes"
        );
    }

    #[test]
    fn ac_pr_07_a_tenant_that_fails_once_each_90_seconds_warns_after_the_long_grace() {
        // The first pass fails, and the passes in between read the agents. Each read is shorter
        // than the grace, so the run of failures does not end and the warning still arrives.
        let mut grace = TenantGrace::default();
        let start = at_start();
        let step = time::Duration::seconds(2);
        let mut since_failure = time::Duration::seconds(90);
        let mut warnings = 0;
        let mut now = start;
        while now < start + time::Duration::minutes(16) {
            grace.passed(now);
            if since_failure >= time::Duration::seconds(90) {
                since_failure = time::Duration::ZERO;
                if grace.failed(now).is_some() {
                    warnings += 1;
                }
            }
            since_failure += step;
            now += step;
        }
        assert_eq!(warnings, 1, "the grace of the tenant never ends");
    }

    #[test]
    fn ac_pr_07_a_clean_grace_ends_the_run_of_failures_of_the_tenant() {
        let mut grace = TenantGrace::default();
        let start = at_start();
        let step = time::Duration::seconds(2);
        grace.passed(start);
        assert!(
            grace.failed(start).is_none(),
            "a first failure is too young to warn"
        );

        let later = start + LONG_GRACE_WARN;
        let mut now = start + step;
        while now < later {
            grace.passed(now);
            now += step;
        }
        assert!(
            grace.failed(later).is_none(),
            "no absence test of the tenant stayed off for 15 minutes, so there is nothing to warn about"
        );
    }

    #[test]
    fn ac_id_06_a_failed_read_of_the_tenant_list_starts_every_grace_again() {
        let view = AgentView::default();
        let start = at_start();
        let (first, second) = (tenant(), tenant());
        view.passed(first, start);
        view.passed(second, start);
        let back = start + time::Duration::hours(1);
        assert!(view.judges_absence(first, back));

        view.all_failed(back);
        assert!(!view.judges_absence(first, back));
        assert!(!view.judges_absence(second, back));

        view.passed(first, back);
        assert!(
            !view.judges_absence(first, back),
            "the grace counts from here"
        );
        assert!(view.judges_absence(first, back + RECONNECT_GRACE));
    }
}
