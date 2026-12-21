use axum::Json;
use serde::{Deserialize, Serialize};
use serde_saphyr::{DuplicateKeyPolicy, Error, MergeKeyPolicy, Spanned};
use utoipa::ToSchema;

use crate::context::{Operation, RequestContext};
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::parameters::ParameterDefView;
use crate::scripts::{EnvKind, ScriptDef};
use crate::server::SCRIPT_BODY_LIMIT;
use crate::validation::Reason;

use super::settings::{ValidatedProfile, save_warnings, validate_create};
use super::{
    BackupOptions, CheckOptions, CreateProfileRequest, JobLimitDefaults, ProfilePaths,
    ProfileWarning, Retention,
};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileImportRequest {
    /// One UTF-8 document in the restichub/profile/v1 format.
    pub yaml: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: Spanned<String>,
    profile: CreateProfileRequest,
}

#[derive(Serialize, ToSchema)]
pub struct ProfileImportResponse {
    pub profile: ProfileImportDraft,
    pub warnings: Vec<ProfileWarning>,
}

#[derive(Serialize, ToSchema)]
pub struct ProfileImportDraft {
    pub name: String,
    pub paths: ProfilePaths,
    pub excludes: Vec<String>,
    pub exclude_files: Vec<String>,
    pub tags: Vec<String>,
    pub options: BackupOptions,
    pub scripts: Vec<ScriptDef>,
    pub retention: Option<Retention>,
    pub check: Option<CheckOptions>,
    pub parameters: Vec<ParameterDefView>,
}

impl From<ValidatedProfile> for ProfileImportDraft {
    fn from(profile: ValidatedProfile) -> Self {
        let defaults = JobLimitDefaults::current();
        let mut options = profile.options;
        options
            .stall_timeout_minutes
            .get_or_insert(defaults.stall_timeout_minutes);
        options
            .max_duration_minutes
            .get_or_insert(defaults.max_duration_minutes);
        Self {
            name: profile.name,
            paths: profile.paths,
            excludes: profile.excludes,
            exclude_files: profile.exclude_files,
            tags: profile.tags,
            options,
            scripts: profile.scripts,
            retention: profile.retention,
            check: profile.check,
            parameters: profile
                .parameters
                .iter()
                .map(|p| ParameterDefView::of(p, true))
                .collect(),
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/profiles/import/validate",
    tags = ["profiles"],
    summary = "Checks a YAML document for a new profile.",
    description = "Returns a draft without a database write or a job. Only an Admin can import scripts. The profile uses the fields of a new profile. It cannot contain template identifiers, secret references or hooks.",
    security(("cookie" = []), ("bearer" = [])),
    request_body = ProfileImportRequest,
    responses(
        (status = 200, description = "The draft and its warnings.", body = ProfileImportResponse),
        (status = 400, description = "The document or a field is not valid.", body = crate::error::ProblemBody, content_type = "application/problem+json"),
        crate::error::ProtectedResponses,
        (status = 413, description = "The request exceeds 3 MiB.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub async fn validate_profile_import(
    context: RequestContext,
    ApiJson(body): ApiJson<ProfileImportRequest>,
) -> Result<Json<ProfileImportResponse>, ApiError> {
    context.authorize(Operation::ProfilesWrite)?;
    tokio::task::spawn_blocking(move || import(&context, &body.yaml).map(Json)).await?
}

fn import(context: &RequestContext, yaml: &str) -> Result<ProfileImportResponse, ApiError> {
    let document: Document = serde_saphyr::from_str_with_options(
        yaml,
        serde_saphyr::options! {
            budget: serde_saphyr::budget! {
                max_documents: 1,
                max_nodes: 24_000,
                max_depth: 16,
                flow_nesting_limit: 16,
                max_total_scalar_bytes: SCRIPT_BODY_LIMIT,
                max_anchors: 0,
                max_aliases: 0,
            },
            duplicate_keys: DuplicateKeyPolicy::Error,
            merge_keys: MergeKeyPolicy::Error,
            reject_unsupported_tags: true,
            strict_booleans: true,
            emit_comments: false,
            with_snippet: false,
        },
    )?;
    if document.format.value != "restichub/profile/v1" {
        let location = document.format.referenced;
        return Err(ApiError::invalid_field("format", Reason::YamlVersion)
            .at_position(location.line(), location.column()));
    }
    let body = document.profile;
    // The preview drops draft scripts without this right. An import must keep the whole job (AC-PF-13).
    if !body.scripts.is_empty() {
        context.authorize(Operation::ScriptsWrite)?;
    }
    if body.hooks.is_some() {
        return Err(ApiError::invalid_field("hooks", Reason::Removed));
    }
    for (index, script) in body.scripts.iter().enumerate() {
        if script.template_id.is_some() {
            return Err(ApiError::invalid_field(
                format!("scripts[{index}].template_id"),
                Reason::Unsupported,
            ));
        }
        for (position, variable) in script.env.iter().enumerate() {
            if variable.kind == EnvKind::SecretRef {
                return Err(ApiError::invalid_field(
                    format!("scripts[{index}].env[{position}].kind"),
                    Reason::Unsupported,
                ));
            }
        }
    }
    let profile = validate_create(body)?;
    let warnings = save_warnings(&profile)?;
    Ok(ProfileImportResponse {
        profile: profile.into(),
        warnings,
    })
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        // Parser messages and snippets can contain script text or credentials (AC-PF-14).
        let (field, reason) = match error.without_snippet() {
            Error::Budget { .. } => ("yaml", Reason::YamlLimit),
            Error::DuplicateMappingKey { .. } => ("yaml", Reason::YamlDuplicateKey),
            Error::SerdeUnknownField { .. } => ("yaml", Reason::YamlUnknownField),
            Error::SerdeMissingField { field, .. } => (*field, Reason::YamlMissingField),
            _ => ("yaml", Reason::YamlInvalid),
        };
        let problem = ApiError::invalid_field(field, reason);
        match error.location() {
            Some(at) => problem.at_position(at.line(), at.column()),
            None => problem,
        }
    }
}
