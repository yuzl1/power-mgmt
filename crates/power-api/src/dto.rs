use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default = "default_operator_role")]
    pub role: String,
}

fn default_operator_role() -> String {
    "operator".into()
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserRequest {
    pub role: Option<String>,
    pub disabled: Option<bool>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelInput {
    pub channel: i64,
    #[serde(default)]
    pub name: String,
    pub gpio: Option<i64>,
    #[serde(default = "default_idle_level")]
    pub idle_level: i64,
    #[serde(default)]
    pub active_level: i64,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: i64,
    #[serde(default = "default_pulse_ms")]
    pub max_pulse_ms: i64,
}

fn default_idle_level() -> i64 {
    1
}

fn default_pulse_ms() -> i64 {
    150
}

#[derive(Debug, Deserialize)]
pub struct CreateNodeRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub token: Option<String>,
    pub force_token: Option<String>,
    #[serde(default)]
    pub allow_cidrs: Vec<String>,
    #[serde(default = "default_node_max_pulse")]
    pub max_pulse_ms: i64,
    #[serde(default = "default_heartbeat")]
    pub heartbeat_interval_ms: i64,
    #[serde(default = "default_true")]
    pub tls_verify: bool,
    pub tls_fingerprint: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub channels: Vec<ChannelInput>,
}

fn default_node_max_pulse() -> i64 {
    1000
}

fn default_heartbeat() -> i64 {
    5000
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct UpdateNodeRequest {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub allow_cidrs: Option<Vec<String>>,
    pub max_pulse_ms: Option<i64>,
    pub heartbeat_interval_ms: Option<i64>,
    pub tls_verify: Option<bool>,
    pub tls_fingerprint: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RotateTokenRequest {
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateEnrollmentTokenRequest {
    pub name: String,
    #[serde(default)]
    pub allowed_cidrs: Vec<String>,
    pub expires_in_secs: Option<i64>,
    #[serde(default = "default_enrollment_uses")]
    pub max_uses: i64,
}

fn default_enrollment_uses() -> i64 {
    100
}

#[derive(Debug, Deserialize)]
pub struct RemoteWifiUpdateRequest {
    pub ssid: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Deserialize)]
pub struct StartOtaRequest {
    pub firmware_id: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateDeviceRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_form_factor")]
    pub form_factor: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_driver")]
    pub power_driver_type: String,
    pub power_node_id: Option<String>,
    pub power_channel: Option<i64>,
    pub power_gpio: Option<i64>,
    pub power_local_gpiochip: Option<String>,
    pub power_local_line: Option<i64>,
    pub reset_driver_type: Option<String>,
    pub reset_node_id: Option<String>,
    pub reset_channel: Option<i64>,
    pub reset_gpio: Option<i64>,
    pub reset_local_gpiochip: Option<String>,
    pub reset_local_line: Option<i64>,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: i64,
    #[serde(default)]
    pub active_level: i64,
    #[serde(default = "default_force_off")]
    pub force_off_ms: i64,
    #[serde(default = "default_aggregation")]
    pub status_aggregation: String,
    #[serde(default = "empty_object")]
    pub status_aggregation_config: Value,
}

fn default_form_factor() -> String {
    "other".into()
}

fn default_driver() -> String {
    "esp32c3_node".into()
}

fn default_force_off() -> i64 {
    5000
}

fn default_aggregation() -> String {
    "any_online".into()
}

#[derive(Debug, Deserialize)]
pub struct UpdateDeviceRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub form_factor: Option<String>,
    pub enabled: Option<bool>,
    pub sort_order: Option<i64>,
    pub tags: Option<Vec<String>>,
    pub power_driver_type: Option<String>,
    pub power_node_id: Option<String>,
    pub power_channel: Option<i64>,
    pub power_gpio: Option<i64>,
    pub power_local_gpiochip: Option<String>,
    pub power_local_line: Option<i64>,
    pub reset_driver_type: Option<String>,
    pub reset_node_id: Option<String>,
    pub reset_channel: Option<i64>,
    pub reset_gpio: Option<i64>,
    pub reset_local_gpiochip: Option<String>,
    pub reset_local_line: Option<i64>,
    pub pulse_ms: Option<i64>,
    pub active_level: Option<i64>,
    pub force_off_ms: Option<i64>,
    pub status_aggregation: Option<String>,
    pub status_aggregation_config: Option<Value>,
    #[serde(default)]
    pub clear_reset: bool,
    #[serde(default)]
    pub clear_power_node: bool,
    #[serde(default)]
    pub clear_power_local: bool,
    #[serde(default)]
    pub clear_reset_local: bool,
}

#[derive(Debug, Deserialize)]
pub struct ActionStepInput {
    pub driver_type: String,
    #[serde(default = "empty_object")]
    pub config: Value,
    #[serde(default)]
    pub wait_after_ms: i64,
    #[serde(default = "default_step_timeout")]
    pub timeout_ms: i64,
    #[serde(default)]
    pub continue_on_error: bool,
}

fn empty_object() -> Value {
    serde_json::json!({})
}

fn default_step_timeout() -> i64 {
    10_000
}

#[derive(Debug, Deserialize)]
pub struct PutActionRequest {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub confirm_required: bool,
    #[serde(default = "default_action_timeout")]
    pub timeout_ms: i64,
    pub steps: Vec<ActionStepInput>,
}

fn default_action_timeout() -> i64 {
    20_000
}

#[derive(Debug, Deserialize)]
pub struct ExecuteRequestBody {
    #[serde(default)]
    pub confirm: bool,
    pub confirm_device_name: Option<String>,
    pub reason: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateProbeRequest {
    #[serde(default)]
    pub name: String,
    pub kind: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub expect: Value,
    #[serde(default = "default_probe_interval")]
    pub interval_ms: i64,
    #[serde(default = "default_probe_timeout")]
    pub timeout_ms: i64,
    #[serde(default = "default_probe_retry")]
    pub retry: i64,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "default_weight")]
    pub weight: f64,
}

fn default_probe_interval() -> i64 {
    15_000
}

fn default_probe_timeout() -> i64 {
    3000
}

fn default_probe_retry() -> i64 {
    1
}

fn default_priority() -> i64 {
    100
}

fn default_weight() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
pub struct UpdateProbeRequest {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    pub config: Option<Value>,
    pub expect: Option<Value>,
    pub interval_ms: Option<i64>,
    pub timeout_ms: Option<i64>,
    pub retry: Option<i64>,
    pub priority: Option<i64>,
    pub weight: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct RelayTestRequest {
    #[serde(default)]
    pub confirm: bool,
    #[serde(default = "default_test_pulse")]
    pub duration_ms: u32,
}

fn default_test_pulse() -> u32 {
    100
}

#[derive(Debug, Deserialize)]
pub struct UpdateSettingsRequest {
    pub values: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub acknowledge_script_risk: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateSecretRequest {
    pub name: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSecretRequest {
    pub value: String,
}

#[derive(Debug, Serialize)]
pub struct NodeView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub base_url: String,
    pub allow_cidrs: Vec<String>,
    pub online: bool,
    pub last_seen: Option<String>,
    pub firmware_version: Option<String>,
    pub ip_address: Option<String>,
    pub mac_address: Option<String>,
    pub rssi: Option<i64>,
    pub ip_source: String,
    pub ip_updated_at: Option<String>,
    pub ports: Value,
    pub gpios: Value,
    pub channel_count: i64,
    pub max_pulse_ms: i64,
    pub heartbeat_interval_ms: i64,
    pub tls_verify: bool,
    pub tls_fingerprint: Option<String>,
    pub enabled: bool,
    pub token_hint: Option<String>,
    pub force_token_hint: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct NodeCreatedResponse {
    #[serde(flatten)]
    pub node: NodeView,
    pub token: String,
    pub force_token: String,
}

#[derive(Debug, Serialize)]
pub struct TokenRotatedResponse {
    pub node_id: String,
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_token: Option<String>,
    pub rotated_force_token: bool,
}
