use std::collections::HashSet;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::FromRequestParts;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Duration as ChronoDuration, Utc};
use power_core::node_protocol::{
    generate_nonce, now_ms, sign_node_request, NodeAnnounceRequest, NodeEnrollRequest,
    NodeEnrollResponse, NodeGpioStatus, NodeOtaRequest, NodeStatusResponse, RemoteWifiRequest,
    HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIMESTAMP,
};
use power_store::models::{now_iso, EnrollmentToken, Node, NodeChannel, OtaJob};
use rand::RngCore;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::dto::{
    ChannelInput, CreateEnrollmentTokenRequest, CreateNodeRequest, NodeCreatedResponse, NodeView,
    RelayTestRequest, RemoteWifiUpdateRequest, RotateTokenRequest, StartOtaRequest,
    TokenRotatedResponse, UpdateNodeRequest,
};
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::runtime::{verify_signed_request, OtaDownloadGrant};
use crate::AppState;

pub fn nodes_router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_nodes).post(create_node))
        .route(
            "/enrollment-tokens",
            get(list_enrollment_tokens).post(create_enrollment_token),
        )
        .route(
            "/enrollment-tokens/{id}",
            axum::routing::delete(revoke_enrollment_token),
        )
        .route("/enroll", post(enroll_node))
        .route("/announce", post(announce_node))
        .route(
            "/{id}",
            get(get_node).patch(update_node).delete(delete_node),
        )
        .route("/{id}/test", post(test_node))
        .route("/{id}/sync", post(sync_node))
        .route("/{id}/token/rotate", post(rotate_token))
        .route("/{id}/provisioning", get(provisioning))
        .route("/{id}/channels", put(put_channels))
        .route("/{id}/channels/push", post(push_channels))
        .route("/{id}/channels/{channel}/test", post(test_relay))
        .route("/{id}/wifi", post(update_node_wifi))
        .route("/{id}/ota", post(start_ota))
        .route("/{id}/ota/status", get(ota_status))
}

struct OptionalConnectInfo(Option<SocketAddr>);

impl<S> FromRequestParts<S> for OptionalConnectInfo
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn replace_ip_in_base_url(base_url: &str, new_ip: &str) -> Option<String> {
    let parsed = url::Url::parse(base_url).ok()?;
    let host = parsed.host_str()?;
    host.parse::<IpAddr>().ok()?;
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("http://{new_ip}{port}"))
}

fn validate_token(value: &str, name: &str) -> ApiResult<()> {
    if !(16..=128).contains(&value.len()) || value.chars().any(char::is_whitespace) {
        return Err(ApiError::unprocessable(format!(
            "{name} must contain 16 to 128 non-whitespace characters"
        )));
    }
    Ok(())
}

