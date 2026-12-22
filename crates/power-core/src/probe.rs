use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::{NodeDirectory, SecretResolver};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Ping,
    Tcp,
    Ssh,
    Http,
    Script,
    EspLed,
    GpioInput,
}

impl ProbeKind {
    pub const ALL: [ProbeKind; 7] = [
        ProbeKind::Ping,
        ProbeKind::Tcp,
        ProbeKind::Ssh,
        ProbeKind::Http,
        ProbeKind::Script,
        ProbeKind::EspLed,
        ProbeKind::GpioInput,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProbeKind::Ping => "ping",
            ProbeKind::Tcp => "tcp",
            ProbeKind::Ssh => "ssh",
            ProbeKind::Http => "http",
            ProbeKind::Script => "script",
            ProbeKind::EspLed => "esp_led",
            ProbeKind::GpioInput => "gpio_input",
        }
    }

    pub fn is_hardware(self) -> bool {
        matches!(self, ProbeKind::EspLed | ProbeKind::GpioInput)
    }
}

impl std::fmt::Display for ProbeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ProbeKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ping" => Ok(ProbeKind::Ping),
            "tcp" => Ok(ProbeKind::Tcp),
            "ssh" => Ok(ProbeKind::Ssh),
            "http" => Ok(ProbeKind::Http),
            "script" => Ok(ProbeKind::Script),
            "esp_led" => Ok(ProbeKind::EspLed),
            "gpio_input" => Ok(ProbeKind::GpioInput),
            other => Err(format!("unknown probe kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedState {
    Online,
    Reachable,
    Offline,
    Sleeping,
    Error,
    Unknown,
}

impl ObservedState {
    pub fn as_str(self) -> &'static str {
        match self {
            ObservedState::Online => "online",
            ObservedState::Reachable => "reachable",
            ObservedState::Offline => "offline",
            ObservedState::Sleeping => "sleeping",
            ObservedState::Error => "error",
            ObservedState::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    Unknown,
    Offline,
    Reachable,
    Online,
    Sleeping,
    Error,
    Transitioning,
}

impl DeviceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceStatus::Unknown => "unknown",
            DeviceStatus::Offline => "offline",
            DeviceStatus::Reachable => "reachable",
            DeviceStatus::Online => "online",
            DeviceStatus::Sleeping => "sleeping",
            DeviceStatus::Error => "error",
            DeviceStatus::Transitioning => "transitioning",
        }
    }
}

impl std::str::FromStr for DeviceStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "unknown" => Ok(DeviceStatus::Unknown),
            "offline" => Ok(DeviceStatus::Offline),
            "reachable" => Ok(DeviceStatus::Reachable),
            "online" => Ok(DeviceStatus::Online),
            "sleeping" => Ok(DeviceStatus::Sleeping),
            "error" => Ok(DeviceStatus::Error),
            "transitioning" => Ok(DeviceStatus::Transitioning),
            other => Err(format!("unknown device status: {other}")),
        }
    }
}

#[derive(Clone)]
pub struct ProbeContext {
    pub device_id: String,
    pub probe_id: String,
    pub deadline: Instant,
    pub secrets: Arc<dyn SecretResolver>,
    pub nodes: Arc<dyn NodeDirectory>,
}

impl std::fmt::Debug for ProbeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeContext")
            .field("device_id", &self.device_id)
            .field("probe_id", &self.probe_id)
            .field("deadline", &self.deadline)
            .finish()
    }
}

impl ProbeContext {
    pub fn remaining(&self) -> std::time::Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub observed: ObservedState,
    pub latency_ms: Option<u32>,
    pub checked_at: DateTime<Utc>,
    #[serde(default)]
    pub detail: Value,
    #[serde(default)]
    pub error: Option<String>,
}

impl ProbeResult {
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            observed: ObservedState::Error,
            latency_ms: None,
            checked_at: Utc::now(),
            detail: serde_json::json!({}),
            error: Some(message.into()),
        }
    }

    pub fn unknown() -> Self {
        Self {
            observed: ObservedState::Unknown,
            latency_ms: None,
            checked_at: Utc::now(),
            detail: serde_json::json!({}),
            error: None,
        }
    }
}

#[async_trait]
pub trait StatusProbe: Send + Sync + 'static {
    fn kind(&self) -> ProbeKind;
    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregationStrategy {
    AnyOnline,
    AllOnline,
    Priority,
    Weighted,
}

