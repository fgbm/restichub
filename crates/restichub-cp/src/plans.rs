//! The plan endpoints (FR-SC-01, FR-SC-07, FR-SC-11, ADR-0006, ADR-0010).
//!
//! An Admin and an Operator create, update and delete the plans of the tenant (requirements
//! section 2). A Viewer reads. A plan of another tenant gives HTTP 404 (AC-TN-01). The platform
//! tenant refuses every plan operation with HTTP 403.
//!
//! The control plane validates a plan before a write (FR-PF-05): the cron expression and the IANA
//! time zone, the profile, the agent and the repository inside the tenant, and the compiler accepts
//! the stored profile for the operating system of the agent. A rejected compile names the profile
//! field (AC-SC-01). A local repository binds the plan to its repository host (ADR-0046).
//!
//! The schedule belongs to the plan (FR-SC-01). The endpoint `GET /api/v1/plans/{id}/next-runs`
//! returns the next fire times in UTC, for the user interface preview in the plan time zone.

mod input;
mod view;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use restichub_db::audit::{AuditAction, diff};
use restichub_db::plans::{self as repo, PlanCursor, PlanPage};
use restichub_db::{MissedRunPolicy, PlanId};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::api_path::ApiPath;
use crate::context::{Operation, RequestContext};
use crate::error::{ApiError, map_write_error};
use crate::json::ApiJson;
use crate::list_query::{ApiQuery, encode_cursor, parse_cursor};
use crate::parameters::{self, ParameterValueDef, PlanParameterValueView};
use crate::schedule::Schedule;
use crate::state::AppState;
use crate::validation::Reason;
use crate::values::{format_time, parse_id};

use input::{
    PlanPayload, check_references, profile_field, schedule_error_to_api, validate_input,
    validate_rpo,
};
pub(crate) use input::{next_run_at, parse_schedule};
pub use view::{PlanRpoState, PlanView};
use view::{plan_value, stored_value, views, views_of};

/// The largest number of fire times that the preview returns (FR-SC-01).
const MAX_PREVIEW_RUNS: usize = 20;

/// The default number of fire times that the preview returns.
const DEFAULT_PREVIEW_RUNS: usize = 5;

