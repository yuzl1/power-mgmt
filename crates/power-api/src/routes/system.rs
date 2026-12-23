use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use power_core::DriverKind;
use power_store::models::User;
use power_store::password::hash_password;
use power_store::LogFilter;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::dto::{
    CreateSecretRequest, CreateUserRequest, UpdateSecretRequest, UpdateSettingsRequest,
    UpdateUserRequest,
};
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::AppState;

pub fn system_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/time", get(server_time))
        .route("/system/info", get(system_info))
        .route("/system/gpio-pins", get(gpio_pins))
        .route("/topology", get(topology))
        .route("/network/peers", get(network_peers))
        .route("/openapi.json", get(openapi))
        .route("/logs", get(list_logs))
        .route("/logs/{id}", get(get_log))
        .route("/settings", get(get_settings).put(update_settings))
        .route("/secrets", get(list_secrets).post(create_secret))
        .route("/secrets/{id}", patch(update_secret).delete(delete_secret))
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", patch(update_user).delete(delete_user))
}

async fn server_time() -> Json<Value> {
    Json(json!({
        "server_time_ms": power_core::node_protocol::now_ms(),
    }))
}

const ALLOWED_SETTINGS: [&str; 14] = [
    "server.public_url",
    "security.scripts_enabled",
    "security.require_confirm_force_off",
    "security.force_off_require_reauth",
    "power.max_pulse_ms",
    "power.default_pulse_ms",
    "power.force_off_ms",
    "probe.default_interval_ms",
    "probe.transitioning_grace_ms",
    "node.heartbeat_interval_ms",
    "node.offline_after_failures",
    "log.retention_days",
    "ui.title",
    "ui.theme",
];

