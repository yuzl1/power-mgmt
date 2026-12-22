use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

fn default_ping_count() -> u32 {
    1
}

fn default_ping_interval() -> u32 {
    200
}

fn default_timeout_ms() -> u32 {
    3000
}

fn default_http_method() -> String {
    "GET".into()
}

fn default_true() -> bool {
    true
}

fn default_wol_port() -> u16 {
    22
}

fn default_ssh_command() -> String {
    "true".into()
}

fn default_connect_timeout_ms() -> u32 {
    5000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PingProbeConfig {
    pub host: String,
    #[serde(default = "default_ping_count")]
    pub count: u32,
    #[serde(default = "default_ping_interval")]
    pub interval_ms: u32,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
}

impl PingProbeConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_host(&self.host)?;
        if !(1..=10).contains(&self.count) {
            return Err("ping count must be between 1 and 10".into());
        }
        if !(200..=5000).contains(&self.interval_ms) {
            return Err("ping interval_ms must be between 200 and 5000".into());
        }
        validate_timeout(self.timeout_ms)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TcpProbeConfig {
    pub host: String,
    pub port: u16,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
}

impl TcpProbeConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_host(&self.host)?;
        if self.port == 0 {
            return Err("TCP probe port must be non-zero".into());
        }
        validate_timeout(self.timeout_ms)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpProbeConfig {
    pub url: String,
    #[serde(default = "default_http_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub auth_secret_id: Option<String>,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub expect_status: Vec<u16>,
    #[serde(default)]
    pub expect_body_contains: Option<String>,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
}

impl HttpProbeConfig {
    pub fn validate(&self) -> Result<(), String> {
        let parsed =
            url::Url::parse(&self.url).map_err(|_| "invalid HTTP probe URL".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("HTTP probe URL must use http or https".into());
        }
        if parsed.host_str().is_none() {
            return Err("HTTP probe URL must contain a host".into());
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("HTTP probe URL must not contain credentials; use auth_secret_id".into());
        }
        let method = self.method.to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "HEAD" | "POST") {
            return Err("HTTP probe method must be GET, HEAD or POST".into());
        }
        if self.expect_status.len() > 32 {
            return Err("HTTP expect_status supports at most 32 status codes".into());
        }
        for status in &self.expect_status {
            if !(100..=599).contains(status) {
                return Err("HTTP expect_status values must be between 100 and 599".into());
            }
        }
        if self
            .expect_body_contains
            .as_ref()
            .is_some_and(|value| value.len() > 2048)
        {
            return Err("HTTP expect_body_contains is limited to 2048 bytes".into());
        }
        for (name, value) in &self.headers {
            reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("invalid HTTP probe header name: {name}"))?;
            reqwest::header::HeaderValue::from_str(value)
                .map_err(|_| format!("invalid HTTP probe header value for {name}"))?;
        }
        if self.method.eq_ignore_ascii_case("HEAD") && self.body.is_some() {
            return Err("HTTP HEAD probe cannot have a request body".into());
        }
        validate_timeout(self.timeout_ms)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshProbeConfig {
    pub host: String,
    #[serde(default = "default_wol_port")]
    pub port: u16,
    pub user: String,
    pub auth_secret_id: String,
    #[serde(default)]
    pub host_key_sha256: Option<String>,
    #[serde(default = "default_ssh_command")]
    pub command: String,
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u32,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
}

impl SshProbeConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_host(&self.host)?;
        if self.port == 0 {
            return Err("SSH probe port must be non-zero".into());
        }
        if self.user.is_empty()
            || self
                .user
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '/' | '\0'))
        {
            return Err("SSH probe user contains forbidden characters".into());
        }
        if self
            .host_key_sha256
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            return Err("SSH probe requires a pinned host_key_sha256 fingerprint".into());
        }
        if self.command.trim().is_empty() || self.command.contains('\0') {
            return Err("SSH probe command must not be empty".into());
        }
        validate_timeout(self.timeout_ms)?;
        validate_timeout(self.connect_timeout_ms)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptProbeConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    #[serde(default)]
    pub exit_code_map: BTreeMap<String, String>,
}

impl ScriptProbeConfig {
    pub fn validate(&self) -> Result<(), String> {
        let core_config = power_core::CustomScriptConfig {
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            env: self.env.clone(),
            timeout_ms: self.timeout_ms,
        };
        core_config.validate().map_err(|err| err.to_string())?;
        for (code, state) in &self.exit_code_map {
            code.parse::<i32>()
                .map_err(|_| format!("invalid script exit code mapping key: {code}"))?;
            if !matches!(
                state.as_str(),
                "online" | "reachable" | "offline" | "sleeping" | "error" | "unknown"
            ) {
                return Err(format!(
                    "invalid observed state in exit_code_map for {code}: {state}"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct CommonExpect {
    #[serde(default)]
    pub expect_status: Option<Vec<u16>>,
    #[serde(default)]
    pub expect_body_contains: Option<String>,
    #[serde(default)]
    pub exit_code_map: Option<BTreeMap<String, String>>,
}

pub(crate) fn validate_host(host: &str) -> Result<(), String> {
    if host.is_empty()
        || host.starts_with('-')
        || host.contains("..")
        || host.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '/' | '\\' | '@' | '\0' | ':') && !is_bracketed_ipv6_candidate(host)
        })
    {
        return Err("probe host contains forbidden characters".into());
    }
    Ok(())
}

fn is_bracketed_ipv6_candidate(host: &str) -> bool {
    host.starts_with('[') && host.ends_with(']') || host.matches(':').count() > 1
}

pub(crate) fn validate_timeout(timeout_ms: u32) -> Result<(), String> {
    if !(100..=60_000).contains(&timeout_ms) {
        return Err("probe timeout_ms must be between 100 and 60000".into());
    }
    Ok(())
}

pub(crate) fn parse_observed(value: &str) -> Option<power_core::ObservedState> {
    use power_core::ObservedState;
    match value {
        "online" => Some(ObservedState::Online),
        "reachable" => Some(ObservedState::Reachable),
        "offline" => Some(ObservedState::Offline),
        "sleeping" => Some(ObservedState::Sleeping),
        "error" => Some(ObservedState::Error),
        "unknown" => Some(ObservedState::Unknown),
        _ => None,
    }
}

pub(crate) fn latency_ms(started: std::time::Instant) -> u32 {
    started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32
}
