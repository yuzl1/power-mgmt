use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::DriverError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    LocalGpio,
    LocalSerialRelay,
    LocalHidRelay,
    Esp32c3Node,
    Wol,
    Ssh,
    HttpWebhook,
    Mqtt,
    CustomScript,
    None,
}

impl DriverKind {
    pub const ALL: [DriverKind; 10] = [
        DriverKind::LocalGpio,
        DriverKind::LocalSerialRelay,
        DriverKind::LocalHidRelay,
        DriverKind::Esp32c3Node,
        DriverKind::Wol,
        DriverKind::Ssh,
        DriverKind::HttpWebhook,
        DriverKind::Mqtt,
        DriverKind::CustomScript,
        DriverKind::None,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DriverKind::LocalGpio => "local_gpio",
            DriverKind::LocalSerialRelay => "local_serial_relay",
            DriverKind::LocalHidRelay => "local_hid_relay",
            DriverKind::Esp32c3Node => "esp32c3_node",
            DriverKind::Wol => "wol",
            DriverKind::Ssh => "ssh",
            DriverKind::HttpWebhook => "http_webhook",
            DriverKind::Mqtt => "mqtt",
            DriverKind::CustomScript => "custom_script",
            DriverKind::None => "none",
        }
    }

    pub fn is_hardware(self) -> bool {
        matches!(
            self,
            DriverKind::LocalGpio
                | DriverKind::LocalSerialRelay
                | DriverKind::LocalHidRelay
                | DriverKind::Esp32c3Node
        )
    }

    pub fn requires_node(self) -> bool {
        self == DriverKind::Esp32c3Node
    }
}

impl fmt::Display for DriverKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DriverKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "local_gpio" => Ok(DriverKind::LocalGpio),
            "local_serial_relay" => Ok(DriverKind::LocalSerialRelay),
            "local_hid_relay" => Ok(DriverKind::LocalHidRelay),
            "esp32c3_node" => Ok(DriverKind::Esp32c3Node),
            "wol" => Ok(DriverKind::Wol),
            "ssh" => Ok(DriverKind::Ssh),
            "http_webhook" => Ok(DriverKind::HttpWebhook),
            "mqtt" => Ok(DriverKind::Mqtt),
            "custom_script" => Ok(DriverKind::CustomScript),
            "none" => Ok(DriverKind::None),
            other => Err(format!("unknown driver kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    PowerOn,
    PowerOff,
    Restart,
    ForcePowerOff,
    HardReset,
}

impl PowerAction {
    pub const ALL: [PowerAction; 5] = [
        PowerAction::PowerOn,
        PowerAction::PowerOff,
        PowerAction::Restart,
        PowerAction::ForcePowerOff,
        PowerAction::HardReset,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PowerAction::PowerOn => "power_on",
            PowerAction::PowerOff => "power_off",
            PowerAction::Restart => "restart",
            PowerAction::ForcePowerOff => "force_power_off",
            PowerAction::HardReset => "hard_reset",
        }
    }

    pub fn requires_admin(self) -> bool {
        matches!(self, PowerAction::ForcePowerOff)
    }

    pub fn requires_confirm(self) -> bool {
        matches!(
            self,
            PowerAction::PowerOff | PowerAction::Restart | PowerAction::ForcePowerOff
        )
    }
}

