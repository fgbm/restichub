#![allow(clippy::expect_used)]

mod common;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use restichub_cp::context::RequestContext;
use restichub_cp::json::ApiJson;
use restichub_cp::profiles::{JobLimitDefaults, ProfileImportRequest, validate_profile_import};
use restichub_cp::routes::SCRIPT_BODY_LIMIT;
use restichub_cp::scripts::{MAX_SCRIPTS, MAX_TOTAL_BODY_BYTES};
use restichub_db::audit::Actor;
use restichub_db::{Role, TenantId};
use restichub_proto::validate::MAX_SCRIPT_ENV;
use serde_json::{Value, json};

use common::{app_with_kek, body_json, create_tenant_with_key, request, seed_session, send};

const IMPORT: &str = "/api/v1/profiles/import/validate";
const PROFILE: &str = r#"format: restichub/profile/v1
profile:
  name: ' Site files '
  paths:
    linux: ['/srv/{{param.site}}/uploads/']
  parameters:
    - name: site
      kind: text
      required: true
  excludes: ['*.tmp']
  tags: ['site']
  options: {priority: low}
"#;
const SCRIPTS: &str = r#"  scripts:
    - name: Check the backup directory
      phase: before
      interpreter: bash
      timeout_seconds: 900
      failure_policy: abort_backup
      env:
        - name: BACKUP_KEY
          kind: parameter
          value: backup_key
      body: |
        set -eu
        test -d /srv
"#;

fn with_script() -> String {
    let profile = PROFILE.replace(
        "  excludes:",
        "    - {name: backup_key, kind: secret, required: true}\n  excludes:",
    );
    format!("{profile}{SCRIPTS}")
}

async fn validate(yaml: &str, role: Role, expected: StatusCode) -> Value {
    let context = RequestContext::new(
        TenantId::from_uuid(uuid::Uuid::now_v7()),
        Actor::System,
        role,
    );
    let response = validate_profile_import(
        context,
        ApiJson(ProfileImportRequest {
            yaml: yaml.to_owned(),
        }),
    )
    .await
    .into_response();
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(status, expected, "{body}");
    body
}

