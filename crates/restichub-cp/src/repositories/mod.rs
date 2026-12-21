//! The repository endpoints (FR-RP-01, FR-RP-05, FR-RP-08, ADR-0003).
//!
//! An Admin creates, updates and deletes the repositories of its tenant. A Viewer reads. A
//! repository of another tenant gives HTTP 404 (AC-TN-01). The platform tenant gets HTTP 403.
//!
//! The backend is a typed closed set. Each kind carries its own typed settings; there is no
//! free-form map (FR-PR-01).
//!
//! The repository holds the identifiers of the bound secrets only. The create and the update take
//! the secret values as write-only fields and encrypt them with the data encryption key of the
//! tenant (ADR-0017). No endpoint returns a value (AC-RP-02).
//!
//! The control plane runs no init, test-access, forget, prune or check step here: they need the
//! agent (see the epic issue). The repository therefore starts in the `not initialized` state.

pub(crate) mod location;
mod settings;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use restichub_db::audit::{AuditAction, diff};
use restichub_db::repositories::{
    self as repo, NewRepository, RepositorySecrets, RepositoryUpdate,
};
use restichub_db::repository_health as health_repo;
use restichub_db::{BackendKind, RepositoryId};
use restichub_secrets::SecretPurpose;

use crate::api_path::ApiPath;
use crate::context::{Operation, RequestContext};
use crate::delete_check;
use crate::error::{ApiError, map_write_error};
use crate::json::ApiJson;
use crate::secrets::{actor_user, create_bound_secret};
use crate::state::AppState;
use crate::validation;
use crate::validation::Reason;
use crate::values::{parse_id, parse_optional_id};

pub use settings::{
    BackendSettings, CheckResult, CreateRepositoryRequest, CredentialsView, LastCheckView,
    RepositoryListResponse, RepositoryView, UpdateRepositoryRequest,
};
use settings::{
    Credentials, bind_new_credentials, created_diff, current_diff, ensure_agent,
    ensure_path_fits_host, replace_credentials, repository_location, updated_diff,
    validate_backend, validate_credentials, validate_secret_value, validated_from_row,
};

pub(crate) use settings::stored_location;

/// Lists the repositories of the tenant.
#[utoipa::path(
    get,
    path = "/api/v1/repositories",
    tags = ["repositories"],
    security(("cookie" = []), ("bearer" = [])),
    responses(
        (status = 200, description = "The repositories of the tenant.", body = RepositoryListResponse),
        crate::error::ProtectedResponses,
    )
)]
pub async fn list_repositories(
    State(state): State<AppState>,
    context: RequestContext,
) -> Result<Json<RepositoryListResponse>, ApiError> {
    context.authorize(Operation::RepositoriesRead)?;
    let (list, health) = context
        .tenant_tx(&state, async |tx| {
            let list = repo::list(tx).await?;
            let ids: Vec<RepositoryId> = list.iter().map(|repository| repository.id).collect();
            Ok((list, health_repo::health(tx, &ids).await?))
        })
        .await?;
    let sharing = location::sharing_names(&list);
    let items = list
        .iter()
        .zip(sharing)
        .map(|(repository, shares)| {
            let facts = health.iter().find(|facts| facts.id == repository.id);
            let mut view = RepositoryView::new(repository, facts);
            view.shares_location_with = shares;
            view
        })
        .collect();
    Ok(Json(RepositoryListResponse { items }))
}

