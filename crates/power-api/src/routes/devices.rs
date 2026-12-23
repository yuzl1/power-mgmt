use std::str::FromStr;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use power_core::{DriverKind, Esp32c3Config, PowerAction, ProbeKind};
use power_service::ExecuteActionRequest;
use power_store::models::{now_iso, Device, NewActionStep, Probe};
use power_store::LogFilter;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::{client_ip_from_headers, AuthUser};
use crate::dto::{
    CreateDeviceRequest, CreateProbeRequest, ExecuteRequestBody, PutActionRequest,
    UpdateDeviceRequest, UpdateProbeRequest,
};
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::AppState;

pub fn devices_router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_devices).post(create_device))
        .route(
            "/{id}",
            get(get_device).patch(update_device).delete(delete_device),
        )
        .route("/{id}/enable", post(enable_device))
        .route("/{id}/disable", post(disable_device))
        .route("/{id}/status", get(get_device_status))
        .route("/{id}/status/refresh", post(refresh_device_status))
        .route("/{id}/actions", get(list_actions))
        .route(
            "/{id}/actions/{action}",
            get(get_action).put(put_action).delete(delete_action),
        )
        .route("/{id}/actions/{action}/execute", post(execute_action))
        .route("/{id}/actions/{action}/dry-run", post(dry_run_action))
        .route("/{id}/probes", get(list_probes).post(create_probe))
        .route(
            "/{id}/probes/{probe_id}",
            put(update_probe).delete(delete_probe),
        )
        .route("/{id}/probes/{probe_id}/test", post(test_probe))
        .route("/{id}/logs", get(device_logs))
}

fn parse_timeout(value: i64, name: &str, min: i64, max: i64) -> Result<(), ApiError> {
    if value < min || value > max {
        return Err(ApiError::unprocessable(format!(
            "{name} must be between {min} and {max}"
        )));
    }
    Ok(())
}