fn validate_node_name(value: &str) -> ApiResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 100 {
        return Err(ApiError::bad_request(
            "node name must contain 1 to 100 characters",
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_base_url(value: &str) -> ApiResult<String> {
    let value = value.trim();
    let parsed = url::Url::parse(value)
        .map_err(|_| ApiError::unprocessable("base_url must be a valid HTTP(S) URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ApiError::unprocessable(
            "base_url must use http or https and include a host",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ApiError::unprocessable(
            "base_url must not include a query string or fragment",
        ));
    }
    if parsed.path() != "/" && !parsed.path().is_empty() {
        return Err(ApiError::unprocessable(
            "base_url must not include a path prefix; use the origin only",
        ));
    }
    Ok(value.trim_end_matches('/').to_string())
}

fn validate_cidrs(values: &[String]) -> ApiResult<Vec<String>> {
    let mut out = Vec::new();
    for value in values {
        let (ip, prefix) = value
            .trim()
            .split_once('/')
            .ok_or_else(|| ApiError::unprocessable("allow_cidrs entries must use CIDR notation"))?;
        let ip: IpAddr = ip
            .parse()
            .map_err(|_| ApiError::unprocessable(format!("invalid CIDR address: {value}")))?;
        let prefix: u8 = prefix
            .parse()
            .map_err(|_| ApiError::unprocessable(format!("invalid CIDR prefix: {value}")))?;
        let maximum = if ip.is_ipv4() { 32 } else { 128 };
        if prefix > maximum {
            return Err(ApiError::unprocessable(format!(
                "CIDR prefix for {ip} must not exceed {maximum}"
            )));
        }
        let normalized = format!("{ip}/{prefix}");
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Ok(out)
}

fn validate_gpio(gpio: Option<i64>, required: bool) -> ApiResult<Option<i64>> {
    let Some(gpio) = gpio else {
        if required {
            return Err(ApiError::unprocessable(
                "each relay channel must define a GPIO",
            ));
        }
        return Ok(None);
    };
    if !(0..=21).contains(&gpio) {
        return Err(ApiError::unprocessable("GPIO must be between 0 and 21"));
    }
    if gpio == 9 {
        return Err(ApiError::unprocessable(
            "GPIO9 is the BOOT strap pin and cannot be assigned to a relay channel",
        ));
    }
    Ok(Some(gpio))
}

fn validate_channels(input: &[ChannelInput], require_gpio: bool) -> ApiResult<Vec<NodeChannel>> {
    if input.len() > 16 {
        return Err(ApiError::unprocessable(
            "a node can expose at most 16 channels",
        ));
    }
    let mut seen_channels = HashSet::new();
    let mut seen_gpios = HashSet::new();
    let mut out = Vec::with_capacity(input.len());
    for channel in input {
        if !(0..=15).contains(&channel.channel) {
            return Err(ApiError::unprocessable(
                "channel number must be between 0 and 15",
            ));
        }
        if !seen_channels.insert(channel.channel) {
            return Err(ApiError::unprocessable(format!(
                "duplicate channel {}",
                channel.channel
            )));
        }
        if !matches!(channel.idle_level, 0 | 1)
            || !matches!(channel.active_level, 0 | 1)
            || channel.idle_level == channel.active_level
        {
            return Err(ApiError::unprocessable(
                "channel active_level and idle_level must be 0/1 and differ",
            ));
        }
        let gpio = validate_gpio(channel.gpio, require_gpio)?;
        if let Some(gpio) = gpio {
            if !seen_gpios.insert(gpio) {
                return Err(ApiError::unprocessable(format!(
                    "GPIO {gpio} is assigned to more than one channel"
                )));
            }
        }
        if !(10..=60_000).contains(&channel.pulse_ms)
            || !(50..=60_000).contains(&channel.max_pulse_ms)
            || channel.pulse_ms > channel.max_pulse_ms
        {
            return Err(ApiError::unprocessable(
                "channel pulse_ms must be 10..60000, max_pulse_ms 50..60000, and pulse_ms <= max_pulse_ms",
            ));
        }
        out.push(NodeChannel {
            node_id: String::new(),
            channel: channel.channel,
            name: channel.name.trim().chars().take(100).collect(),
            gpio,
            idle_level: channel.idle_level,
            active_level: channel.active_level,
            pulse_ms: channel.pulse_ms,
            max_pulse_ms: channel.max_pulse_ms,
        });
    }
    Ok(out)
}

async fn node_view(state: &AppState, node: &Node) -> ApiResult<NodeView> {
    let token_hint = state
        .service
        .store()
        .get_secret_meta(&node.token_secret_id)
        .await?
        .hint;
    let force_token_hint = match &node.force_token_secret_id {
        Some(id) => state.service.store().get_secret_meta(id).await?.hint,
        None => None,
    };
    Ok(NodeView {
        id: node.id.clone(),
        name: node.name.clone(),
        node_type: node.node_type.clone(),
        base_url: node.base_url.clone(),
        allow_cidrs: node.allow_cidrs_vec(),
        online: node.online,
        last_seen: node.last_seen.clone(),
        firmware_version: node.firmware_version.clone(),
        ip_address: node.ip_address.clone(),
        mac_address: node.mac_address.clone(),
        rssi: node.rssi,
        ip_source: node.ip_source.clone(),
        ip_updated_at: node.ip_updated_at.clone(),
        ports: node.ports_value(),
        gpios: node.gpios_value(),
        channel_count: node.channel_count,
        max_pulse_ms: node.max_pulse_ms,
        heartbeat_interval_ms: node.heartbeat_interval_ms,
        tls_verify: node.tls_verify,
        tls_fingerprint: node.tls_fingerprint.clone(),
        enabled: node.enabled,
        token_hint,
        force_token_hint,
        created_at: node.created_at.clone(),
        updated_at: node.updated_at.clone(),
    })
}

async fn list_nodes(State(state): State<AppState>, _user: AuthUser) -> ApiResult<Json<Value>> {
    let nodes = state.service.store().list_nodes().await?;
    let channels = state.service.store().list_all_node_channels().await?;
    let mut items = Vec::with_capacity(nodes.len());
    for node in &nodes {
        let mut view = serde_json::to_value(node_view(&state, node).await?)
            .map_err(|err| ApiError::bad_request(err.to_string()))?;
        view["channels"] = json!(channels
            .iter()
            .filter(|channel| channel.node_id == node.id)
            .collect::<Vec<_>>());
        items.push(view);
    }
    Ok(Json(json!({"items": items, "total": items.len()})))
}

async fn create_node(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(payload): ApiJson<CreateNodeRequest>,
) -> ApiResult<(StatusCode, Json<NodeCreatedResponse>)> {
    user.require_admin()?;
    let name = validate_node_name(&payload.name)?;
    let base_url = validate_base_url(&payload.base_url)?;
    let id = match payload.id {
        Some(id) => Uuid::parse_str(&id)
            .map_err(|_| ApiError::unprocessable("node id must be a UUID"))?
            .to_string(),
        None => Uuid::new_v4().to_string(),
    };
    if !(50..=10_000).contains(&payload.max_pulse_ms) {
        return Err(ApiError::unprocessable(
            "max_pulse_ms must be between 50 and 10000",
        ));
    }
    if !(1000..=60_000).contains(&payload.heartbeat_interval_ms) {
        return Err(ApiError::unprocessable(
            "heartbeat_interval_ms must be between 1000 and 60000",
        ));
    }
    let allow_cidrs = validate_cidrs(&payload.allow_cidrs)?;
    let token = payload.token.unwrap_or_else(generate_token);
    let force_token = payload.force_token.unwrap_or_else(generate_token);
    validate_token(&token, "token")?;
    validate_token(&force_token, "force_token")?;
    if token == force_token {
        return Err(ApiError::unprocessable(
            "token and force_token must be different",
        ));
    }
    let channels = if payload.channels.is_empty() {
        validate_channels(
            &[ChannelInput {
                channel: 0,
                name: "POWER SW".into(),
                gpio: Some(4),
                idle_level: 1,
                active_level: 0,
                pulse_ms: 150,
                max_pulse_ms: payload.max_pulse_ms.min(1000),
            }],
            true,
        )?
    } else {
        validate_channels(&payload.channels, true)?
    };
    let token_meta = state
        .service
        .store()
        .create_secret(&format!("node:{name}:token"), "token", &token)
        .await?;
    let force_meta = state
        .service
        .store()
        .create_secret(&format!("node:{name}:force-token"), "token", &force_token)
        .await?;
    let now = now_iso();
    let channel_count = channels
        .iter()
        .map(|channel| channel.channel)
        .max()
        .map(|max| (max + 1).clamp(1, 16))
        .unwrap_or(1);
    let node = Node {
        id,
        name,
        node_type: "esp32c3".into(),
        base_url,
        token_secret_id: token_meta.id,
        force_token_secret_id: Some(force_meta.id),
        allow_cidrs: serde_json::to_string(&allow_cidrs).unwrap_or_else(|_| "[]".into()),
        online: false,
        last_seen: None,
        firmware_version: None,
        ip_address: None,
        mac_address: None,
        rssi: None,
        ip_source: "unknown".into(),
        ip_updated_at: None,
        ports_json: "[]".into(),
        gpios_json: "[]".into(),
        channel_count,
        max_pulse_ms: payload.max_pulse_ms,
        heartbeat_interval_ms: payload.heartbeat_interval_ms,
        tls_verify: payload.tls_verify,
        tls_fingerprint: payload.tls_fingerprint,
        enabled: payload.enabled,
        created_at: now.clone(),
        updated_at: now,
    };
    let created = state.service.store().create_node(&node).await?;
    state
        .service
        .store()
        .replace_node_channels(&created.id, &channels)
        .await?;
    let created = state.service.store().get_node(&created.id).await?;
    Ok((
        StatusCode::CREATED,
        Json(NodeCreatedResponse {
            node: node_view(&state, &created).await?,
            token,
            force_token,
        }),
    ))
}

async fn get_node(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let node = state.service.store().get_node(&id).await?;
    let channels = state.service.store().list_node_channels(&id).await?;
    let mut value = serde_json::to_value(node_view(&state, &node).await?)
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    value["channels"] = json!(channels);
    Ok(Json(value))
}

async fn update_node(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<UpdateNodeRequest>,
) -> ApiResult<Json<NodeView>> {
    user.require_admin()?;
    let existing = state.service.store().get_node(&id).await?;
    let existing_cidrs = existing.allow_cidrs_vec();
    let name = match payload.name {
        Some(name) => validate_node_name(&name)?,
        None => existing.name,
    };
    let base_url = match payload.base_url {
        Some(url) => validate_base_url(&url)?,
        None => existing.base_url.clone(),
    };
    let allow_cidrs = match payload.allow_cidrs {
        Some(values) => validate_cidrs(&values)?,
        None => existing_cidrs,
    };
    let max_pulse_ms = payload.max_pulse_ms.unwrap_or(existing.max_pulse_ms);
    let heartbeat_interval_ms = payload
        .heartbeat_interval_ms
        .unwrap_or(existing.heartbeat_interval_ms);
    if !(50..=10_000).contains(&max_pulse_ms) {
        return Err(ApiError::unprocessable(
            "max_pulse_ms must be between 50 and 10000",
        ));
    }
    if !(1000..=60_000).contains(&heartbeat_interval_ms) {
        return Err(ApiError::unprocessable(
            "heartbeat_interval_ms must be between 1000 and 60000",
        ));
    }
    let node = Node {
        name,
        base_url,
        allow_cidrs: serde_json::to_string(&allow_cidrs).unwrap_or_else(|_| "[]".into()),
        max_pulse_ms,
        heartbeat_interval_ms,
        tls_verify: payload.tls_verify.unwrap_or(existing.tls_verify),
        tls_fingerprint: payload.tls_fingerprint.or(existing.tls_fingerprint),
        enabled: payload.enabled.unwrap_or(existing.enabled),
        ..existing
    };
    let saved = state.service.store().save_node(&node).await?;
    Ok(Json(node_view(&state, &saved).await?))
}

async fn delete_node(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    state.service.store().delete_node(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn test_node(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<NodeStatusResponse>> {
    user.require_operator()?;
    let status = state.service.test_node_connection(&id).await?;
    Ok(Json(status))
}

async fn sync_node(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_operator()?;
    let status = state.service.test_node_connection(&id).await?;
    let node_record = state.service.store().get_node(&id).await?;
    let existing = state.service.store().list_node_channels(&id).await?;
    let channels: Vec<NodeChannel> = status
        .channels
        .iter()
        .map(|remote| {
            let previous = existing
                .iter()
                .find(|channel| channel.channel == i64::from(remote.channel));
            NodeChannel {
                node_id: id.clone(),
                channel: i64::from(remote.channel),
                name: remote
                    .name
                    .clone()
                    .or_else(|| previous.map(|item| item.name.clone()))
                    .unwrap_or_default(),
                gpio: remote.gpio.map(i64::from),
                idle_level: i64::from(remote.idle_level),
                active_level: i64::from(remote.active_level),
                pulse_ms: previous
                    .map(|item| item.pulse_ms)
                    .unwrap_or_else(|| i64::from(150u32.min(status.max_pulse_ms.max(50)))),
                max_pulse_ms: previous
                    .map(|item| item.max_pulse_ms)
                    .unwrap_or_else(|| i64::from(status.max_pulse_ms.max(50))),
            }
        })
        .collect();
    if channels.is_empty() {
        return Err(ApiError::unprocessable("node reported no relay channels"));
    }
    validate_channels(
        &channels
            .iter()
            .map(|channel| ChannelInput {
                channel: channel.channel,
                name: channel.name.clone(),
                gpio: channel.gpio,
                idle_level: channel.idle_level,
                active_level: channel.active_level,
                pulse_ms: channel.pulse_ms,
                max_pulse_ms: channel.max_pulse_ms,
            })
            .collect::<Vec<_>>(),
        false,
    )?;
    let stored = state
        .service
        .store()
        .replace_node_channels(&id, &channels)
        .await?;
    let node = node_record;
    Ok(Json(json!({
        "status": status,
        "node": node_view(&state, &node).await?,
        "channels": stored,
    })))
}

async fn rotate_token(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<RotateTokenRequest>,
) -> ApiResult<Json<TokenRotatedResponse>> {
    user.require_admin()?;
    let node = state.service.store().get_node(&id).await?;
    let token = generate_token();
    state
        .service
        .store()
        .update_secret_value(&node.token_secret_id, &token)
        .await?;
    let force_token = if payload.force {
        let force_token = generate_token();
        if let Some(secret_id) = &node.force_token_secret_id {
            state
                .service
                .store()
                .update_secret_value(secret_id, &force_token)
                .await?;
        } else {
            let meta = state
                .service
                .store()
                .create_secret(
                    &format!("node:{}:force-token", node.name),
                    "token",
                    &force_token,
                )
                .await?;
            let mut updated = node.clone();
            updated.force_token_secret_id = Some(meta.id);
            state.service.store().save_node(&updated).await?;
        }
        Some(force_token)
    } else {
        None
    };
    Ok(Json(TokenRotatedResponse {
        node_id: id,
        token,
        force_token,
        rotated_force_token: payload.force,
    }))
}

async fn provisioning(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let node = state.service.store().get_node(&id).await?;
    let token_hint = state
        .service
        .store()
        .get_secret_meta(&node.token_secret_id)
        .await?
        .hint;
    let force_token_hint = match &node.force_token_secret_id {
        Some(secret_id) => state.service.store().get_secret_meta(secret_id).await?.hint,
        None => None,
    };
    let channels = state.service.store().list_node_channels(&id).await?;
    Ok(Json(json!({
        "node_id": node.id,
        "name": node.name,
        "base_url": node.base_url,
        "token_hint": token_hint,
        "force_token_hint": force_token_hint,
        "channels": channels,
        "warning": "Plaintext tokens are returned only once when the node is created or when a token is rotated. Set the token and force-token values directly in the firmware provisioning page.",
    })))
}

async fn put_channels(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<Vec<ChannelInput>>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let node = state.service.store().get_node(&id).await?;
    if input.is_empty() {
        return Err(ApiError::unprocessable(
            "at least one relay channel is required",
        ));
    }
    let channels = validate_channels(&input, true)?;
    let existing = state.service.store().list_node_channels(&id).await?;
    let devices = state.service.store().list_devices().await?;
    for old in &existing {
        if channels
            .iter()
            .any(|channel| channel.channel == old.channel)
        {
            continue;
        }
        let bound = devices.iter().find(|device| {
            (device.power_driver_type == "esp32c3_node"
                && device.power_node_id.as_deref() == Some(id.as_str())
                && device.power_channel == Some(old.channel))
                || (device.reset_driver_type.as_deref() == Some("esp32c3_node")
                    && device.reset_node_id.as_deref() == Some(id.as_str())
                    && device.reset_channel == Some(old.channel))
        });
        if let Some(device) = bound {
            return Err(ApiError::conflict(format!(
                "通道 CH{} 仍绑定设备「{}」，请先改绑或删除该设备",
                old.channel, device.name
            )));
        }
    }
    let pushable = node.enabled
        && node.online
        && firmware_supports_relay_config(node.firmware_version.as_deref());
    if pushable {
        push_node_channels(&state, &node, &channels).await?;
    }
    let stored = state
        .service
        .store()
        .replace_node_channels(&id, &channels)
        .await?;
    Ok(Json(json!({
        "items": stored,
        "pushed": pushable,
        "push_note": if pushable {
            Value::Null
        } else {
            json!("节点离线或固件低于 2.1.0：配置已保存在控制端，节点上线后请点「下发通道」同步")
        },
    })))
}

async fn test_relay(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, channel)): Path<(String, i64)>,
    ApiJson(payload): ApiJson<RelayTestRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if !payload.confirm {
        return Err(ApiError::bad_request(
            "confirm=true is required to pulse a relay",
        ));
    }
    let outcome = state
        .service
        .test_node_channel(&id, channel, payload.duration_ms)
        .await?;
    Ok(Json(json!(outcome)))
}

fn normalize_mac(input: &str) -> ApiResult<String> {
    let digits: String = input
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if digits.len() != 12 || (input.len() != 12 && input.len() != 17) {
        return Err(ApiError::unprocessable(
            "mac must contain 12 hexadecimal digits",
        ));
    }
    if digits.chars().all(|ch| ch == '0') || digits.chars().all(|ch| ch == 'f') {
        return Err(ApiError::unprocessable("mac address is not usable"));
    }
    let mut formatted = String::with_capacity(17);
    for (index, chunk) in digits.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            formatted.push(':');
        }
        formatted.push(chunk[0] as char);
        formatted.push(chunk[1] as char);
    }
    Ok(formatted)
}

fn normalize_ip(input: &str) -> ApiResult<String> {
    input
        .trim()
        .parse::<IpAddr>()
        .map(|ip| ip.to_string())
        .map_err(|_| ApiError::unprocessable("ip must be a valid IPv4 or IPv6 address"))
}

fn cidr_contains(cidr: &str, ip: IpAddr) -> bool {
    let Some((network_text, prefix_text)) = cidr.trim().split_once('/') else {
        return false;
    };
    let Ok(network) = network_text.parse::<IpAddr>() else {
        return false;
    };
    let Ok(prefix) = prefix_text.parse::<u32>() else {
        return false;
    };
    match (network, ip) {
        (IpAddr::V4(network), IpAddr::V4(ip)) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(network) & mask) == (u32::from(ip) & mask)
        }
        (IpAddr::V6(network), IpAddr::V6(ip)) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(network) & mask) == (u128::from(ip) & mask)
        }
        _ => false,
    }
}

