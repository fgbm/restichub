use std::any::Any;
use std::sync::OnceLock;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use http_body_util::BodyExt;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{MakeSpan, TraceLayer};
use tracing::Span;
use utoipa::Modify;
use utoipa::openapi::OpenApi as OpenApiDocument;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, Http, HttpAuthScheme, SecurityScheme};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::error::{ApiError, InternalCause, PROBLEM_CONTENT_TYPE};
use crate::routes::ROUTES;
use crate::state::AppState;

const REQUEST_ID_HEADER: &str = "x-request-id";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The router registers one route for each entry of [`ROUTES`], so the routes table, the router and
/// the OpenAPI document cannot drift apart.
pub fn router(state: AppState) -> Router {
    let (router, _document) = openapi_router().split_for_parts();
    router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, hide_platform_routes))
        .layer(catch_panic())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(middleware::from_fn(finalize_problem))
        .layer(TraceLayer::new_for_http().make_span_with(RequestSpan))
        .layer(PropagateRequestIdLayer::new(request_id_header()))
        .layer(SetRequestIdLayer::new(request_id_header(), MakeRequestIdV7))
}

fn openapi_router() -> OpenApiRouter<AppState> {
    let mut router = OpenApiRouter::with_openapi(base_openapi());
    for route in ROUTES {
        router = router.routes((route.handler)());
    }
    router
}

/// Hides the platform routes in single mode (ADR-0024).
///
/// The function is one guard for every platform route: the access rule of the route table decides
/// which path is a platform path. The response is the same 404 `not_found` as an unknown path, so
/// the mode reveals no platform route. The guard runs before the handler, so it also covers an
/// unauthenticated request.
async fn hide_platform_routes(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if state.tenancy().mode.is_single() && crate::routes::is_platform_path(request.uri().path()) {
        return ApiError::not_found().into_response();
    }
    next.run(request).await
}

pub fn openapi_document() -> OpenApiDocument {
    static DOCUMENT: OnceLock<OpenApiDocument> = OnceLock::new();
    DOCUMENT
        .get_or_init(|| openapi_router().into_openapi())
        .clone()
}

/// The tags of the document, in the order in which the API reference shows them.
const TAGS: &[(&str, &str)] = &[
    (
        "hosts",
        "Agents of the tenant, their parameters and their enrollment.",
    ),
    ("plans", "Plans and their schedules."),
    (
        "profiles",
        "Profiles, their settings, their previews and the script templates.",
    ),
    (
        "repositories",
        "Repositories, their maintenance and their snapshots.",
    ),
    (
        "secrets",
        "Secrets of the tenant: repository credentials, channel endpoints and the values that scripts and parameters use.",
    ),
    ("jobs", "Jobs, their logs and the job templates."),
    ("restore", "Restore requests."),
    ("alerts", "Alert rules and the alerts that they raise."),
    ("channels", "Notification channels."),
    ("users", "Members of the tenant."),
    ("tokens", "API tokens and enrollment tokens."),
    ("audit", "Audit records of the tenant and of the platform."),
    (
        "platform",
        "Tenants and accounts of the installation. Only a Platform Admin can use these operations.",
    ),
    (
        "auth",
        "Sessions, the current user and the setup of the first administrator.",
    ),
    (
        "system",
        "The process and the instance: the probes, the metrics, the OpenAPI document, the mode and the setup state of the instance, the event stream and the dashboard.",
    ),
];

fn openapi_tags() -> Vec<utoipa::openapi::tag::Tag> {
    TAGS.iter()
        .map(|(name, description)| {
            utoipa::openapi::tag::TagBuilder::new()
                .name(*name)
                .description(Some(*description))
                .build()
        })
        .collect()
}