async fn health(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let healthy = state.service.store().ping().await;
    (
        if healthy {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(json!({
            "ok": healthy,
            "service": "powerd",
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".into())
}

async fn system_info(State(state): State<AppState>, _user: AuthUser) -> ApiResult<Json<Value>> {
    let devices = state.service.store().list_devices().await?.len();
    let nodes = state.service.store().list_nodes().await?.len();
    let online_nodes = state
        .service
        .store()
        .list_nodes()
        .await?
        .iter()
        .filter(|node| node.online)
        .count();
    let database_bytes = state
        .service
        .store()
        .database_size_bytes()
        .await
        .unwrap_or(0);
    let mut drivers: Vec<&str> = DriverKind::ALL
        .iter()
        .filter(|kind| **kind != DriverKind::None)
        .map(|kind| kind.as_str())
        .collect();
    if !state.service.settings().scripts_enabled {
        drivers.retain(|driver| *driver != "custom_script");
    }
    Ok(Json(json!({
        "service": "powerd",
        "version": env!("CARGO_PKG_VERSION"),
        "hostname": hostname(),
        "uptime_seconds": state.started_at.elapsed().as_secs(),
        "database_bytes": database_bytes,
        "device_count": devices,
        "node_count": nodes,
        "online_node_count": online_nodes,
        "drivers": drivers,
        "scripts_enabled": state.service.settings().scripts_enabled,
        "features": {
            "web_embedded": cfg!(feature = "embed-web"),
            "ota": true,
            "backups": true,
            "upgrade": true,
            "https_server": false,
        }
    })))
}

#[derive(Debug, Deserialize)]
struct NetworkPeersQuery {
    mac: Option<String>,
}

async fn topology(State(state): State<AppState>, _user: AuthUser) -> ApiResult<Json<Value>> {
    crate::network::build_topology(&state).await.map(Json)
}

async fn gpio_pins(State(state): State<AppState>, _user: AuthUser) -> ApiResult<Json<Value>> {
    crate::network::build_server_gpio_pins(&state)
        .await
        .map(Json)
}

async fn network_peers(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(query): Query<NetworkPeersQuery>,
) -> ApiResult<Json<Value>> {
    let mac = match query.mac.as_deref() {
        Some(raw) => Some(
            normalize_mac(raw)
                .ok_or_else(|| ApiError::unprocessable("mac must use aa:bb:cc:dd:ee:ff format"))?,
        ),
        None => None,
    };
    let peers = crate::network::resolve_network_peers(&state, mac.as_deref()).await;
    Ok(Json(json!({ "peers": peers })))
}

fn normalize_mac(value: &str) -> Option<String> {
    let digits: String = value
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if digits.len() != 12 {
        return None;
    }
    let mut output = String::with_capacity(17);
    for (index, pair) in digits.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            output.push(':');
        }
        output.push(pair[0] as char);
        output.push(pair[1] as char);
    }
    Some(output)
}

async fn openapi(_user: AuthUser) -> Json<Value> {
    let auth_paths = json!({
        "/health": {"get": {"summary": "Liveness and database check"}},
        "/time": {"get": {"summary": "Server clock for signed node requests"}},
        "/auth/login": {"post": {"summary": "Sign in and set refresh cookie"}},
        "/auth/refresh": {"post": {"summary": "Rotate refresh cookie and issue access token"}},
        "/auth/logout": {"post": {"summary": "Revoke refresh token"}},
        "/auth/me": {"get": {"summary": "Current authenticated user"}},
        "/auth/change-password": {"post": {"summary": "Change current user password"}},
        "/auth/ws-ticket": {"post": {"summary": "Issue a one-time WebSocket ticket"}}
    });
    let device_paths = json!({
        "/devices": {"get": {"summary": "List devices"}, "post": {"summary": "Create device"}},
        "/devices/{id}": {"get": {"summary": "Device detail"}, "patch": {"summary": "Update device"}, "delete": {"summary": "Delete device"}},
        "/devices/{id}/enable": {"post": {"summary": "Enable device"}},
        "/devices/{id}/disable": {"post": {"summary": "Disable device"}},
        "/devices/{id}/status": {"get": {"summary": "Read aggregated device status"}},
        "/devices/{id}/status/refresh": {"post": {"summary": "Run probes immediately"}},
        "/devices/{id}/actions": {"get": {"summary": "List device power actions"}},
        "/devices/{id}/actions/{action}": {"get": {"summary": "Read action"}, "put": {"summary": "Replace action steps"}, "delete": {"summary": "Delete action"}},
        "/devices/{id}/actions/{action}/execute": {"post": {"summary": "Execute a configured action"}},
        "/devices/{id}/actions/{action}/dry-run": {"post": {"summary": "Validate and self-test an action"}},
        "/devices/{id}/probes": {"get": {"summary": "List probes"}, "post": {"summary": "Create probe"}},
        "/devices/{id}/probes/{probe_id}": {"put": {"summary": "Update probe"}, "delete": {"summary": "Delete probe"}},
        "/devices/{id}/probes/{probe_id}/test": {"post": {"summary": "Run one probe immediately"}},
        "/devices/{id}/logs": {"get": {"summary": "List operation logs for a device"}}
    });
    let node_paths = json!({
        "/nodes": {"get": {"summary": "List nodes"}, "post": {"summary": "Create node and return tokens once"}},
        "/nodes/enrollment-tokens": {"get": {"summary": "List enrollment tokens"}, "post": {"summary": "Create enrollment token for automatic registration"}},
        "/nodes/enrollment-tokens/{id}": {"delete": {"summary": "Revoke enrollment token"}},
        "/nodes/enroll": {"post": {"summary": "Signed/idempotent node automatic registration by MAC"}},
        "/nodes/announce": {"post": {"summary": "Signed node heartbeat with IP, RSSI, firmware and ports"}},
        "/nodes/{id}": {"get": {"summary": "Node detail without secrets"}, "patch": {"summary": "Update node"}, "delete": {"summary": "Delete node"}},
        "/nodes/{id}/test": {"post": {"summary": "Test signed node connection"}},
        "/nodes/{id}/sync": {"post": {"summary": "Sync channels and metadata from node"}},
        "/nodes/{id}/token/rotate": {"post": {"summary": "Rotate node signing tokens"}},
        "/nodes/{id}/provisioning": {"get": {"summary": "Read provisioning payload for a node"}},
        "/nodes/{id}/channels": {"put": {"summary": "Replace relay channel configuration"}},
        "/nodes/{id}/channels/{channel}/test": {"post": {"summary": "Pulse one relay channel"}},
        "/nodes/{id}/wifi": {"post": {"summary": "Stage candidate Wi-Fi credentials with automatic rollback"}},
        "/nodes/{id}/ota": {"post": {"summary": "Upload or trigger OTA for a node"}},
        "/nodes/{id}/ota/status": {"get": {"summary": "Read OTA job status"}},
        "/firmware": {"get": {"summary": "List firmware images"}, "post": {"summary": "Upload and validate an ESP32-C3 firmware image"}},
        "/firmware/{id}": {"delete": {"summary": "Delete a firmware image"}},
        "/firmware/download/{token}": {"get": {"summary": "One-time capability download consumed by a node"}}
    });
    let system_paths = json!({
        "/system/info": {"get": {"summary": "Service version and enabled features"}},
        "/topology": {"get": {"summary": "Live ports, interfaces, pins, control paths and IP discovery"}},
        "/network/peers": {"get": {"summary": "Resolve network peers by DHCP, ARP, neighbor and node heartbeat"}},
        "/logs": {"get": {"summary": "List operation logs"}},
        "/logs/{id}": {"get": {"summary": "Read one operation log"}},
        "/settings": {"get": {"summary": "Read settings"}, "put": {"summary": "Update whitelisted settings"}},
        "/secrets": {"get": {"summary": "List secret metadata"}, "post": {"summary": "Store an encrypted secret"}},
        "/secrets/{id}": {"patch": {"summary": "Update encrypted secret"}, "delete": {"summary": "Delete secret"}},
        "/users": {"get": {"summary": "List users"}, "post": {"summary": "Create user"}},
        "/users/{id}": {"patch": {"summary": "Update user role or password"}, "delete": {"summary": "Delete user"}},
        "/system/backups": {"get": {"summary": "List on-device backup archives"}, "post": {"summary": "Create a database and key backup archive"}},
        "/system/backups/{id}": {"delete": {"summary": "Delete a backup archive"}},
        "/system/backups/{id}/download": {"get": {"summary": "Download a backup archive"}},
        "/system/backups/{id}/restore": {"post": {"summary": "Stage a stored backup for restore on next start"}},
        "/system/restore": {"post": {"summary": "Upload and stage a backup archive for restore"}},
        "/system/update": {"get": {"summary": "Read installed version and upgrade helper status"}},
        "/system/update/check": {"post": {"summary": "Ask the upgrade helper to check for a new release"}},
        "/system/update/apply": {"post": {"summary": "Ask the upgrade helper to upgrade the binary"}},
        "/system/update/rollback": {"post": {"summary": "Ask the upgrade helper to roll back to powerd.prev"}},
        "/system/restart": {"post": {"summary": "Restart the powerd service"}},
        "/openapi.json": {"get": {"summary": "This API document"}},
        "/ws": {"get": {"summary": "WebSocket using a one-time ticket"}}
    });
    let mut paths = serde_json::Map::new();
    for group in [auth_paths, device_paths, node_paths, system_paths] {
        if let Value::Object(map) = group {
            paths.extend(map);
        }
    }
    Json(json!({
        "openapi": "3.1.0",
        "info": {
            "title": "powerd API",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "servers": [{"url": "/api/v1"}],
        "components": {
            "securitySchemes": {
                "bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "JWT"}
            }
        },
        "security": [{"bearerAuth": []}],
        "paths": Value::Object(paths)
    }))
}

#[derive(Debug, Default, Deserialize)]
struct LogQuery {
    device_id: Option<String>,
    node_id: Option<String>,
    action: Option<String>,
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn list_logs(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<Value>> {
    let items = state
        .service
        .store()
        .list_logs(&LogFilter {
            device_id: query.device_id,
            node_id: query.node_id,
            action: query.action,
            status: query.status,
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        })
        .await?;
    Ok(Json(json!({"items": items})))
}

async fn get_log(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let log = state.service.store().get_log(id).await?;
    Ok(Json(json!(log)))
}

async fn get_settings(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let values = state.service.store().get_settings().await?;
    Ok(Json(json!({"values": values})))
}

fn parse_bool_setting(key: &str, value: &str) -> ApiResult<()> {
    if !matches!(value, "true" | "false") {
        return Err(ApiError::unprocessable(format!(
            "{key} must be 'true' or 'false'"
        )));
    }
    Ok(())
}

fn parse_range_setting(key: &str, value: &str, min: u64, max: u64) -> ApiResult<u64> {
    let parsed: u64 = value
        .parse()
        .map_err(|_| ApiError::unprocessable(format!("{key} must be an integer")))?;
    if parsed < min || parsed > max {
        return Err(ApiError::unprocessable(format!(
            "{key} must be between {min} and {max}"
        )));
    }
    Ok(parsed)
}

async fn update_settings(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(payload): ApiJson<UpdateSettingsRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if payload.values.is_empty() {
        return Err(ApiError::bad_request("no settings were supplied"));
    }
    let current = state.service.store().get_settings().await?;
    if payload
        .values
        .get("security.scripts_enabled")
        .map(String::as_str)
        == Some("true")
        && current.get("security.scripts_enabled").map(String::as_str) != Some("true")
        && !payload.acknowledge_script_risk
    {
        return Err(ApiError::bad_request(
            "acknowledge_script_risk=true is required before enabling custom scripts",
        ));
    }
    let mut merged = current.clone();
    for (key, value) in &payload.values {
        if !ALLOWED_SETTINGS.contains(&key.as_str()) {
            return Err(ApiError::unprocessable(format!(
                "setting key is not writable: {key}"
            )));
        }
        let value = value.trim();
        match key.as_str() {
            "security.scripts_enabled"
            | "security.require_confirm_force_off"
            | "security.force_off_require_reauth" => parse_bool_setting(key, value)?,
            "power.max_pulse_ms" => {
                parse_range_setting(key, value, 10, 5000)?;
            }
            "power.default_pulse_ms" => {
                parse_range_setting(key, value, 10, 5000)?;
            }
            "power.force_off_ms" => {
                parse_range_setting(key, value, 4000, 6000)?;
            }
            "probe.default_interval_ms" => {
                parse_range_setting(key, value, 1000, 3_600_000)?;
            }
            "probe.transitioning_grace_ms" => {
                parse_range_setting(key, value, 1000, 600_000)?;
            }
            "node.heartbeat_interval_ms" => {
                parse_range_setting(key, value, 1000, 60_000)?;
            }
            "node.offline_after_failures" => {
                parse_range_setting(key, value, 1, 20)?;
            }
            "log.retention_days" => {
                parse_range_setting(key, value, 1, 3650)?;
            }
            "server.public_url" => {
                if !value.is_empty() {
                    let parsed = url::Url::parse(value).map_err(|_| {
                        ApiError::unprocessable("server.public_url must be a valid URL")
                    })?;
                    if !matches!(parsed.scheme(), "http" | "https") {
                        return Err(ApiError::unprocessable(
                            "server.public_url must use http or https",
                        ));
                    }
                }
            }
            "ui.title" => {
                if value.is_empty() || value.chars().count() > 100 {
                    return Err(ApiError::unprocessable(
                        "ui.title must contain 1 to 100 characters",
                    ));
                }
            }
            "ui.theme" => {
                if !matches!(value, "auto" | "light" | "dark") {
                    return Err(ApiError::unprocessable(
                        "ui.theme must be auto, light, or dark",
                    ));
                }
            }
            _ => unreachable!("whitelist and validation match"),
        }
        merged.insert(key.clone(), value.to_string());
    }
    let max_pulse = merged
        .get("power.max_pulse_ms")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1000);
    let default_pulse = merged
        .get("power.default_pulse_ms")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(150);
    if default_pulse > max_pulse {
        return Err(ApiError::unprocessable(
            "power.default_pulse_ms must not exceed power.max_pulse_ms",
        ));
    }
    let normalized: BTreeMap<String, String> = payload
        .values
        .iter()
        .map(|(key, value)| (key.clone(), value.trim().to_string()))
        .collect();
    let updated = state.service.update_settings(&normalized).await?;
    let settings = state.service.store().get_settings().await?;
    Ok(Json(json!({
        "values": settings,
        "effective": {
            "global_max_pulse_ms": updated.global_max_pulse_ms,
            "default_pulse_ms": updated.default_pulse_ms,
            "force_off_ms": updated.force_off_ms,
            "scripts_enabled": updated.scripts_enabled,
        }
    })))
}

async fn list_secrets(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let items = state.service.store().list_secrets().await?;
    Ok(Json(json!({"items": items})))
}

async fn create_secret(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(payload): ApiJson<CreateSecretRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require_admin()?;
    if payload.name.trim().is_empty() || payload.name.chars().count() > 100 {
        return Err(ApiError::bad_request(
            "secret name must contain 1 to 100 characters",
        ));
    }
    if payload.value.len() > 64 * 1024 {
        return Err(ApiError::bad_request("secret value must not exceed 64 KiB"));
    }
    let meta = state
        .service
        .store()
        .create_secret(&payload.name, &payload.kind, &payload.value)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(meta))))
}

async fn update_secret(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<UpdateSecretRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if payload.value.len() > 64 * 1024 {
        return Err(ApiError::bad_request("secret value must not exceed 64 KiB"));
    }
    let meta = state
        .service
        .store()
        .update_secret_value(&id, &payload.value)
        .await?;
    Ok(Json(json!(meta)))
}

async fn delete_secret(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    state.service.store().delete_secret(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn validate_username(value: &str) -> ApiResult<String> {
    let username = value.trim();
    if !(3..=64).contains(&username.len())
        || !username
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
    {
        return Err(ApiError::unprocessable(
            "username must contain 3 to 64 letters, digits, '.', '_', or '-'",
        ));
    }
    Ok(username.to_string())
}

fn validate_role(role: &str) -> ApiResult<()> {
    if matches!(role, "admin" | "operator" | "viewer") {
        Ok(())
    } else {
        Err(ApiError::unprocessable(
            "role must be admin, operator, or viewer",
        ))
    }
}

fn user_json(user: &User) -> Value {
    json!({
        "id": user.id,
        "username": user.username,
        "role": user.role,
        "disabled": user.disabled,
        "created_at": user.created_at,
        "updated_at": user.updated_at,
        "last_login_at": user.last_login_at,
    })
}

async fn list_users(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let users = state.service.store().list_users().await?;
    let items: Vec<Value> = users.iter().map(user_json).collect();
    Ok(Json(json!({"items": items})))
}

async fn create_user(
    State(state): State<AppState>,
    actor: AuthUser,
    ApiJson(payload): ApiJson<CreateUserRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    actor.require_admin()?;
    let username = validate_username(&payload.username)?;
    validate_role(&payload.role)?;
    let hash =
        hash_password(&payload.password).map_err(|err| ApiError::unprocessable(err.to_string()))?;
    let user = state
        .service
        .store()
        .create_user(&username, &hash, &payload.role)
        .await?;
    Ok((StatusCode::CREATED, Json(user_json(&user))))
}

async fn active_admin_count(state: &AppState, exclude: Option<i64>) -> ApiResult<i64> {
    Ok(state
        .service
        .store()
        .list_users()
        .await?
        .iter()
        .filter(|user| user.role == "admin" && !user.disabled && Some(user.id) != exclude)
        .count() as i64)
}

async fn update_user(
    State(state): State<AppState>,
    actor: AuthUser,
    Path(id): Path<i64>,
    ApiJson(payload): ApiJson<UpdateUserRequest>,
) -> ApiResult<Json<Value>> {
    actor.require_admin()?;
    let existing = state
        .service
        .store()
        .get_user(id)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    let role = payload.role.unwrap_or_else(|| existing.role.clone());
    validate_role(&role)?;
    let disabled = payload.disabled.unwrap_or(existing.disabled);
    if existing.role == "admin"
        && !existing.disabled
        && (role != "admin" || disabled)
        && active_admin_count(&state, Some(id)).await? == 0
    {
        return Err(ApiError::conflict(
            "cannot demote or disable the last active administrator",
        ));
    }
    let password_hash = match payload.password {
        Some(password) => {
            Some(hash_password(&password).map_err(|err| ApiError::unprocessable(err.to_string()))?)
        }
        None => None,
    };
    let password_changed = password_hash.is_some();
    let updated = state
        .service
        .store()
        .update_user(id, &role, disabled, password_hash.as_deref())
        .await?;
    if disabled || password_changed {
        state.service.store().revoke_all_refresh_tokens(id).await?;
    }
    Ok(Json(user_json(&updated)))
}

async fn delete_user(
    State(state): State<AppState>,
    actor: AuthUser,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    actor.require_admin()?;
    if actor.id == id {
        return Err(ApiError::conflict("you cannot delete your own account"));
    }
    let existing = state
        .service
        .store()
        .get_user(id)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    if existing.role == "admin"
        && !existing.disabled
        && active_admin_count(&state, Some(id)).await? == 0
    {
        return Err(ApiError::conflict(
            "cannot delete the last active administrator",
        ));
    }
    state.service.store().delete_user(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