fn validate_name(value: &str, what: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 100 {
        return Err(ApiError::bad_request(format!(
            "{what} must contain 1 to 100 characters"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_tags(tags: &[String]) -> Result<String, ApiError> {
    if tags.len() > 32 {
        return Err(ApiError::bad_request("at most 32 tags are allowed"));
    }
    let mut clean = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() || tag.chars().count() > 40 {
            return Err(ApiError::bad_request(
                "tags must contain 1 to 40 non-empty characters",
            ));
        }
        if !clean.iter().any(|item: &String| item == tag) {
            clean.push(tag.to_string());
        }
    }
    Ok(serde_json::to_string(&clean).unwrap_or_else(|_| "[]".into()))
}

fn parse_driver(value: &str) -> Result<DriverKind, ApiError> {
    DriverKind::from_str(value).map_err(ApiError::bad_request)
}

struct DeviceBaseValidation<'a> {
    form_factor: &'a str,
    power_driver_type: &'a str,
    reset_driver_type: Option<&'a str>,
    pulse_ms: i64,
    active_level: i64,
    force_off_ms: i64,
    aggregation: &'a str,
    aggregation_config: &'a Value,
}

fn validate_base_device(input: DeviceBaseValidation<'_>) -> ApiResult<Value> {
    if !matches!(input.form_factor, "laptop" | "desktop" | "server" | "other") {
        return Err(ApiError::unprocessable(
            "form_factor must be laptop, desktop, server, or other",
        ));
    }
    parse_driver(input.power_driver_type)?;
    if let Some(reset) = input.reset_driver_type {
        parse_driver(reset)?;
    }
    if !(10..=1000).contains(&input.pulse_ms) {
        return Err(ApiError::unprocessable(
            "pulse_ms must be between 10 and 1000",
        ));
    }
    if !matches!(input.active_level, 0 | 1) {
        return Err(ApiError::unprocessable("active_level must be 0 or 1"));
    }
    if !(4000..=6000).contains(&input.force_off_ms) {
        return Err(ApiError::unprocessable(
            "force_off_ms must be between 4000 and 6000",
        ));
    }
    if !matches!(
        input.aggregation,
        "any_online" | "all_online" | "priority" | "weighted"
    ) {
        return Err(ApiError::unprocessable(
            "status_aggregation must be any_online, all_online, priority, or weighted",
        ));
    }
    if !input.aggregation_config.is_object() {
        return Err(ApiError::unprocessable(
            "status_aggregation_config must be a JSON object",
        ));
    }
    let mut normalized = input.aggregation_config.clone();
    if normalized.get("threshold").is_none() {
        normalized["threshold"] = json!(0.8);
    }
    if let Some(threshold) = normalized.get("threshold").and_then(Value::as_f64) {
        if !(0.0..=1.0).contains(&threshold) {
            return Err(ApiError::unprocessable(
                "status aggregation threshold must be between 0 and 1",
            ));
        }
    } else {
        return Err(ApiError::unprocessable(
            "status aggregation threshold must be numeric",
        ));
    }
    Ok(normalized)
}

/// Accept either an explicit relay channel or a GPIO the node reported as
/// usable. GPIO bindings are resolved to a channel, allocating and pushing a
/// new channel table to the node when needed.
async fn resolve_channel_for_gpio(
    state: &AppState,
    driver_type: &str,
    node_id: Option<&str>,
    channel: Option<i64>,
    gpio: Option<i64>,
    what: &str,
) -> ApiResult<Option<i64>> {
    let Some(gpio) = gpio else {
        return Ok(channel);
    };
    if channel.is_some() {
        return Err(ApiError::unprocessable(format!(
            "{what}不能同时指定通道号和 GPIO"
        )));
    }
    if parse_driver(driver_type)? != DriverKind::Esp32c3Node {
        return Err(ApiError::unprocessable(format!(
            "只有 esp32c3_node 驱动支持按 GPIO 绑定{what}"
        )));
    }
    let node_id = node_id
        .ok_or_else(|| ApiError::unprocessable(format!("按 GPIO 绑定{what}时必须指定节点")))?;
    let resolved = super::nodes::ensure_node_channel_for_gpio(state, node_id, gpio).await?;
    Ok(Some(resolved))
}

/// Local (server-side) GPIO binding for the `local_gpio` driver. The chip is
/// normalized to the `/dev/gpiochipN` form the driver requires, and partial
/// or non-local_gpio bindings are rejected.
fn resolve_local_gpio(
    driver_type: &str,
    gpiochip: Option<String>,
    line: Option<i64>,
    what: &str,
) -> ApiResult<Option<(String, i64)>> {
    let gpiochip = gpiochip
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let (gpiochip, line) = match (gpiochip, line) {
        (None, None) => return Ok(None),
        (None, Some(_)) => {
            return Err(ApiError::unprocessable(format!(
                "{what}的 line 需要同时提供 gpiochip"
            )))
        }
        (Some(_), None) => {
            return Err(ApiError::unprocessable(format!(
                "{what}的 gpiochip 需要同时提供 line"
            )))
        }
        (Some(chip), Some(line)) => (chip, line),
    };
    if parse_driver(driver_type)? != DriverKind::LocalGpio {
        return Err(ApiError::unprocessable(format!(
            "只有 local_gpio 驱动支持按服务端 GPIO 绑定{what}"
        )));
    }
    let chip = gpiochip.trim_start_matches("/dev/");
    let Some(suffix) = chip.strip_prefix("gpiochip") else {
        return Err(ApiError::unprocessable(format!(
            "{what}的 gpiochip 必须形如 /dev/gpiochipN"
        )));
    };
    if suffix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(ApiError::unprocessable(format!(
            "{what}的 gpiochip 必须形如 /dev/gpiochipN"
        )));
    }
    if !(0..=255).contains(&line) {
        return Err(ApiError::unprocessable(format!(
            "{what}的 line 必须在 0～255 之间"
        )));
    }
    Ok(Some((format!("/dev/gpiochip{suffix}"), line)))
}

/// Reject binding two devices to the same server GPIO, which would let one
/// device's pulses press another device's power button.
async fn ensure_local_pin_free(
    state: &AppState,
    exclude_device_id: Option<&str>,
    gpiochip: &str,
    line: i64,
    what: &str,
) -> ApiResult<()> {
    let devices = state.service.store().list_devices().await?;
    for device in devices {
        if exclude_device_id == Some(device.id.as_str()) {
            continue;
        }
        let uses_power = device.power_local_gpiochip.as_deref() == Some(gpiochip)
            && device.power_local_line == Some(line);
        let uses_reset = device.reset_local_gpiochip.as_deref() == Some(gpiochip)
            && device.reset_local_line == Some(line);
        if uses_power || uses_reset {
            return Err(ApiError::conflict(format!(
                "{what} {gpiochip} line {line} 已被设备「{}」占用，请换一个引脚",
                device.name
            )));
        }
    }
    Ok(())
}

async fn validate_node_binding(
    state: &AppState,
    driver_type: &str,
    node_id: Option<&str>,
    channel: Option<i64>,
) -> ApiResult<()> {
    let kind = parse_driver(driver_type)?;
    if kind == DriverKind::Esp32c3Node {
        let node_id = node_id
            .ok_or_else(|| ApiError::unprocessable("power_node_id is required for esp32c3_node"))?;
        let channel = channel
            .ok_or_else(|| ApiError::unprocessable("channel is required for esp32c3_node"))?;
        let node = state.service.store().get_node(node_id).await?;
        if !(0..16).contains(&channel) || channel >= node.channel_count {
            return Err(ApiError::unprocessable(format!(
                "channel must be between 0 and {}",
                node.channel_count.saturating_sub(1)
            )));
        }
        let channels = state.service.store().list_node_channels(node_id).await?;
        if !channels.iter().any(|item| item.channel == channel) {
            return Err(ApiError::unprocessable(format!(
                "node {node_id} has no channel {channel}"
            )));
        }
    }
    Ok(())
}

fn device_json(device: &Device) -> Value {
    json!({
        "id": device.id,
        "name": device.name,
        "description": device.description,
        "form_factor": device.form_factor,
        "enabled": device.enabled,
        "sort_order": device.sort_order,
        "tags": device.tags_vec(),
        "power_driver_type": device.power_driver_type,
        "power_node_id": device.power_node_id,
        "power_channel": device.power_channel,
        "reset_driver_type": device.reset_driver_type,
        "reset_node_id": device.reset_node_id,
        "reset_channel": device.reset_channel,
        "power_local_gpiochip": device.power_local_gpiochip,
        "power_local_line": device.power_local_line,
        "reset_local_gpiochip": device.reset_local_gpiochip,
        "reset_local_line": device.reset_local_line,
        "pulse_ms": device.pulse_ms,
        "active_level": device.active_level,
        "force_off_ms": device.force_off_ms,
        "status": device.status,
        "status_aggregation": device.status_aggregation,
        "status_aggregation_config": device.aggregation_config(),
        "status_detail": device.status_detail_value(),
        "last_status_at": device.last_status_at,
        "last_online_at": device.last_online_at,
        "created_at": device.created_at,
        "updated_at": device.updated_at,
    })
}

#[derive(Debug, Default, Deserialize)]
struct DeviceQuery {
    q: Option<String>,
    tag: Option<String>,
    enabled: Option<bool>,
    status: Option<String>,
}

async fn list_devices(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> ApiResult<Json<Value>> {
    let mut devices = state.service.store().list_devices().await?;
    let needle = query.q.map(|value| value.to_lowercase());
    devices.retain(|device| {
        if let Some(needle) = &needle {
            let in_name = device.name.to_lowercase().contains(needle);
            let in_description = device.description.to_lowercase().contains(needle);
            let in_tags = device
                .tags_vec()
                .iter()
                .any(|tag| tag.to_lowercase().contains(needle));
            if !(in_name || in_description || in_tags) {
                return false;
            }
        }
        if let Some(tag) = &query.tag {
            if !device.tags_vec().iter().any(|item| item == tag) {
                return false;
            }
        }
        if let Some(enabled) = query.enabled {
            if device.enabled != enabled {
                return false;
            }
        }
        if let Some(status) = &query.status {
            if &device.status != status {
                return false;
            }
        }
        true
    });
    let items: Vec<Value> = devices.iter().map(device_json).collect();
    Ok(Json(json!({"items": items, "total": items.len()})))
}

async fn create_device(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(payload): ApiJson<CreateDeviceRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require_admin()?;
    let name = validate_name(&payload.name, "device name")?;
    if payload.description.chars().count() > 4096 {
        return Err(ApiError::bad_request(
            "description must not exceed 4096 characters",
        ));
    }
    let aggregation_config = validate_base_device(DeviceBaseValidation {
        form_factor: &payload.form_factor,
        power_driver_type: &payload.power_driver_type,
        reset_driver_type: payload.reset_driver_type.as_deref(),
        pulse_ms: payload.pulse_ms,
        active_level: payload.active_level,
        force_off_ms: payload.force_off_ms,
        aggregation: &payload.status_aggregation,
        aggregation_config: &payload.status_aggregation_config,
    })?;
    let reset_channel = if let Some(reset) = payload.reset_driver_type.as_deref() {
        let channel = resolve_channel_for_gpio(
            &state,
            reset,
            payload.reset_node_id.as_deref(),
            payload.reset_channel,
            payload.reset_gpio,
            "复位通道",
        )
        .await?;
        validate_node_binding(&state, reset, payload.reset_node_id.as_deref(), channel).await?;
        channel
    } else if payload.reset_node_id.is_some()
        || payload.reset_channel.is_some()
        || payload.reset_gpio.is_some()
    {
        return Err(ApiError::unprocessable(
            "reset node/channel/gpio require reset_driver_type",
        ));
    } else {
        None
    };
    let power_channel = resolve_channel_for_gpio(
        &state,
        &payload.power_driver_type,
        payload.power_node_id.as_deref(),
        payload.power_channel,
        payload.power_gpio,
        "电源通道",
    )
    .await?;
    validate_node_binding(
        &state,
        &payload.power_driver_type,
        payload.power_node_id.as_deref(),
        power_channel,
    )
    .await?;
    let power_local = resolve_local_gpio(
        &payload.power_driver_type,
        payload.power_local_gpiochip.clone(),
        payload.power_local_line,
        "电源",
    )?;
    let reset_local = if let Some(reset) = payload.reset_driver_type.as_deref() {
        resolve_local_gpio(
            reset,
            payload.reset_local_gpiochip.clone(),
            payload.reset_local_line,
            "复位",
        )?
    } else if payload.reset_local_gpiochip.is_some() || payload.reset_local_line.is_some() {
        return Err(ApiError::unprocessable(
            "reset local gpiochip/line require reset_driver_type",
        ));
    } else {
        None
    };
    if let (Some((power_chip, power_line)), Some((reset_chip, reset_line))) =
        (&power_local, &reset_local)
    {
        if power_chip == reset_chip && power_line == reset_line {
            return Err(ApiError::unprocessable(
                "电源与复位不能使用同一个服务端 GPIO",
            ));
        }
    }
    if let Some((chip, line)) = &power_local {
        ensure_local_pin_free(&state, None, chip, *line, "电源引脚").await?;
    }
    if let Some((chip, line)) = &reset_local {
        ensure_local_pin_free(&state, None, chip, *line, "复位引脚").await?;
    }
    let tags = validate_tags(&payload.tags)?;
    let now = now_iso();
    let device = Device {
        id: Uuid::new_v4().to_string(),
        name,
        description: payload.description,
        form_factor: payload.form_factor,
        enabled: payload.enabled,
        sort_order: payload.sort_order,
        tags,
        power_driver_type: payload.power_driver_type,
        power_node_id: payload.power_node_id,
        power_channel,
        reset_driver_type: payload.reset_driver_type,
        reset_node_id: payload.reset_node_id,
        reset_channel,
        power_local_gpiochip: power_local.as_ref().map(|(chip, _)| chip.clone()),
        power_local_line: power_local.as_ref().map(|(_, line)| *line),
        reset_local_gpiochip: reset_local.as_ref().map(|(chip, _)| chip.clone()),
        reset_local_line: reset_local.as_ref().map(|(_, line)| *line),
        pulse_ms: payload.pulse_ms,
        active_level: payload.active_level,
        force_off_ms: payload.force_off_ms,
        status: "unknown".into(),
        status_aggregation: payload.status_aggregation,
        status_aggregation_config: aggregation_config.to_string(),
        status_detail: "{}".into(),
        last_status_at: None,
        last_online_at: None,
        created_at: now.clone(),
        updated_at: now,
    };
    let created = state.service.store().create_device(&device).await?;
    Ok((StatusCode::CREATED, Json(device_json(&created))))
}

async fn get_device(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let device = state.service.store().get_device(&id).await?;
    let actions = state.service.store().list_device_actions(&id).await?;
    let probes = state.service.store().list_probes(&id).await?;
    let logs = state
        .service
        .store()
        .list_logs(&LogFilter {
            device_id: Some(id),
            limit: 20,
            ..Default::default()
        })
        .await?;
    Ok(Json(json!({
        "device": device_json(&device),
        "actions": actions,
        "probes": probes,
        "recent_logs": logs,
    })))
}

async fn update_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<UpdateDeviceRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let existing = state.service.store().get_device(&id).await?;
    let existing_aggregation =
        serde_json::to_value(existing.aggregation_config()).unwrap_or_else(|_| json!({}));
    let name = match payload.name {
        Some(name) => validate_name(&name, "device name")?,
        None => existing.name.clone(),
    };
    let description = payload.description.unwrap_or(existing.description);
    if description.chars().count() > 4096 {
        return Err(ApiError::bad_request(
            "description must not exceed 4096 characters",
        ));
    }
    let form_factor = payload.form_factor.unwrap_or(existing.form_factor);
    let tags = match payload.tags {
        Some(tags) => validate_tags(&tags)?,
        None => existing.tags,
    };
    let power_driver_type = payload
        .power_driver_type
        .unwrap_or(existing.power_driver_type);
    if payload.clear_power_node && payload.power_gpio.is_some() {
        return Err(ApiError::unprocessable(
            "clear_power_node cannot be combined with power_gpio",
        ));
    }
    let power_node_id = if payload.clear_power_node {
        None
    } else {
        payload
            .power_node_id
            .clone()
            .or_else(|| existing.power_node_id.clone())
    };
    let mut power_channel = if payload.clear_power_node {
        None
    } else {
        payload.power_channel.or(existing.power_channel)
    };
    if !payload.clear_power_node {
        power_channel = resolve_channel_for_gpio(
            &state,
            &power_driver_type,
            power_node_id.as_deref(),
            power_channel,
            payload.power_gpio,
            "电源通道",
        )
        .await?;
    }
    let (reset_driver_type, reset_node_id) = if payload.clear_reset {
        (None, None)
    } else {
        (
            payload.reset_driver_type.or(existing.reset_driver_type),
            payload
                .reset_node_id
                .clone()
                .or_else(|| existing.reset_node_id.clone()),
        )
    };
    let mut reset_channel = if payload.clear_reset {
        None
    } else {
        payload.reset_channel.or(existing.reset_channel)
    };
    if !payload.clear_reset {
        if let Some(reset) = reset_driver_type.as_deref() {
            reset_channel = resolve_channel_for_gpio(
                &state,
                reset,
                reset_node_id.as_deref(),
                reset_channel,
                payload.reset_gpio,
                "复位通道",
            )
            .await?;
        } else if payload.reset_gpio.is_some() {
            return Err(ApiError::unprocessable(
                "reset_gpio requires reset_driver_type",
            ));
        }
    }
    if reset_driver_type.is_none() && (reset_node_id.is_some() || reset_channel.is_some()) {
        return Err(ApiError::unprocessable(
            "reset node/channel require reset_driver_type",
        ));
    }
    let power_local =
        if payload.clear_power_local || power_driver_type != DriverKind::LocalGpio.as_str() {
            None
        } else if payload.power_local_gpiochip.is_some() || payload.power_local_line.is_some() {
            resolve_local_gpio(
                &power_driver_type,
                payload.power_local_gpiochip.clone(),
                payload.power_local_line,
                "电源",
            )?
        } else {
            match (&existing.power_local_gpiochip, existing.power_local_line) {
                (Some(chip), Some(line)) => Some((chip.clone(), line)),
                _ => None,
            }
        };
    let reset_local = if payload.clear_reset_local || reset_driver_type.is_none() {
        if payload.reset_local_gpiochip.is_some() || payload.reset_local_line.is_some() {
            return Err(ApiError::unprocessable(
                "reset local gpiochip/line require reset_driver_type",
            ));
        }
        None
    } else if reset_driver_type.as_deref() != Some(DriverKind::LocalGpio.as_str()) {
        None
    } else if payload.reset_local_gpiochip.is_some() || payload.reset_local_line.is_some() {
        resolve_local_gpio(
            DriverKind::LocalGpio.as_str(),
            payload.reset_local_gpiochip.clone(),
            payload.reset_local_line,
            "复位",
        )?
    } else {
        match (&existing.reset_local_gpiochip, existing.reset_local_line) {
            (Some(chip), Some(line)) => Some((chip.clone(), line)),
            _ => None,
        }
    };
    if let (Some((power_chip, power_line)), Some((reset_chip, reset_line))) =
        (&power_local, &reset_local)
    {
        if power_chip == reset_chip && power_line == reset_line {
            return Err(ApiError::unprocessable(
                "电源与复位不能使用同一个服务端 GPIO",
            ));
        }
    }
    if let Some((chip, line)) = &power_local {
        ensure_local_pin_free(&state, Some(&id), chip, *line, "电源引脚").await?;
    }
    if let Some((chip, line)) = &reset_local {
        ensure_local_pin_free(&state, Some(&id), chip, *line, "复位引脚").await?;
    }
    let pulse_ms = payload.pulse_ms.unwrap_or(existing.pulse_ms);
    let active_level = payload.active_level.unwrap_or(existing.active_level);
    let force_off_ms = payload.force_off_ms.unwrap_or(existing.force_off_ms);
    let status_aggregation = payload
        .status_aggregation
        .unwrap_or_else(|| existing.status_aggregation.clone());
    let aggregation_input = payload
        .status_aggregation_config
        .unwrap_or(existing_aggregation);
    let aggregation_config = validate_base_device(DeviceBaseValidation {
        form_factor: &form_factor,
        power_driver_type: &power_driver_type,
        reset_driver_type: reset_driver_type.as_deref(),
        pulse_ms,
        active_level,
        force_off_ms,
        aggregation: &status_aggregation,
        aggregation_config: &aggregation_input,
    })?;
    validate_node_binding(
        &state,
        &power_driver_type,
        power_node_id.as_deref(),
        power_channel,
    )
    .await?;
    if let Some(reset) = reset_driver_type.as_deref() {
        validate_node_binding(&state, reset, reset_node_id.as_deref(), reset_channel).await?;
    }
    let device = Device {
        name,
        description,
        form_factor,
        enabled: payload.enabled.unwrap_or(existing.enabled),
        sort_order: payload.sort_order.unwrap_or(existing.sort_order),
        tags,
        power_driver_type,
        power_node_id,
        power_channel,
        reset_driver_type,
        reset_node_id,
        reset_channel,
        power_local_gpiochip: power_local.as_ref().map(|(chip, _)| chip.clone()),
        power_local_line: power_local.as_ref().map(|(_, line)| *line),
        reset_local_gpiochip: reset_local.as_ref().map(|(chip, _)| chip.clone()),
        reset_local_line: reset_local.as_ref().map(|(_, line)| *line),
        pulse_ms,
        active_level,
        force_off_ms,
        status_aggregation,
        status_aggregation_config: aggregation_config.to_string(),
        ..existing
    };
    let saved = state.service.store().save_device(&device).await?;
    Ok(Json(device_json(&saved)))
}

async fn delete_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    state.service.store().delete_device(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_enabled(
    state: AppState,
    user: AuthUser,
    id: String,
    enabled: bool,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let device = state
        .service
        .store()
        .set_device_enabled(&id, enabled)
        .await?;
    Ok(Json(device_json(&device)))
}

async fn enable_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    set_enabled(state, user, id, true).await
}

async fn disable_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    set_enabled(state, user, id, false).await
}

async fn get_device_status(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let device = state.service.store().get_device(&id).await?;
    Ok(Json(json!({
        "device_id": device.id,
        "status": device.status,
        "detail": device.status_detail_value(),
        "last_status_at": device.last_status_at,
    })))
}

async fn refresh_device_status(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_operator()?;
    let status = state.service.run_device_probes(&id, true).await?;
    Ok(Json(json!({"device_id": id, "status": status.as_str()})))
}

async fn list_actions(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _ = state.service.store().get_device(&id).await?;
    let actions = state.service.store().list_device_actions(&id).await?;
    Ok(Json(json!({"items": actions})))
}

async fn get_action(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let action = PowerAction::from_str(&action).map_err(ApiError::bad_request)?;
    let row = state
        .service
        .store()
        .get_device_action(&id, action.as_str())
        .await?
        .ok_or_else(|| ApiError::not_found(format!("action {}", action.as_str())))?;
    Ok(Json(json!(row)))
}

async fn validate_action(
    state: &AppState,
    user: &AuthUser,
    device: &Device,
    action: PowerAction,
    payload: &PutActionRequest,
) -> ApiResult<()> {
    parse_timeout(payload.timeout_ms, "timeout_ms", 100, 120_000)?;
    if payload.steps.is_empty() || payload.steps.len() > 16 {
        return Err(ApiError::unprocessable(
            "an action must contain between 1 and 16 steps",
        ));
    }
    let scripts_enabled = state.service.settings().scripts_enabled;
    for (index, step) in payload.steps.iter().enumerate() {
        let kind = DriverKind::from_str(&step.driver_type)
            .map_err(|err| ApiError::unprocessable(format!("step {}: {err}", index + 1)))?;
        if kind == DriverKind::None {
            return Err(ApiError::unprocessable(format!(
                "step {} cannot use driver none",
                index + 1
            )));
        }
        if kind == DriverKind::CustomScript {
            user.require_admin()?;
            if !scripts_enabled {
                return Err(ApiError::unprocessable(
                    "custom scripts are disabled by security.scripts_enabled",
                ));
            }
        }
        parse_timeout(step.timeout_ms, "step timeout_ms", 100, 120_000)?;
        parse_timeout(step.wait_after_ms, "step wait_after_ms", 0, 60_000)?;
        state
            .service
            .drivers()
            .validate_config(kind, &step.config)
            .map_err(|err| ApiError::unprocessable(format!("step {}: {err}", index + 1)))?;
        if kind == DriverKind::Esp32c3Node {
            let config: Esp32c3Config = serde_json::from_value(step.config.clone())
                .map_err(|err| ApiError::unprocessable(format!("step {}: {err}", index + 1)))?;
            let node = state
                .service
                .store()
                .get_node(&config.node_id)
                .await
                .map_err(|err| {
                    ApiError::unprocessable(format!(
                        "step {} references an unknown node: {err}",
                        index + 1
                    ))
                })?;
            let channel = state
                .service
                .store()
                .list_node_channels(&config.node_id)
                .await?
                .into_iter()
                .find(|channel| channel.channel == i64::from(config.channel))
                .ok_or_else(|| {
                    ApiError::unprocessable(format!(
                        "step {} references missing channel {} on node {}",
                        index + 1,
                        config.channel,
                        config.node_id
                    ))
                })?;
            if channel.active_level != i64::from(config.active_level)
                || channel.idle_level != i64::from(config.idle_level)
            {
                return Err(ApiError::unprocessable(format!(
                    "step {} levels ({}/{}) do not match node channel levels ({}/{})",
                    index + 1,
                    config.active_level,
                    config.idle_level,
                    channel.active_level,
                    channel.idle_level
                )));
            }
            let limit = state
                .service
                .settings()
                .global_max_pulse_ms
                .min(node.max_pulse_ms.max(0) as u32)
                .min(channel.max_pulse_ms.max(0) as u32);
            if config.max_pulse_ms > limit {
                return Err(ApiError::unprocessable(format!(
                    "step {} max_pulse_ms {} exceeds node/channel/global limit {limit}",
                    index + 1,
                    config.max_pulse_ms
                )));
            }
        }
        if action == PowerAction::ForcePowerOff && step.continue_on_error {
            return Err(ApiError::unprocessable(
                "force_power_off steps must not continue after an error",
            ));
        }
    }
    if action == PowerAction::ForcePowerOff
        && power_core::validate_hold_pulse(
            device.force_off_ms as u32,
            power_core::MIN_FORCE_OFF_MS,
            power_core::MAX_FORCE_OFF_MS,
        )
        .is_err()
    {
        return Err(ApiError::unprocessable(
            "device force_off_ms is outside 4000..=6000",
        ));
    }
    Ok(())
}

async fn put_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(String, String)>,
    ApiJson(payload): ApiJson<PutActionRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let action = PowerAction::from_str(&action).map_err(ApiError::bad_request)?;
    let device = state.service.store().get_device(&id).await?;
    validate_action(&state, &user, &device, action, &payload).await?;
    let steps: Vec<NewActionStep> = payload
        .steps
        .iter()
        .map(|step| NewActionStep {
            driver_type: step.driver_type.clone(),
            config: step.config.clone(),
            wait_after_ms: step.wait_after_ms,
            timeout_ms: step.timeout_ms,
            continue_on_error: step.continue_on_error,
        })
        .collect();
    let confirm_required = if action.requires_confirm() {
        true
    } else {
        payload.confirm_required
    };
    let saved = state
        .service
        .store()
        .replace_device_action(
            &id,
            action.as_str(),
            payload.enabled,
            confirm_required,
            payload.timeout_ms,
            &steps,
        )
        .await?;
    Ok(Json(json!(saved)))
}