fn source_allowed(remote: Option<SocketAddr>, allowed_cidrs: &[String]) -> bool {
    if allowed_cidrs.is_empty() {
        return true;
    }
    let Some(address) = remote else {
        return false;
    };
    allowed_cidrs
        .iter()
        .any(|cidr| cidr_contains(cidr, address.ip()))
}

async fn enrollment_view(state: &AppState, token: &EnrollmentToken) -> ApiResult<Value> {
    let hint = state
        .service
        .store()
        .get_secret_meta(&token.secret_id)
        .await?
        .hint;
    Ok(json!({
        "id": token.id,
        "name": token.name,
        "allowed_cidrs": token.allowed_cidrs_vec(),
        "expires_at": token.expires_at,
        "max_uses": token.max_uses,
        "use_count": token.use_count,
        "revoked_at": token.revoked_at,
        "secret_hint": hint,
        "created_at": token.created_at,
        "updated_at": token.updated_at,
    }))
}

async fn list_enrollment_tokens(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let tokens = state.service.store().list_enrollment_tokens().await?;
    let mut items = Vec::with_capacity(tokens.len());
    for token in &tokens {
        items.push(enrollment_view(&state, token).await?);
    }
    Ok(Json(json!({"items": items, "total": items.len()})))
}

async fn create_enrollment_token(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(payload): ApiJson<CreateEnrollmentTokenRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require_admin()?;
    let name = payload.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::unprocessable(
            "enrollment token name must contain 1 to 100 characters",
        ));
    }
    if !(1..=10_000).contains(&payload.max_uses) {
        return Err(ApiError::unprocessable(
            "max_uses must be between 1 and 10000",
        ));
    }
    let expires_in_secs = payload.expires_in_secs.unwrap_or(7 * 24 * 60 * 60);
    if !(60..=90 * 24 * 60 * 60).contains(&expires_in_secs) {
        return Err(ApiError::unprocessable(
            "expires_in_secs must be between 60 and 7776000",
        ));
    }
    let cidrs = validate_cidrs(&payload.allowed_cidrs)?;
    let id = Uuid::new_v4().to_string();
    let token = generate_token();
    validate_token(&token, "enrollment token")?;
    let secret = state
        .service
        .store()
        .create_secret(&format!("enrollment:{id}:token"), "token", &token)
        .await?;
    let now = now_iso();
    let expires_at = (Utc::now() + ChronoDuration::seconds(expires_in_secs))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    let record = EnrollmentToken {
        id: id.clone(),
        name: name.to_string(),
        secret_id: secret.id,
        allowed_cidrs: serde_json::to_string(&cidrs).unwrap_or_else(|_| "[]".into()),
        expires_at: Some(expires_at),
        max_uses: payload.max_uses,
        use_count: 0,
        revoked_at: None,
        created_at: now.clone(),
        updated_at: now,
    };
    let created = state
        .service
        .store()
        .create_enrollment_token(&record)
        .await?;
    let mut view = enrollment_view(&state, &created).await?;
    view["token"] = json!(token);
    view["warning"] = json!(
        "Enrollment token plaintext is shown only once. Nodes should exchange it for their own node token during first enrollment."
    );
    Ok((StatusCode::CREATED, Json(view)))
}

