use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
#[cfg(target_os = "linux")]
use std::time::Duration;

use dashmap::DashMap;
#[cfg(target_os = "linux")]
use power_core::parse_hex_u16;
use power_core::{
    effective_short_pulse, validate_hold_pulse, DriverCaps, DriverError, DriverKind,
    LocalHidRelayConfig, PowerCommand, PowerContext, PowerDriver, PowerOutcome, SelfTestReport,
};
#[cfg(target_os = "linux")]
use serde_json::json;

static HID_BUSY: OnceLock<DashMap<String, Arc<AtomicBool>>> = OnceLock::new();

fn channel_busy() -> &'static DashMap<String, Arc<AtomicBool>> {
    HID_BUSY.get_or_init(DashMap::new)
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn try_acquire(config: &LocalHidRelayConfig) -> Result<BusyGuard, DriverError> {
    let key = format!(
        "{}:{}:{}",
        config.vendor_id, config.product_id, config.channel
    );
    let entry = channel_busy()
        .entry(key)
        .or_insert_with(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if entry.swap(true, Ordering::SeqCst) {
        return Err(DriverError::Busy(format!(
            "HID relay channel {} is busy",
            config.channel
        )));
    }
    Ok(BusyGuard(entry))
}

#[derive(Clone)]
pub struct LocalHidRelayDriver {
    config: LocalHidRelayConfig,
}

impl LocalHidRelayDriver {
    pub fn new(config: LocalHidRelayConfig) -> Self {
        Self { config }
    }

    #[cfg(target_os = "linux")]
    fn reports(&self) -> (Vec<u8>, Vec<u8>) {
        let on =
            self.config.on_report.clone().unwrap_or_else(|| {
                vec![self.config.report_id, self.config.channel.min(255) as u8, 1]
            });
        let off =
            self.config.off_report.clone().unwrap_or_else(|| {
                vec![self.config.report_id, self.config.channel.min(255) as u8, 0]
            });
        (on, off)
    }

    fn effective_duration(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<(u32, &'static str), DriverError> {
        match cmd {
            PowerCommand::Pulse { duration_ms } | PowerCommand::Reset { duration_ms } => Ok((
                effective_short_pulse(
                    Some(duration_ms),
                    self.config.pulse_ms,
                    self.config.max_pulse_ms,
                    ctx.max_pulse_ms,
                    None,
                    None,
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                if matches!(cmd, PowerCommand::Reset { .. }) {
                    "reset"
                } else {
                    "pulse"
                },
            )),
            PowerCommand::Hold { duration_ms } => Ok((
                validate_hold_pulse(duration_ms, ctx.force_off_min_ms, ctx.force_off_max_ms)
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                "hold",
            )),
            PowerCommand::Execute => Err(DriverError::Unsupported(
                "HID relay driver only supports pulse, reset and hold".into(),
            )),
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;

    fn find_hidraw(config: &LocalHidRelayConfig) -> Result<PathBuf, DriverError> {
        let vendor = parse_hex_u16(&config.vendor_id)?;
        let product = parse_hex_u16(&config.product_id)?;
        let entries = fs::read_dir("/sys/class/hidraw")
            .map_err(|err| DriverError::Unavailable(format!("enumerate hidraw devices: {err}")))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("hidraw") {
                continue;
            }
            let uevent_path = entry.path().join("device/uevent");
            let Ok(content) = fs::read_to_string(&uevent_path) else {
                continue;
            };
            let mut matches = false;
            let mut serial_matches = config.serial.is_none();
            for line in content.lines() {
                if let Some(value) = line.strip_prefix("HID_ID=") {
                    let parts: Vec<&str> = value.split(':').collect();
                    if parts.len() == 3 {
                        let dev_vendor = u16::from_str_radix(parts[1], 16).unwrap_or(0);
                        let dev_product = u16::from_str_radix(parts[2], 16).unwrap_or(0);
                        matches = dev_vendor == vendor && dev_product == product;
                    }
                }
                if let Some(value) = line.strip_prefix("HID_UNIQ=") {
                    if let Some(serial) = &config.serial {
                        serial_matches = value.trim() == serial;
                    }
                }
            }
            if matches && serial_matches {
                return Ok(PathBuf::from("/dev").join(name.as_ref()));
            }
        }
        Err(DriverError::Unavailable(format!(
            "no HID relay found for {}:{}",
            config.vendor_id, config.product_id
        )))
    }

    fn write_report(
        config: &LocalHidRelayConfig,
        report: &[u8],
        close_after: Option<&[u8]>,
    ) -> Result<(), DriverError> {
        let path = find_hidraw(config)?;
        let mut file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|err| DriverError::Unavailable(format!("open {}: {err}", path.display())))?;
        file.write_all(report)
            .map_err(|err| DriverError::Unavailable(format!("write HID report: {err}")))?;
        file.flush()
            .map_err(|err| DriverError::Unavailable(format!("flush HID report: {err}")))?;
        if let Some(close) = close_after {
            file.write_all(close)
                .map_err(|err| DriverError::Unavailable(format!("write HID idle report: {err}")))?;
            file.flush()
                .map_err(|err| DriverError::Unavailable(format!("flush HID idle report: {err}")))?;
        }
        Ok(())
    }

    struct HidGuard {
        file: File,
        off_report: Vec<u8>,
    }

    impl Drop for HidGuard {
        fn drop(&mut self) {
            if let Err(err) = self.file.write_all(&self.off_report) {
                tracing::error!(%err, "failed to restore HID relay to idle");
            } else {
                let _ = self.file.flush();
            }
        }
    }

    pub fn pulse(
        config: &LocalHidRelayConfig,
        on: &[u8],
        off: &[u8],
        duration: Duration,
    ) -> Result<(), DriverError> {
        let path = find_hidraw(config)?;
        let mut file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|err| DriverError::Unavailable(format!("open {}: {err}", path.display())))?;
        let guard = HidGuard {
            file: file
                .try_clone()
                .map_err(|err| DriverError::Unavailable(format!("clone HID descriptor: {err}")))?,
            off_report: off.to_vec(),
        };
        file.write_all(on)
            .map_err(|err| DriverError::Unavailable(format!("write HID report: {err}")))?;
        file.flush()
            .map_err(|err| DriverError::Unavailable(format!("flush HID report: {err}")))?;
        std::thread::sleep(duration);
        drop(guard);
        Ok(())
    }

    pub fn release(config: &LocalHidRelayConfig, off: &[u8]) -> Result<(), DriverError> {
        write_report(config, off, None)
    }
}

#[async_trait::async_trait]
impl PowerDriver for LocalHidRelayDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::LocalHidRelay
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
        #[cfg(target_os = "linux")]
        {
            let config = self.config.clone();
            let (on, off) = self.reports();
            let duration = Duration::from_millis(u64::from(duration_ms));
            tokio::task::spawn_blocking(move || {
                let _busy = busy;
                linux::pulse(&config, &on, &off, duration)
            })
            .await
            .map_err(|err| DriverError::Unavailable(format!("HID relay task failed: {err}")))??;
            Ok(PowerOutcome {
                driver: DriverKind::LocalHidRelay,
                channel: Some(self.config.channel),
                effective_ms: Some(duration_ms),
                detail: json!({
                    "command": command_name,
                    "vendor_id": self.config.vendor_id,
                    "product_id": self.config.product_id,
                    "channel": self.config.channel,
                    "released": true
                }),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = busy;
            let _ = duration_ms;
            let _ = command_name;
            Err(DriverError::Unsupported(
                "local HID relay is only available on Linux in this build".into(),
            ))
        }
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        #[cfg(target_os = "linux")]
        {
            let config = self.config.clone();
            let (_, off) = self.reports();
            tokio::task::spawn_blocking(move || linux::release(&config, &off))
                .await
                .map_err(|err| {
                    DriverError::Unavailable(format!("HID release task failed: {err}"))
                })?
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(DriverError::Unsupported(
                "local HID relay is only available on Linux in this build".into(),
            ))
        }
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        #[cfg(target_os = "linux")]
        {
            let config = self.config.clone();
            let (_, off) = self.reports();
            tokio::task::spawn_blocking(move || linux::release(&config, &off))
                .await
                .map_err(|err| {
                    DriverError::Unavailable(format!("HID self-test task failed: {err}"))
                })??;
            Ok(SelfTestReport {
                ok: true,
                detail: json!({
                    "vendor_id": self.config.vendor_id,
                    "product_id": self.config.product_id,
                    "message": "HID relay found and channel restored to idle"
                }),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(DriverError::Unsupported(
                "local HID relay is only available on Linux in this build".into(),
            ))
        }
    }
}
