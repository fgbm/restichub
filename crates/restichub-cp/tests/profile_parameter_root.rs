//! A path that takes its root from a template variable (FR-PF-10, ADR-0047).

#![allow(clippy::expect_used)]

mod common;
mod parameters_support;

use axum::http::StatusCode;
use serde_json::json;

use common::{app_with_kek, create_tenant_with_key, request, seed_agent, seed_session, send};
use parameters_support::{create_plan, create_profile, put_host_values, repository_fixture};

/// FR-PF-10: a path can be one parameter, and a host value without a root breaks the plan.
#[tokio::test]
async fn fr_pf_10_a_parameter_gives_the_root_of_a_path() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let tenant = create_tenant_with_key(db.database(), "root").await;
    let app = app_with_kek(db.database());
    let cookie = seed_session(db.database(), tenant, "admin", "admin").await;
    let agent = seed_agent(db.database(), tenant, "sql-1").await;
    let repository = repository_fixture(db.database(), tenant).await;
    let profile = create_profile(
        &app,
        &cookie,
        json!({
            "name": "mssql",
            "paths": {"all": ["{{param.backup_dir}}"]},
            "parameters": [{"name": "backup_dir", "kind": "text", "required": true}],
        }),
    )
    .await;

    let (status, body) = put_host_values(
        &app,
        &cookie,
        agent,
        json!([{"name": "backup_dir", "kind": "text", "value": "/var/opt/mssql/backup"}]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = create_plan(
        &app,
        &cookie,
        "nightly",
        &profile,
        agent,
        &repository,
        json!([]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = put_host_values(
        &app,
        &cookie,
        agent,
        json!([{"name": "backup_dir", "kind": "text", "value": "mssql/backup"}]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["field"], "parameters[0].value");
    assert_eq!(body["reason"], "invalid_format");

    db.cleanup().await;
}

/// FR-PF-10: the save refuses a path that no host value can make absolute.
#[tokio::test]
async fn fr_pf_10_a_path_without_a_possible_root_does_not_save() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let tenant = create_tenant_with_key(db.database(), "root").await;
    let app = app_with_kek(db.database());
    let cookie = seed_session(db.database(), tenant, "admin", "admin").await;

    let cases = [
        (
            "paths.all[0]",
            json!({
                "paths": {"all": ["{{param.backup_dir}}"]},
                "parameters": [{"name": "backup_dir", "kind": "text", "default_value": "backup"}],
            }),
        ),
        (
            "paths.all",
            json!({
                "paths": {"all": ["data/{{param.backup_dir}}"]},
                "parameters": [{"name": "backup_dir", "kind": "text", "required": true}],
            }),
        ),
        (
            "paths.all[0]",
            json!({"paths": {"all": ["{{hostname}}/data"]}}),
        ),
    ];
    for (index, (field, mut body)) in cases.into_iter().enumerate() {
        body["name"] = json!(format!("relative-{index}"));
        let (status, _, problem) = send(
            &app,
            request("POST", "/api/v1/profiles", Some(&cookie), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {problem}");
        assert_eq!(problem["field"], field);
        assert_eq!(problem["reason"], "invalid_format");
    }

    db.cleanup().await;
}
