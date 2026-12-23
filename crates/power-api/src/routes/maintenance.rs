use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::maintenance::{self, MAX_BACKUP_UPLOAD_BYTES};
use crate::AppState;

fn join_error(err: tokio::task::JoinError) -> ApiError {
    ApiError::internal(format!("后台任务失败：{err}"))
}

pub fn maintenance_routes() -> Router<AppState> {
    Router::new()
        .route("/system/backups", get(list_backups).post(create_backup))
        .route("/system/backups/{id}", axum::routing::delete(delete_backup))
        .route("/system/backups/{id}/download", get(download_backup))
        .route("/system/backups/{id}/restore", post(restore_backup))
        .route(
            "/system/restore",
            post(upload_restore)
                // Multipart overhead on top of the archive itself.
                .layer(DefaultBodyLimit::max(MAX_BACKUP_UPLOAD_BYTES + 64 * 1024)),
        )
        .route("/system/update", get(update_status))
        .route("/system/update/check", post(check_update))
        .route("/system/update/apply", post(apply_update))
        .route("/system/update/rollback", post(rollback_update))
        .route("/system/restart", post(restart_service))
}

async fn list_backups(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let paths = state.maintenance.clone();
    let items = tokio::task::spawn_blocking(move || maintenance::list_backups(&paths))
        .await
        .map_err(join_error)??;
    Ok(Json(json!({"items": items, "total": items.len()})))
}

#[derive(Debug, Deserialize)]
struct CreateBackupQuery {
    include_firmware: Option<bool>,
}

async fn create_backup(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<CreateBackupQuery>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require_admin()?;
    let info = maintenance::create_backup(
        &state.service.store(),
        &state.maintenance,
        query.include_firmware.unwrap_or(true),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!(info))))
}

async fn delete_backup(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    let paths = state.maintenance.clone();
    tokio::task::spawn_blocking(move || maintenance::delete_backup(&paths, &id))
        .await
        .map_err(join_error)??;
    Ok(StatusCode::NO_CONTENT)
}

async fn download_backup(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    user.require_admin()?;
    let paths = state.maintenance.clone();
    let (name, bytes) = tokio::task::spawn_blocking(move || maintenance::read_backup(&paths, &id))
        .await
        .map_err(join_error)??;
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response.into_response())
}

fn restore_response(state: &AppState, staged: maintenance::StagedRestore) -> Value {
    match maintenance::submit_update_request(&state.maintenance, "restart") {
        Ok(request) => json!({
            "staged": staged,
            "restart": request,
            "restart_error": Value::Null,
            "message": "恢复包已校验并暂存，服务即将重启并应用恢复；重启后所有登录会话失效，请重新登录",
        }),
        Err(err) => json!({
            "staged": staged,
            "restart": Value::Null,
            "restart_error": err.message,
            "message": "恢复包已校验并暂存，将在服务下次启动时应用；当前无法自动重启服务",
        }),
    }
}

async fn restore_backup(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let paths = state.maintenance.clone();
    let read_id = id.clone();
    let (_, bytes) =
        tokio::task::spawn_blocking(move || maintenance::read_backup(&paths, &read_id))
            .await
            .map_err(join_error)??;
    let staged =
        maintenance::stage_and_verify(&state.maintenance, bytes, &format!("备份 {id}"), Some(&id))
            .await?;
    Ok(Json(restore_response(&state, staged)))
}

async fn upload_restore(
    State(state): State<AppState>,
    user: AuthUser,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let mut bytes: Option<Vec<u8>> = None;
    let mut confirm = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| ApiError::bad_request(format!("invalid multipart upload: {err}")))?
    {
        match field.name().unwrap_or_default() {
            "file" => {
                let data = field
                    .bytes()
                    .await
                    .map_err(|err| ApiError::bad_request(format!("invalid backup file: {err}")))?;
                if data.len() > MAX_BACKUP_UPLOAD_BYTES {
                    return Err(ApiError::unprocessable("备份文件超过 128 MiB 上限"));
                }
                bytes = Some(data.to_vec());
            }
            "confirm" => {
                confirm = field
                    .text()
                    .await
                    .map(|value| value.trim() == "true")
                    .unwrap_or(false);
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }
    if !confirm {
        return Err(ApiError::bad_request(
            "restoring a backup overwrites the live database; confirm=true is required",
        ));
    }
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart field 'file' is required"))?;
    let staged =
        maintenance::stage_and_verify(&state.maintenance, bytes, "上传的备份文件", None).await?;
    Ok(Json(restore_response(&state, staged)))
}

async fn update_status(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let status = maintenance::update_status(&state.maintenance);
    let pending = maintenance::pending_restore(&state.maintenance)?;
    let database_bytes = state
        .service
        .store()
        .database_size_bytes()
        .await
        .unwrap_or(0);
    Ok(Json(json!({
        "version": status.version,
        "helper": status.helper,
        "helper_fresh": status.helper_fresh,
        "helper_running": status.helper_running,
        "pending_restore": pending,
        "database_bytes": database_bytes,
        "auto_update_hint": "自动更新由 root 的 powerd self-update loop 负责；面板上的操作通过请求文件交给它执行",
    })))
}

async fn check_update(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let request = maintenance::submit_update_request(&state.maintenance, "check")?;
    Ok(Json(json!({
        "request": request,
        "message": "已请求升级助手检查最新版本",
    })))
}

async fn apply_update(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let request = maintenance::submit_update_request(&state.maintenance, "apply")?;
    Ok(Json(json!({
        "request": request,
        "message": "已请求升级助手检查并升级到最新版本；升级完成后服务会自动重启",
    })))
}

async fn rollback_update(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let request = maintenance::submit_update_request(&state.maintenance, "rollback")?;
    Ok(Json(json!({
        "request": request,
        "message": "已请求升级助手回退到上一个版本（powerd.prev）并重启服务",
    })))
}

async fn restart_service(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let request = maintenance::submit_update_request(&state.maintenance, "restart")?;
    Ok(Json(json!({
        "request": request,
        "message": "已请求重启服务；页面会在服务恢复后自动重连",
    })))
}
