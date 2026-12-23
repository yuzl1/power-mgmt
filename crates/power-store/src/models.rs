use chrono::Utc;
use power_core::{
    AggregationConfig, AggregationStrategy, DeviceStatus, DriverKind, ObservedState, ProbeKind,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn parse_json_text(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

pub fn parse_string_list(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub role: String,
    pub disabled: bool,
    pub created_at: String,
    pub updated_at: String,
    pub last_login_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SecretRecord {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub ciphertext: Vec<u8>,
    pub nonce: Vec<u8>,
    pub hint: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct SecretMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub hint: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewRefreshToken<'a> {
    pub id: &'a str,
    pub user_id: i64,
    pub auth_time: i64,
    pub token_hash: &'a [u8],
    pub expires_at: &'a str,
    pub user_agent: Option<&'a str>,
    pub client_ip: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct RotateRefreshToken<'a> {
    pub old_id: &'a str,
    pub new_id: &'a str,
    pub user_id: i64,
    pub auth_time: i64,
    pub new_hash: &'a [u8],
    pub expires_at: &'a str,
    pub user_agent: Option<&'a str>,
    pub client_ip: Option<&'a str>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    #[sqlx(rename = "type")]
    pub node_type: String,
    pub base_url: String,
    #[serde(skip_serializing)]
    pub token_secret_id: String,
    #[serde(skip_serializing)]
    pub force_token_secret_id: Option<String>,
    pub allow_cidrs: String,
    pub online: bool,
    pub last_seen: Option<String>,
    pub firmware_version: Option<String>,
    pub ip_address: Option<String>,
    pub mac_address: Option<String>,
    pub rssi: Option<i64>,
    pub ip_source: String,
    pub ip_updated_at: Option<String>,
    pub ports_json: String,
    pub gpios_json: String,
    pub channel_count: i64,
    pub max_pulse_ms: i64,
    pub heartbeat_interval_ms: i64,
    pub tls_verify: bool,
    pub tls_fingerprint: Option<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl Node {
    pub fn allow_cidrs_vec(&self) -> Vec<String> {
        parse_string_list(&self.allow_cidrs)
    }

    pub fn ports_value(&self) -> Value {
        parse_json_text(&self.ports_json)
    }

    pub fn gpios_value(&self) -> Value {
        parse_json_text(&self.gpios_json)
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct EnrollmentToken {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing)]
    pub secret_id: String,
    pub allowed_cidrs: String,
    pub expires_at: Option<String>,
    pub max_uses: i64,
    pub use_count: i64,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl EnrollmentToken {
    pub fn allowed_cidrs_vec(&self) -> Vec<String> {
        parse_string_list(&self.allowed_cidrs)
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct FirmwareImage {
    pub id: String,
    pub version: String,
    pub filename: String,
    #[serde(skip_serializing)]
    pub path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub notes: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct OtaJob {
    pub id: String,
    pub node_id: String,
    pub firmware_id: String,
    pub state: String,
    pub message: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct NodeChannel {
    #[serde(skip_serializing)]
    pub node_id: String,
    pub channel: i64,
    pub name: String,
    pub gpio: Option<i64>,
    pub idle_level: i64,
    pub active_level: i64,
    pub pulse_ms: i64,
    pub max_pulse_ms: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub description: String,
    pub form_factor: String,
    pub enabled: bool,
    pub sort_order: i64,
    pub tags: String,
    pub power_driver_type: String,
    pub power_node_id: Option<String>,
    pub power_channel: Option<i64>,
    pub reset_driver_type: Option<String>,
    pub reset_node_id: Option<String>,
    pub reset_channel: Option<i64>,
    pub power_local_gpiochip: Option<String>,
    pub power_local_line: Option<i64>,
    pub reset_local_gpiochip: Option<String>,
    pub reset_local_line: Option<i64>,
    pub pulse_ms: i64,
    pub active_level: i64,
    pub force_off_ms: i64,
    pub status: String,
    pub status_aggregation: String,
    pub status_aggregation_config: String,
    pub status_detail: String,
    pub last_status_at: Option<String>,
    pub last_online_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Device {
    pub fn tags_vec(&self) -> Vec<String> {
        parse_string_list(&self.tags)
    }

    pub fn status_enum(&self) -> DeviceStatus {
        self.status.parse().unwrap_or(DeviceStatus::Unknown)
    }

    pub fn power_driver_kind(&self) -> Result<DriverKind, String> {
        self.power_driver_type.parse()
    }

    pub fn reset_driver_kind(&self) -> Result<Option<DriverKind>, String> {
        match &self.reset_driver_type {
            Some(value) => value.parse::<DriverKind>().map(Some),
            None => Ok(None),
        }
    }

    pub fn aggregation_strategy(&self) -> AggregationStrategy {
        self.status_aggregation
            .parse()
            .unwrap_or(AggregationStrategy::AnyOnline)
    }

    pub fn aggregation_config(&self) -> AggregationConfig {
        serde_json::from_str(&self.status_aggregation_config)
            .unwrap_or_else(|_| AggregationConfig::default())
    }

    pub fn status_detail_value(&self) -> Value {
        parse_json_text(&self.status_detail)
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct DeviceAction {
    pub id: String,
    pub device_id: String,
    pub action: String,
    pub enabled: bool,
    pub confirm_required: bool,
    pub timeout_ms: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct ActionStep {
    pub id: String,
    pub action_id: String,
    pub seq: i64,
    pub driver_type: String,
    pub config: String,
    pub wait_after_ms: i64,
    pub timeout_ms: i64,
    pub continue_on_error: bool,
}

impl ActionStep {
    pub fn config_value(&self) -> Value {
        parse_json_text(&self.config)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceActionWithSteps {
    #[serde(flatten)]
    pub action: DeviceAction,
    pub steps: Vec<ActionStep>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct Probe {
    pub id: String,
    pub device_id: String,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub config: String,
    pub expect: String,
    pub interval_ms: i64,
    pub timeout_ms: i64,
    pub retry: i64,
    pub priority: i64,
    pub weight: f64,
    pub last_state: String,
    pub last_checked_at: Option<String>,
    pub last_latency_ms: Option<i64>,
    pub last_detail: String,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Probe {
    pub fn kind_enum(&self) -> ProbeKind {
        self.kind.parse().unwrap_or(ProbeKind::Tcp)
    }

    pub fn last_observed(&self) -> ObservedState {
        match self.last_state.as_str() {
            "online" => ObservedState::Online,
            "reachable" => ObservedState::Reachable,
            "offline" => ObservedState::Offline,
            "sleeping" => ObservedState::Sleeping,
            "error" => ObservedState::Error,
            _ => ObservedState::Unknown,
        }
    }

    pub fn config_value(&self) -> Value {
        parse_json_text(&self.config)
    }

    pub fn expect_value(&self) -> Value {
        parse_json_text(&self.expect)
    }

    pub fn last_detail_value(&self) -> Value {
        parse_json_text(&self.last_detail)
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct OperationLog {
    pub id: i64,
    pub device_id: Option<String>,
    pub node_id: Option<String>,
    pub action: String,
    pub trigger_source: String,
    pub actor_user_id: Option<i64>,
    pub request_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub client_ip: Option<String>,
    pub start_time: String,
    pub end_time: Option<String>,
    pub status: String,
    pub output: String,
    pub error: Option<String>,
    pub detail: String,
    pub created_at: String,
}

impl OperationLog {
    pub fn detail_value(&self) -> Value {
        parse_json_text(&self.detail)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RefreshToken {
    pub id: String,
    pub user_id: i64,
    pub auth_time: i64,
    pub token_hash: Vec<u8>,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub user_agent: Option<String>,
    pub client_ip: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SettingRow {
    pub key: String,
    pub value: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewOperationLog {
    pub device_id: Option<String>,
    pub node_id: Option<String>,
    pub action: String,
    pub trigger_source: String,
    pub actor_user_id: Option<i64>,
    pub request_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub client_ip: Option<String>,
    pub start_time: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct NewActionStep {
    pub driver_type: String,
    pub config: Value,
    pub wait_after_ms: i64,
    pub timeout_ms: i64,
    pub continue_on_error: bool,
}
