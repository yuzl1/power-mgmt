use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::process::Stdio;

use dashmap::DashMap;
use power_core::{
    effective_short_pulse, validate_hold_pulse, DriverCaps, DriverError, DriverKind,
    LocalGpioConfig, PowerCommand, PowerContext, PowerDriver, PowerOutcome, SelfTestReport,
};
#[cfg(target_os = "linux")]
use power_core::{HARD_MAX_PULSE_MS, MAX_FORCE_OFF_MS, MIN_PULSE_MS};
#[cfg(target_os = "linux")]
use serde_json::json;
#[cfg(target_os = "linux")]
use tokio::process::Command;

static CHANNEL_BUSY: OnceLock<DashMap<String, Arc<AtomicBool>>> = OnceLock::new();
pub const GPIO_PULSE_HELPER_COMMAND: &str = "__gpio-pulse";

fn channel_busy() -> &'static DashMap<String, Arc<AtomicBool>> {
    CHANNEL_BUSY.get_or_init(DashMap::new)
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn try_acquire(key: &str) -> Result<BusyGuard, DriverError> {
    let entry = channel_busy()
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if entry.swap(true, Ordering::SeqCst) {
        return Err(DriverError::Busy(format!("GPIO channel {key} is busy")));
    }
    Ok(BusyGuard(entry))
}

#[cfg(target_os = "linux")]
struct GpioOutput {
    handle: gpio_cdev::LineHandle,
    idle_level: u8,
}

#[cfg(target_os = "linux")]
impl GpioOutput {
    fn open(config: &LocalGpioConfig) -> Result<Self, DriverError> {
        use gpio_cdev::{Chip, LineRequestFlags};

        let mut chip = Chip::new(&config.gpiochip)
            .map_err(|err| DriverError::Unavailable(format!("open {}: {err}", config.gpiochip)))?;
        let line = chip
            .get_line(config.line)
            .map_err(|err| DriverError::Unavailable(format!("open GPIO line: {err}")))?;
        let handle = line
            .request(LineRequestFlags::OUTPUT, config.idle_level, "powerd")
            .map_err(|err| DriverError::Unavailable(format!("request GPIO line: {err}")))?;
        Ok(Self {
            handle,
            idle_level: config.idle_level,
        })
    }

    fn set(&self, level: u8) -> Result<(), DriverError> {
        self.handle
            .set_value(level)
            .map_err(|err| DriverError::Unavailable(format!("set GPIO level: {err}")))
    }
}

#[cfg(target_os = "linux")]
fn ignore_termination_signals() {
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
}

pub fn run_gpio_pulse_helper(args: &[String]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if args.len() != 6 {
            return Err(
                "usage: powerd __gpio-pulse <gpiochip> <line> <active> <idle> <duration_ms> <limit_ms>"
                    .into(),
            );
        }
        let gpiochip = &args[0];
        if !gpiochip.starts_with("/dev/gpiochip") || gpiochip.contains("..") {
            return Err("gpiochip must be a /dev/gpiochipN character device".into());
        }
        let line = args[1]
            .parse::<u32>()
            .map_err(|_| "GPIO line must be an unsigned integer".to_string())?;
        let active_level = args[2]
            .parse::<u8>()
            .map_err(|_| "active level must be 0 or 1".to_string())?;
        let idle_level = args[3]
            .parse::<u8>()
            .map_err(|_| "idle level must be 0 or 1".to_string())?;
        let duration_ms = args[4]
            .parse::<u32>()
            .map_err(|_| "pulse duration must be an unsigned integer".to_string())?;
        let limit_ms = args[5]
            .parse::<u32>()
            .map_err(|_| "pulse limit must be an unsigned integer".to_string())?;
        if active_level > 1 || idle_level > 1 || active_level == idle_level {
            return Err("active and idle levels must be different and either 0 or 1".into());
        }
        let absolute_limit = HARD_MAX_PULSE_MS.max(MAX_FORCE_OFF_MS);
        if !(MIN_PULSE_MS..=absolute_limit).contains(&limit_ms) {
            return Err(format!(
                "pulse limit must be between {MIN_PULSE_MS} and {absolute_limit} ms"
            ));
        }
        if duration_ms < MIN_PULSE_MS || duration_ms > limit_ms {
            return Err(format!(
                "pulse duration must be between {MIN_PULSE_MS} and {limit_ms} ms"
            ));
        }
        let config = LocalGpioConfig {
            gpiochip: gpiochip.to_string(),
            line,
            active_level,
            idle_level,
            pulse_ms: duration_ms,
            max_pulse_ms: limit_ms,
        };
        ignore_termination_signals();
        let output = GpioOutput::open(&config).map_err(|err| err.to_string())?;
        output.set(active_level).map_err(|err| err.to_string())?;
        std::thread::sleep(Duration::from_millis(u64::from(duration_ms)));
        output.set(idle_level).map_err(|err| err.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        Err("local GPIO is only available on Linux with gpio-cdev".into())
    }
}