/// Query parameters of the list endpoint (FR-SC-01).
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct PlanListQuery {
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

/// Query parameters of the next-runs preview (FR-SC-01).
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct NextRunsQuery {
    pub count: Option<usize>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreatePlanRequest {
    /// Free text of 1 to 100 characters. Unique in the tenant, ignoring the letter case. Holds no control or format character.
    #[schema(max_length = 100)]
    pub name: String,
    pub profile_id: String,
    pub agent_id: String,
    /// Repository that the plan backs up into.
    #[schema(required)]
    #[serde(default)]
    pub repository_id: String,
    pub cron: String,
    /// An IANA name, such as `Europe/Berlin`, validated before the write.
    pub time_zone: String,
    pub missed_run_policy: MissedRunPolicy,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// The recovery point objective in seconds, from 900 to 34560000. Absent or null uses the
    /// default of the schedule.
    #[serde(default)]
    pub rpo_seconds: Option<i32>,
    /// The values that the plan sets instead of the values of the host. At most 64.
    #[serde(default)]
    #[schema(max_items = 64)]
    pub parameter_values: Vec<ParameterValueDef>,
}

/// The request body of a plan update. An absent name keeps the name.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatePlanRequest {
    /// Free text of 1 to 100 characters. Unique in the tenant, ignoring the letter case. Holds no control or format character.
    #[schema(max_length = 100)]
    #[serde(default)]
    pub name: Option<String>,
    pub profile_id: String,
    pub agent_id: String,
    /// The repository that the plan backs up into. An absent value is refused.
    #[schema(required)]
    #[serde(default)]
    pub repository_id: String,
    pub cron: String,
    pub time_zone: String,
    pub missed_run_policy: MissedRunPolicy,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// The recovery point objective in seconds. Null restores the default of the schedule.
    #[serde(default)]
    pub rpo_seconds: Option<i32>,
    /// Replaces the whole list of the values of the plan.
    #[serde(default)]
    #[schema(max_items = 64)]
    pub parameter_values: Vec<ParameterValueDef>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlanListResponse {
    pub items: Vec<PlanView>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlanResponse {
    pub plan: PlanView,
}

/// Answers with the next fire times of the plan, in UTC.
#[derive(Debug, Serialize, ToSchema)]
pub struct NextRunsResponse {
    pub plan_id: String,
    /// The time zone of the plan; the user interface renders each run in it.
    pub time_zone: String,
    /// Fire times after the current time, in UTC, oldest first.
    #[schema(format = DateTime)]
    pub runs: Vec<String>,
}

/// Lists the plans of the tenant with keyset pagination.
#[utoipa::path(
    get,
    path = "/api/v1/plans",
    tags = ["plans"],
    security(("cookie" = []), ("bearer" = [])),
    params(PlanListQuery),
    responses(
        (status = 200, description = "The plans of the tenant.", body = PlanListResponse),
        (status = 400, description = "A query parameter is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
    )
)]
pub async fn list_plans(
    State(state): State<AppState>,
    context: RequestContext,
    ApiQuery(query): ApiQuery<PlanListQuery>,
) -> Result<Json<PlanListResponse>, ApiError> {
    context.authorize(Operation::PlansRead)?;
    let page = PlanPage {
        limit: query.limit.unwrap_or(repo::DEFAULT_PAGE_LIMIT),
        after: parse_cursor(query.cursor.as_deref())?
            .map(|(created_at, id)| PlanCursor { created_at, id }),
    };
    let (result, values) = context
        .tenant_tx(&state, async |tx| {
            let result = repo::list(tx, &page).await?;
            let values = views(tx, &result.plans).await?;
            Ok((result, values))
        })
        .await?;
    let may_read_text = parameters::may_read_text(&context);
    let next_cursor = if result.has_more {
        result
            .plans
            .last()
            .map(|plan| encode_cursor(plan.created_at, plan.id))
    } else {
        None
    };
    let now = state.auth().clock.now();
    let items = result
        .plans
        .iter()
        .map(|plan| {
            let overrides = views_of(&values, plan.id, may_read_text);
            PlanView::of(plan, overrides, now)
        })
        .collect();
    Ok(Json(PlanListResponse { items, next_cursor }))
}

/// Reads one plan of the tenant.
#[utoipa::path(
    get,
    path = "/api/v1/plans/{id}",
    tags = ["plans"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the plan.")),
    responses(
        (status = 200, description = "The plan.", body = PlanView),
        crate::error::ProtectedResponses,
        (status = 404, description = "The plan is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn get_plan(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<PlanView>, ApiError> {
    context.authorize(Operation::PlansRead)?;
    let plan_id = parse_id::<PlanId>("id", &id)?;
    let (plan, values) = context
        .tenant_tx(&state, async |tx| {
            let plan = repo::get(tx, plan_id).await?;
            let values = match &plan {
                Some(plan) => views(tx, std::slice::from_ref(plan)).await?,
                None => Vec::new(),
            };
            Ok((plan, values))
        })
        .await?;
    let Some(plan) = plan else {
        return Err(ApiError::not_found());
    };
    let may_read_text = parameters::may_read_text(&context);
    let overrides = values
        .iter()
        .map(|stored| PlanParameterValueView::of(stored, may_read_text))
        .collect();
    Ok(Json(PlanView::of(
        &plan,
        overrides,
        state.auth().clock.now(),
    )))
}

/// Creates a plan and validates its schedule (FR-SC-01, FR-PF-05).
#[utoipa::path(
    post,
    path = "/api/v1/plans",
    tags = ["plans"],
    summary = "Creates a plan in the tenant.",
    description = "The control plane validates the cron expression, the time zone and the stored profile against the agent before the write.",
    security(("cookie" = []), ("bearer" = [])),
    request_body = CreatePlanRequest,
    responses(
        (status = 201, description = "The plan is created.", body = PlanResponse),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 409, description = "The name exists.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn create_plan(
    State(state): State<AppState>,
    context: RequestContext,
    ApiJson(body): ApiJson<CreatePlanRequest>,
) -> Result<(StatusCode, Json<PlanResponse>), ApiError> {
    context.authorize(Operation::PlansWrite)?;
    let mut input = validate_input(PlanPayload {
        name: Some(body.name),
        profile_id: &body.profile_id,
        agent_id: &body.agent_id,
        repository_id: &body.repository_id,
        cron: &body.cron,
        time_zone: &body.time_zone,
        missed_run_policy: body.missed_run_policy,
        enabled: body.enabled,
    })?;
    input.rpo_seconds = validate_rpo(body.rpo_seconds)?;
    input.parameter_values =
        parameters::validate_values("parameter_values", body.parameter_values)?;
    // Only an Admin sets a secret value, because it chooses the credential that a script receives
    // (ADR-0047). An Operator still saves the text values.
    if parameters::changes_secret(&[], &input.parameter_values) {
        context.authorize(Operation::ParameterSecretWrite)?;
    }
    let now = state.auth().clock.now();
    let schedule = parse_schedule(&input.cron, &input.time_zone)?;
    let plan_id = PlanId::new();
    let created_by = crate::secrets::actor_user(&context.actor);

    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    tx.lock(parameters::PARAMETERS_LOCK).await?;
    check_references(
        &mut tx,
        None,
        input.profile_id,
        input.agent_id,
        input.repository_id,
        &input.parameter_values,
        now,
    )
    .await?;
    let next_run_at = next_run_at(&schedule, input.enabled, now)?;
    repo::create(
        &mut tx,
        &repo::NewPlan {
            id: plan_id,
            name: &input.name,
            profile_id: input.profile_id,
            agent_id: input.agent_id,
            repository_id: input.repository_id,
            cron: &input.cron,
            time_zone: &input.time_zone,
            missed_run_policy: input.missed_run_policy,
            enabled: input.enabled,
            rpo_seconds: input.rpo_seconds,
            next_run_at,
            created_by,
        },
    )
    .await
    .map_err(map_write_error)?;
    restichub_db::parameters::replace_plan_values(
        &mut tx,
        plan_id,
        &input.parameter_values,
        created_by,
    )
    .await?;

    let mut event = context.audit_event(AuditAction::PlanCreate, "plan", plan_id.as_uuid());
    event.diff = Some(diff(None, Some(&plan_value(&input, None)), &[]));
    restichub_db::audit::insert(&mut tx, &event).await?;

    let created = repo::get(&mut tx, plan_id).await?;
    let values = match &created {
        Some(plan) => views(&mut tx, std::slice::from_ref(plan)).await?,
        None => Vec::new(),
    };
    tx.commit().await?;
    let Some(created) = created else {
        return Err(ApiError::internal(
            "the created plan is not found after the read",
        ));
    };
    let may_read_text = parameters::may_read_text(&context);
    Ok((
        StatusCode::CREATED,
        Json(PlanResponse {
            plan: PlanView::of(
                &created,
                views_of(&values, plan_id, may_read_text),
                state.auth().clock.now(),
            ),
        }),
    ))
}

/// Updates a plan. The body replaces the schedule; an absent name keeps the name.
#[utoipa::path(
    patch,
    path = "/api/v1/plans/{id}",
    tags = ["plans"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the plan.")),
    request_body = UpdatePlanRequest,
    responses(
        (status = 200, description = "The updated plan.", body = PlanResponse),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The plan is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn update_plan(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<UpdatePlanRequest>,
) -> Result<Json<PlanResponse>, ApiError> {
    context.authorize(Operation::PlansWrite)?;
    let plan_id = parse_id::<PlanId>("id", &id)?;
    let now = state.auth().clock.now();
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    // The advisory lock comes first: it serializes every write that can change the completeness of
    // a plan of this tenant (FR-PF-11).
    tx.lock(parameters::PARAMETERS_LOCK).await?;
    let Some(current) = repo::get_for_update(&mut tx, plan_id).await? else {
        return Err(ApiError::not_found());
    };
    // The values are read before the replace: the write removes the old rows, and the audit diff
    // and the check of a secret value need them.
    let before_values = restichub_db::parameters::plan_values(&mut tx, plan_id).await?;
    let mut input = validate_input(PlanPayload {
        name: body.name.or(Some(current.name.clone())),
        profile_id: &body.profile_id,
        agent_id: &body.agent_id,
        repository_id: &body.repository_id,
        cron: &body.cron,
        time_zone: &body.time_zone,
        missed_run_policy: body.missed_run_policy,
        enabled: body.enabled,
    })?;
    input.rpo_seconds = validate_rpo(body.rpo_seconds)?;
    input.parameter_values =
        parameters::validate_values("parameter_values", body.parameter_values)?;
    // Only an Admin sets, changes or removes a secret value, because it chooses the credential that
    // a script receives (ADR-0047). An entry that the body leaves as it was is no change.
    if parameters::changes_secret(&before_values, &input.parameter_values) {
        context.authorize(Operation::ParameterSecretWrite)?;
    }
    // A move to another host gives the secret overrides of the plan to that host, and only an Admin
    // chooses the credential that a script receives (ADR-0047).
    if input.agent_id != current.agent_id
        && before_values
            .iter()
            .any(|value| value.kind == restichub_db::ParameterKind::Secret)
    {
        context.authorize(Operation::ParameterSecretWrite)?;
    }
    let schedule = parse_schedule(&input.cron, &input.time_zone)?;
    check_references(
        &mut tx,
        Some(plan_id),
        input.profile_id,
        input.agent_id,
        input.repository_id,
        &input.parameter_values,
        now,
    )
    .await?;
    // A rename or a policy change keeps the pending fire time. The schedule is recomputed only when
    // the cron, the time zone or the enabled flag changes (FR-SC-01).
    let schedule_changed = input.cron != current.cron
        || input.time_zone != current.time_zone
        || input.enabled != current.enabled;
    repo::update(
        &mut tx,
        plan_id,
        &repo::PlanUpdate {
            name: &input.name,
            profile_id: input.profile_id,
            agent_id: input.agent_id,
            repository_id: input.repository_id,
            cron: &input.cron,
            time_zone: &input.time_zone,
            missed_run_policy: input.missed_run_policy,
            enabled: input.enabled,
            rpo_seconds: input.rpo_seconds,
        },
    )
    .await
    .map_err(map_write_error)?;
    restichub_db::parameters::replace_plan_values(
        &mut tx,
        plan_id,
        &input.parameter_values,
        crate::secrets::actor_user(&context.actor),
    )
    .await?;
    if schedule_changed {
        // The edited schedule starts from the next fire time after now.
        repo::restart_schedule(
            &mut tx,
            plan_id,
            next_run_at(&schedule, input.enabled, now)?,
        )
        .await?;
    }

    let mut event = context.audit_event(AuditAction::PlanUpdate, "plan", plan_id.as_uuid());
    event.diff = Some(diff(
        Some(&stored_value(&current, &before_values)),
        Some(&plan_value(&input, Some(&before_values))),
        &[],
    ));
    restichub_db::audit::insert(&mut tx, &event).await?;

    let updated = repo::get(&mut tx, plan_id).await?;
    let values = match &updated {
        Some(plan) => views(&mut tx, std::slice::from_ref(plan)).await?,
        None => Vec::new(),
    };
    tx.commit().await?;
    let Some(updated) = updated else {
        return Err(ApiError::internal(
            "the updated plan is not found after the read",
        ));
    };
    let may_read_text = parameters::may_read_text(&context);
    Ok(Json(PlanResponse {
        plan: PlanView::of(
            &updated,
            views_of(&values, plan_id, may_read_text),
            state.auth().clock.now(),
        ),
    }))
}

/// Removes a plan.
#[utoipa::path(
    delete,
    path = "/api/v1/plans/{id}",
    tags = ["plans"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the plan.")),
    responses(
        (status = 204, description = "The plan is removed."),
        crate::error::ProtectedResponses,
        (status = 404, description = "The plan is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn delete_plan(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
) -> Result<StatusCode, ApiError> {
    context.authorize(Operation::PlansWrite)?;
    let plan_id = parse_id::<PlanId>("id", &id)?;
    let now = state.auth().clock.now();
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    tx.lock(parameters::PARAMETERS_LOCK).await?;
    let Some(current) = repo::get_for_update(&mut tx, plan_id).await? else {
        return Err(ApiError::not_found());
    };
    // The queued jobs of the plan end as cancelled in the delete transaction, so no queued job
    // outlives its plan (FR-SC-07). A sent or running job keeps its lifecycle.
    restichub_db::jobs::cancel_for_plan(&mut tx, plan_id, now).await?;
    // The values are read before the delete: the foreign key removes them with the plan.
    let values = restichub_db::parameters::plan_values(&mut tx, plan_id).await?;
    // The delete removes the secret overrides of the plan, and only an Admin removes a secret
    // value, because it chooses the credential that a script receives (ADR-0047).
    if values
        .iter()
        .any(|value| value.kind == restichub_db::ParameterKind::Secret)
    {
        context.authorize(Operation::ParameterSecretWrite)?;
    }
    repo::delete(&mut tx, plan_id).await?;
    let mut event = context.audit_event(AuditAction::PlanDelete, "plan", plan_id.as_uuid());
    event.diff = Some(diff(Some(&stored_value(&current, &values)), None, &[]));
    restichub_db::audit::insert(&mut tx, &event).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Returns the next fire times of a plan, in UTC (FR-SC-01).
#[utoipa::path(
    get,
    path = "/api/v1/plans/{id}/next-runs",
    tags = ["plans"],
    summary = "Previews the next fire times of a plan.",
    description = "The fire times are in UTC; the user interface renders them in the plan time zone.",
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the plan."), NextRunsQuery),
    responses(
        (status = 200, description = "The next fire times.", body = NextRunsResponse),
        (status = 400, description = "A query parameter is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The plan is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn next_runs(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiQuery(query): ApiQuery<NextRunsQuery>,
) -> Result<Json<NextRunsResponse>, ApiError> {
    context.authorize(Operation::PlansRead)?;
    let plan_id = parse_id::<PlanId>("id", &id)?;
    let count = query.count.unwrap_or(DEFAULT_PREVIEW_RUNS);
    if count == 0 || count > MAX_PREVIEW_RUNS {
        return Err(ApiError::invalid_field("count", Reason::TooLong));
    }
    let plan = context
        .tenant_tx(&state, async |tx| Ok(repo::get(tx, plan_id).await?))
        .await?;
    let Some(plan) = plan else {
        return Err(ApiError::not_found());
    };
    let schedule = parse_schedule(&plan.cron, &plan.time_zone)?;
    let now = state.auth().clock.now();
    let runs = schedule
        .next_runs(now, count)
        .map_err(|error| schedule_error_to_api("cron", error))?;
    Ok(Json(NextRunsResponse {
        plan_id: plan.id.to_string(),
        time_zone: plan.time_zone.clone(),
        runs: runs.into_iter().map(format_time).collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewScheduleRequest {
    pub cron: String,
    pub time_zone: String,
    #[serde(default = "default_preview_count")]
    pub count: usize,
}

fn default_preview_count() -> usize {
    DEFAULT_PREVIEW_RUNS
}

/// The next fire times of an unsaved schedule, in UTC.
#[derive(Debug, Serialize, ToSchema)]
pub struct SchedulePreviewResponse {
    /// The time zone that the user interface renders each run in.
    pub time_zone: String,
    /// Fire times after the current time, in UTC, oldest first.
    #[schema(format = DateTime)]
    pub runs: Vec<String>,
}

/// Previews the next fire times of an unsaved schedule (FR-SC-01).
///
/// The create dialog calls it before the save, so it needs the Plans read right only. The count is
/// bounded by `MAX_PREVIEW_RUNS`.
#[utoipa::path(
    post,
    path = "/api/v1/plans/preview",
    tags = ["plans"],
    summary = "Previews the next fire times of a schedule.",
    description = "The fire times are in UTC; the user interface renders them in the given time zone.",
    security(("cookie" = []), ("bearer" = [])),
    request_body = PreviewScheduleRequest,
    responses(
        (status = 200, description = "The next fire times.", body = SchedulePreviewResponse),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
    )
)]
pub async fn preview_schedule(
    State(state): State<AppState>,
    context: RequestContext,
    ApiJson(body): ApiJson<PreviewScheduleRequest>,
) -> Result<Json<SchedulePreviewResponse>, ApiError> {
    context.authorize(Operation::PlansRead)?;
    if body.count == 0 || body.count > MAX_PREVIEW_RUNS {
        return Err(ApiError::invalid_field("count", Reason::TooLong));
    }
    let cron = body.cron.trim().to_owned();
    let time_zone = body.time_zone.trim().to_owned();
    let schedule = Schedule::parse(&cron, &time_zone)
        .map_err(|error| schedule_error_to_api(profile_field(error), error))?;
    let now = state.auth().clock.now();
    let runs = schedule
        .next_runs(now, body.count)
        .map_err(|error| schedule_error_to_api("cron", error))?;
    Ok(Json(SchedulePreviewResponse {
        time_zone,
        runs: runs.into_iter().map(format_time).collect(),
    }))
}