async fn revoke_enrollment_token(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let token = state
        .service
        .store()
        .revoke_enrollment_token(&id, &now_iso())
        .await?;
    Ok(Json(enrollment_view(&state, &token).await?))
}

async fn enroll_node(
    State(state): State<AppState>,
    OptionalConnectInfo(remote): OptionalConnectInfo,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<NodeEnrollResponse>> {
    if body.len() > 64 * 1024 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "enrollment payload is too large",
        ));
    }
    let token_id = headers
        .get("x-enrollment-token-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::unauthorized("missing x-enrollment-token-id header"))?;
    let enrollment = state
        .service
        .store()
        .get_enrollment_token(token_id)
        .await
        .map_err(|_| ApiError::unauthorized("unknown enrollment token"))?;
    let now = now_iso();
    if enrollment.revoked_at.is_some()
        || enrollment.use_count >= enrollment.max_uses
        || enrollment
            .expires_at
            .as_deref()
            .is_some_and(|expires| expires <= now.as_str())
    {
        return Err(ApiError::forbidden(
            "enrollment token is expired, revoked, or exhausted",
        ));
    }
    if !source_allowed(remote, &enrollment.allowed_cidrs_vec()) {
        return Err(ApiError::forbidden(
            "enrollment source is not allowed by this token",
        ));
    }
    let enrollment_secret = state
        .service
        .store()
        .decrypt_secret(&enrollment.secret_id)
        .await?;
    let enrollment_plain = enrollment_secret
        .as_text()
        .map_err(|_| ApiError::unauthorized("invalid enrollment secret"))?;
    verify_signed_request(
        &headers,
        "POST",
        "/api/v1/nodes/enroll",
        &body,
        enrollment_plain,
        None,
        &format!("enrollment:{}", enrollment.id),
        &state.replay_cache,
    )?;
    let payload: NodeEnrollRequest = serde_json::from_slice(&body)
        .map_err(|err| ApiError::bad_request(format!("invalid enrollment JSON: {err}")))?;
    let mac = normalize_mac(&payload.mac)?;
    let ip = normalize_ip(&payload.ip)?;
    let name = if payload.name.trim().is_empty() {
        let suffix: String = mac.chars().filter(|ch| *ch != ':').take(6).collect();
        format!("PowerNode-{}", suffix.to_ascii_uppercase())
    } else {
        validate_node_name(&payload.name)?
    };
    let base_url = if payload.base_url.trim().is_empty() {
        format!("http://{ip}")
    } else {
        validate_base_url(&payload.base_url)?
    };
    let mut channels = Vec::new();
    for remote_channel in &payload.channels {
        channels.push(ChannelInput {
            channel: i64::from(remote_channel.channel),
            name: remote_channel
                .name
                .clone()
                .unwrap_or_else(|| format!("CH{}", remote_channel.channel)),
            gpio: remote_channel.gpio.map(i64::from),
            idle_level: i64::from(remote_channel.idle_level),
            active_level: i64::from(remote_channel.active_level),
            pulse_ms: if remote_channel.last_pulse_ms > 0 {
                i64::from(remote_channel.last_pulse_ms.min(1000))
            } else {
                150
            },
            max_pulse_ms: 1000,
        });
    }
    if channels.is_empty() {
        channels.push(ChannelInput {
            channel: 0,
            name: "POWER SW".into(),
            gpio: Some(4),
            idle_level: 1,
            active_level: 0,
            pulse_ms: 150,
            max_pulse_ms: 1000,
        });
    }
    let channels = validate_channels(&channels, true)?;

    if let Some(existing) = state.service.store().find_node_by_mac(&mac).await? {
        if !existing.enabled {
            return Err(ApiError::forbidden("node is disabled"));
        }
        let ports_json = existing.ports_json.clone();
        let gpios_json = existing.gpios_json.clone();
        state
            .service
            .store()
            .update_node_telemetry(
                &existing.id,
                true,
                Some(&now),
                Some(payload.firmware.as_str()).filter(|value| !value.is_empty()),
                Some(&ip),
                Some(&mac),
                payload.rssi.map(i64::from),
                &ports_json,
                &gpios_json,
            )
            .await?;
        state
            .service
            .store()
            .replace_node_channels(&existing.id, &channels)
            .await?;
        if let Some(updated_base_url) = replace_ip_in_base_url(&existing.base_url, &ip) {
            if updated_base_url != existing.base_url {
                let mut updated = existing.clone();
                updated.base_url = updated_base_url;
                state.service.store().save_node(&updated).await?;
            }
        }
        let token = state
            .service
            .store()
            .decrypt_secret(&existing.token_secret_id)
            .await?
            .as_text()?
            .to_string();
        let force_token = match &existing.force_token_secret_id {
            Some(secret_id) => state
                .service
                .store()
                .decrypt_secret(secret_id)
                .await?
                .as_text()?
                .to_string(),
            None => {
                let generated = generate_token();
                let meta = state
                    .service
                    .store()
                    .create_secret(
                        &format!("node:{}:force-token", existing.name),
                        "token",
                        &generated,
                    )
                    .await?;
                state
                    .service
                    .store()
                    .set_node_force_token_secret(&existing.id, &meta.id)
                    .await?;
                generated
            }
        };
        return Ok(Json(NodeEnrollResponse {
            ok: true,
            node_id: existing.id,
            name: existing.name,
            token,
            force_token,
            heartbeat_interval_ms: existing.heartbeat_interval_ms,
        }));
    }

    let consumed = state
        .service
        .store()
        .consume_enrollment_token(&enrollment.id, &now)
        .await?;
    if !consumed {
        return Err(ApiError::forbidden(
            "enrollment token is no longer available",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let token = generate_token();
    let force_token = generate_token();
    let token_meta = state
        .service
        .store()
        .create_secret(&format!("node:{name}:token"), "token", &token)
        .await?;
    let force_meta = state
        .service
        .store()
        .create_secret(&format!("node:{name}:force-token"), "token", &force_token)
        .await?;
    let channel_count = channels
        .iter()
        .map(|channel| channel.channel)
        .max()
        .map(|max| (max + 1).clamp(1, 16))
        .unwrap_or(1);
    let node = Node {
        id: id.clone(),
        name: name.clone(),
        node_type: "esp32c3".into(),
        base_url,
        token_secret_id: token_meta.id,
        force_token_secret_id: Some(force_meta.id),
        allow_cidrs: enrollment.allowed_cidrs.clone(),
        online: true,
        last_seen: Some(now.clone()),
        firmware_version: (!payload.firmware.is_empty()).then_some(payload.firmware),
        ip_address: Some(ip),
        mac_address: Some(mac),
        rssi: payload.rssi.map(i64::from),
        ip_source: "enrollment".into(),
        ip_updated_at: Some(now.clone()),
        ports_json: "[]".into(),
        gpios_json: "[]".into(),
        channel_count,
        max_pulse_ms: 1000,
        heartbeat_interval_ms: 5000,
        tls_verify: true,
        tls_fingerprint: None,
        enabled: true,
        created_at: now.clone(),
        updated_at: now,
    };
    state.service.store().create_node(&node).await?;
    state
        .service
        .store()
        .replace_node_channels(&id, &channels)
        .await?;
    Ok(Json(NodeEnrollResponse {
        ok: true,
        node_id: id,
        name,
        token,
        force_token,
        heartbeat_interval_ms: node.heartbeat_interval_ms,
    }))
}

async fn announce_node(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    if body.len() > 64 * 1024 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "announce payload is too large",
        ));
    }
    let node_id = headers
        .get(HEADER_NODE_ID)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::unauthorized("missing x-node-id header"))?;
    let node = state
        .service
        .store()
        .get_node(node_id)
        .await
        .map_err(|_| ApiError::unauthorized("unknown node"))?;
    if !node.enabled {
        return Err(ApiError::forbidden("node is disabled"));
    }
    let token = state
        .service
        .store()
        .decrypt_secret(&node.token_secret_id)
        .await?
        .as_text()?
        .to_string();
    verify_signed_request(
        &headers,
        "POST",
        "/api/v1/nodes/announce",
        &body,
        &token,
        Some(&node.id),
        &format!("node:{}", node.id),
        &state.replay_cache,
    )?;
    let payload: NodeAnnounceRequest = serde_json::from_slice(&body)
        .map_err(|err| ApiError::bad_request(format!("invalid announce JSON: {err}")))?;
    let mac = if payload.mac.trim().is_empty() {
        node.mac_address.clone()
    } else {
        let normalized = normalize_mac(&payload.mac)?;
        if node
            .mac_address
            .as_deref()
            .is_some_and(|existing| existing != normalized)
        {
            return Err(ApiError::forbidden(
                "announced MAC does not match node identity",
            ));
        }
        Some(normalized)
    };
    let ip = if payload.ip.trim().is_empty() {
        node.ip_address.clone()
    } else {
        Some(normalize_ip(&payload.ip)?)
    };
    let now = now_iso();
    let firmware = (!payload.firmware.is_empty()).then_some(payload.firmware.as_str());
    let ports_json = serde_json::to_string(&payload.ports).unwrap_or_else(|_| "[]".into());
    let gpios_json = serde_json::to_string(&payload.gpios).unwrap_or_else(|_| "[]".into());
    state
        .service
        .store()
        .update_node_telemetry(
            &node.id,
            true,
            Some(&now),
            firmware,
            ip.as_deref(),
            mac.as_deref(),
            payload.rssi.map(i64::from),
            &ports_json,
            &gpios_json,
        )
        .await?;
    if let (Some(new_ip), Some(updated_base_url)) = (
        ip.as_deref(),
        replace_ip_in_base_url(&node.base_url, ip.as_deref().unwrap_or_default()),
    ) {
        if updated_base_url != node.base_url {
            let mut updated = node.clone();
            updated.base_url = updated_base_url;
            updated.ip_address = Some(new_ip.to_string());
            state.service.store().save_node(&updated).await?;
        }
    }
    state
        .service
        .publish_event(power_service::ServiceEvent::NodeStatus {
            node_id: node.id.clone(),
            online: true,
            firmware_version: firmware.map(str::to_string),
            ip_address: ip,
            mac_address: mac,
            rssi: payload.rssi.map(i64::from),
            channels: json!(payload.channels),
            ports: json!(payload.ports),
        });
    Ok(Json(json!({
        "ok": true,
        "node_id": node.id,
        "server_time_ms": now_ms(),
        "next_heartbeat_ms": node.heartbeat_interval_ms,
    })))
}

