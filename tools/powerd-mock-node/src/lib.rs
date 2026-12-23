use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use power_core::node_protocol::{
    now_ms, sha256_hex, timestamp_within_skew, verify_node_signature, ForceOffRequest,
    NodeChannelStatus, NodeHealthResponse, NodeOtaRequest, NodeReply, NodeStatusResponse,
    PulseRequest, ReleaseRequest, RemoteWifiRequest, ResetPulseRequest, WdtInfo, HEADER_NODE_ID,
    HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIMESTAMP, MAX_BODY_BYTES,
};
use power_core::{DEFAULT_MAX_PULSE_MS, MAX_FORCE_OFF_MS, MIN_FORCE_OFF_MS, MIN_PULSE_MS};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockChannelConfig {
    pub channel: u16,
    pub gpio: Option<u8>,
    #[serde(default)]
    pub name: Option<String>,
    pub idle_level: u8,
    pub active_level: u8,
    #[serde(default = "default_channel_pulse_ms")]
    pub pulse_ms: u32,
    #[serde(default = "default_channel_max_pulse_ms")]
    pub max_pulse_ms: u32,
    #[serde(default)]
    pub fault: bool,
}

fn default_channel_pulse_ms() -> u32 {
    150
}

fn default_channel_max_pulse_ms() -> u32 {
    DEFAULT_MAX_PULSE_MS
}