impl std::str::FromStr for AggregationStrategy {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "any_online" => Ok(AggregationStrategy::AnyOnline),
            "all_online" => Ok(AggregationStrategy::AllOnline),
            "priority" => Ok(AggregationStrategy::Priority),
            "weighted" => Ok(AggregationStrategy::Weighted),
            other => Err(format!("unknown aggregation strategy: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregationConfig {
    #[serde(default = "default_threshold")]
    pub threshold: f64,
}

fn default_threshold() -> f64 {
    0.8
}

impl Default for AggregationConfig {
    fn default() -> Self {
        Self { threshold: 0.8 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeObservation {
    pub probe_id: String,
    pub kind: ProbeKind,
    pub observed: ObservedState,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "default_weight")]
    pub weight: f64,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_priority() -> i64 {
    100
}
fn default_weight() -> f64 {
    1.0
}
fn default_enabled() -> bool {
    true
}

/// Aggregate probe observations according to the device strategy.
///
/// Hardware LED/GPIO-input probes may only refine `sleeping`/`offline`; they can
/// never produce `online` or `reachable`.
pub fn aggregate_status(
    strategy: AggregationStrategy,
    config: &AggregationConfig,
    observations: &[ProbeObservation],
) -> DeviceStatus {
    let enabled: Vec<&ProbeObservation> = observations.iter().filter(|o| o.enabled).collect();
    if enabled.is_empty() {
        return DeviceStatus::Unknown;
    }

    let system: Vec<&ProbeObservation> = enabled
        .iter()
        .copied()
        .filter(|o| !o.kind.is_hardware())
        .collect();
    let hardware_power_present = enabled.iter().any(|o| {
        o.kind.is_hardware()
            && matches!(
                o.observed,
                ObservedState::Sleeping | ObservedState::Online | ObservedState::Reachable
            )
    });

    if system.is_empty() {
        return if hardware_power_present {
            DeviceStatus::Sleeping
        } else if enabled.iter().all(|o| o.observed == ObservedState::Offline) {
            DeviceStatus::Offline
        } else if enabled.iter().all(|o| o.observed == ObservedState::Error) {
            DeviceStatus::Error
        } else {
            DeviceStatus::Unknown
        };
    }

    let status = match strategy {
        AggregationStrategy::AnyOnline => {
            if system.iter().any(|o| o.observed == ObservedState::Online) {
                DeviceStatus::Online
            } else if system
                .iter()
                .any(|o| o.observed == ObservedState::Reachable)
            {
                DeviceStatus::Reachable
            } else if system.iter().all(|o| o.observed == ObservedState::Offline) {
                DeviceStatus::Offline
            } else if system.iter().any(|o| o.observed == ObservedState::Sleeping) {
                DeviceStatus::Sleeping
            } else if system.iter().all(|o| o.observed == ObservedState::Error) {
                DeviceStatus::Error
            } else {
                DeviceStatus::Unknown
            }
        }
        AggregationStrategy::AllOnline => {
            if system.iter().all(|o| o.observed == ObservedState::Online) {
                DeviceStatus::Online
            } else if system
                .iter()
                .all(|o| matches!(o.observed, ObservedState::Online | ObservedState::Reachable))
                && system
                    .iter()
                    .any(|o| o.observed == ObservedState::Reachable)
            {
                DeviceStatus::Reachable
            } else if system.iter().all(|o| o.observed == ObservedState::Offline) {
                DeviceStatus::Offline
            } else if system.iter().any(|o| o.observed == ObservedState::Sleeping)
                && system
                    .iter()
                    .all(|o| matches!(o.observed, ObservedState::Sleeping | ObservedState::Offline))
            {
                DeviceStatus::Sleeping
            } else if system.iter().all(|o| o.observed == ObservedState::Error) {
                DeviceStatus::Error
            } else {
                DeviceStatus::Unknown
            }
        }
        AggregationStrategy::Priority => {
            let mut sorted = system.clone();
            sorted.sort_by(|a, b| {
                a.priority
                    .cmp(&b.priority)
                    .then_with(|| a.probe_id.cmp(&b.probe_id))
            });
            match sorted
                .iter()
                .find(|o| !matches!(o.observed, ObservedState::Unknown | ObservedState::Error))
            {
                Some(obs) => match obs.observed {
                    ObservedState::Online => DeviceStatus::Online,
                    ObservedState::Reachable => DeviceStatus::Reachable,
                    ObservedState::Offline => DeviceStatus::Offline,
                    ObservedState::Sleeping => DeviceStatus::Sleeping,
                    ObservedState::Error => DeviceStatus::Error,
                    ObservedState::Unknown => DeviceStatus::Unknown,
                },
                None if sorted.iter().any(|o| o.observed == ObservedState::Error) => {
                    DeviceStatus::Error
                }
                None => DeviceStatus::Unknown,
            }
        }
        AggregationStrategy::Weighted => {
            let threshold = config.threshold.clamp(0.0, 1.0);
            let total: f64 = system.iter().map(|o| o.weight.max(0.0)).sum();
            if total <= 0.0 {
                DeviceStatus::Unknown
            } else {
                let online: f64 = system
                    .iter()
                    .filter(|o| o.observed == ObservedState::Online)
                    .map(|o| o.weight.max(0.0))
                    .sum();
                let reachable: f64 = system
                    .iter()
                    .filter(|o| o.observed == ObservedState::Reachable)
                    .map(|o| o.weight.max(0.0))
                    .sum();
                if online / total >= threshold {
                    DeviceStatus::Online
                } else if (online + reachable) / total >= threshold {
                    DeviceStatus::Reachable
                } else if system.iter().any(|o| o.observed == ObservedState::Unknown) {
                    DeviceStatus::Unknown
                } else if system.iter().all(|o| o.observed == ObservedState::Error) {
                    DeviceStatus::Error
                } else if system.iter().all(|o| o.observed == ObservedState::Offline) {
                    DeviceStatus::Offline
                } else if system.iter().any(|o| o.observed == ObservedState::Sleeping) {
                    DeviceStatus::Sleeping
                } else {
                    DeviceStatus::Offline
                }
            }
        }
    };

    if hardware_power_present && !matches!(status, DeviceStatus::Online | DeviceStatus::Reachable) {
        DeviceStatus::Sleeping
    } else {
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(probe_id: &str, kind: ProbeKind, observed: ObservedState) -> ProbeObservation {
        ProbeObservation {
            probe_id: probe_id.into(),
            kind,
            observed,
            priority: 100,
            weight: 1.0,
            enabled: true,
        }
    }

    #[test]
    fn no_probes_is_unknown() {
        assert_eq!(
            aggregate_status(
                AggregationStrategy::AnyOnline,
                &AggregationConfig::default(),
                &[]
            ),
            DeviceStatus::Unknown
        );
    }

    #[test]
    fn any_online_and_all_online_behave_as_named() {
        let results = vec![
            obs("ping", ProbeKind::Ping, ObservedState::Reachable),
            obs("ssh", ProbeKind::Ssh, ObservedState::Online),
        ];
        assert_eq!(
            aggregate_status(
                AggregationStrategy::AnyOnline,
                &AggregationConfig::default(),
                &results
            ),
            DeviceStatus::Online
        );
        assert_eq!(
            aggregate_status(
                AggregationStrategy::AllOnline,
                &AggregationConfig::default(),
                &results
            ),
            DeviceStatus::Reachable
        );
    }

    #[test]
    fn priority_picks_lowest_number_and_skips_errors() {
        let mut a = obs("ping", ProbeKind::Ping, ObservedState::Error);
        a.priority = 10;
        let mut b = obs("ssh", ProbeKind::Ssh, ObservedState::Online);
        b.priority = 20;
        assert_eq!(
            aggregate_status(
                AggregationStrategy::Priority,
                &AggregationConfig::default(),
                &[a, b]
            ),
            DeviceStatus::Online
        );
    }

    #[test]
    fn weighted_threshold_is_respected() {
        let mut a = obs("ssh", ProbeKind::Ssh, ObservedState::Online);
        a.weight = 3.0;
        let mut b = obs("ping", ProbeKind::Ping, ObservedState::Offline);
        b.weight = 1.0;
        let config = AggregationConfig { threshold: 0.7 };
        assert_eq!(
            aggregate_status(AggregationStrategy::Weighted, &config, &[a, b]),
            DeviceStatus::Online
        );
    }

    #[test]
    fn led_can_never_make_device_online() {
        let results = vec![
            obs("led", ProbeKind::EspLed, ObservedState::Sleeping),
            obs("ssh", ProbeKind::Ssh, ObservedState::Offline),
        ];
        assert_eq!(
            aggregate_status(
                AggregationStrategy::AnyOnline,
                &AggregationConfig::default(),
                &results
            ),
            DeviceStatus::Sleeping
        );
        let hardware_only = vec![obs("led", ProbeKind::EspLed, ObservedState::Online)];
        assert_eq!(
            aggregate_status(
                AggregationStrategy::AnyOnline,
                &AggregationConfig::default(),
                &hardware_only
            ),
            DeviceStatus::Sleeping
        );
    }

    #[test]
    fn system_online_wins_over_led_state() {
        let results = vec![
            obs("led", ProbeKind::GpioInput, ObservedState::Offline),
            obs("ssh", ProbeKind::Ssh, ObservedState::Online),
        ];
        assert_eq!(
            aggregate_status(
                AggregationStrategy::Priority,
                &AggregationConfig::default(),
                &results
            ),
            DeviceStatus::Online
        );
    }
}