async fn delete_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    let action = PowerAction::from_str(&action).map_err(ApiError::bad_request)?;
    let deleted = state
        .service
        .store()
        .delete_device_action(&id, action.as_str())
        .await?;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!(
            "action {} is not configured",
            action.as_str()
        )))
    }
}

async fn execute_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(String, String)>,
    headers: HeaderMap,
    ApiJson(payload): ApiJson<ExecuteRequestBody>,
) -> ApiResult<Response> {
    user.require_operator()?;
    let action = PowerAction::from_str(&action).map_err(ApiError::bad_request)?;
    if action == PowerAction::ForcePowerOff {
        user.require_admin()?;
    }
    let device = state.service.store().get_device(&id).await?;
    let configured = state
        .service
        .store()
        .get_device_action(&id, action.as_str())
        .await?
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "action {} is not configured for this device",
                action.as_str()
            ))
        })?;
    if action == PowerAction::ForcePowerOff
        || configured
            .steps
            .iter()
            .any(|step| step.driver_type == "custom_script")
    {
        user.require_admin()?;
    }
    if action.requires_confirm() && !payload.confirm {
        return Err(ApiError::bad_request(
            "confirmation is required for this operation",
        ));
    }
    if action == PowerAction::ForcePowerOff {
        let require_name = state
            .service
            .store()
            .get_setting("security.require_confirm_force_off")
            .await?
            .unwrap_or_else(|| "true".into());
        if matches!(
            require_name.to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        ) && payload.confirm_device_name.as_deref() != Some(device.name.as_str())
        {
            return Err(ApiError::bad_request(
                "confirm_device_name must exactly match the device name",
            ));
        }
        let require_reauth = state
            .service
            .store()
            .get_setting("security.force_off_require_reauth")
            .await?
            .unwrap_or_else(|| "false".into());
        if matches!(
            require_reauth.to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        ) && !user.recently_authenticated(Duration::from_secs(300))
        {
            return Err(ApiError::forbidden(
                "recent authentication is required for force power off",
            ));
        }
    }
    let header_idem = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let idempotency_key = header_idem.or(payload.idempotency_key);
    if let Some(key) = &idempotency_key {
        if key.len() > 128 {
            return Err(ApiError::bad_request(
                "idempotency key must not exceed 128 characters",
            ));
        }
    }
    let reason = payload.reason.as_deref().map(str::trim);
    if reason.is_some_and(|value| value.chars().count() > 500) {
        return Err(ApiError::bad_request(
            "reason must not exceed 500 characters",
        ));
    }
    let client_ip = client_ip_from_headers(&headers);
    let log = state
        .service
        .execute_action(ExecuteActionRequest {
            device_id: id,
            action,
            trigger_source: "web".into(),
            actor_user_id: Some(user.id),
            request_id: None,
            idempotency_key,
            client_ip,
            reason: reason.filter(|value| !value.is_empty()).map(str::to_string),
        })
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "log_id": log.id,
            "status": log.status,
            "log": log,
        })),
    )
        .into_response())
}

