use restichub_db::plans::Plan;
use restichub_db::{AgentStatus, MissedRunPolicy, PlanId};
use serde::Serialize;
use serde_json::json;
use time::Duration;
use utoipa::ToSchema;

use super::input::PlanInput;
use crate::alerts::rpo::{self, RpoState};
use crate::error::ApiError;
use crate::parameters::{self, PlanParameterValueView};
use crate::schedule_failure::ScheduleFailureView;
use crate::values::format_time;

/// One plan with its display values.
#[derive(Debug, Serialize, ToSchema)]
pub struct PlanView {
    pub id: String,
    pub name: String,
    pub profile_id: String,
    pub profile_name: String,
    pub repository_id: String,
    pub agent_id: String,
    pub agent_hostname: String,
    pub cron: String,
    pub time_zone: String,
    pub missed_run_policy: MissedRunPolicy,
    pub enabled: bool,
    /// The stored recovery point objective in seconds. Null means the default of the schedule.
    pub rpo_seconds: Option<i32>,
    /// The objective that the control plane applies, in seconds.
    pub effective_rpo_seconds: i64,
    /// In UTC. Null when the plan is disabled.
    #[schema(format = DateTime)]
    pub next_run_at: Option<String>,
    /// Holds the last fire time that the scheduler processed, in UTC.
    #[schema(format = DateTime)]
    pub last_fire_time: Option<String>,
    /// The finish time of the last succeeded backup. Null when the plan never succeeded.
    #[schema(format = DateTime)]
    pub last_success_at: Option<String>,
    /// The state of the dashboard. `unknown` when the host of the plan is revoked.
    pub rpo_state: PlanRpoState,
    /// Set while the scheduler cannot run the plan. Null for a healthy plan.
    pub schedule_failure: Option<ScheduleFailureView>,
    /// The values that the plan sets instead of the values of the host. For a Viewer, a text value
    /// is empty with the flag `hidden`.
    pub parameter_values: Vec<PlanParameterValueView>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanRpoState {
    Ok,
    AtRisk,
    Violated,
    Unknown,
}

impl From<RpoState> for PlanRpoState {
    fn from(state: RpoState) -> Self {
        match state {
            RpoState::Ok => Self::Ok,
            RpoState::AtRisk => Self::AtRisk,
            RpoState::Violated => Self::Violated,
        }
    }
}

impl PlanView {
    /// `now` comes from the clock of the control plane, so the RPO state agrees with the dashboard.
    /// `parameter_values` are the overrides of the plan, which the caller reads with the row.
    pub(super) fn of(
        plan: &Plan,
        parameter_values: Vec<PlanParameterValueView>,
        now: time::OffsetDateTime,
    ) -> Self {
        let rpo = rpo::effective_rpo(&plan.cron, &plan.time_zone, plan.rpo_seconds, now);
        // The dashboard leaves out a plan whose host cannot run a backup any more.
        let rpo_state = if plan.agent_status == AgentStatus::Active {
            let age = (now - plan.last_success_at.unwrap_or(plan.created_at)).max(Duration::ZERO);
            PlanRpoState::from(rpo::with_schedule_failure(
                rpo::state_of(age, rpo),
                plan.schedule_failure.is_some(),
            ))
        } else {
            PlanRpoState::Unknown
        };
        Self {
            id: plan.id.to_string(),
            name: plan.name.clone(),
            profile_id: plan.profile_id.to_string(),
            profile_name: plan.profile_name.clone(),
            repository_id: plan.repository_id.to_string(),
            agent_id: plan.agent_id.to_string(),
            agent_hostname: plan.agent_hostname.clone(),
            cron: plan.cron.clone(),
            time_zone: plan.time_zone.clone(),
            missed_run_policy: plan.missed_run_policy,
            enabled: plan.enabled,
            rpo_seconds: plan.rpo_seconds,
            effective_rpo_seconds: rpo.whole_seconds(),
            next_run_at: plan.next_run_at.map(format_time),
            last_fire_time: plan.last_fire_time.map(format_time),
            last_success_at: plan.last_success_at.map(format_time),
            rpo_state,
            schedule_failure: plan.schedule_failure.as_ref().map(ScheduleFailureView::of),
            parameter_values,
            created_at: format_time(plan.created_at),
            updated_at: format_time(plan.updated_at),
        }
    }
}

/// The stored overrides of a set of plans, in the order of the plan and of the name.
pub(super) async fn views(
    tx: &mut restichub_db::TenantTx<'_>,
    plans: &[Plan],
) -> Result<Vec<restichub_db::parameters::PlanValue>, ApiError> {
    let ids: Vec<PlanId> = plans.iter().map(|plan| plan.id).collect();
    Ok(restichub_db::parameters::values_of_plans(tx, &ids).await?)
}

/// The overrides of one plan as the reader sees them.
pub(super) fn views_of(
    values: &[restichub_db::parameters::PlanValue],
    plan_id: PlanId,
    may_read_text: bool,
) -> Vec<PlanParameterValueView> {
    values
        .iter()
        .filter(|stored| stored.plan_id == plan_id)
        .map(|stored| PlanParameterValueView::of(stored, may_read_text))
        .collect()
}

pub(super) fn plan_value(
    input: &PlanInput,
    previous: Option<&[restichub_db::parameters::ParameterValue]>,
) -> serde_json::Value {
    json!({
        "parameter_values": parameters::audit_values(&input.parameter_values, previous),
        "name": input.name,
        "profile_id": input.profile_id.to_string(),
        "agent_id": input.agent_id.to_string(),
        "repository_id": input.repository_id.to_string(),
        "cron": input.cron,
        "time_zone": input.time_zone,
        "missed_run_policy": input.missed_run_policy.as_str(),
        "enabled": input.enabled,
        "rpo_seconds": input.rpo_seconds,
    })
}

pub(super) fn stored_value(
    plan: &Plan,
    parameter_values: &[restichub_db::parameters::ParameterValue],
) -> serde_json::Value {
    json!({
        "parameter_values": parameters::audit_values(parameter_values, None),
        "name": plan.name,
        "profile_id": plan.profile_id.to_string(),
        "agent_id": plan.agent_id.to_string(),
        "repository_id": plan.repository_id.to_string(),
        "cron": plan.cron,
        "time_zone": plan.time_zone,
        "missed_run_policy": plan.missed_run_policy.as_str(),
        "enabled": plan.enabled,
        "rpo_seconds": plan.rpo_seconds,
    })
}
