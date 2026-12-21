use std::fmt::Debug;

use sqlx::Encode;
use sqlx::postgres::{PgArgumentBuffer, Postgres};

use super::*;
use crate::alerts::{AlertKind, AlertStatus, DeliveryEvent, DeliveryStatus};
use crate::channels::ChannelKind;
use crate::host_installation::ResticSource;

fn one_string_for_each_variant<T>(
    all: &[T],
    as_str: fn(T) -> &'static str,
    parse: fn(&str) -> Option<T>,
) where
    T: Copy + Debug + PartialEq + serde::Serialize + for<'q> Encode<'q, Postgres>,
{
    for value in all.iter().copied() {
        let text = as_str(value);
        assert_eq!(parse(text), Some(value), "{value:?}");
        assert_eq!(serde_json::json!(value), text, "{value:?}");
        let mut column = PgArgumentBuffer::default();
        let _ = value.encode_by_ref(&mut column).expect("encode the value");
        assert_eq!(&column[..], text.as_bytes(), "{value:?}");
    }
    assert_eq!(parse("nope"), None);
}

macro_rules! check_sets {
    ($($name:ident),+ $(,)?) => {
        $(one_string_for_each_variant(&$name::ALL, $name::as_str, $name::parse);)+
    };
}

#[test]
fn the_database_and_the_api_use_the_same_string() {
    check_sets!(
        ActorType,
        AdminState,
        AgentStatus,
        AlertKind,
        AlertStatus,
        BackendKind,
        CaRole,
        ChannelKind,
        DeliveryEvent,
        DeliveryStatus,
        JobKind,
        JobResultCode,
        JobStatus,
        LogLevel,
        LogStream,
        MaintenanceTask,
        MissedRunPolicy,
        ParameterKind,
        PlannedKind,
        PlannedPhase,
        ResticSource,
        Role,
        ScheduleFailureReason,
        SecretUsageKind,
        ServerScriptsState,
        SigningKeyRole,
        StepStatus,
        TenantStatus,
    );
}

#[test]
fn the_admin_state_follows_the_number_of_active_admins() {
    assert_eq!(AdminState::from_active_admins(0), AdminState::None);
    assert_eq!(AdminState::from_active_admins(2), AdminState::Present);
}

#[test]
fn a_finished_job_has_a_terminal_status() {
    let open: Vec<JobStatus> = JobStatus::ALL
        .into_iter()
        .filter(|status| !status.is_terminal())
        .collect();
    assert_eq!(
        open,
        [JobStatus::Queued, JobStatus::Sent, JobStatus::Running]
    );
}

#[test]
fn the_sql_list_of_the_shared_kinds_holds_the_enum_rule() {
    let list = shared_kinds!();
    for kind in JobKind::ALL {
        assert_eq!(
            list.contains(&format!("'{}'", kind.as_str())),
            kind.shares_repository(),
            "{}",
            kind.as_str()
        );
    }
}

#[test]
fn the_sql_list_of_the_exclusive_lock_kinds_holds_the_enum_rule() {
    let list = exclusive_lock_kinds!();
    for kind in JobKind::ALL {
        assert_eq!(
            list.contains(&format!("'{}'", kind.as_str())),
            kind.holds_exclusive_lock(),
            "{}",
            kind.as_str()
        );
    }
}

#[test]
fn the_one_time_kinds_skip_the_kinds_of_the_maintenance_schedule() {
    let one_time: Vec<&str> = JobKind::ALL
        .iter()
        .filter(|kind| kind.is_one_time())
        .map(|kind| kind.as_str())
        .collect();
    assert_eq!(
        one_time,
        ["init", "test_access", "restore", "unlock", "unlock_all"]
    );
}