#[tokio::test]
async fn ac_pf_11_import_is_a_draft_and_only_create_writes_the_profile() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let tenant = create_tenant_with_key(db.database(), "import").await;
    let app = app_with_kek(db.database());
    let cookie = seed_session(db.database(), tenant, "operator", "operator").await;
    let (status, _, result) = send(
        &app,
        request("POST", IMPORT, Some(&cookie), Some(json!({"yaml":PROFILE}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let mut profile = result["profile"].clone();
    assert!(profile.get("id").is_none());
    assert_eq!(profile["name"], "Site files");
    assert_eq!(profile["paths"]["linux"][0], "/srv/{{param.site}}/uploads");
    assert_eq!(profile["parameters"][0]["required"], true);
    assert_eq!(profile["parameters"][0]["hidden"], false);
    assert_eq!(profile["options"]["priority"], "low");
    let defaults = JobLimitDefaults::current();
    assert_eq!(
        profile["options"]["max_duration_minutes"],
        defaults.max_duration_minutes
    );
    assert_eq!(
        profile["options"]["stall_timeout_minutes"],
        defaults.stall_timeout_minutes
    );
    assert_eq!(profile["retention"], Value::Null);
    assert_eq!(profile["check"], Value::Null);
    assert_eq!(result["warnings"], json!([]), "{result}");

    let (status, _, list) = send(
        &app,
        request("GET", "/api/v1/profiles", Some(&cookie), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"], json!([]));
    profile["parameters"][0]
        .as_object_mut()
        .expect("parameter")
        .remove("hidden");
    let create = || {
        request(
            "POST",
            "/api/v1/profiles",
            Some(&cookie),
            Some(profile.clone()),
        )
    };
    let (status, _, saved) = send(&app, create()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["profile"]["paths"], profile["paths"]);
    assert_eq!(saved["profile"]["retention"], Value::Null);
    assert_eq!(send(&app, create()).await.0, StatusCode::CONFLICT);
    db.cleanup().await;
}

#[tokio::test]
async fn ac_pf_13_the_whole_profile_needs_the_script_write_right() {
    let yaml = with_script();
    validate(&yaml, Role::Operator, StatusCode::FORBIDDEN).await;
    validate(PROFILE, Role::Viewer, StatusCode::FORBIDDEN).await;
    let result = validate(&yaml, Role::Admin, StatusCode::OK).await;
    let script = &result["profile"]["scripts"][0];
    assert_eq!(script["body"], "set -eu\ntest -d /srv\n");
    assert_eq!(script["env"][0]["value"], "backup_key");
    assert_eq!(script["timeout_seconds"], 900);
    assert_eq!(result["profile"]["parameters"][1]["kind"], "secret");
    assert!(result["profile"]["parameters"][1]["default_value"].is_null());
}

#[tokio::test]
async fn ac_pf_13_the_yaml_budget_accepts_the_script_limits() {
    let variable_list: String = (0..MAX_SCRIPT_ENV)
        .map(|n| format!("        - {{name: VAR_{n}, kind: string, value: text}}\n"))
        .collect();
    let body = "x".repeat(MAX_TOTAL_BODY_BYTES / MAX_SCRIPTS);
    let mut yaml = format!("{PROFILE}  scripts:\n");
    for index in 0..MAX_SCRIPTS {
        yaml.push_str(&format!(
            "    - name: Step {index}
      interpreter: sh
      phase: before
      failure_policy: abort_backup
      env:
{variable_list}      body: '{body}'
"
        ));
    }
    let result = validate(&yaml, Role::Admin, StatusCode::OK).await;
    let scripts = result["profile"]["scripts"].as_array().expect("scripts");
    assert_eq!(scripts.len(), MAX_SCRIPTS);
    assert_eq!(
        scripts[0]["env"].as_array().expect("env").len(),
        MAX_SCRIPT_ENV
    );
    assert_eq!(scripts[MAX_SCRIPTS - 1]["body"], body);
}

#[tokio::test]
async fn ac_pf_13_rejects_nonportable_and_invalid_script_settings() {
    let yaml = with_script();
    for (before, after, field, reason) in [
        (
            "kind: parameter",
            "kind: secret_ref",
            "scripts[0].env[0].kind",
            "unsupported",
        ),
        (
            "phase: before",
            "phase: before\n      template_id: foreign",
            "scripts[0].template_id",
            "unsupported",
        ),
        (
            "value: backup_key",
            "value: other",
            "scripts[0].env[0].value",
            "parameter_not_declared",
        ),
        (
            "BACKUP_KEY",
            "PATH",
            "scripts[0].env[0].name",
            "invalid_character",
        ),
        (
            "kind: secret",
            "kind: secret, default_value: CANARY",
            "parameters[1].default_value",
            "unsupported",
        ),
        (
            "param.site",
            "param.backup_key",
            "paths.linux[0]",
            "parameter_secret_in_template",
        ),
        ("900", "86401", "scripts[0].timeout_seconds", "too_long"),
    ] {
        let response = validate(
            &yaml.replace(before, after),
            Role::Admin,
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(response["field"], field, "{response}");
        assert_eq!(response["reason"], reason, "{response}");
        assert!(!response.to_string().contains("CANARY"));
    }
    let long = yaml.replace("test -d /srv", &"x".repeat(65_536));
    assert_eq!(
        validate(&long, Role::Admin, StatusCode::BAD_REQUEST).await["field"],
        "scripts[0].body"
    );
}

#[tokio::test]
async fn ac_pf_15_the_save_checks_only_the_systems_that_have_paths() {
    let windows = r#"format: restichub/profile/v1
profile: {name: x, paths: {windows: ['C:\Data']}, options: {use_fs_snapshot: true}}"#;
    let result = validate(windows, Role::Operator, StatusCode::OK).await;
    assert_eq!(result["warnings"], json!([]), "{result}");

    let every = r#"format: restichub/profile/v1
profile: {name: x, paths: {all: ['/srv']}, options: {use_fs_snapshot: true}}"#;
    let result = validate(every, Role::Operator, StatusCode::OK).await;
    let systems: Vec<&str> = result["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter(|warning| warning["field"] == "options.use_fs_snapshot")
        .map(|warning| warning["os"].as_str().expect("os"))
        .collect();
    assert_eq!(systems, ["linux", "macos"], "{result}");
}

#[tokio::test]
async fn ac_pf_12_refuses_a_document_that_cannot_make_a_backup() {
    for (yaml, field, reason) in [
        ("name: x", "paths", "no_compatible_os"),
        (
            "name: x, paths: {linux: [/srv]}, options: {use_fs_snapshot: true}",
            "paths",
            "no_compatible_os",
        ),
        (
            "name: x, paths: {linux: [/srv]}, retention: {}",
            "retention",
            "empty",
        ),
        (
            "name: x, paths: {linux: [/srv]}, retention: {keep_within: '30'}",
            "retention.keep_within",
            "invalid_format",
        ),
        (
            "name: x, paths: {linux: [/srv]}, hooks: []",
            "hooks",
            "removed",
        ),
        (
            "name: x, paths: {linux: ['/srv/{{param.dir}}']}",
            "paths.linux[0]",
            "parameter_not_declared",
        ),
    ] {
        let response = validate(
            &format!("format: restichub/profile/v1\nprofile: {{{yaml}}}"),
            Role::Operator,
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(response["field"], field, "{response}");
        assert_eq!(response["reason"], reason, "{response}");
    }
    for value in ["1/0", "0/2", "3/2", "101%", "0%", "+1%"] {
        let yaml = format!("{PROFILE}  check: {{read_data_subset: '{value}'}}");
        assert_eq!(
            validate(&yaml, Role::Operator, StatusCode::BAD_REQUEST).await["field"],
            "check.read_data_subset"
        );
    }
    for value in ["1/1", "2/10", "100%", "1%"] {
        let yaml = format!(
            "{PROFILE}  check: {{read_data_subset: '{value}'}}\n  retention: {{keep_within: '1y2m3d4h'}}"
        );
        validate(&yaml, Role::Operator, StatusCode::OK).await;
    }
}

#[tokio::test]
async fn ac_pf_12_fr_pf_07_refuses_aliases_nesting_and_multiple_documents() {
    for yaml in [
        format!("{PROFILE}  exclude_files: [&a '/x', *a, *a, *a]"),
        format!(
            "{PROFILE}  exclude_files: {}{}",
            "[".repeat(5000),
            "]".repeat(5000)
        ),
        format!("{PROFILE}---\n{PROFILE}"),
        "format: restichub/profile/v1\nprofile: [X, {linux: [/srv]}]".to_owned(),
        PROFILE.replace("priority: low", "priority: low, not_supported: true"),
        format!("{PROFILE}  exclude_files: [!include local]"),
        format!("{PROFILE}  <<: {{name: hidden}}"),
        format!(
            "{PROFILE}  check: {{read_data_subset: '3%'}}\n  hooks: [{}]",
            "0,".repeat(25000)
        ),
    ] {
        let problem = validate(&yaml, Role::Admin, StatusCode::BAD_REQUEST).await;
        assert_eq!(problem["field"], "yaml", "{problem}");
    }
}

#[tokio::test]
async fn ac_pf_12_fr_pf_07_limits_the_request_before_parsing() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let tenant = create_tenant_with_key(db.database(), "limit").await;
    let app = app_with_kek(db.database());
    let cookie = seed_session(db.database(), tenant, "admin", "admin").await;
    for (size, expected) in [
        (30000, StatusCode::OK),
        (SCRIPT_BODY_LIMIT, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let yaml = format!("{PROFILE}# {}", "x".repeat(size));
        let (status, _, body) = send(
            &app,
            request("POST", IMPORT, Some(&cookie), Some(json!({"yaml":yaml}))),
        )
        .await;
        assert_eq!(status, expected, "{body}");
    }
    db.cleanup().await;
}

#[tokio::test]
async fn ac_pf_14_errors_have_safe_coordinates_without_yaml_text() {
    for (yaml, reason) in [
        (format!("{PROFILE}  CANARY: password"), "yaml_unknown_field"),
        (format!("{PROFILE}  name: CANARY"), "yaml_duplicate_key"),
        (PROFILE.replace("/v1", "/CANARY"), "yaml_version"),
        (
            PROFILE.replace("name: ' Site files '", "# CANARY"),
            "yaml_missing_field",
        ),
        (format!("{PROFILE}  check: [CANARY"), "yaml_invalid"),
        (format!("{PROFILE}  schedule: CANARY"), "yaml_unknown_field"),
        (
            PROFILE.replace("required: true", "required: yes"),
            "yaml_invalid",
        ),
    ] {
        let problem = validate(&yaml, Role::Admin, StatusCode::BAD_REQUEST).await;
        assert_eq!(problem["reason"], reason, "{problem}");
        assert!(problem["line"].as_u64().is_some_and(|n| n > 0), "{problem}");
        assert!(
            problem["column"].as_u64().is_some_and(|n| n > 0),
            "{problem}"
        );
        assert!(!problem.to_string().contains("CANARY"));
    }
}

#[tokio::test]
async fn ac_pf_14_the_prompt_examples_pass_the_import_check() {
    let files = include_str!("../../../ui/src/lib/examples/profile.yaml");
    let script = include_str!("../../../ui/src/lib/examples/profile-script.yaml");
    let plain = validate(files, Role::Operator, StatusCode::OK).await;
    assert_eq!(plain["profile"]["parameters"][0]["kind"], "text");
    assert_eq!(plain["profile"]["scripts"], json!([]));
    let admin = validate(script, Role::Admin, StatusCode::OK).await;
    let step = &admin["profile"]["scripts"][0];
    assert_eq!(step["phase"], "before");
    assert_eq!(step["failure_policy"], "abort_backup");
    assert_eq!(step["env"][0]["kind"], "parameter");
    assert_eq!(
        step["env"][0]["value"],
        admin["profile"]["parameters"][0]["name"]
    );
    assert_eq!(admin["profile"]["parameters"][0]["kind"], "secret");
}
