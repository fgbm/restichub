use restichub_db::agents as agents_repo;
use restichub_db::profiles as profiles_repo;
use restichub_db::{AgentId, AgentStatus, MissedRunPolicy, ProfileId, RepositoryId};

use crate::error::ApiError;
use crate::parameters;
use crate::schedule::{Schedule, ScheduleError};
use crate::validation::Reason;
use crate::values::parse_id;

/// The validated fields of a plan create or update.
pub(super) struct PlanInput {
    pub(super) name: String,
    pub(super) profile_id: ProfileId,
    pub(super) agent_id: AgentId,
    pub(super) repository_id: RepositoryId,
    pub(super) cron: String,
    pub(super) time_zone: String,
    pub(super) missed_run_policy: MissedRunPolicy,
    pub(super) enabled: bool,
    pub(super) rpo_seconds: Option<i32>,
    /// What this plan sets instead of the values on the host (FR-PF-10).
    pub(super) parameter_values: Vec<restichub_db::parameters::ParameterValue>,
}

/// The smallest and the largest recovery point objective, in seconds (ADR-0036).
const MIN_RPO_SECONDS: i32 = 900;

const MAX_RPO_SECONDS: i32 = 34_560_000;

pub(super) fn validate_rpo(value: Option<i32>) -> Result<Option<i32>, ApiError> {
    match value {
        Some(seconds) if seconds < MIN_RPO_SECONDS => {
            Err(ApiError::invalid_field("rpo_seconds", Reason::TooShort))
        }
        Some(seconds) if seconds > MAX_RPO_SECONDS => {
            Err(ApiError::invalid_field("rpo_seconds", Reason::TooLong))
        }
        other => Ok(other),
    }
}

/// The request fields that a plan create and a plan update share.
pub(super) struct PlanPayload<'a> {
    pub(super) name: Option<String>,
    pub(super) profile_id: &'a str,
    pub(super) agent_id: &'a str,
    pub(super) repository_id: &'a str,
    pub(super) cron: &'a str,
    pub(super) time_zone: &'a str,
    pub(super) missed_run_policy: MissedRunPolicy,
    pub(super) enabled: bool,
}

pub(super) fn validate_input(payload: PlanPayload<'_>) -> Result<PlanInput, ApiError> {
    let name = crate::validation::validate_record_name("name", &payload.name.unwrap_or_default())?;
    let profile_id = parse_id("profile_id", payload.profile_id)?;
    let agent_id = parse_id("agent_id", payload.agent_id)?;
    // The plan always names its repository, so a request without one is refused here (ADR-0047).
    if payload.repository_id.trim().is_empty() {
        return Err(ApiError::invalid_field("repository_id", Reason::Empty));
    }
    let repository_id = parse_id("repository_id", payload.repository_id)?;
    let cron = payload.cron.trim().to_owned();
    let time_zone = payload.time_zone.trim().to_owned();
    // A schedule that the cron parser refuses names the fields here, so the handler and the preview
    // agree on the reason.
    Schedule::parse(&cron, &time_zone)
        .map_err(|error| schedule_error_to_api(profile_field(error), error))?;
    Ok(PlanInput {
        name,
        profile_id,
        agent_id,
        repository_id,
        cron,
        time_zone,
        missed_run_policy: payload.missed_run_policy,
        enabled: payload.enabled,
        rpo_seconds: None,
        parameter_values: Vec::new(),
    })
}

/// Names the invalid field of a schedule error at save time.
pub(super) fn profile_field(error: ScheduleError) -> &'static str {
    match error {
        ScheduleError::Cron => "cron",
        ScheduleError::TimeZone => "time_zone",
        ScheduleError::Search => "cron",
    }
}

pub(crate) fn parse_schedule(cron: &str, time_zone: &str) -> Result<Schedule, ApiError> {
    Schedule::parse(cron, time_zone)
        .map_err(|error| schedule_error_to_api(profile_field(error), error))
}

