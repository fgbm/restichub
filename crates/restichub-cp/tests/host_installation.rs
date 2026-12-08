//! The restic source of an organization (AC-IN-11, FR-IN-11, ADR-0057).

#![allow(clippy::expect_used)]

mod common;

use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{app, create_tenant, request, seed_session, send};

const PATH: &str = "/api/v1/host-installation";

async fn get(app: &Router, cookie: &str) -> (StatusCode, Value) {
    let (status, _, body) = send(app, request("GET", PATH, Some(cookie), None)).await;
    (status, body)
}

async fn put(app: &Router, cookie: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, body) = send(app, request("PUT", PATH, Some(cookie), Some(body))).await;
    (status, body)
}

#[tokio::test]
async fn ac_in_11_an_admin_changes_the_restic_source_of_one_organization() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let first = create_tenant(db.database(), "source-first").await;
    let second = create_tenant(db.database(), "source-second").await;
    let admin = seed_session(db.database(), first, "admin", "admin").await;
    let other = seed_session(db.database(), second, "other", "admin").await;
    let app = app(db.database());
    let github = json!({"restic_source": "github"});
    let control_plane = json!({"restic_source": "control_plane"});

    assert_eq!(get(&app, &admin).await, (StatusCode::OK, github.clone()));
    for source in [&control_plane, &control_plane] {
        assert_eq!(
            put(&app, &admin, source.clone()).await,
            (StatusCode::OK, control_plane.clone())
        );
    }
    assert_eq!(get(&app, &admin).await, (StatusCode::OK, control_plane));
    assert_eq!(get(&app, &other).await, (StatusCode::OK, github.clone()));

    let (_, _, audit) = send(
        &app,
        request(
            "GET",
            "/api/v1/audit?action=host_installation_update",
            Some(&admin),
            None,
        ),
    )
    .await;
    let diffs: Vec<&Value> = audit["items"]
        .as_array()
        .expect("the audit records")
        .iter()
        .map(|item| &item["diff"])
        .collect();
    assert_eq!(
        diffs,
        [
            &json!({}),
            &json!({"restic_source": {"old": "github", "new": "control_plane"}})
        ]
    );

    for body in [
        json!({"restic_source": "mirror"}),
        json!({}),
        json!({"restic_source": "github", "url": "https://example.com"}),
    ] {
        let (status, _) = put(&app, &admin, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    db.cleanup().await;
}

#[tokio::test]
async fn ac_in_11_an_operator_and_a_viewer_get_403() {
    let Some(db) = common::test_db().await else {
        return;
    };
    let tenant = create_tenant(db.database(), "source-roles").await;
    let app = app(db.database());
    for role in ["operator", "viewer"] {
        let cookie = seed_session(db.database(), tenant, role, role).await;
        assert_eq!(get(&app, &cookie).await.0, StatusCode::FORBIDDEN, "{role}");
        let (status, _) = put(&app, &cookie, json!({"restic_source": "control_plane"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}");
    }
    db.cleanup().await;
}
