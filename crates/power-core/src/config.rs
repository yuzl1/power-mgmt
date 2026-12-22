use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::DriverError;
use crate::policy::{DEFAULT_MAX_PULSE_MS, DEFAULT_PULSE_MS, HARD_MAX_PULSE_MS, MIN_PULSE_MS};

fn default_max_pulse_ms() -> u32 {
    DEFAULT_MAX_PULSE_MS
}

fn default_pulse_ms() -> u32 {
    DEFAULT_PULSE_MS
}

fn default_true() -> bool {
    true
}

fn default_webhook_method() -> String {
    "POST".into()
}

fn default_webhook_status() -> Vec<u16> {
    vec![200, 204]
}

fn default_wol_port() -> u16 {
    9
}

fn default_mqtt_port() -> u16 {
    1883
}

fn default_mqtt_qos() -> u8 {
    1
}

fn default_script_timeout() -> u32 {
    5000
}

fn validate_levels(active_level: u8, idle_level: u8) -> Result<(), DriverError> {
    if active_level > 1 || idle_level > 1 {
        return Err(DriverError::InvalidConfig(
            "active_level and idle_level must be 0 or 1".into(),
        ));
    }
    if active_level == idle_level {
        return Err(DriverError::InvalidConfig(
            "active_level must differ from idle_level".into(),
        ));
    }
    Ok(())
}