async fn signed_node_request(
    state: &AppState,
    node: &Node,
    method: &str,
    path: &str,
    payload: Option<&Value>,
    timeout_ms: u64,
) -> ApiResult<Value> {
    if node.tls_fingerprint.is_some() {
        return Err(ApiError::unprocessable(
            "TLS certificate fingerprint pinning is not available in this build",
        ));
    }
    let body = match payload {
        Some(value) => serde_json::to_vec(value)
            .map_err(|err| ApiError::unprocessable(format!("serialize payload: {err}")))?,
        None => Vec::new(),
    };
    let token = state
        .service
        .store()
        .decrypt_secret(&node.token_secret_id)
        .await?
        .as_text()?
        .to_string();
    let timestamp = now_ms();
    let nonce = generate_nonce();
    let signature = sign_node_request(&token, method, path, timestamp, &nonce, &body);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.clamp(1000, 30_000)))
        .danger_accept_invalid_certs(!node.tls_verify)
        .build()
        .map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "http_client_error",
                format!("build node HTTP client: {err}"),
            )
        })?;
    let url = format!("{}{}", node.base_url.trim_end_matches('/'), path);
    let request = client
        .request(
            reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|_| ApiError::bad_request("invalid HTTP method"))?,
            url,
        )
        .header(HEADER_NODE_ID, &node.id)
        .header(HEADER_TIMESTAMP, timestamp.to_string())
        .header(HEADER_NONCE, nonce)
        .header(HEADER_SIGNATURE, signature)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    let response = request.send().await.map_err(|err| {
        if err.is_timeout() {
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "node_timeout",
                format!("node {} request timed out", node.name),
            )
        } else {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "node_unreachable",
                format!("node {} request failed: {err}", node.name),
            )
        }
    })?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|err| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "node_response_error",
            format!("read node response: {err}"),
        )
    })?;
    if bytes.len() > 256 * 1024 {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "node_response_too_large",
            "node response is too large",
        ));
    }
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "error": String::from_utf8_lossy(&bytes).chars().take(500).collect::<String>(),
        })
    });
    if !status.is_success() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "node_rejected",
            value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("node rejected the request")
                .to_string(),
        ));
    }
    Ok(value)
}