async fn dry_run_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let action = PowerAction::from_str(&action).map_err(ApiError::bad_request)?;
    let _device = state.service.store().get_device(&id).await?;
    let configured = state
        .service
        .store()
        .get_device_action(&id, action.as_str())
        .await?
        .ok_or_else(|| ApiError::not_found("action is not configured"))?;
    let mut results = Vec::new();
    for (index, step) in configured.steps.iter().enumerate() {
        let kind = DriverKind::from_str(&step.driver_type)
            .map_err(|err| ApiError::unprocessable(format!("step {}: {err}", index + 1)))?;
        let report = state
            .service
            .test_driver(&id, kind, &step.config_value())
            .await;
        match report {
            Ok(report) => results.push(json!({
                "seq": index,
                "driver": step.driver_type,
                "valid": true,
                "ok": report.ok,
                "detail": report.detail,
            })),
            Err(err) => results.push(json!({
                "seq": index,
                "driver": step.driver_type,
                "valid": false,
                "ok": false,
                "error": err.to_string(),
            })),
        }
    }
    let ok = results
        .iter()
        .all(|item| item["valid"].as_bool() == Some(true) && item["ok"].as_bool() == Some(true));
    Ok(Json(json!({"ok": ok, "steps": results})))
}

async fn list_probes(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _ = state.service.store().get_device(&id).await?;
    let probes = state.service.store().list_probes(&id).await?;
    Ok(Json(json!({"items": probes})))
}