/// Reads one repository of the tenant.
#[utoipa::path(
    get,
    path = "/api/v1/repositories/{id}",
    tags = ["repositories"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    responses(
        (status = 200, description = "The repository.", body = RepositoryView),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn get_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<RepositoryView>, ApiError> {
    context.authorize(Operation::RepositoriesRead)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let read = context
        .tenant_tx(&state, async |tx| {
            let repository = repo::get(tx, repository_id).await?;
            let health = health_repo::health(tx, &[repository_id]).await?;
            Ok(repository.map(|repository| (repository, health)))
        })
        .await?;
    match read {
        Some((repository, health)) => Ok(Json(RepositoryView::new(&repository, health.first()))),
        None => Err(ApiError::not_found()),
    }
}

/// Creates a repository and binds its secrets (FR-RP-01, FR-RP-05).
#[utoipa::path(
    post,
    path = "/api/v1/repositories",
    tags = ["repositories"],
    summary = "Creates a repository in the tenant.",
    description = "The control plane encrypts the secret values and never returns them.",
    security(("cookie" = []), ("bearer" = [])),
    request_body = CreateRepositoryRequest,
    responses(
        (status = 201, description = "The repository is created.", body = RepositoryView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 409, description = "The name exists.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn create_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiJson(body): ApiJson<CreateRepositoryRequest>,
) -> Result<(StatusCode, Json<RepositoryView>), ApiError> {
    context.authorize(Operation::RepositoriesWrite)?;
    let CreateRepositoryRequest {
        name,
        backend,
        password,
        s3_access_key,
        s3_secret_key,
        rest_password,
        maintenance_agent_id,
    } = body;
    let name = validation::validate_repository_name("name", &name)?;
    let backend = validate_backend(backend)?;
    repository_location(&backend)?;
    validate_secret_value("password", &password)?;
    let credentials =
        validate_credentials(&backend.kind, s3_access_key, s3_secret_key, rest_password)?;
    let maintenance_agent_id =
        parse_optional_id("maintenance_agent_id", maintenance_agent_id.as_deref())?;
    if backend.kind == BackendKind::Local && maintenance_agent_id.is_none() {
        return Err(ApiError::invalid_field(
            "maintenance_agent_id",
            Reason::Empty,
        ));
    }
    let created_by = actor_user(&context.actor);

    let provider = state
        .kek()
        .ok_or_else(|| ApiError::internal("the server holds no key encryption key provider"))?;
    let repository_id = RepositoryId::new();
    let owner = repository_id.to_string();
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    ensure_agent(&mut tx, maintenance_agent_id).await?;
    ensure_path_fits_host(&mut tx, backend.local_path.as_deref(), maintenance_agent_id).await?;
    location::ensure_location_free(
        &mut tx,
        &location::key_of_backend(&backend, maintenance_agent_id),
        backend.kind,
        None,
    )
    .await?;

    let password_secret = create_bound_secret(
        &mut tx,
        provider,
        &format!("{owner}.password"),
        SecretPurpose::RepositoryPassword,
        &password,
        created_by,
    )
    .await?;
    let secrets = bind_new_credentials(
        &mut tx,
        provider,
        &owner,
        &backend.kind,
        &credentials,
        password_secret,
        created_by,
    )
    .await?;

    repo::create(
        &mut tx,
        &NewRepository {
            id: repository_id,
            name: &name,
            backend: backend.kind,
            settings: backend.settings(),
            secrets,
            maintenance_agent_id,
            created_by,
        },
    )
    .await
    .map_err(map_write_error)?;
    crate::maintenance_scheduler::create_defaults(&mut tx, repository_id, state.auth().clock.now())
        .await?;

    let mut event = context.audit_event(
        AuditAction::RepositoryCreate,
        "repository",
        repository_id.as_uuid(),
    );
    // The audit record diff never holds a secret value.
    event.diff = Some(diff(None, Some(&created_diff(&name, &backend)), &[]));
    restichub_db::audit::insert(&mut tx, &event).await?;

    let created = repo::get(&mut tx, repository_id).await?;
    tx.commit().await?;
    let Some(created) = created else {
        return Err(ApiError::internal(
            "the created repository is not found after the read",
        ));
    };
    Ok((
        StatusCode::CREATED,
        Json(RepositoryView::new(&created, None)),
    ))
}

/// Updates a repository and replaces the secret values that it carries.
#[utoipa::path(
    patch,
    path = "/api/v1/repositories/{id}",
    tags = ["repositories"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    request_body = UpdateRepositoryRequest,
    responses(
        (status = 200, description = "The updated repository.", body = RepositoryView),
        (status = 400, description = "A field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "The location of an initialized repository cannot change, and neither can the host of an initialized local repository (`repository_host_locked`).", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn update_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<UpdateRepositoryRequest>,
) -> Result<Json<RepositoryView>, ApiError> {
    context.authorize(Operation::RepositoriesWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let UpdateRepositoryRequest {
        name,
        backend,
        password,
        s3_access_key,
        s3_secret_key,
        rest_password,
        maintenance_agent_id,
    } = body;
    // The repository password cannot be replaced until the rotation of FR-RP-06 (1.0): a new
    // password would not open the existing repository.
    if password.is_some() {
        return Err(ApiError::conflict());
    }

    let provider = state
        .kek()
        .ok_or_else(|| ApiError::internal("the server holds no key encryption key provider"))?;
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    // The read locks the row: a concurrent delete cannot remove it between the read and the write.
    let Some(current) = repo::get_for_update(&mut tx, repository_id).await? else {
        return Err(ApiError::not_found());
    };

    let name = match name {
        Some(value) => validation::validate_repository_name("name", &value)?,
        None => current.name.clone(),
    };
    let backend = match backend {
        Some(settings) => {
            let keeps_username = matches!(settings, BackendSettings::Rest { username: None, .. });
            let mut validated = validate_backend(settings)?;
            if validated.kind != current.backend {
                return Err(ApiError::invalid_field("backend", Reason::Unknown));
            }
            if keeps_username {
                validated.rest_username = current.rest_username.clone();
            }
            validated
        }
        None => {
            let kind = current.backend;
            validated_from_row(&current, kind)
        }
    };
    let new_location = repository_location(&backend)?;
    let agent_set = match maintenance_agent_id {
        Some(value) => Some(parse_optional_id("maintenance_agent_id", Some(&value))?),
        None => None,
    };
    let agent = match agent_set {
        Some(agent) => agent,
        None => current.maintenance_agent_id,
    };
    ensure_agent(&mut tx, agent).await?;

    // A local path lives on one host, so a maintenance agent change is a location change for the
    // local backend. The location of an initialized repository cannot change in this version, and
    // neither can the location of a repository with an active job.
    let host_changed =
        current.backend == BackendKind::Local && agent != current.maintenance_agent_id;
    let location_changed = new_location != stored_location(&current) || host_changed;
    if location_changed {
        if host_changed && current.initialized {
            return Err(ApiError::repository_host_locked());
        }
        if current.initialized {
            return Err(ApiError::conflict());
        }
        if restichub_db::jobs::has_active_for_repository(&mut tx, repository_id).await? {
            return Err(ApiError::conflict());
        }
    }
    if location_changed {
        ensure_path_fits_host(&mut tx, backend.local_path.as_deref(), agent).await?;
        location::ensure_location_free(
            &mut tx,
            &location::key_of_backend(&backend, agent),
            backend.kind,
            Some(repository_id),
        )
        .await?;
    }
    if host_changed {
        let Some(host) = agent else {
            return Err(ApiError::invalid_field(
                "maintenance_agent_id",
                Reason::Empty,
            ));
        };
        // The plan save locks this row too, so no plan for the old host slips in. A repository
        // stored without a host may get one first, so its old plans can then move to that host.
        if current.maintenance_agent_id.is_some()
            && restichub_db::plans::has_plan_off_host(&mut tx, repository_id, host).await?
        {
            return Err(ApiError::invalid_field(
                "maintenance_agent_id",
                Reason::PlanOnOtherHost,
            ));
        }
    }

    let mut secrets = RepositorySecrets {
        password: current.password_secret_id,
        s3_access_key: current.s3_access_key_secret_id,
        s3_secret_key: current.s3_secret_key_secret_id,
        rest_password: current.rest_password_secret_id,
    };
    let mut replaced: Vec<&str> = Vec::new();
    if s3_access_key.is_some() {
        replaced.push("s3_access_key");
    }
    if s3_secret_key.is_some() {
        replaced.push("s3_secret_key");
    }
    if rest_password.is_some() {
        replaced.push("rest_password");
    }
    let owner = repository_id.to_string();
    replace_credentials(
        &mut tx,
        provider,
        &owner,
        &backend.kind,
        &mut secrets,
        Credentials {
            s3_access_key,
            s3_secret_key,
            rest_password,
        },
        actor_user(&context.actor),
    )
    .await?;

    repo::update(
        &mut tx,
        repository_id,
        &RepositoryUpdate {
            name: &name,
            settings: backend.settings(),
            secrets,
            maintenance_agent_id: agent,
        },
    )
    .await
    .map_err(map_write_error)?;

    let mut event = context.audit_event(
        AuditAction::RepositoryUpdate,
        "repository",
        repository_id.as_uuid(),
    );
    // The diff names the replaced secret fields only. It never holds a secret value.
    event.diff = Some(diff(
        Some(&current_diff(&current)),
        Some(&updated_diff(
            &name,
            &backend,
            agent,
            current.initialized,
            &replaced,
        )),
        &[],
    ));
    restichub_db::audit::insert(&mut tx, &event).await?;

    let updated = repo::get(&mut tx, repository_id).await?;
    let health = health_repo::health(&mut tx, &[repository_id]).await?;
    tx.commit().await?;
    let Some(updated) = updated else {
        return Err(ApiError::internal(
            "the updated repository is not found after the read",
        ));
    };
    Ok(Json(RepositoryView::new(&updated, health.first())))
}

/// Names the records that block the delete of a repository.
#[utoipa::path(
    get,
    path = "/api/v1/repositories/{id}/usage",
    tags = ["repositories"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    responses(
        (status = 200, description = "What blocks the delete now.", body = delete_check::UsageView),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn repository_usage(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<delete_check::UsageView>, ApiError> {
    context.authorize(Operation::RepositoriesRead)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    if repo::get(&mut tx, repository_id).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let block = delete_check::repository_block(&mut tx, repository_id).await?;
    tx.commit().await?;
    Ok(Json(block.into()))
}

/// Removes a repository and its bound secrets.
#[utoipa::path(
    delete,
    path = "/api/v1/repositories/{id}",
    tags = ["repositories"],
    security(("cookie" = []), ("bearer" = [])),
    params(("id" = String, Path, description = "The identifier of the repository.")),
    responses(
        (status = 204, description = "The repository is removed."),
        crate::error::ProtectedResponses,
        (status = 404, description = "The repository is not found.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "A plan backs up into the repository (`repository_in_use`), or an active job holds it (`repository_has_active_job`). The body lists the records.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn delete_repository(
    State(state): State<AppState>,
    context: RequestContext,
    ApiPath(id): ApiPath<String>,
) -> Result<StatusCode, ApiError> {
    context.authorize(Operation::RepositoriesWrite)?;
    let repository_id = parse_id::<RepositoryId>("id", &id)?;
    let mut tx = state.db().begin_tenant(context.tenant_id).await?;
    let Some(current) = repo::get_for_update(&mut tx, repository_id).await? else {
        return Err(ApiError::not_found());
    };
    // A plan binds the repository, and an active job holds it so the agent never loses it in the
    // middle of a job. The check also keeps the foreign key from blocking the delete with an
    // internal error.
    if let Some(block) = delete_check::repository_block(&mut tx, repository_id).await? {
        return Err(block.into_error());
    }
    // The finished jobs keep their history with a null link (migration 0030).
    repo::delete(&mut tx, repository_id)
        .await
        .map_err(map_write_error)?;
    // The bound secrets belong to the repository. Remove them in the same transaction, so the
    // secrets screen does not keep an orphan and the foreign key never blocks the delete.
    restichub_db::secrets::delete(&mut tx, current.password_secret_id).await?;
    for secret in [
        current.s3_access_key_secret_id,
        current.s3_secret_key_secret_id,
        current.rest_password_secret_id,
    ]
    .into_iter()
    .flatten()
    {
        restichub_db::secrets::delete(&mut tx, secret).await?;
    }
    let mut event = context.audit_event(
        AuditAction::RepositoryDelete,
        "repository",
        repository_id.as_uuid(),
    );
    event.diff = Some(diff(Some(&current_diff(&current)), None, &[]));
    restichub_db::audit::insert(&mut tx, &event).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