fn firmware_supports_relay_config(version: Option<&str>) -> bool {
    let Some(version) = version else {
        return false;
    };
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    (major, minor) >= (2, 1)
}

fn relay_config_payload(channels: &[NodeChannel]) -> Value {
    json!({
        "confirm": true,
        "channels": channels
            .iter()
            .map(|channel| json!({
                "channel": channel.channel,
                "gpio": channel.gpio,
                "name": channel.name,
                "idle_level": channel.idle_level,
                "active_level": channel.active_level,
                "pulse_ms": channel.pulse_ms,
                "max_pulse_ms": channel.max_pulse_ms,
            }))
            .collect::<Vec<_>>(),
    })
}

pub(crate) async fn push_node_channels(
    state: &AppState,
    node: &Node,
    channels: &[NodeChannel],
) -> ApiResult<()> {
    if !node.online {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "node_offline",
            format!("节点 {} 离线，无法下发通道配置", node.name),
        ));
    }
    if !firmware_supports_relay_config(node.firmware_version.as_deref()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "node_firmware_unsupported",
            format!(
                "节点 {} 固件 {} 不支持在线下发通道，请先在节点卡片中 OTA 升级到 2.1.0",
                node.name,
                node.firmware_version.as_deref().unwrap_or("未知")
            ),
        ));
    }
    if channels.is_empty() {
        return Err(ApiError::unprocessable("至少需要一个继电器通道"));
    }
    let payload = relay_config_payload(channels);
    let reply =
        signed_node_request(state, node, "POST", "/relay/config", Some(&payload), 8_000).await?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "node_rejected",
            reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("节点拒绝通道配置")
                .to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn reported_gpios(node: &Node) -> Vec<NodeGpioStatus> {
    serde_json::from_str(&node.gpios_json).unwrap_or_default()
}