fn validate_probe_numbers(
    interval_ms: i64,
    timeout_ms: i64,
    retry: i64,
    priority: i64,
    weight: f64,
) -> ApiResult<()> {
    parse_timeout(interval_ms, "interval_ms", 1000, 3_600_000)?;
    parse_timeout(timeout_ms, "timeout_ms", 100, 60_000)?;
    parse_timeout(retry, "retry", 0, 10)?;
    parse_timeout(priority, "priority", 0, 1000)?;
    if !weight.is_finite() || weight <= 0.0 || weight > 1000.0 {
        return Err(ApiError::unprocessable(
            "weight must be a finite number in (0, 1000]",
        ));
    }
    Ok(())
}

fn validate_probe_definition(
    state: &AppState,
    kind: &str,
    config: &Value,
    expect: &Value,
    timeout_ms: i64,
) -> ApiResult<()> {
    if !config.is_object() || !expect.is_object() {
        return Err(ApiError::unprocessable(
            "probe config and expect must be JSON objects",
        ));
    }
    let kind = ProbeKind::from_str(kind).map_err(ApiError::unprocessable)?;
    state
        .service
        .probe_registry()
        .build(kind, config, expect, timeout_ms as u32)
        .map(|_| ())
        .map_err(|err| ApiError::unprocessable(err.to_string()))
}