fn base_openapi() -> OpenApiDocument {
    let mut document = utoipa::openapi::OpenApiBuilder::new()
        .info(
            utoipa::openapi::InfoBuilder::new()
                .title("ResticHub API")
                .version(restichub_common::BUILD_VERSION)
                .description(Some(env!("CARGO_PKG_DESCRIPTION")))
                .license(Some(
                    utoipa::openapi::LicenseBuilder::new()
                        .name("Apache-2.0")
                        .identifier(Some("Apache-2.0"))
                        .build(),
                ))
                .build(),
        )
        // A relative server keeps the examples of a viewer on the host of the control plane.
        .servers(Some(vec![utoipa::openapi::server::Server::new("/")]))
        .tags(Some(openapi_tags()))
        .build();
    SecurityAddon.modify(&mut document);
    document
}

type PanicHandler = fn(Box<dyn Any + Send>) -> Response;

fn catch_panic() -> CatchPanicLayer<PanicHandler> {
    CatchPanicLayer::custom(panic_response as PanicHandler)
}

/// Answers a request whose handler panicked with the `500` problem, so the client gets a response
/// with the request ID instead of a closed connection.
fn panic_response(payload: Box<dyn Any + Send>) -> Response {
    ApiError::internal(format!(
        "a handler panicked: {}",
        crate::supervisor::panic_message(payload.as_ref())
    ))
    .into_response()
}

/// Adds the request ID to every problem response and logs the internal cause once.
///
/// The extractors and the handlers build an [`ApiError`] with no request ID. The mapper reads the
/// request ID from the request extension and writes it into the body. It logs the cause of a
/// server error with the same request ID, so the cause is not lost. The cause of a client error goes
/// to the debug level.
async fn finalize_problem(request: Request, next: Next) -> Response {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let mut response = next.run(request).await;
    if let Some(cause) = response.extensions_mut().remove::<InternalCause>() {
        if response.status().is_server_error() {
            tracing::error!(request_id = %request_id, error = %cause.0, "internal error");
        } else {
            tracing::debug!(request_id = %request_id, error = %cause.0, "rejected request input");
        }
    }
    if is_problem(&response) {
        inject_request_id(response, &request_id).await
    } else {
        response
    }
}

fn is_problem(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        == Some(PROBLEM_CONTENT_TYPE)
}

async fn inject_request_id(response: Response, request_id: &str) -> Response {
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = body.collect().await.map(|body| body.to_bytes()) else {
        return Response::from_parts(parts, axum::body::Body::empty());
    };
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "request_id".to_owned(),
            serde_json::Value::String(request_id.to_owned()),
        );
    }
    let Ok(new_bytes) = serde_json::to_vec(&value) else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(new_bytes))
}

/// Liveness probe. The process is alive. The function does not touch the database.
#[utoipa::path(
    get,
    path = "/healthz",
    tags = ["system"],
    responses((status = 200, description = "The process is alive."))
)]
pub(crate) async fn healthz() -> &'static str {
    "ok"
}

/// Readiness probe. The function checks the database and the background tasks.
#[utoipa::path(
    get,
    path = "/readyz",
    tags = ["system"],
    responses(
        (status = 200, description = "The database is ready and no background task is failing."),
        (status = 503, description = "The database is not ready, a background task has not recovered after a stop, or a periodic task is overdue.", body = crate::error::ProblemBody, content_type = "application/problem+json")
    )
)]
pub(crate) async fn readyz(State(state): State<AppState>) -> Response {
    if state.db().is_ready().await && state.supervisor().failing().is_empty() {
        StatusCode::OK.into_response()
    } else {
        ApiError::service_unavailable().into_response()
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    tags = ["system"],
    summary = "The OpenAPI document.",
    responses((status = 200, description = "The OpenAPI document."))
)]
pub(crate) async fn openapi() -> impl IntoResponse {
    Json(openapi_document())
}

/// Adds the two security schemes to the OpenAPI document.
///
/// The scheme `cookie` is the session cookie. The scheme `bearer` is an API token.
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut OpenApiDocument) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "cookie",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(
                crate::token::SESSION_COOKIE,
            ))),
        );
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
        );
    }
}

