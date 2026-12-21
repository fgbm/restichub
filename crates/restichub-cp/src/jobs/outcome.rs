use restichub_db::jobs::JobOutcome;
use restichub_db::{JobKind, JobResultCode, JobStatus};
use restichub_proto::agent::v1::{JobResult, JobStatus as ProtoJobStatus};

/// The largest accepted error code from an agent (FR-PR-08).
const MAX_RESULT_MESSAGE_LEN: usize = 64;

/// The error code of a job with a script that the control plane delivered again after a restart
/// of the agent. The agent sends it with the outcome `failed` (ADR-0037); the control plane stores
/// an interrupted backup as cancelled (FR-MN-03).
pub(super) const INTERRUPTED_CODE: &str = "interrupted";

/// Maps the typed outcome of a `JobResult` to the stored outcome (FR-AG-09).
///
/// The error code from the agent is bounded and sanitized, so a malicious agent cannot store a huge
/// value or a control character (FR-PR-08).
pub(super) fn outcome_of(result: &JobResult, kind: JobKind) -> Option<JobOutcome> {
    let outcome = ProtoJobStatus::try_from(result.outcome).ok()?;
    let result_code = match outcome {
        ProtoJobStatus::Succeeded => JobResultCode::Succeeded,
        ProtoJobStatus::Failed => JobResultCode::Failed,
        ProtoJobStatus::ConfigError => JobResultCode::ConfigError,
        ProtoJobStatus::NotInitialized => JobResultCode::NotInitialized,
        ProtoJobStatus::Cancelled => JobResultCode::Cancelled,
        ProtoJobStatus::SucceededWithWarnings => JobResultCode::SucceededWithWarnings,
        ProtoJobStatus::RepositoryLocked => JobResultCode::RepositoryLocked,
        ProtoJobStatus::Unspecified => return None,
    };
    // An honest agent sends `interrupted` only for a job with a script, and only a backup has one.
    // The lost acknowledgement is no fault of the backup, and the RPO alert catches the missed
    // backup. No alert covers another kind, so it stays failed (FR-MN-03).
    let interrupted = kind == JobKind::Backup
        && result_code == JobResultCode::Failed
        && result
            .error
            .as_ref()
            .is_some_and(|error| error.code == INTERRUPTED_CODE);
    let result_code = if interrupted {
        JobResultCode::Cancelled
    } else {
        result_code
    };
    let status = match result_code {
        JobResultCode::Succeeded | JobResultCode::SucceededWithWarnings => JobStatus::Succeeded,
        JobResultCode::Failed
        | JobResultCode::RepositoryLocked
        | JobResultCode::ConfigError
        | JobResultCode::NotInitialized
        | JobResultCode::AccessError
        | JobResultCode::Incompatible
        | JobResultCode::Cancelled => JobStatus::Failed,
    };
    // The typed code says all: the agent repeats it as the error code of the job.
    let typed = matches!(
        result_code,
        JobResultCode::SucceededWithWarnings | JobResultCode::RepositoryLocked
    );
    let result_message = result
        .error
        .as_ref()
        .filter(|_| !typed)
        .map(|error| error.code.as_str())
        .filter(|code| {
            !code.is_empty()
                && code.len() <= MAX_RESULT_MESSAGE_LEN
                && !restichub_proto::validate::has_forbidden(code)
        })
        .map(str::to_owned);
    Some(JobOutcome {
        status,
        result_code,
        result_message,
        result_params: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use restichub_db::{JobKind, JobResultCode, JobStatus};
    use restichub_proto::agent::v1::{ErrorDetail, JobResult, JobStatus as ProtoJobStatus};

    use super::outcome_of;

    fn result(outcome: ProtoJobStatus) -> JobResult {
        JobResult {
            job_id: "job-1".to_owned(),
            outcome: outcome as i32,
            ..JobResult::default()
        }
    }

    #[test]
    fn fr_ag_09_a_job_with_warnings_is_not_a_plain_success() {
        let outcome = outcome_of(
            &result(ProtoJobStatus::SucceededWithWarnings),
            JobKind::Backup,
        )
        .expect("the outcome must map");
        assert_eq!(outcome.status, JobStatus::Succeeded);
        assert_eq!(outcome.result_code, JobResultCode::SucceededWithWarnings);
        assert_eq!(outcome.result_message, None);
        let plain = outcome_of(&result(ProtoJobStatus::Succeeded), JobKind::Backup)
            .expect("the outcome must map");
        assert_eq!(plain.result_code, JobResultCode::Succeeded);
        assert_eq!(plain.result_message, None);
    }

    fn failed_with(code: &str) -> JobResult {
        JobResult {
            error: Some(ErrorDetail {
                code: code.to_owned(),
                params: Vec::new(),
            }),
            ..result(ProtoJobStatus::Failed)
        }
    }

    #[test]
    fn ac_mn_10_an_interrupted_backup_is_cancelled_and_keeps_its_reason() {
        let outcome =
            outcome_of(&failed_with("interrupted"), JobKind::Backup).expect("the outcome must map");
        assert_eq!(outcome.status, JobStatus::Failed);
        assert_eq!(outcome.result_code, JobResultCode::Cancelled);
        assert_eq!(outcome.result_message.as_deref(), Some("interrupted"));
    }

    #[test]
    fn ac_mn_10_another_kind_interrupted_stays_failed() {
        for kind in [
            JobKind::Check,
            JobKind::Forget,
            JobKind::Prune,
            JobKind::Init,
            JobKind::TestAccess,
            JobKind::Restore,
        ] {
            let outcome =
                outcome_of(&failed_with("interrupted"), kind).expect("the outcome must map");
            assert_eq!(outcome.result_code, JobResultCode::Failed, "{kind:?}");
            assert_eq!(outcome.result_message.as_deref(), Some("interrupted"));
        }
    }

    #[test]
    fn ac_mn_10_a_failure_is_not_an_interruption() {
        for code in ["step_failed", "hook_failed", "agent_internal_error"] {
            let outcome =
                outcome_of(&failed_with(code), JobKind::Backup).expect("the outcome must map");
            assert_eq!(outcome.status, JobStatus::Failed);
            assert_eq!(outcome.result_code, JobResultCode::Failed, "{code}");
        }
        let succeeded = JobResult {
            error: failed_with("interrupted").error,
            ..result(ProtoJobStatus::Succeeded)
        };
        let outcome = outcome_of(&succeeded, JobKind::Backup).expect("the outcome must map");
        assert_eq!(outcome.result_code, JobResultCode::Succeeded);
    }

    #[test]
    fn fr_sc_05_a_locked_repository_is_a_typed_failure() {
        let outcome = outcome_of(&result(ProtoJobStatus::RepositoryLocked), JobKind::Backup)
            .expect("the outcome must map");
        assert_eq!(outcome.status, JobStatus::Failed);
        assert_eq!(outcome.result_code, JobResultCode::RepositoryLocked);
        assert_eq!(outcome.result_message, None);
    }
}
