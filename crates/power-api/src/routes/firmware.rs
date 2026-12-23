use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use power_store::models::{now_iso, FirmwareImage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::AppState;

const MAX_FIRMWARE_BYTES: usize = 1_310_720;
const MAX_UPLOAD_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Absolute routes, mounted at `/api/v1/firmware`. Both spellings are
/// registered because browsers/clients send the trailing slash
/// interchangeably and a nest with a `/` route only answers one of them.
pub fn firmware_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/firmware",
            get(list_firmware)
                .post(upload_firmware)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY_BYTES)),
        )
        .route(
            "/firmware/",
            get(list_firmware)
                .post(upload_firmware)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY_BYTES)),
        )
        .route("/firmware/{id}", axum::routing::delete(delete_firmware))
        .route("/firmware/download/{token}", get(download_firmware))
}

async fn list_firmware(State(state): State<AppState>, _user: AuthUser) -> ApiResult<Json<Value>> {
    let items = state.service.store().list_firmware_images().await?;
    Ok(Json(json!({"items": items, "total": items.len()})))
}

async fn upload_firmware(
    State(state): State<AppState>,
    user: AuthUser,
    mut multipart: Multipart,
) -> ApiResult<(StatusCode, Json<FirmwareImage>)> {
    user.require_admin()?;
    let mut version = String::new();
    let mut notes = String::new();
    let mut original_name = String::from("powernode.bin");
    let mut bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| ApiError::bad_request(format!("invalid multipart upload: {err}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "version" => {
                version = field.text().await.map_err(|err| {
                    ApiError::bad_request(format!("invalid version field: {err}"))
                })?;
            }
            "notes" => {
                notes = field
                    .text()
                    .await
                    .map_err(|err| ApiError::bad_request(format!("invalid notes field: {err}")))?;
            }
            "file" => {
                if let Some(filename) = field.file_name() {
                    original_name = filename
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or("powernode.bin")
                        .chars()
                        .take(120)
                        .collect();
                }
                let data = field.bytes().await.map_err(|err| {
                    ApiError::bad_request(format!("invalid firmware file field: {err}"))
                })?;
                if data.len() > MAX_FIRMWARE_BYTES {
                    return Err(ApiError::unprocessable(
                        "firmware exceeds the 1.25 MiB OTA slot limit",
                    ));
                }
                bytes = Some(data.to_vec());
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let version = version.trim();
    if version.is_empty()
        || version.len() > 64
        || version
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ApiError::unprocessable(
            "version must contain 1 to 64 non-whitespace characters",
        ));
    }
    let notes: String = notes.trim().chars().take(2000).collect();
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart field 'file' is required"))?;
    if !(1024..=MAX_FIRMWARE_BYTES).contains(&bytes.len()) {
        return Err(ApiError::unprocessable(
            "firmware must be between 1024 bytes and 1.25 MiB",
        ));
    }
    if bytes[0] != 0xE9 {
        return Err(ApiError::unprocessable(
            "firmware does not look like an ESP32 application image (missing 0xE9 magic)",
        ));
    }
    let sha256 = hex::encode(Sha256::digest(&bytes));
    if state
        .service
        .store()
        .list_firmware_images()
        .await?
        .iter()
        .any(|item| item.sha256 == sha256)
    {
        return Err(ApiError::conflict(
            "a firmware image with the same SHA-256 already exists",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let directory = state.firmware_dir.as_ref();
    tokio::fs::create_dir_all(directory).await.map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "firmware_storage_error",
            format!("create firmware directory: {err}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    }
    let path = directory.join(format!("{id}.bin"));
    let temp_path = directory.join(format!("{id}.upload"));
    tokio::fs::write(&temp_path, &bytes).await.map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "firmware_storage_error",
            format!("write firmware: {err}"),
        )
    })?;
    tokio::fs::rename(&temp_path, &path).await.map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "firmware_storage_error",
            format!("commit firmware: {err}"),
        )
    })?;
    let image = FirmwareImage {
        id,
        version: version.to_string(),
        filename: if original_name.is_empty() {
            "powernode.bin".into()
        } else {
            original_name
        },
        path: path.to_string_lossy().into_owned(),
        sha256,
        size_bytes: bytes.len() as i64,
        notes,
        created_at: now_iso(),
    };
    match state.service.store().create_firmware_image(&image).await {
        Ok(saved) => Ok((StatusCode::CREATED, Json(saved))),
        Err(err) => {
            let _ = tokio::fs::remove_file(&path).await;
            Err(err.into())
        }
    }
}

async fn delete_firmware(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    let image = state.service.store().delete_firmware_image(&id).await?;
    let _ = tokio::fs::remove_file(image.path).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn download_firmware(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> ApiResult<Response> {
    let grant = state
        .ota_downloads
        .lookup(&token)
        .ok_or_else(|| ApiError::not_found("OTA download grant is invalid or expired"))?;
    let image = state
        .service
        .store()
        .get_firmware_image(&grant.firmware_id)
        .await?;
    let bytes = tokio::fs::read(&image.path).await.map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "firmware_storage_error",
            format!("read firmware image: {err}"),
        )
    })?;
    if bytes.len() as i64 != image.size_bytes || hex::encode(Sha256::digest(&bytes)) != image.sha256
    {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "firmware_corrupt",
            "stored firmware image failed integrity verification",
        ));
    }
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(value) = HeaderValue::from_str(&image.sha256) {
        headers.insert("x-firmware-sha256", value);
    }
    if let Ok(value) = HeaderValue::from_str(&format!(
        "attachment; filename=\"powernode-{}.bin\"",
        image.version
    )) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response.into_response())
}