impl MockChannelConfig {
    fn validate(&self) -> Result<(), String> {
        if self.active_level > 1 || self.idle_level > 1 {
            return Err("active_level and idle_level must be 0 or 1".into());
        }
        if self.active_level == self.idle_level {
            return Err("active_level must differ from idle_level".into());
        }
        if self.pulse_ms < MIN_PULSE_MS || self.max_pulse_ms < self.pulse_ms {
            return Err("invalid pulse_ms/max_pulse_ms".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockNodeConfig {
    pub node_id: String,
    pub name: String,
    pub firmware: String,
    pub ip: String,
    pub mac: String,
    pub rssi: Option<i32>,
    pub token: String,
    pub force_token: String,
    pub max_pulse_ms: u32,
    pub require_auth: bool,
    pub channels: Vec<MockChannelConfig>,
}

impl MockNodeConfig {
    pub fn single_channel(node_id: impl Into<String>, token: impl Into<String>) -> Self {
        let node_id = node_id.into();
        Self {
            name: format!("Mock {node_id}"),
            node_id,
            firmware: "mock-0.1.0".into(),
            ip: "127.0.0.1".into(),
            mac: "02:00:00:00:00:01".into(),
            rssi: Some(-42),
            token: token.into(),
            force_token: "mock-force-token-different".into(),
            max_pulse_ms: DEFAULT_MAX_PULSE_MS,
            require_auth: true,
            channels: vec![MockChannelConfig {
                channel: 0,
                gpio: Some(4),
                name: Some("POWER SW".into()),
                idle_level: 0,
                active_level: 1,
                pulse_ms: 150,
                max_pulse_ms: DEFAULT_MAX_PULSE_MS,
                fault: false,
            }],
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.node_id.trim().is_empty() {
            return Err("node_id must not be empty".into());
        }
        if self.token.len() < 8 || self.force_token.len() < 8 {
            return Err("mock tokens must contain at least 8 characters".into());
        }
        if self.token == self.force_token {
            return Err("regular token and force token must be different".into());
        }
        if self.channels.is_empty() {
            return Err("at least one mock channel is required".into());
        }
        let mut seen = std::collections::HashSet::new();
        for channel in &self.channels {
            channel.validate()?;
            if !seen.insert(channel.channel) {
                return Err(format!("duplicate channel {}", channel.channel));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct ChannelState {
    config: MockChannelConfig,
    level: u8,
    busy_until_ms: Option<i64>,
    pulses: u64,
    last_pulse_ms: u32,
}

impl ChannelState {
    fn refresh(&mut self, now: i64) {
        if self.busy_until_ms.is_some_and(|until| now >= until) {
            self.busy_until_ms = None;
            self.level = self.config.idle_level;
        }
    }

    fn busy(&self, now: i64) -> bool {
        self.busy_until_ms.is_some_and(|until| now < until)
    }
}

#[derive(Debug, Clone)]
struct CachedRequest {
    fingerprint: String,
    reply: NodeReply,
}

#[derive(Debug)]
struct MockState {
    channels: Vec<ChannelState>,
    nonces: HashMap<String, i64>,
    requests: HashMap<String, CachedRequest>,
    response_delay_ms: u64,
    fail_next: VecDeque<(u16, String)>,
    started: std::time::Instant,
    wifi_ssid: String,
    ota_state: String,
    ota_message: String,
    ota_version: String,
}

#[derive(Clone)]
pub struct MockNode {
    config: Arc<MockNodeConfig>,
    state: Arc<Mutex<MockState>>,
}

impl MockNode {
    pub fn new(config: MockNodeConfig) -> Result<Self, String> {
        config.validate()?;
        let channels = config
            .channels
            .iter()
            .cloned()
            .map(|config| ChannelState {
                level: config.idle_level,
                config,
                busy_until_ms: None,
                pulses: 0,
                last_pulse_ms: 0,
            })
            .collect();
        Ok(Self {
            config: Arc::new(config),
            state: Arc::new(Mutex::new(MockState {
                channels,
                nonces: HashMap::new(),
                requests: HashMap::new(),
                response_delay_ms: 0,
                fail_next: VecDeque::new(),
                started: std::time::Instant::now(),
                wifi_ssid: "mock-wifi".into(),
                ota_state: "idle".into(),
                ota_message: String::new(),
                ota_version: String::new(),
            })),
        })
    }

    pub fn config(&self) -> &MockNodeConfig {
        &self.config
    }

    pub fn set_response_delay_ms(&self, delay_ms: u64) {
        self.state
            .lock()
            .expect("mock state lock")
            .response_delay_ms = delay_ms;
    }

    pub fn fail_next(&self, status: u16, code: impl Into<String>) {
        self.state
            .lock()
            .expect("mock state lock")
            .fail_next
            .push_back((status, code.into()));
    }

    pub fn set_channel_fault(&self, channel: u16, fault: bool) -> Result<(), String> {
        let mut state = self.state.lock().expect("mock state lock");
        let item = state
            .channels
            .iter_mut()
            .find(|item| item.config.channel == channel)
            .ok_or_else(|| format!("unknown channel {channel}"))?;
        item.config.fault = fault;
        Ok(())
    }

    pub fn release_all(&self) {
        let mut state = self.state.lock().expect("mock state lock");
        for channel in &mut state.channels {
            channel.level = channel.config.idle_level;
            channel.busy_until_ms = None;
        }
    }

    fn status_snapshot(&self) -> NodeStatusResponse {
        let now = now_ms();
        let mut state = self.state.lock().expect("mock state lock");
        let started = state.started;
        let channels: Vec<power_core::node_protocol::NodeChannelStatus> = state
            .channels
            .iter_mut()
            .map(|item| {
                item.refresh(now);
                NodeChannelStatus {
                    channel: item.config.channel,
                    gpio: item.config.gpio,
                    name: item.config.name.clone(),
                    idle_level: item.config.idle_level,
                    active_level: item.config.active_level,
                    level: item.level,
                    busy: item.busy(now),
                    busy_until_ms: item
                        .busy_until_ms
                        .filter(|until| *until > now)
                        .map(|until| until as u64),
                    pulses: item.pulses,
                    last_pulse_ms: item.last_pulse_ms,
                    fault: item.config.fault,
                }
            })
            .collect();
        NodeStatusResponse {
            ok: true,
            node_id: self.config.node_id.clone(),
            name: self.config.name.clone(),
            firmware: self.config.firmware.clone(),
            ip: self.config.ip.clone(),
            mac: self.config.mac.clone(),
            rssi: self.config.rssi,
            wifi_ssid: state.wifi_ssid.clone(),
            portal_active: false,
            uptime_ms: started.elapsed().as_millis() as u64,
            max_pulse_ms: self.config.max_pulse_ms,
            wdt: Some(WdtInfo {
                enabled: true,
                timeout_ms: 10_000,
            }),
            gpios: channels
                .iter()
                .enumerate()
                .map(
                    |(index, channel)| power_core::node_protocol::NodeGpioStatus {
                        gpio: i64::from(channel.gpio.unwrap_or(index as u8)),
                        usable: true,
                        reserved: false,
                        note: String::new(),
                        channel: Some(channel.channel),
                    },
                )
                .collect(),
            channels,
            ports: vec![power_core::node_protocol::NodePortStatus {
                port: 80,
                transport: "tcp".into(),
                service: "local-web".into(),
                state: "listening".into(),
            }],
        }
    }
}

pub fn router(node: MockNode) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/power/pulse", post(power_pulse))
        .route("/reset/pulse", post(reset_pulse))
        .route("/force-off", post(force_off))
        .route("/relay/release", post(relay_release))
        .route("/wifi", post(update_wifi))
        .route("/ota", post(start_ota))
        .route("/ota/status", get(ota_status))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(node)
}

async fn update_wifi(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: RemoteWifiRequest = match parse_signed(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if request.ssid.trim().is_empty() {
        return reply(
            StatusCode::BAD_REQUEST,
            failure("INVALID_SSID", Some(request.request_id)),
        );
    }
    {
        let mut state = node.state.lock().expect("mock state lock");
        state.wifi_ssid = request.ssid.clone();
    }
    Json(serde_json::json!({
        "ok": true,
        "accepted": true,
        "state": "candidate_saved",
        "message": "candidate Wi-Fi saved; rollback on failure",
        "request_id": request.request_id,
    }))
    .into_response()
}

async fn start_ota(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: NodeOtaRequest = match parse_signed(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    {
        let mut state = node.state.lock().expect("mock state lock");
        state.ota_state = "downloading".into();
        state.ota_message = "mock firmware download started".into();
        state.ota_version = request.version.clone();
    }
    Json(serde_json::json!({
        "ok": true,
        "state": "downloading",
        "message": "mock firmware download started",
        "version": request.version,
        "request_id": request.request_id,
    }))
    .into_response()
}

async fn ota_status(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(reason) = authenticate(&node, &method, &uri, &headers, &[]) {
        return bad_auth(reason);
    }
    let state = node.state.lock().expect("mock state lock");
    Json(serde_json::json!({
        "ok": true,
        "state": state.ota_state,
        "message": state.ota_message,
        "version": state.ota_version,
    }))
    .into_response()
}

async fn health(State(node): State<MockNode>) -> impl IntoResponse {
    Json(NodeHealthResponse {
        ok: true,
        firmware: node.config.firmware.clone(),
        uptime_ms: node
            .state
            .lock()
            .expect("mock state lock")
            .started
            .elapsed()
            .as_millis() as u64,
    })
}

async fn status(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(reason) = authenticate(&node, &method, &uri, &headers, &[]) {
        return bad_auth(reason);
    }
    if let Some(response) = injected_response(&node).await {
        return response;
    }
    Json(node.status_snapshot()).into_response()
}

async fn power_pulse(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: PulseRequest = match parse_signed(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(response) = injected_response(&node).await {
        return response;
    }
    let now = now_ms();
    let fingerprint = request_fingerprint(&uri, &body);
    let mut state = node.state.lock().expect("mock state lock");
    if let Some(cached) = cached_request(&mut state, &request.request_id, &fingerprint) {
        return cached;
    }
    let Some(channel) = state
        .channels
        .iter_mut()
        .find(|item| item.config.channel == request.channel)
    else {
        return reply(
            StatusCode::NOT_FOUND,
            failure("CHANNEL_NOT_FOUND", Some(request.request_id)),
        );
    };
    channel.refresh(now);
    if channel.config.fault {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            failure("RELAY_FAULT", Some(request.request_id)),
        );
    }
    if channel.busy(now) {
        let mut busy = failure("CHANNEL_BUSY", Some(request.request_id));
        busy.channel = Some(request.channel);
        busy.busy_until_ms = channel.busy_until_ms.map(|until| until as u64);
        return reply(StatusCode::CONFLICT, busy);
    }
    if request.active_level > 1 || request.active_level != channel.config.active_level {
        return reply(
            StatusCode::BAD_REQUEST,
            failure("ACTIVE_LEVEL_MISMATCH", Some(request.request_id)),
        );
    }
    let max_ms = node
        .config
        .max_pulse_ms
        .min(channel.config.max_pulse_ms)
        .min(DEFAULT_MAX_PULSE_MS);
    if request.duration_ms < MIN_PULSE_MS || request.duration_ms > max_ms {
        let mut rejected = failure("PULSE_OUT_OF_RANGE", Some(request.request_id));
        rejected.channel = Some(request.channel);
        return reply(StatusCode::BAD_REQUEST, rejected);
    }
    let scheduled = schedule_pulse(
        channel,
        request.request_id.clone(),
        request.duration_ms,
        now,
    );
    state.requests.insert(
        request.request_id.clone(),
        CachedRequest {
            fingerprint,
            reply: scheduled.clone(),
        },
    );
    prune_state(&mut state, now);
    reply(StatusCode::OK, scheduled)
}

async fn reset_pulse(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: ResetPulseRequest = match parse_signed(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(response) = injected_response(&node).await {
        return response;
    }
    execute_short_pulse(
        &node,
        &uri,
        &body,
        request.request_id,
        request.channel,
        request.duration_ms,
    )
}

async fn force_off(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: ForceOffRequest = match parse_signed_force(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(response) = injected_response(&node).await {
        return response;
    }
    if !(MIN_FORCE_OFF_MS..=MAX_FORCE_OFF_MS).contains(&request.duration_ms) {
        let mut rejected = failure("HOLD_OUT_OF_RANGE", Some(request.request_id));
        rejected.channel = Some(request.channel);
        return reply(StatusCode::BAD_REQUEST, rejected);
    }
    let now = now_ms();
    let fingerprint = request_fingerprint(&uri, &body);
    let mut state = node.state.lock().expect("mock state lock");
    if let Some(cached) = cached_request(&mut state, &request.request_id, &fingerprint) {
        return cached;
    }
    let Some(channel) = state
        .channels
        .iter_mut()
        .find(|item| item.config.channel == request.channel)
    else {
        return reply(
            StatusCode::NOT_FOUND,
            failure("CHANNEL_NOT_FOUND", Some(request.request_id)),
        );
    };
    channel.refresh(now);
    if channel.config.fault {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            failure("RELAY_FAULT", Some(request.request_id)),
        );
    }
    if channel.busy(now) {
        let mut busy = failure("CHANNEL_BUSY", Some(request.request_id));
        busy.busy_until_ms = channel.busy_until_ms.map(|until| until as u64);
        return reply(StatusCode::CONFLICT, busy);
    }
    let scheduled = schedule_pulse(
        channel,
        request.request_id.clone(),
        request.duration_ms,
        now,
    );
    state.requests.insert(
        request.request_id.clone(),
        CachedRequest {
            fingerprint,
            reply: scheduled.clone(),
        },
    );
    prune_state(&mut state, now);
    reply(StatusCode::OK, scheduled)
}

async fn relay_release(
    State(node): State<MockNode>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request: ReleaseRequest = match parse_signed(&node, &method, &uri, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(response) = injected_response(&node).await {
        return response;
    }
    let mut state = node.state.lock().expect("mock state lock");
    let Some(channel) = state
        .channels
        .iter_mut()
        .find(|item| item.config.channel == request.channel)
    else {
        return reply(StatusCode::NOT_FOUND, failure("CHANNEL_NOT_FOUND", None));
    };
    channel.level = channel.config.idle_level;
    channel.busy_until_ms = None;
    reply(
        StatusCode::OK,
        NodeReply {
            ok: true,
            channel: Some(channel.config.channel),
            ..NodeReply::default()
        },
    )
}

fn execute_short_pulse(
    node: &MockNode,
    uri: &Uri,
    body: &[u8],
    request_id: String,
    channel_number: u16,
    duration_ms: u32,
) -> Response {
    let now = now_ms();
    let fingerprint = request_fingerprint(uri, body);
    let mut state = node.state.lock().expect("mock state lock");
    if let Some(cached) = cached_request(&mut state, &request_id, &fingerprint) {
        return cached;
    }
    let Some(channel) = state
        .channels
        .iter_mut()
        .find(|item| item.config.channel == channel_number)
    else {
        return reply(
            StatusCode::NOT_FOUND,
            failure("CHANNEL_NOT_FOUND", Some(request_id)),
        );
    };
    channel.refresh(now);
    if channel.config.fault {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            failure("RELAY_FAULT", Some(request_id)),
        );
    }
    if channel.busy(now) {
        let mut busy = failure("CHANNEL_BUSY", Some(request_id));
        busy.channel = Some(channel_number);
        busy.busy_until_ms = channel.busy_until_ms.map(|until| until as u64);
        return reply(StatusCode::CONFLICT, busy);
    }
    let max_ms = node
        .config
        .max_pulse_ms
        .min(channel.config.max_pulse_ms)
        .min(DEFAULT_MAX_PULSE_MS);
    if duration_ms < MIN_PULSE_MS || duration_ms > max_ms {
        let mut rejected = failure("PULSE_OUT_OF_RANGE", Some(request_id));
        rejected.channel = Some(channel_number);
        return reply(StatusCode::BAD_REQUEST, rejected);
    }
    let scheduled = schedule_pulse(channel, request_id.clone(), duration_ms, now);
    state.requests.insert(
        request_id,
        CachedRequest {
            fingerprint,
            reply: scheduled.clone(),
        },
    );
    prune_state(&mut state, now);
    reply(StatusCode::OK, scheduled)
}

fn schedule_pulse(
    channel: &mut ChannelState,
    request_id: String,
    duration_ms: u32,
    now: i64,
) -> NodeReply {
    let until = now + i64::from(duration_ms);
    channel.level = channel.config.active_level;
    channel.busy_until_ms = Some(until);
    channel.pulses += 1;
    channel.last_pulse_ms = duration_ms;
    NodeReply {
        ok: true,
        request_id: Some(request_id),
        channel: Some(channel.config.channel),
        applied_ms: Some(duration_ms),
        scheduled: true,
        busy_until_ms: Some(until as u64),
        ..NodeReply::default()
    }
}

fn cached_request(state: &mut MockState, request_id: &str, fingerprint: &str) -> Option<Response> {
    let cached = state.requests.get(request_id)?;
    if cached.fingerprint == fingerprint {
        Some(reply(StatusCode::OK, cached.reply.clone()))
    } else {
        Some(reply(
            StatusCode::CONFLICT,
            failure("REQUEST_ID_REUSED", Some(request_id.to_string())),
        ))
    }
}

fn prune_state(state: &mut MockState, now: i64) {
    let cutoff = now - power_core::node_protocol::MAX_CLOCK_SKEW_MS;
    state.nonces.retain(|_, timestamp| *timestamp >= cutoff);
    if state.requests.len() > 2048 {
        state.requests.clear();
    }
}

async fn injected_response(node: &MockNode) -> Option<Response> {
    let (delay, injected_failure) = {
        let mut state = node.state.lock().expect("mock state lock");
        (state.response_delay_ms, state.fail_next.pop_front())
    };
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    injected_failure.map(|(status, code)| {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        reply(status, failure(code, None))
    })
}

type Response = axum::response::Response;

fn parse_signed<T: serde::de::DeserializeOwned>(
    node: &MockNode,
    method: &axum::http::Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<T, Response> {
    authenticate(node, method, uri, headers, body).map_err(bad_auth)?;
    parse_body(body)
}

fn parse_signed_force<T: serde::de::DeserializeOwned>(
    node: &MockNode,
    method: &axum::http::Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<T, Response> {
    authenticate_force(node, method, uri, headers, body).map_err(bad_auth)?;
    parse_body(body)
}

fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|err| {
        reply(
            StatusCode::BAD_REQUEST,
            failure("INVALID_JSON", Some(err.to_string())),
        )
    })
}

fn authenticate(
    node: &MockNode,
    method: &axum::http::Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), String> {
    authenticate_with_token(node, method, uri, headers, body, &node.config.token, false)
}

fn authenticate_force(
    node: &MockNode,
    method: &axum::http::Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), String> {
    authenticate_with_token(
        node,
        method,
        uri,
        headers,
        body,
        &node.config.force_token,
        true,
    )
}

fn authenticate_with_token(
    node: &MockNode,
    method: &axum::http::Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
    token: &str,
    force: bool,
) -> Result<(), String> {
    if !node.config.require_auth {
        return Ok(());
    }
    let node_id = header(headers, HEADER_NODE_ID)?;
    if node_id != node.config.node_id {
        return Err("unknown node id".into());
    }
    let timestamp_text = header(headers, HEADER_TIMESTAMP)?;
    let timestamp = timestamp_text
        .parse::<i64>()
        .map_err(|_| "invalid timestamp".to_string())?;
    if !timestamp_within_skew(timestamp, now_ms()) {
        return Err("timestamp outside allowed clock skew".into());
    }
    let nonce = header(headers, HEADER_NONCE)?;
    if nonce.is_empty() || nonce.len() > 128 {
        return Err("invalid nonce".into());
    }
    let signature = header(headers, HEADER_SIGNATURE)?;
    if !verify_node_signature(
        token,
        method.as_str(),
        uri.path(),
        timestamp,
        nonce,
        body,
        signature,
    ) {
        return Err(if force {
            "invalid force token signature"
        } else {
            "invalid signature"
        }
        .into());
    }
    let mut state = node.state.lock().expect("mock state lock");
    prune_state(&mut state, now_ms());
    if state.nonces.contains_key(nonce) {
        return Err("replayed nonce".into());
    }
    state.nonces.insert(nonce.to_string(), timestamp);
    Ok(())
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, String> {
    headers
        .get(name)
        .ok_or_else(|| format!("missing header {name}"))?
        .to_str()
        .map_err(|_| format!("header {name} is not ASCII"))
}

fn request_fingerprint(uri: &Uri, body: &[u8]) -> String {
    format!("{}\n{}", uri.path(), sha256_hex(body))
}

fn failure(code: impl Into<String>, request_id: Option<String>) -> NodeReply {
    NodeReply {
        ok: false,
        request_id,
        code: Some(code.into()),
        error: Some("mock node rejected the request".into()),
        ..NodeReply::default()
    }
}

fn bad_auth(reason: String) -> Response {
    reply(
        StatusCode::UNAUTHORIZED,
        NodeReply {
            ok: false,
            error: Some(reason),
            ..NodeReply::default()
        },
    )
}

fn reply(status: StatusCode, body: NodeReply) -> Response {
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use power_core::node_protocol::{generate_nonce, sign_node_request};
    use tower::ServiceExt;

    fn signed_request(
        node: &MockNode,
        token: &str,
        method: &str,
        path: &str,
        body: &[u8],
        nonce: &str,
        timestamp: i64,
    ) -> Request<axum::body::Body> {
        let signature = sign_node_request(token, method, path, timestamp, nonce, body);
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HEADER_NODE_ID, &node.config.node_id)
            .header(HEADER_TIMESTAMP, timestamp.to_string())
            .header(HEADER_NONCE, nonce)
            .header(HEADER_SIGNATURE, signature);
        if !body.is_empty() {
            builder = builder.header("content-type", "application/json");
        }
        builder.body(axum::body::Body::from(body.to_vec())).unwrap()
    }

    async fn json_body<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn signed_pulse_is_scheduled_and_deduplicated() {
        let node =
            MockNode::new(MockNodeConfig::single_channel("node-a", "regular-token")).unwrap();
        let app = router(node.clone());
        let body = br#"{"channel":0,"duration_ms":120,"active_level":1,"request_id":"req-1"}"#;
        let request = signed_request(
            &node,
            "regular-token",
            "POST",
            "/power/pulse",
            body,
            &generate_nonce(),
            now_ms(),
        );
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let parsed: NodeReply = json_body(response).await;
        assert!(parsed.ok);
        assert_eq!(parsed.applied_ms, Some(120));
        assert_eq!(node.status_snapshot().channels[0].pulses, 1);

        let request = signed_request(
            &node,
            "regular-token",
            "POST",
            "/power/pulse",
            body,
            &generate_nonce(),
            now_ms(),
        );
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(node.status_snapshot().channels[0].pulses, 1);
    }

    #[tokio::test]
    async fn nonce_replay_and_bad_signature_are_rejected() {
        let node =
            MockNode::new(MockNodeConfig::single_channel("node-a", "regular-token")).unwrap();
        let app = router(node.clone());
        let nonce = generate_nonce();
        let request = signed_request(
            &node,
            "regular-token",
            "GET",
            "/status",
            &[],
            &nonce,
            now_ms(),
        );
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::OK
        );
        let replay = signed_request(
            &node,
            "regular-token",
            "GET",
            "/status",
            &[],
            &nonce,
            now_ms(),
        );
        assert_eq!(
            app.clone().oneshot(replay).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let bad = signed_request(
            &node,
            "wrong-token",
            "GET",
            "/status",
            &[],
            &generate_nonce(),
            now_ms(),
        );
        assert_eq!(
            app.oneshot(bad).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn force_off_requires_dedicated_token_and_valid_hold() {
        let node =
            MockNode::new(MockNodeConfig::single_channel("node-a", "regular-token")).unwrap();
        let app = router(node.clone());
        let body = br#"{"channel":0,"duration_ms":5000,"request_id":"force-1"}"#;
        let regular = signed_request(
            &node,
            "regular-token",
            "POST",
            "/force-off",
            body,
            &generate_nonce(),
            now_ms(),
        );
        assert_eq!(
            app.clone().oneshot(regular).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let valid = signed_request(
            &node,
            &node.config.force_token,
            "POST",
            "/force-off",
            body,
            &generate_nonce(),
            now_ms(),
        );
        assert_eq!(
            app.clone().oneshot(valid).await.unwrap().status(),
            StatusCode::OK
        );
        let short_body = br#"{"channel":0,"duration_ms":1000,"request_id":"force-2"}"#;
        let invalid = signed_request(
            &node,
            &node.config.force_token,
            "POST",
            "/force-off",
            short_body,
            &generate_nonce(),
            now_ms(),
        );
        assert_eq!(
            app.oneshot(invalid).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn busy_channel_and_injected_failure_return_errors() {
        let node =
            MockNode::new(MockNodeConfig::single_channel("node-a", "regular-token")).unwrap();
        let app = router(node.clone());
        let body = br#"{"channel":0,"duration_ms":120,"active_level":1,"request_id":"req-1"}"#;
        let _ = app
            .clone()
            .oneshot(signed_request(
                &node,
                "regular-token",
                "POST",
                "/power/pulse",
                body,
                &generate_nonce(),
                now_ms(),
            ))
            .await
            .unwrap();
        let body2 = br#"{"channel":0,"duration_ms":120,"active_level":1,"request_id":"req-2"}"#;
        let response = app
            .clone()
            .oneshot(signed_request(
                &node,
                "regular-token",
                "POST",
                "/power/pulse",
                body2,
                &generate_nonce(),
                now_ms(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        node.release_all();
        node.fail_next(500, "INJECTED_FAILURE");
        let body3 = br#"{"channel":0,"duration_ms":120,"active_level":1,"request_id":"req-3"}"#;
        let response = app
            .oneshot(signed_request(
                &node,
                "regular-token",
                "POST",
                "/power/pulse",
                body3,
                &generate_nonce(),
                now_ms(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