/// Resolve a GPIO the node reported as usable to a relay channel, allocating and
/// pushing a new channel table when the GPIO is not wired to a channel yet.
pub(crate) async fn ensure_node_channel_for_gpio(
    state: &AppState,
    node_id: &str,
    gpio: i64,
) -> ApiResult<i64> {
    let node = state.service.store().get_node(node_id).await?;
    if node.node_type != "esp32c3_node" {
        return Err(ApiError::unprocessable(format!(
            "节点 {} 不是 ESP32-C3 节点",
            node.name
        )));
    }
    if !node.enabled {
        return Err(ApiError::conflict(format!("节点 {} 已禁用", node.name)));
    }
    let reported = reported_gpios(&node);
    if reported.is_empty() {
        return Err(ApiError::unprocessable(format!(
            "节点 {} 尚未上报 GPIO 列表（需要固件 2.1.0 及以上并在线），请先 OTA 升级；也可以改用通道方式绑定",
            node.name
        )));
    }
    let capability = reported
        .iter()
        .find(|item| item.gpio == gpio)
        .ok_or_else(|| ApiError::unprocessable(format!("GPIO{gpio} 不在节点上报的 GPIO 列表中")))?;
    if !capability.usable || capability.reserved {
        return Err(ApiError::unprocessable(format!(
            "GPIO{gpio} 是保留引脚，不能接继电器通道：{}",
            capability.note
        )));
    }
    let channels = state.service.store().list_node_channels(node_id).await?;
    if let Some(existing) = channels.iter().find(|channel| channel.gpio == Some(gpio)) {
        return Ok(existing.channel);
    }
    let used: HashSet<i64> = channels.iter().map(|channel| channel.channel).collect();
    let channel = (0..16)
        .find(|candidate| !used.contains(candidate))
        .ok_or_else(|| ApiError::unprocessable("节点通道已满（最多 16 路）"))?;
    let mut updated = channels;
    updated.push(NodeChannel {
        node_id: node_id.to_string(),
        channel,
        name: format!("GPIO{gpio}"),
        gpio: Some(gpio),
        idle_level: 1,
        active_level: 0,
        pulse_ms: 150,
        max_pulse_ms: 1000,
    });
    updated.sort_by_key(|item| item.channel);
    push_node_channels(state, &node, &updated).await?;
    state
        .service
        .store()
        .replace_node_channels(node_id, &updated)
        .await?;
    Ok(channel)
}