#[cfg(target_os = "linux")]
impl Drop for GpioOutput {
    fn drop(&mut self) {
        if let Err(err) = self.handle.set_value(self.idle_level) {
            tracing::error!(%err, "failed to restore GPIO relay to idle");
        }
    }
}

#[derive(Clone)]
pub struct LocalGpioDriver {
    config: LocalGpioConfig,
}

impl LocalGpioDriver {
    pub fn new(config: LocalGpioConfig) -> Self {
        Self { config }
    }

    fn effective_duration(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<(u32, &'static str), DriverError> {
        match cmd {
            PowerCommand::Pulse { duration_ms } => Ok((
                effective_short_pulse(
                    Some(duration_ms),
                    self.config.pulse_ms,
                    self.config.max_pulse_ms,
                    ctx.max_pulse_ms,
                    None,
                    None,
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                "pulse",
            )),
            PowerCommand::Reset { duration_ms } => Ok((
                effective_short_pulse(
                    Some(duration_ms),
                    self.config.pulse_ms,
                    self.config.max_pulse_ms,
                    ctx.max_pulse_ms,
                    None,
                    None,
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                "reset",
            )),
            PowerCommand::Hold { duration_ms } => Ok((
                validate_hold_pulse(duration_ms, ctx.force_off_min_ms, ctx.force_off_max_ms)
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                "hold",
            )),
            PowerCommand::Execute => Err(DriverError::Unsupported(
                "GPIO driver only supports pulse, reset and hold commands".into(),
            )),
        }
    }
}

#[async_trait::async_trait]
impl PowerDriver for LocalGpioDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::LocalGpio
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
        if ctx.remaining() < Duration::from_millis(u64::from(duration_ms)) {
            return Err(DriverError::Timeout(Duration::from_millis(u64::from(
                duration_ms,
            ))));
        }
        let _busy = try_acquire(&self.config.channel_key())?;

        #[cfg(target_os = "linux")]
        {
            let limit_ms = match cmd {
                PowerCommand::Hold { .. } => self
                    .config
                    .max_pulse_ms
                    .max(ctx.force_off_max_ms)
                    .min(MAX_FORCE_OFF_MS),
                _ => self
                    .config
                    .max_pulse_ms
                    .min(ctx.max_pulse_ms)
                    .min(HARD_MAX_PULSE_MS),
            };
            let executable = std::env::current_exe().map_err(|err| {
                DriverError::Unavailable(format!("resolve powerd executable: {err}"))
            })?;
            let status = Command::new(executable)
                .env_clear()
                .arg(GPIO_PULSE_HELPER_COMMAND)
                .arg(&self.config.gpiochip)
                .arg(self.config.line.to_string())
                .arg(self.config.active_level.to_string())
                .arg(self.config.idle_level.to_string())
                .arg(duration_ms.to_string())
                .arg(limit_ms.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .kill_on_drop(false)
                .status()
                .await
                .map_err(|err| {
                    DriverError::Unavailable(format!("start GPIO pulse helper: {err}"))
                })?;
            if !status.success() {
                return Err(DriverError::Unavailable(format!(
                    "GPIO pulse helper failed with {status}"
                )));
            }
            Ok(PowerOutcome {
                driver: DriverKind::LocalGpio,
                channel: Some(self.config.line.min(u16::MAX as u32) as u16),
                effective_ms: Some(duration_ms),
                detail: json!({
                    "command": command_name,
                    "gpiochip": self.config.gpiochip,
                    "line": self.config.line,
                    "active_level": self.config.active_level,
                    "idle_level": self.config.idle_level,
                    "released": true,
                    "watchdog": "independent_helper_process"
                }),
            })
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = command_name;
            Err(DriverError::Unsupported(
                "local GPIO is only available on Linux with gpio-cdev".into(),
            ))
        }
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        #[cfg(target_os = "linux")]
        {
            let output = GpioOutput::open(&self.config)?;
            output.set(self.config.idle_level)?;
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(DriverError::Unsupported(
                "local GPIO is only available on Linux with gpio-cdev".into(),
            ))
        }
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        #[cfg(target_os = "linux")]
        {
            let output = GpioOutput::open(&self.config)?;
            output.set(self.config.idle_level)?;
            Ok(SelfTestReport {
                ok: true,
                detail: json!({
                    "gpiochip": self.config.gpiochip,
                    "line": self.config.line,
                    "idle_level": self.config.idle_level,
                    "message": "GPIO line requested and restored to idle"
                }),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(DriverError::Unsupported(
                "local GPIO is only available on Linux with gpio-cdev".into(),
            ))
        }
    }
}
