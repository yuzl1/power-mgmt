use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const HEADER_NODE_ID: &str = "x-node-id";
pub const HEADER_TIMESTAMP: &str = "x-timestamp";
pub const HEADER_NONCE: &str = "x-nonce";
pub const HEADER_SIGNATURE: &str = "x-signature";
pub const MAX_CLOCK_SKEW_MS: i64 = 300_000;
pub const MAX_BODY_BYTES: usize = 4096;

type HmacSha256 = Hmac<Sha256>;

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn sha256_hex(body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body);
    hex::encode(hasher.finalize())
}

pub fn canonical_request(
    method: &str,
    path: &str,
    timestamp_ms: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        path,
        timestamp_ms,
        nonce,
        sha256_hex(body)
    )
}

pub fn sign_node_request(
    token: &str,
    method: &str,
    path: &str,
    timestamp_ms: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    let canonical = canonical_request(method, path, timestamp_ms, nonce, body);
    let mut mac = HmacSha256::new_from_slice(token.as_bytes()).expect("HMAC accepts any key size");
    mac.update(canonical.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn verify_node_signature(
    token: &str,
    method: &str,
    path: &str,
    timestamp_ms: i64,
    nonce: &str,
    body: &[u8],
    signature_hex: &str,
) -> bool {
    let Ok(signature) = hex::decode(signature_hex) else {
        return false;
    };
    let canonical = canonical_request(method, path, timestamp_ms, nonce, body);
    let mut mac = HmacSha256::new_from_slice(token.as_bytes()).expect("HMAC accepts any key size");
    mac.update(canonical.as_bytes());
    mac.verify_slice(&signature).is_ok()
}

pub fn timestamp_within_skew(timestamp_ms: i64, now_ms: i64) -> bool {
    (now_ms - timestamp_ms).abs() <= MAX_CLOCK_SKEW_MS
}

pub fn generate_nonce() -> String {
    Uuid::new_v4().simple().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PulseRequest {
    pub channel: u16,
    pub duration_ms: u32,
    pub active_level: u8,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResetPulseRequest {
    pub channel: u16,
    pub duration_ms: u32,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForceOffRequest {
    pub channel: u16,
    pub duration_ms: u32,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseRequest {
    pub channel: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeReply {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub channel: Option<u16>,
    #[serde(default)]
    pub applied_ms: Option<u32>,
    #[serde(default)]
    pub scheduled: bool,
    #[serde(default)]
    pub busy_until_ms: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WdtInfo {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeChannelStatus {
    #[serde(default)]
    pub channel: u16,
    #[serde(default)]
    pub gpio: Option<u8>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub idle_level: u8,
    #[serde(default)]
    pub active_level: u8,
    #[serde(default)]
    pub level: u8,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub busy_until_ms: Option<u64>,
    #[serde(default)]
    pub pulses: u64,
    #[serde(default)]
    pub last_pulse_ms: u32,
    #[serde(default)]
    pub fault: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct NodeGpioStatus {
    #[serde(default)]
    pub gpio: i64,
    #[serde(default)]
    pub usable: bool,
    #[serde(default)]
    pub reserved: bool,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub channel: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeStatusResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub mac: String,
    #[serde(default)]
    pub rssi: Option<i32>,
    #[serde(default)]
    pub wifi_ssid: String,
    #[serde(default)]
    pub portal_active: bool,
    #[serde(default)]
    pub uptime_ms: u64,
    #[serde(default)]
    pub max_pulse_ms: u32,
    #[serde(default)]
    pub wdt: Option<WdtInfo>,
    #[serde(default)]
    pub channels: Vec<NodeChannelStatus>,
    #[serde(default)]
    pub gpios: Vec<NodeGpioStatus>,
    #[serde(default)]
    pub ports: Vec<NodePortStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct NodePortStatus {
    pub port: u16,
    #[serde(default = "default_transport")]
    pub transport: String,
    #[serde(default)]
    pub service: String,
    #[serde(default = "default_port_state")]
    pub state: String,
}

fn default_transport() -> String {
    "tcp".into()
}

fn default_port_state() -> String {
    "listening".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeEnrollRequest {
    pub mac: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub rssi: Option<i32>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub channels: Vec<NodeChannelStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeEnrollResponse {
    #[serde(default)]
    pub ok: bool,
    pub node_id: String,
    pub name: String,
    pub token: String,
    pub force_token: String,
    pub heartbeat_interval_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeAnnounceRequest {
    #[serde(default)]
    pub mac: String,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub rssi: Option<i32>,
    #[serde(default)]
    pub uptime_ms: u64,
    #[serde(default)]
    pub channels: Vec<NodeChannelStatus>,
    #[serde(default)]
    pub gpios: Vec<NodeGpioStatus>,
    #[serde(default)]
    pub ports: Vec<NodePortStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteWifiRequest {
    pub ssid: String,
    #[serde(default)]
    pub password: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeOtaRequest {
    pub version: String,
    pub size_bytes: u32,
    pub sha256: String,
    pub url: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeHealthResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub uptime_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_request_matches_documented_format() {
        let body = br#"{"channel":0}"#;
        let canonical = canonical_request("post", "/power/pulse", 1700000000000, "abc", body);
        let expected_hash = sha256_hex(body);
        assert_eq!(
            canonical,
            format!("POST\n/power/pulse\n1700000000000\nabc\n{expected_hash}")
        );
        assert_eq!(expected_hash.len(), 64);
    }

    #[test]
    fn signature_roundtrip_and_tamper_detection() {
        let body = br#"{"channel":0,"duration_ms":150}"#;
        let sig = sign_node_request(
            "secret-token",
            "POST",
            "/power/pulse",
            1700000000000,
            "n1",
            body,
        );
        assert!(verify_node_signature(
            "secret-token",
            "POST",
            "/power/pulse",
            1700000000000,
            "n1",
            body,
            &sig
        ));
        assert!(!verify_node_signature(
            "wrong-token",
            "POST",
            "/power/pulse",
            1700000000000,
            "n1",
            body,
            &sig
        ));
        assert!(!verify_node_signature(
            "secret-token",
            "POST",
            "/power/pulse",
            1700000000001,
            "n1",
            body,
            &sig
        ));
        assert!(!verify_node_signature(
            "secret-token",
            "POST",
            "/power/pulse",
            1700000000000,
            "n1",
            br#"{"channel":1}"#,
            &sig
        ));
        assert!(!verify_node_signature(
            "secret-token",
            "POST",
            "/power/pulse",
            1700000000000,
            "n1",
            body,
            "not-hex"
        ));
    }

    #[test]
    fn timestamp_window_is_symmetric() {
        let now = 1_700_000_000_000;
        assert!(timestamp_within_skew(now, now));
        assert!(timestamp_within_skew(now - MAX_CLOCK_SKEW_MS, now));
        assert!(timestamp_within_skew(now + MAX_CLOCK_SKEW_MS, now));
        assert!(!timestamp_within_skew(now - MAX_CLOCK_SKEW_MS - 1, now));
        assert!(!timestamp_within_skew(now + MAX_CLOCK_SKEW_MS + 1, now));
    }
}