fn validate_pulse_fields(
    pulse_ms: u32,
    max_pulse_ms: u32,
    global_max_ms: u32,
) -> Result<(), DriverError> {
    if pulse_ms < MIN_PULSE_MS {
        return Err(DriverError::InvalidConfig(format!(
            "pulse_ms must be at least {MIN_PULSE_MS}ms"
        )));
    }
    if max_pulse_ms < MIN_PULSE_MS {
        return Err(DriverError::InvalidConfig(format!(
            "max_pulse_ms must be at least {MIN_PULSE_MS}ms"
        )));
    }
    let hard_global = global_max_ms.min(HARD_MAX_PULSE_MS);
    if max_pulse_ms > hard_global {
        return Err(DriverError::InvalidConfig(format!(
            "max_pulse_ms {max_pulse_ms} exceeds global limit {hard_global}"
        )));
    }
    if pulse_ms > max_pulse_ms {
        return Err(DriverError::InvalidConfig(format!(
            "pulse_ms {pulse_ms} exceeds max_pulse_ms {max_pulse_ms}"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalGpioConfig {
    pub gpiochip: String,
    pub line: u32,
    pub active_level: u8,
    pub idle_level: u8,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: u32,
    #[serde(default = "default_max_pulse_ms")]
    pub max_pulse_ms: u32,
}

impl LocalGpioConfig {
    pub fn validate(&self, global_max_ms: u32) -> Result<(), DriverError> {
        if !self.gpiochip.starts_with("/dev/gpiochip") {
            return Err(DriverError::InvalidConfig(
                "gpiochip must be a /dev/gpiochipN character device".into(),
            ));
        }
        if self.gpiochip.contains("..") {
            return Err(DriverError::InvalidConfig(
                "gpiochip path must not contain '..'".into(),
            ));
        }
        validate_levels(self.active_level, self.idle_level)?;
        validate_pulse_fields(self.pulse_ms, self.max_pulse_ms, global_max_ms)
    }

    pub fn channel_key(&self) -> String {
        format!("gpio:{}:{}", self.gpiochip, self.line)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Esp32c3Config {
    pub node_id: String,
    pub channel: u16,
    pub active_level: u8,
    pub idle_level: u8,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: u32,
    #[serde(default = "default_max_pulse_ms")]
    pub max_pulse_ms: u32,
    #[serde(default)]
    pub verify_tls: Option<bool>,
}

impl Esp32c3Config {
    pub fn validate(&self, global_max_ms: u32) -> Result<(), DriverError> {
        if self.node_id.trim().is_empty() {
            return Err(DriverError::InvalidConfig(
                "node_id must not be empty".into(),
            ));
        }
        if self.channel > 15 {
            return Err(DriverError::InvalidConfig(
                "channel must be between 0 and 15".into(),
            ));
        }
        validate_levels(self.active_level, self.idle_level)?;
        validate_pulse_fields(self.pulse_ms, self.max_pulse_ms, global_max_ms)
    }

    pub fn channel_key(&self) -> String {
        format!("node:{}:{}", self.node_id, self.channel)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSerialRelayConfig {
    pub port: String,
    #[serde(default = "default_serial_baud")]
    pub baud: u32,
    #[serde(default = "default_lcus")]
    pub protocol: String,
    pub channel: u16,
    pub active_level: u8,
    pub idle_level: u8,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: u32,
    #[serde(default = "default_max_pulse_ms")]
    pub max_pulse_ms: u32,
}

fn default_serial_baud() -> u32 {
    9600
}

fn default_lcus() -> String {
    "lcus".into()
}

impl LocalSerialRelayConfig {
    pub fn validate(&self, global_max_ms: u32) -> Result<(), DriverError> {
        if !self.port.starts_with("/dev/") {
            return Err(DriverError::InvalidConfig(
                "serial port must be a /dev path".into(),
            ));
        }
        if self.protocol != "lcus" {
            return Err(DriverError::InvalidConfig(
                "only the lcus serial protocol is supported".into(),
            ));
        }
        if self.channel == 0 {
            return Err(DriverError::InvalidConfig(
                "LCUS channel numbers start at 1".into(),
            ));
        }
        validate_levels(self.active_level, self.idle_level)?;
        validate_pulse_fields(self.pulse_ms, self.max_pulse_ms, global_max_ms)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalHidRelayConfig {
    pub vendor_id: String,
    pub product_id: String,
    #[serde(default)]
    pub serial: Option<String>,
    pub channel: u16,
    pub active_level: u8,
    pub idle_level: u8,
    #[serde(default = "default_pulse_ms")]
    pub pulse_ms: u32,
    #[serde(default = "default_max_pulse_ms")]
    pub max_pulse_ms: u32,
    #[serde(default)]
    pub report_id: u8,
    #[serde(default)]
    pub on_report: Option<Vec<u8>>,
    #[serde(default)]
    pub off_report: Option<Vec<u8>>,
}

impl LocalHidRelayConfig {
    pub fn validate(&self, global_max_ms: u32) -> Result<(), DriverError> {
        parse_hex_u16(&self.vendor_id)?;
        parse_hex_u16(&self.product_id)?;
        if self.channel > 15 {
            return Err(DriverError::InvalidConfig(
                "HID channel must be between 0 and 15".into(),
            ));
        }
        validate_levels(self.active_level, self.idle_level)?;
        for report in [&self.on_report, &self.off_report].into_iter().flatten() {
            if report.is_empty() || report.len() > 64 {
                return Err(DriverError::InvalidConfig(
                    "HID reports must contain 1 to 64 bytes".into(),
                ));
            }
        }
        validate_pulse_fields(self.pulse_ms, self.max_pulse_ms, global_max_ms)
    }
}

pub fn parse_hex_u16(value: &str) -> Result<u16, DriverError> {
    let trimmed = value.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u16::from_str_radix(hex, 16)
        .map_err(|_| DriverError::InvalidConfig(format!("invalid hex value: {value}")))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WolConfig {
    pub mac: String,
    pub broadcast: String,
    #[serde(default = "default_wol_port")]
    pub port: u16,
    #[serde(default)]
    pub secure_on: Option<String>,
}

impl WolConfig {
    pub fn validate(&self) -> Result<(), DriverError> {
        parse_mac(&self.mac)?;
        self.broadcast
            .parse::<std::net::Ipv4Addr>()
            .map_err(|_| DriverError::InvalidConfig("broadcast must be an IPv4 address".into()))?;
        if self.port == 0 {
            return Err(DriverError::InvalidConfig(
                "WOL port must be non-zero".into(),
            ));
        }
        if let Some(pw) = &self.secure_on {
            if pw.len() != 6 {
                return Err(DriverError::InvalidConfig(
                    "SecureOn password must be exactly 6 characters".into(),
                ));
            }
        }
        Ok(())
    }
}

pub fn parse_mac(value: &str) -> Result<[u8; 6], DriverError> {
    let parts: Vec<&str> = value.split([':', '-']).collect();
    if parts.len() != 6 {
        return Err(DriverError::InvalidConfig(format!(
            "invalid MAC address: {value}"
        )));
    }
    let mut out = [0u8; 6];
    for (index, part) in parts.iter().enumerate() {
        if part.len() != 2 {
            return Err(DriverError::InvalidConfig(format!(
                "invalid MAC address: {value}"
            )));
        }
        out[index] = u8::from_str_radix(part, 16)
            .map_err(|_| DriverError::InvalidConfig(format!("invalid MAC address: {value}")))?;
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpWebhookConfig {
    pub url: String,
    #[serde(default = "default_webhook_method")]
    pub method: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: Value,
    #[serde(default)]
    pub auth_secret_id: Option<String>,
    #[serde(default = "default_webhook_status")]
    pub expect_status: Vec<u16>,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
}

impl HttpWebhookConfig {
    pub fn validate(&self) -> Result<(), DriverError> {
        reqwest_url_check(&self.url)?;
        let method = self.method.to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(DriverError::InvalidConfig(format!(
                "unsupported webhook method: {}",
                self.method
            )));
        }
        if self.expect_status.is_empty() {
            return Err(DriverError::InvalidConfig(
                "expect_status must not be empty".into(),
            ));
        }
        Ok(())
    }
}

fn reqwest_url_check(url: &str) -> Result<(), DriverError> {
    let parsed = url::Url::parse(url)
        .map_err(|_| DriverError::InvalidConfig(format!("invalid webhook URL: {url}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DriverError::InvalidConfig(
            "webhook URL must use http or https".into(),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(DriverError::InvalidConfig(
            "webhook URL must include a host".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DriverError::InvalidConfig(
            "webhook URL must not contain credentials; use auth_secret_id".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshConfig {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub user: String,
    pub auth_secret_id: String,
    #[serde(default)]
    pub host_key_sha256: Option<String>,
    pub command: String,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_ms: u32,
    #[serde(default = "default_command_timeout")]
    pub command_timeout_ms: u32,
}

fn default_ssh_port() -> u16 {
    22
}
fn default_connect_timeout() -> u32 {
    5000
}
fn default_command_timeout() -> u32 {
    10000
}

impl SshConfig {
    pub fn validate(&self) -> Result<(), DriverError> {
        if self.host.trim().is_empty() || self.user.trim().is_empty() {
            return Err(DriverError::InvalidConfig(
                "SSH host and user are required".into(),
            ));
        }
        if self.host_key_sha256.is_none() {
            return Err(DriverError::InvalidConfig(
                "SSH host_key_sha256 pin is required".into(),
            ));
        }
        if self.command.trim().is_empty() {
            return Err(DriverError::InvalidConfig(
                "SSH command must not be empty".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttConfig {
    pub broker: String,
    pub topic: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default = "default_mqtt_qos")]
    pub qos: u8,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password_secret_id: Option<String>,
    #[serde(default = "default_mqtt_port")]
    pub port: u16,
    #[serde(default)]
    pub retain: bool,
}

impl MqttConfig {
    pub fn validate(&self) -> Result<(), DriverError> {
        let parsed = url::Url::parse(&self.broker)
            .map_err(|_| DriverError::InvalidConfig("invalid MQTT broker URL".into()))?;
        if !matches!(parsed.scheme(), "mqtt" | "tcp") {
            return Err(DriverError::InvalidConfig(
                "MQTT broker must use mqtt:// or tcp:// (TLS is not enabled yet)".into(),
            ));
        }
        if parsed.host_str().is_none() {
            return Err(DriverError::InvalidConfig(
                "MQTT broker must include a host".into(),
            ));
        }
        if self.topic.trim().is_empty()
            || self.topic.contains('#')
            || self.topic.contains('+')
            || self.topic.contains('\0')
        {
            return Err(DriverError::InvalidConfig(
                "MQTT publish topic must be non-empty and must not contain wildcards".into(),
            ));
        }
        if self.qos > 1 {
            return Err(DriverError::InvalidConfig(
                "MQTT QoS supports 0 or 1".into(),
            ));
        }
        if self.port == 0 {
            return Err(DriverError::InvalidConfig(
                "MQTT port must be non-zero".into(),
            ));
        }
        if self.username.is_some() != self.password_secret_id.is_some() {
            return Err(DriverError::InvalidConfig(
                "MQTT username and password_secret_id must be set together".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomScriptConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_script_timeout")]
    pub timeout_ms: u32,
}

impl CustomScriptConfig {
    pub fn validate(&self) -> Result<(), DriverError> {
        let path = std::path::Path::new(&self.program);
        if !path.is_absolute() {
            return Err(DriverError::InvalidConfig(
                "custom script program must be an absolute path".into(),
            ));
        }
        if self.program.contains('\0') || self.program.chars().any(char::is_control) {
            return Err(DriverError::InvalidConfig(
                "custom script program contains control characters".into(),
            ));
        }
        if self.args.iter().any(|arg| arg.contains('\0')) {
            return Err(DriverError::InvalidConfig(
                "custom script arguments must not contain NUL bytes".into(),
            ));
        }
        if self.timeout_ms < 100 || self.timeout_ms > 120_000 {
            return Err(DriverError::InvalidConfig(
                "custom script timeout_ms must be between 100 and 120000".into(),
            ));
        }
        for (key, value) in &self.env {
            let upper = key.to_ascii_uppercase();
            if key.is_empty()
                || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || upper.starts_with("LD_")
                || upper.starts_with("DYLD_")
                || matches!(upper.as_str(), "BASH_ENV" | "ENV" | "IFS")
            {
                return Err(DriverError::InvalidConfig(format!(
                    "environment variable is not allowed: {key}"
                )));
            }
            if value.contains('\0') {
                return Err(DriverError::InvalidConfig(format!(
                    "environment variable contains NUL: {key}"
                )));
            }
        }
        Ok(())
    }
}
