use std::collections::BTreeMap;

use power_core::{
    DEFAULT_MAX_PULSE_MS, DEFAULT_PULSE_MS, HARD_MAX_PULSE_MS, MAX_FORCE_OFF_MS, MIN_FORCE_OFF_MS,
};
use power_drivers::DriverRuntimeConfig;
use power_store::Store;

use crate::error::ServiceError;

#[derive(Debug, Clone)]
pub struct RuntimeSettings {
    pub global_max_pulse_ms: u32,
    pub default_pulse_ms: u32,
    pub force_off_ms: u32,
    pub scripts_enabled: bool,
    pub transitioning_grace_ms: u64,
    pub node_heartbeat_interval_ms: u64,
    pub node_offline_after_failures: u32,
    pub log_retention_days: u32,
    pub ui_title: String,
    pub ui_theme: String,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            global_max_pulse_ms: DEFAULT_MAX_PULSE_MS,
            default_pulse_ms: DEFAULT_PULSE_MS,
            force_off_ms: 5000,
            scripts_enabled: false,
            transitioning_grace_ms: 30_000,
            node_heartbeat_interval_ms: 5000,
            node_offline_after_failures: 3,
            log_retention_days: 90,
            ui_title: "远程电源管理".into(),
            ui_theme: "auto".into(),
        }
    }
}

fn parse_u64(values: &BTreeMap<String, String>, key: &str, default: u64) -> u64 {
    values
        .get(key)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
}

fn parse_bool(values: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
    values
        .get(key)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "yes"
            )
        })
        .unwrap_or(default)
}

impl RuntimeSettings {
    pub fn from_map(values: &BTreeMap<String, String>) -> Self {
        let defaults = Self::default();
        let global_max_pulse_ms = parse_u64(
            values,
            "power.max_pulse_ms",
            u64::from(defaults.global_max_pulse_ms),
        )
        .clamp(10, u64::from(HARD_MAX_PULSE_MS)) as u32;
        let default_pulse_ms = parse_u64(
            values,
            "power.default_pulse_ms",
            u64::from(defaults.default_pulse_ms),
        )
        .clamp(10, u64::from(global_max_pulse_ms)) as u32;
        let force_off_ms = parse_u64(
            values,
            "power.force_off_ms",
            u64::from(defaults.force_off_ms),
        )
        .clamp(u64::from(MIN_FORCE_OFF_MS), u64::from(MAX_FORCE_OFF_MS))
            as u32;
        Self {
            global_max_pulse_ms,
            default_pulse_ms,
            force_off_ms,
            scripts_enabled: parse_bool(
                values,
                "security.scripts_enabled",
                defaults.scripts_enabled,
            ),
            transitioning_grace_ms: parse_u64(
                values,
                "probe.transitioning_grace_ms",
                defaults.transitioning_grace_ms,
            )
            .clamp(1000, 600_000),
            node_heartbeat_interval_ms: parse_u64(
                values,
                "node.heartbeat_interval_ms",
                defaults.node_heartbeat_interval_ms,
            )
            .clamp(1000, 60_000),
            node_offline_after_failures: parse_u64(
                values,
                "node.offline_after_failures",
                u64::from(defaults.node_offline_after_failures),
            )
            .clamp(1, 20) as u32,
            log_retention_days: parse_u64(
                values,
                "log.retention_days",
                u64::from(defaults.log_retention_days),
            )
            .clamp(1, 3650) as u32,
            ui_title: values.get("ui.title").cloned().unwrap_or(defaults.ui_title),
            ui_theme: values.get("ui.theme").cloned().unwrap_or(defaults.ui_theme),
        }
    }

    pub fn driver_runtime(&self) -> DriverRuntimeConfig {
        DriverRuntimeConfig {
            global_max_pulse_ms: self.global_max_pulse_ms,
            scripts_enabled: self.scripts_enabled,
        }
    }
}

pub async fn load_runtime_settings(store: &Store) -> Result<RuntimeSettings, ServiceError> {
    let values = store.get_settings().await?;
    Ok(RuntimeSettings::from_map(&values))
}
