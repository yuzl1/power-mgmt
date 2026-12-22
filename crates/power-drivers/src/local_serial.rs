use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use dashmap::DashMap;
use power_core::{
    effective_short_pulse, validate_hold_pulse, DriverCaps, DriverError, DriverKind,
    LocalSerialRelayConfig, PowerCommand, PowerContext, PowerDriver, PowerOutcome, SelfTestReport,
};
use serde_json::json;

static SERIAL_BUSY: OnceLock<DashMap<String, Arc<AtomicBool>>> = OnceLock::new();

fn channel_busy() -> &'static DashMap<String, Arc<AtomicBool>> {
    SERIAL_BUSY.get_or_init(DashMap::new)
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn try_acquire(config: &LocalSerialRelayConfig) -> Result<BusyGuard, DriverError> {
    let key = format!("{}:{}", config.port, config.channel);
    let entry = channel_busy()
        .entry(key)
        .or_insert_with(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if entry.swap(true, Ordering::SeqCst) {
        return Err(DriverError::Busy(format!(
            "serial relay channel {} is busy",
            config.channel
        )));
    }
    Ok(BusyGuard(entry))
}

#[derive(Clone)]
pub struct LocalSerialRelayDriver {
    config: LocalSerialRelayConfig,
}

impl LocalSerialRelayDriver {
    pub fn new(config: LocalSerialRelayConfig) -> Self {
        Self { config }
    }

    fn effective_duration(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<(u32, &'static str), DriverError> {
        let (duration, name) = match cmd {
            PowerCommand::Pulse { duration_ms } => (duration_ms, "pulse"),
            PowerCommand::Reset { duration_ms } => (duration_ms, "reset"),
            PowerCommand::Hold { duration_ms } => (duration_ms, "hold"),
            PowerCommand::Execute => {
                return Err(DriverError::Unsupported(
                    "serial relay driver only supports pulse, reset and hold".into(),
                ))
            }
        };
        let effective = match cmd {
            PowerCommand::Hold { .. } => {
                validate_hold_pulse(duration, ctx.force_off_min_ms, ctx.force_off_max_ms)
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?
            }
            _ => effective_short_pulse(
                Some(duration),
                self.config.pulse_ms,
                self.config.max_pulse_ms,
                ctx.max_pulse_ms,
                None,
                None,
            )
            .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
        };
        Ok((effective, name))
    }
}

fn write_lcus(config: &LocalSerialRelayConfig, level: u8) -> Result<(), DriverError> {
    let mut port = serialport::new(&config.port, config.baud)
        .timeout(Duration::from_millis(500))
        .open()
        .map_err(|err| {
            DriverError::Unavailable(format!("open serial relay {}: {err}", config.port))
        })?;
    let channel = u8::try_from(config.channel)
        .map_err(|_| DriverError::InvalidConfig("LCUS channel must fit in one byte".into()))?;
    let frame = [0xA0, channel, level, 0xA1];
    port.write_all(&frame)
        .map_err(|err| DriverError::Unavailable(format!("write serial relay: {err}")))?;
    port.flush()
        .map_err(|err| DriverError::Unavailable(format!("flush serial relay: {err}")))?;
    Ok(())
}

fn blocking_pulse(config: &LocalSerialRelayConfig, duration: Duration) -> Result<(), DriverError> {
    write_lcus(config, 1)?;
    std::thread::sleep(duration);
    write_lcus(config, 0)
}

#[async_trait::async_trait]
impl PowerDriver for LocalSerialRelayDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::LocalSerialRelay
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 1,
            max_pulse_ms: self.config.max_pulse_ms,
            supports_hold: true,
            supports_reset: true,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError> {
        let (duration_ms, command_name) = self.effective_duration(cmd, ctx)?;
        let busy = try_acquire(&self.config)?;
        let config = self.config.clone();
        let duration = Duration::from_millis(u64::from(duration_ms));
        let result = tokio::task::spawn_blocking(move || {
            let _busy = busy;
            blocking_pulse(&config, duration)
        })
        .await
        .map_err(|err| DriverError::Unavailable(format!("serial relay task failed: {err}")))?;
        result?;
        Ok(PowerOutcome {
            driver: DriverKind::LocalSerialRelay,
            channel: Some(self.config.channel),
            effective_ms: Some(duration_ms),
            detail: json!({
                "command": command_name,
                "port": self.config.port,
                "channel": self.config.channel,
                "protocol": self.config.protocol,
                "released": true
            }),
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || write_lcus(&config, 0))
            .await
            .map_err(|err| DriverError::Unavailable(format!("serial release task failed: {err}")))?
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || write_lcus(&config, 0))
            .await
            .map_err(|err| {
                DriverError::Unavailable(format!("serial self-test task failed: {err}"))
            })??;
        Ok(SelfTestReport {
            ok: true,
            detail: json!({
                "port": self.config.port,
                "channel": self.config.channel,
                "message": "serial relay opened and channel restored to idle"
            }),
        })
    }
}