impl fmt::Display for PowerAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PowerAction {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "power_on" => Ok(PowerAction::PowerOn),
            "power_off" => Ok(PowerAction::PowerOff),
            "restart" => Ok(PowerAction::Restart),
            "force_power_off" => Ok(PowerAction::ForcePowerOff),
            "hard_reset" => Ok(PowerAction::HardReset),
            other => Err(format!("unknown power action: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerCommand {
    /// Short press on POWER SW.
    Pulse { duration_ms: u32 },
    /// Pulse on RESET SW.
    Reset { duration_ms: u32 },
    /// Long hold on POWER SW (force power off).
    Hold { duration_ms: u32 },
    /// Software driver interpreting `ctx.action` itself (SSH, webhook, ...).
    Execute,
}

impl PowerCommand {
    pub fn duration_ms(self) -> Option<u32> {
        match self {
            PowerCommand::Pulse { duration_ms }
            | PowerCommand::Reset { duration_ms }
            | PowerCommand::Hold { duration_ms } => Some(duration_ms),
            PowerCommand::Execute => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DriverCaps {
    pub channels: u16,
    pub max_pulse_ms: u32,
    pub supports_hold: bool,
    pub supports_reset: bool,
    pub supports_read_state: bool,
}

#[derive(Clone)]
pub struct PowerContext {
    pub device_id: String,
    pub action: PowerAction,
    pub request_id: String,
    pub deadline: Instant,
    pub max_pulse_ms: u32,
    pub force_off_min_ms: u32,
    pub force_off_max_ms: u32,
    pub secrets: Arc<dyn SecretResolver>,
    pub nodes: Arc<dyn NodeDirectory>,
}

impl fmt::Debug for PowerContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerContext")
            .field("device_id", &self.device_id)
            .field("action", &self.action)
            .field("request_id", &self.request_id)
            .field("deadline", &self.deadline)
            .field("max_pulse_ms", &self.max_pulse_ms)
            .finish()
    }
}

impl PowerContext {
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerOutcome {
    pub driver: DriverKind,
    pub channel: Option<u16>,
    pub effective_ms: Option<u32>,
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfTestReport {
    pub ok: bool,
    pub detail: Value,
}

#[async_trait]
pub trait PowerDriver: Send + Sync + 'static {
    fn kind(&self) -> DriverKind;
    fn caps(&self) -> DriverCaps;

    /// Contract:
    /// 1. Every exit path (success, error, timeout, future cancellation by drop)
    ///    must leave the relay at `idle_level`.
    /// 2. Never emit a pulse longer than the configured/secured maximum.
    /// 3. Concurrent calls on the same channel return `Busy`; never queue pulses.
    async fn execute(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError>;

    /// Idempotent safety reset. May be called repeatedly by watchdog/shutdown.
    async fn release(&self, ctx: &PowerContext) -> Result<(), DriverError>;

    /// Configuration / connectivity check without a long pulse.
    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError>;
}

#[derive(Debug, Clone)]
pub enum SecretValue {
    Text(String),
    Bytes(Vec<u8>),
}

impl SecretValue {
    pub fn as_text(&self) -> Result<&str, DriverError> {
        match self {
            SecretValue::Text(value) => Ok(value),
            SecretValue::Bytes(_) => Err(DriverError::Secret("secret is not text".into())),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self {
            SecretValue::Text(value) => value.as_bytes(),
            SecretValue::Bytes(bytes) => bytes,
        }
    }
}

#[async_trait]
pub trait SecretResolver: Send + Sync {
    async fn resolve(&self, secret_id: &str) -> Result<SecretValue, DriverError>;
}

#[derive(Clone)]
pub struct NodeEndpoint {
    pub id: String,
    pub base_url: String,
    pub token: String,
    pub force_token: Option<String>,
    pub tls_verify: bool,
    pub tls_fingerprint: Option<String>,
    pub max_pulse_ms: u32,
    pub channels: Vec<NodeChannelInfo>,
}

impl fmt::Debug for NodeEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeEndpoint")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("token", &"***")
            .field("force_token", &self.force_token.as_ref().map(|_| "***"))
            .field("max_pulse_ms", &self.max_pulse_ms)
            .field("channels", &self.channels)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeChannelInfo {
    pub channel: u16,
    pub gpio: Option<u8>,
    pub idle_level: u8,
    pub active_level: u8,
    pub pulse_ms: u32,
    pub max_pulse_ms: u32,
}

#[async_trait]
pub trait NodeDirectory: Send + Sync {
    async fn endpoint(&self, node_id: &str) -> Result<NodeEndpoint, DriverError>;
}
