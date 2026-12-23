pub mod auth;
mod dto;
pub mod error;
pub mod maintenance;
pub mod network;
mod routes;
pub mod runtime;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[cfg(feature = "embed-web")]
use axum::http::{header, HeaderValue, StatusCode};
#[cfg(feature = "embed-web")]
use axum::response::{IntoResponse, Response};
use axum::routing::get;
#[cfg(not(feature = "embed-web"))]
use axum::Json;
use axum::Router;
use power_service::Service;
#[cfg(not(feature = "embed-web"))]
use serde_json::{json, Value};

pub use auth::AuthState;
pub use error::{ApiError, ApiResult};
pub use runtime::{default_firmware_dir, NodeOperationLocks, OtaDownloadStore, ReplayCache};

use maintenance::MaintenancePaths;
use routes::{
    auth_router, devices_router, firmware_routes, maintenance_routes, nodes_router, system_router,
    ws_route,
};

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<Service>,
    pub auth: Arc<AuthState>,
    pub started_at: Instant,
    pub firmware_dir: Arc<PathBuf>,
    pub maintenance: Arc<MaintenancePaths>,
    pub node_locks: NodeOperationLocks,
    pub replay_cache: ReplayCache,
    pub ota_downloads: OtaDownloadStore,
}

impl AppState {
    pub fn new(service: Arc<Service>, auth: Arc<AuthState>) -> Self {
        Self {
            service,
            auth,
            started_at: Instant::now(),
            firmware_dir: Arc::new(default_firmware_dir()),
            maintenance: Arc::new(MaintenancePaths::from_env()),
            node_locks: NodeOperationLocks::default(),
            replay_cache: ReplayCache::default(),
            ota_downloads: OtaDownloadStore::default(),
        }
    }
}

pub fn api_router() -> Router<AppState> {
    Router::new()
        .nest("/auth", auth_router())
        .nest("/devices", devices_router())
        .nest("/nodes", nodes_router())
        .merge(firmware_routes())
        .merge(maintenance_routes())
        .merge(system_router())
        .merge(ws_route())
        .fallback(api_not_found)
}

pub fn build_router(state: AppState) -> Router {
    let api = Router::new().nest("/api/v1", api_router());
    let web = web_router();
    Router::new().merge(api).merge(web).with_state(state)
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("API endpoint not found")
}

fn web_router() -> Router<AppState> {
    #[cfg(feature = "embed-web")]
    {
        Router::new()
            .route("/", get(embedded_index))
            .fallback(embedded_asset)
    }
    #[cfg(not(feature = "embed-web"))]
    {
        Router::new()
            .route("/", get(service_index))
            .fallback(non_embedded_not_found)
    }
}

#[cfg(not(feature = "embed-web"))]
async fn service_index() -> Json<Value> {
    Json(json!({
        "service": "powerd",
        "version": env!("CARGO_PKG_VERSION"),
        "api": "/api/v1",
        "message": "Web assets are not embedded in this build. Build with --features embed-web.",
    }))
}

#[cfg(not(feature = "embed-web"))]
async fn non_embedded_not_found() -> ApiError {
    ApiError::not_found("web assets are not embedded in this build")
}

#[cfg(feature = "embed-web")]
mod embedded {
    use include_dir::{include_dir, Dir, File};

    pub static WEB: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../web/dist");

    pub fn find(path: &str) -> Option<&'static File<'static>> {
        let clean = path.trim_start_matches('/');
        if clean.is_empty() {
            return WEB.get_file("index.html");
        }
        WEB.get_file(clean)
    }

    pub fn index() -> Option<&'static File<'static>> {
        WEB.get_file("index.html")
    }
}

#[cfg(feature = "embed-web")]
async fn embedded_index() -> Response {
    serve_index()
}

#[cfg(feature = "embed-web")]
async fn embedded_asset(uri: axum::http::Uri) -> Response {
    let path = uri.path();
    if let Some(file) = embedded::find(path) {
        return serve_file(file);
    }
    let is_asset = path
        .rsplit('/')
        .next()
        .map(|name| name.contains('.'))
        .unwrap_or(false);
    if !is_asset && !path.starts_with("/api/") {
        serve_index()
    } else {
        ApiError::not_found("resource not found").into_response()
    }
}

#[cfg(feature = "embed-web")]
fn serve_index() -> Response {
    match embedded::index() {
        Some(file) => serve_file(file),
        None => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "web_assets_missing",
            "embedded index.html is missing",
        )
        .into_response(),
    }
}

#[cfg(feature = "embed-web")]
fn serve_file(file: &'static include_dir::File<'static>) -> Response {
    let content_type = mime_for(file.path().to_string_lossy().as_ref());
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        file.contents(),
    )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));

    let path = file.path().to_string_lossy();
    if path.ends_with("index.html") {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        );
    } else if path.starts_with("assets/") {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}

#[cfg(feature = "embed-web")]
fn mime_for(path: &str) -> &'static str {
    let extension = path.rsplit('.').next().unwrap_or_default();
    match extension {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests;
