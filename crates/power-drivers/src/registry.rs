use std::sync::{Arc, RwLock};

use dashmap::DashMap;
use power_core::{
    CustomScriptConfig, DriverCaps, DriverError, DriverKind, Esp32c3Config, HttpWebhookConfig,
    LocalGpioConfig, LocalHidRelayConfig, LocalSerialRelayConfig, MqttConfig, PowerContext,
    PowerDriver, SshConfig, WolConfig,
};
use serde_json::Value;

use crate::{
    CustomScriptDriver, Esp32NodeDriver, HttpWebhookDriver, LocalGpioDriver, LocalHidRelayDriver,
    LocalSerialRelayDriver, MqttDriver, SshRunnerConfig, WolDriver,
};

#[derive(Debug, Clone, Copy)]
pub struct DriverRuntimeConfig {
    pub global_max_pulse_ms: u32,
    pub scripts_enabled: bool,
}

impl Default for DriverRuntimeConfig {
    fn default() -> Self {
        Self {
            global_max_pulse_ms: power_core::DEFAULT_MAX_PULSE_MS,
            scripts_enabled: false,
        }
    }
}

enum ParsedConfig {
    LocalGpio(LocalGpioConfig),
    LocalSerial(LocalSerialRelayConfig),
    LocalHid(LocalHidRelayConfig),
    Esp32(Esp32c3Config),
    Wol(WolConfig),
    Ssh(SshConfig),
    Webhook(HttpWebhookConfig),
    Mqtt(MqttConfig),
    Script(CustomScriptConfig),
    None,
}

fn decode<T: serde::de::DeserializeOwned>(config: &Value) -> Result<T, DriverError> {
    serde_json::from_value(config.clone())
        .map_err(|err| DriverError::InvalidConfig(err.to_string()))
}

fn parse_config(
    kind: DriverKind,
    config: &Value,
    runtime: DriverRuntimeConfig,
) -> Result<ParsedConfig, DriverError> {
    match kind {
        DriverKind::LocalGpio => {
            let cfg: LocalGpioConfig = decode(config)?;
            cfg.validate(runtime.global_max_pulse_ms)?;
            Ok(ParsedConfig::LocalGpio(cfg))
        }
        DriverKind::LocalSerialRelay => {
            let cfg: LocalSerialRelayConfig = decode(config)?;
            cfg.validate(runtime.global_max_pulse_ms)?;
            Ok(ParsedConfig::LocalSerial(cfg))
        }
        DriverKind::LocalHidRelay => {
            let cfg: LocalHidRelayConfig = decode(config)?;
            cfg.validate(runtime.global_max_pulse_ms)?;
            Ok(ParsedConfig::LocalHid(cfg))
        }
        DriverKind::Esp32c3Node => {
            let cfg: Esp32c3Config = decode(config)?;
            cfg.validate(runtime.global_max_pulse_ms)?;
            Ok(ParsedConfig::Esp32(cfg))
        }
        DriverKind::Wol => {
            let cfg: WolConfig = decode(config)?;
            cfg.validate()?;
            Ok(ParsedConfig::Wol(cfg))
        }
        DriverKind::Ssh => {
            let cfg: SshConfig = decode(config)?;
            cfg.validate()?;
            Ok(ParsedConfig::Ssh(cfg))
        }
        DriverKind::HttpWebhook => {
            let cfg: HttpWebhookConfig = decode(config)?;
            cfg.validate()?;
            Ok(ParsedConfig::Webhook(cfg))
        }
        DriverKind::Mqtt => {
            let cfg: MqttConfig = decode(config)?;
            cfg.validate()?;
            Ok(ParsedConfig::Mqtt(cfg))
        }
        DriverKind::CustomScript => {
            if !runtime.scripts_enabled {
                return Err(DriverError::Unsupported(
                    "custom scripts are disabled by security.scripts_enabled".into(),
                ));
            }
            let cfg: CustomScriptConfig = decode(config)?;
            cfg.validate()?;
            Ok(ParsedConfig::Script(cfg))
        }
        DriverKind::None => {
            if !config.is_null()
                && config
                    .as_object()
                    .map(|object| !object.is_empty())
                    .unwrap_or(true)
            {
                return Err(DriverError::InvalidConfig(
                    "the none driver has no configuration".into(),
                ));
            }
            Ok(ParsedConfig::None)
        }
    }
}