async fn push_channels(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let _guard = state.node_locks.lock(&id).await;
    let node = state.service.store().get_node(&id).await?;
    if !node.enabled {
        return Err(ApiError::conflict("node is disabled"));
    }
    let channels = state.service.store().list_node_channels(&id).await?;
    push_node_channels(&state, &node, &channels).await?;
    Ok(Json(json!({
        "ok": true,
        "node_id": id,
        "channels": channels,
    })))
}

async fn update_node_wifi(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    ApiJson(payload): ApiJson<RemoteWifiUpdateRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if !payload.confirm {
        return Err(ApiError::bad_request(
            "confirm=true is required to change node Wi-Fi",
        ));
    }
    let ssid = payload.ssid.trim();
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(|ch| ch.is_control()) {
        return Err(ApiError::unprocessable(
            "ssid must contain 1 to 32 bytes without control characters",
        ));
    }
    if (!payload.password.is_empty() && !(8..=64).contains(&payload.password.len()))
        || payload.password.chars().any(|ch| ch.is_control())
    {
        return Err(ApiError::unprocessable(
            "password must be empty or contain 8 to 64 bytes without control characters",
        ));
    }
    let _guard = state.node_locks.lock(&id).await;
    let node = state.service.store().get_node(&id).await?;
    if !node.enabled {
        return Err(ApiError::conflict("node is disabled"));
    }
    let request = RemoteWifiRequest {
        ssid: ssid.to_string(),
        password: payload.password,
        request_id: Uuid::new_v4().to_string(),
    };
    let value = signed_node_request(
        &state,
        &node,
        "POST",
        "/wifi",
        Some(
            &serde_json::to_value(request)
                .map_err(|err| ApiError::bad_request(format!("serialize WiFi request: {err}")))?,
        ),
        15_000,
    )
    .await?;
    Ok(Json(json!({
        "accepted": true,
        "node_id": id,
        "message": "candidate Wi-Fi saved; the node will roll back on failure",
        "node_response": value,
    })))
}

async fn start_ota(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    ApiJson(payload): ApiJson<StartOtaRequest>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let _guard = state.node_locks.lock(&id).await;
    let node = state.service.store().get_node(&id).await?;
    if !node.enabled {
        return Err(ApiError::conflict("node is disabled"));
    }
    let image = state
        .service
        .store()
        .get_firmware_image(payload.firmware_id.trim())
        .await?;
    if !(1024..=1_310_720).contains(&image.size_bytes) {
        return Err(ApiError::unprocessable(
            "firmware size is outside the supported OTA slot range",
        ));
    }
    let base_url = match state
        .service
        .store()
        .get_setting("server.public_url")
        .await?
        .filter(|value| !value.trim().is_empty())
    {
        Some(value) => value.trim_end_matches('/').to_string(),
        None => {
            let host = headers
                .get(axum::http::header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty() && !value.contains(['/', ' ', '\\']))
                .ok_or_else(|| {
                    ApiError::unprocessable(
                        "set server.public_url or send a valid Host header for OTA download",
                    )
                })?;
            format!("http://{host}")
        }
    };
    let mut capability = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut capability);
    let capability = URL_SAFE_NO_PAD.encode(capability);
    state.ota_downloads.insert(
        capability.clone(),
        OtaDownloadGrant {
            node_id: id.clone(),
            firmware_id: image.id.clone(),
            expires_at: std::time::Instant::now() + Duration::from_secs(600),
        },
    );
    let url = format!("{base_url}/api/v1/firmware/download/{capability}");
    let now = now_iso();
    let job = state
        .service
        .store()
        .create_ota_job(&OtaJob {
            id: Uuid::new_v4().to_string(),
            node_id: id.clone(),
            firmware_id: image.id.clone(),
            state: "queued".into(),
            message: format!("firmware {} queued", image.version),
            created_at: now.clone(),
            updated_at: now,
        })
        .await?;
    let request = NodeOtaRequest {
        version: image.version.clone(),
        size_bytes: image.size_bytes as u32,
        sha256: image.sha256.clone(),
        url,
        request_id: Uuid::new_v4().to_string(),
    };
    match signed_node_request(
        &state,
        &node,
        "POST",
        "/ota",
        Some(
            &serde_json::to_value(&request)
                .map_err(|err| ApiError::bad_request(format!("serialize OTA request: {err}")))?,
        ),
        20_000,
    )
    .await
    {
        Ok(response) => {
            let state_name = response
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("downloading");
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("node accepted OTA download");
            let job = state
                .service
                .store()
                .update_ota_job(&job.id, state_name, message)
                .await?;
            Ok(Json(
                json!({"job": job, "firmware": image, "node_response": response}),
            ))
        }
        Err(err) => {
            let _ = state
                .service
                .store()
                .update_ota_job(&job.id, "failed", &err.message)
                .await;
            Err(err)
        }
    }
}

async fn ota_status(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let node = state.service.store().get_node(&id).await?;
    let current = state.service.store().latest_ota_job(&id).await?;
    let node_response = if node.enabled {
        signed_node_request(&state, &node, "GET", "/ota/status", None, 5000)
            .await
            .ok()
    } else {
        None
    };
    let mut job = current;
    if let (Some(current_job), Some(response)) = (&job, &node_response) {
        if let Some(state_name) = response.get("state").and_then(Value::as_str) {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("");
            if current_job.state != state_name || current_job.message != message {
                job = Some(
                    state
                        .service
                        .store()
                        .update_ota_job(&current_job.id, state_name, message)
                        .await?,
                );
            }
        }
    }
    Ok(Json(json!({
        "node_id": id,
        "supported": true,
        "job": job,
        "node_status": node_response,
    })))
}