pub(super) fn schedule_error_to_api(field: &'static str, error: ScheduleError) -> ApiError {
    match error {
        ScheduleError::Cron => ApiError::invalid_field(field, Reason::InvalidFormat),
        ScheduleError::TimeZone => ApiError::invalid_field(field, Reason::Unknown),
        // A cron expression that names no instant, such as `0 0 31 2 *`, fails the search for the
        // first fire time. The save-time check refuses it with the cron field (FR-SC-01).
        ScheduleError::Search => ApiError::invalid_field(field, Reason::InvalidFormat),
    }
}

/// The next fire time for an enabled plan. A disabled plan holds none.
pub(crate) fn next_run_at(
    schedule: &Schedule,
    enabled: bool,
    now: time::OffsetDateTime,
) -> Result<Option<time::OffsetDateTime>, ApiError> {
    if !enabled {
        return Ok(None);
    }
    schedule
        .next_after(now)
        .map(Some)
        .map_err(|error| schedule_error_to_api("cron", error))
}

/// Refuses a profile, an agent or a repository that is not in the tenant, an agent that is revoked
/// (FR-TN-01, FR-ID-04), and an agent other than the host of a local repository (ADR-0046).
///
/// The function also keeps the plan complete (FR-PF-11): every submitted value must name a declared
/// parameter with the declared kind, a secret value must name a secret of the purpose `hook_secret`,
/// and each required parameter must have a value from the plan, the host or the default.
pub(super) async fn check_references(
    tx: &mut restichub_db::TenantTx<'_>,
    plan: Option<restichub_db::PlanId>,
    profile_id: ProfileId,
    agent_id: AgentId,
    repository_id: RepositoryId,
    plan_values: &[restichub_db::parameters::ParameterValue],
    now: time::OffsetDateTime,
) -> Result<(), ApiError> {
    // The advisory lock of the parameter writes is already held, so the profile and the host do not
    // change under this check (FR-PF-11).
    let profile = match profiles_repo::get(tx, profile_id).await? {
        Some(profile) => profile,
        None => return Err(ApiError::invalid_field("profile_id", Reason::Unknown)),
    };
    let Some(agent) = agents_repo::get(tx, agent_id).await? else {
        return Err(ApiError::invalid_field("agent_id", Reason::Unknown));
    };
    if agent.status != AgentStatus::Active {
        return Err(ApiError::invalid_field("agent_id", Reason::Unknown));
    }
    let Some(repository) = restichub_db::repositories::get_for_update(tx, repository_id).await?
    else {
        return Err(ApiError::invalid_field("repository_id", Reason::Unknown));
    };
    // A local repository lives on the disk of its repository host, so a plan of it runs there only.
    // The update lock on the repository row is not part of the parameter invariant: the repository
    // write takes it first, so its host cannot change between this check and the write (ADR-0046).
    crate::jobs::ensure_repository_host(&repository, agent_id)?;
    let definitions = parameters::from_row(&profile.parameters)?;
    // A name cannot have two kinds on one host, because the host holds one value for each name
    // (ADR-0047).
    crate::parameters::check_kinds_of_host(
        tx,
        agent_id,
        profile_id,
        plan,
        "parameter_values",
        &definitions,
    )
    .await?;
    crate::parameters::check_declared_values(&definitions, plan_values, "parameter_values")?;
    crate::parameters::check_secret_values(tx, plan_values, "parameter_values").await?;
    let host_values = restichub_db::parameters::agent_values(tx, agent_id).await?;
    // The value check runs before the compile, so the refusal names every parameter that a source
    // misses (FR-PF-11, AC-PF-06).
    let missing = parameters::missing_required(&definitions, plan_values, &host_values);
    if !missing.is_empty() {
        return Err(ApiError::parameters(
            "parameter_values",
            Reason::ParameterMissing,
            missing,
        ));
    }
    let resolved = parameters::resolve(&definitions, plan_values, &host_values);
    // The stored profile must compile for the operating system of the agent (FR-PF-05). The compile
    // refuses a missing path for that operating system and a parameter that has no value with a
    // field error.
    crate::profiles::compile_for_agent(&profile, repository_id, &agent, resolved, now)?;
    Ok(())
}