#[derive(Clone)]
pub struct DriverFactory {
    runtime: Arc<RwLock<DriverRuntimeConfig>>,
    mocks: Arc<DashMap<DriverKind, Arc<dyn PowerDriver>>>,
}

impl DriverFactory {
    pub fn new(runtime: DriverRuntimeConfig) -> Self {
        Self {
            runtime: Arc::new(RwLock::new(runtime)),
            mocks: Arc::new(DashMap::new()),
        }
    }

    pub fn runtime(&self) -> DriverRuntimeConfig {
        *self.runtime.read().expect("driver runtime lock")
    }

    pub fn set_runtime(&self, runtime: DriverRuntimeConfig) {
        *self.runtime.write().expect("driver runtime lock") = runtime;
    }

    pub fn register_mock(&self, kind: DriverKind, driver: Arc<dyn PowerDriver>) {
        self.mocks.insert(kind, driver);
    }

    pub fn validate_config(&self, kind: DriverKind, config: &Value) -> Result<(), DriverError> {
        parse_config(kind, config, self.runtime()).map(|_| ())
    }

    pub fn build(
        &self,
        kind: DriverKind,
        config: &Value,
        ctx: &PowerContext,
    ) -> Result<Arc<dyn PowerDriver>, DriverError> {
        let parsed = parse_config(kind, config, self.runtime())?;
        if let Some(mock) = self.mocks.get(&kind) {
            return Ok(Arc::clone(mock.value()));
        }
        match parsed {
            ParsedConfig::LocalGpio(cfg) => Ok(Arc::new(LocalGpioDriver::new(cfg))),
            ParsedConfig::LocalSerial(cfg) => Ok(Arc::new(LocalSerialRelayDriver::new(cfg))),
            ParsedConfig::LocalHid(cfg) => Ok(Arc::new(LocalHidRelayDriver::new(cfg))),
            ParsedConfig::Esp32(cfg) => Ok(Arc::new(Esp32NodeDriver::new(cfg))),
            ParsedConfig::Wol(cfg) => Ok(Arc::new(WolDriver::new(cfg))),
            ParsedConfig::Ssh(cfg) => {
                let timeout_ms = cfg.command_timeout_ms.max(cfg.connect_timeout_ms);
                Ok(Arc::new(SshRunnerConfig::new_driver(
                    cfg,
                    ctx.deadline,
                    timeout_ms,
                )))
            }
            ParsedConfig::Webhook(cfg) => Ok(Arc::new(HttpWebhookDriver::new(cfg))),
            ParsedConfig::Mqtt(cfg) => Ok(Arc::new(MqttDriver::new(cfg))),
            ParsedConfig::Script(cfg) => Ok(Arc::new(CustomScriptDriver::new(cfg))),
            ParsedConfig::None => Ok(Arc::new(NoneDriver)),
        }
    }
}

struct NoneDriver;

#[async_trait::async_trait]
impl PowerDriver for NoneDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::None
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 0,
            max_pulse_ms: 0,
            supports_hold: false,
            supports_reset: false,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        _cmd: power_core::PowerCommand,
        _ctx: &PowerContext,
    ) -> Result<power_core::PowerOutcome, DriverError> {
        Err(DriverError::Unsupported(
            "the none driver cannot execute power actions".into(),
        ))
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(
        &self,
        _ctx: &PowerContext,
    ) -> Result<power_core::SelfTestReport, DriverError> {
        Ok(power_core::SelfTestReport {
            ok: false,
            detail: serde_json::json!({"message": "no driver configured"}),
        })
    }
}