async fn create_probe(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<CreateProbeRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require_admin()?;
    let _ = state.service.store().get_device(&id).await?;
    let name = if payload.name.trim().is_empty() {
        payload.kind.clone()
    } else {
        validate_name(&payload.name, "probe name")?
    };
    validate_probe_numbers(
        payload.interval_ms,
        payload.timeout_ms,
        payload.retry,
        payload.priority,
        payload.weight,
    )?;
    validate_probe_definition(
        &state,
        &payload.kind,
        &payload.config,
        &payload.expect,
        payload.timeout_ms,
    )?;
    let now = now_iso();
    let probe = Probe {
        id: Uuid::new_v4().to_string(),
        device_id: id,
        name,
        kind: payload.kind,
        enabled: payload.enabled,
        config: payload.config.to_string(),
        expect: payload.expect.to_string(),
        interval_ms: payload.interval_ms,
        timeout_ms: payload.timeout_ms,
        retry: payload.retry,
        priority: payload.priority,
        weight: payload.weight,
        last_state: "unknown".into(),
        last_checked_at: None,
        last_latency_ms: None,
        last_detail: "{}".into(),
        last_error: None,
        created_at: now.clone(),
        updated_at: now,
    };
    let created = state.service.store().create_probe(&probe).await?;
    Ok((StatusCode::CREATED, Json(json!(created))))
}