/// The fallback handler for a path with no route.
///
/// An unknown `/api/...` or `/download/...` path keeps the RFC 9457 problem. The comparison ignores
/// the letter case and the repeated slashes, so `/API/v1/x` and `//api/v1/x` cannot reach the UI. A
/// method other than GET and HEAD never serves the UI either. Every other path serves the embedded
/// web UI, so the single-page application router handles the route. The UI never shadows a
/// registered route.
async fn not_found(method: Method, uri: Uri) -> Response {
    if is_reserved_path(uri.path()) {
        return ApiError::not_found().into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return ApiError::method_not_allowed().into_response();
    }
    crate::ui::serve(uri)
}

/// The function collapses the repeated slashes and ignores the letter case.
fn is_reserved_path(path: &str) -> bool {
    let mut collapsed = String::with_capacity(path.len());
    let mut previous_slash = false;
    for character in path.chars() {
        if character == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        collapsed.push(character);
    }
    let lower = collapsed.to_ascii_lowercase();
    ["/api", "/download"].into_iter().any(|namespace| {
        lower
            .strip_prefix(namespace)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed()
}

#[derive(Debug, Clone, Copy)]
struct MakeRequestIdV7;

impl MakeRequestId for MakeRequestIdV7 {
    fn make_request_id<B>(&mut self, _request: &Request<B>) -> Option<RequestId> {
        let value = HeaderValue::from_str(&Uuid::now_v7().to_string()).ok()?;
        Some(RequestId::new(value))
    }
}

#[derive(Debug, Clone, Copy)]
struct RequestSpan;

impl<B> MakeSpan<B> for RequestSpan {
    fn make_span(&mut self, request: &Request<B>) -> Span {
        let request_id = request
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        tracing::info_span!(
            "request",
            method = %request.method(),
            uri = %request.uri(),
            request_id = %request_id
        )
    }
}

fn request_id_header() -> HeaderName {
    HeaderName::from_static(REQUEST_ID_HEADER)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::routing::get;
    use tower::ServiceExt;

    use super::*;

    async fn breaks() -> &'static str {
        panic!("a handler breaks")
    }

    #[tokio::test]
    async fn ac_nfr_11_a_panicking_handler_gets_a_problem_with_the_request_id() {
        let app = Router::new()
            .route("/breaks", get(breaks))
            .layer(catch_panic())
            .layer(middleware::from_fn(finalize_problem))
            .layer(PropagateRequestIdLayer::new(request_id_header()))
            .layer(SetRequestIdLayer::new(request_id_header(), MakeRequestIdV7));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/breaks")
                    .body(Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("the layer answers");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .map(HeaderValue::as_bytes),
            Some(PROBLEM_CONTENT_TYPE.as_bytes())
        );
        let request_id = response
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .expect("the request ID header")
            .to_owned();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("a body")
            .to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("a JSON body");
        assert_eq!(body["code"], "internal_error");
        assert_eq!(body["request_id"], request_id);
    }

    #[test]
    fn the_api_and_the_download_namespaces_are_recognized() {
        assert!(is_reserved_path("/api"));
        assert!(is_reserved_path("/api/"));
        assert!(is_reserved_path("/api/v1/users"));
        // Repeated slashes are collapsed.
        assert!(is_reserved_path("//api/v1/x"));
        assert!(is_reserved_path("/api//v1/x"));
        assert!(is_reserved_path("///api"));
        // Letter case is ignored.
        assert!(is_reserved_path("/API/v1/x"));
        assert!(is_reserved_path("/Api"));
        assert!(is_reserved_path("/download"));
        assert!(is_reserved_path("/download/"));
        assert!(is_reserved_path("/Download//restic/x"));
    }

    #[test]
    fn a_ui_path_is_not_reserved() {
        assert!(!is_reserved_path("/"));
        assert!(!is_reserved_path("/users"));
        assert!(!is_reserved_path("/api-docs"));
        assert!(!is_reserved_path("/apix"));
        assert!(!is_reserved_path("/downloads"));
        assert!(!is_reserved_path("/platform/tenants"));
    }
}