async fn update_probe(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, probe_id)): Path<(String, String)>,
    ApiJson(payload): ApiJson<UpdateProbeRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let existing = state.service.store().get_probe(&id, &probe_id).await?;
    let existing_config = existing.config_value();
    let existing_expect = existing.expect_value();
    let name = match payload.name {
        Some(name) => validate_name(&name, "probe name")?,
        None => existing.name,
    };
    let kind = payload.kind.unwrap_or_else(|| existing.kind.clone());
    let config = payload.config.unwrap_or(existing_config);
    let expect = payload.expect.unwrap_or(existing_expect);
    let interval_ms = payload.interval_ms.unwrap_or(existing.interval_ms);
    let timeout_ms = payload.timeout_ms.unwrap_or(existing.timeout_ms);
    let retry = payload.retry.unwrap_or(existing.retry);
    let priority = payload.priority.unwrap_or(existing.priority);
    let weight = payload.weight.unwrap_or(existing.weight);
    validate_probe_numbers(interval_ms, timeout_ms, retry, priority, weight)?;
    validate_probe_definition(&state, &kind, &config, &expect, timeout_ms)?;
    let probe = Probe {
        name,
        kind,
        enabled: payload.enabled.unwrap_or(existing.enabled),
        config: config.to_string(),
        expect: expect.to_string(),
        interval_ms,
        timeout_ms,
        retry,
        priority,
        weight,
        ..existing
    };
    let saved = state.service.store().save_probe(&probe).await?;
    Ok(Json(json!(saved)))
}

async fn delete_probe(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, probe_id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    let deleted = state.service.store().delete_probe(&id, &probe_id).await?;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("probe not found"))
    }
}

async fn test_probe(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, probe_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    user.require_operator()?;
    let result = state.service.test_probe(&id, &probe_id).await?;
    Ok(Json(json!(result)))
}

#[derive(Debug, Default, Deserialize)]
struct LogQuery {
    action: Option<String>,
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn device_logs(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<Value>> {
    let _ = state.service.store().get_device(&id).await?;
    let items = state
        .service
        .store()
        .list_logs(&LogFilter {
            device_id: Some(id),
            action: query.action,
            status: query.status,
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
            ..Default::default()
        })
        .await?;
    Ok(Json(json!({"items": items})))
}
