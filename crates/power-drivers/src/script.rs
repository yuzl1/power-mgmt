use std::time::Duration;

use power_core::{
    CustomScriptConfig, DriverCaps, DriverError, DriverKind, PowerCommand, PowerContext,
    PowerDriver, PowerOutcome, SelfTestReport,
};
use serde_json::json;
use tokio::process::Command;

use crate::process::run_process;

#[derive(Clone)]
pub struct CustomScriptDriver {
    config: CustomScriptConfig,
}

impl CustomScriptDriver {
    pub fn new(config: CustomScriptConfig) -> Self {
        Self { config }
    }
}

#[async_trait::async_trait]
impl PowerDriver for CustomScriptDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::CustomScript
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 1,
            max_pulse_ms: 0,
            supports_hold: false,
            supports_reset: false,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        _cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError> {
        let mut command = Command::new(&self.config.program);
        command.args(&self.config.args);
        command.env_clear();
        command.env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        );
        command.env("POWERD_DEVICE_ID", &ctx.device_id);
        command.env("POWERD_ACTION", ctx.action.as_str());
        command.env("POWERD_REQUEST_ID", &ctx.request_id);
        for (key, value) in &self.config.env {
            command.env(key, value);
        }
        if let Some(cwd) = &self.config.cwd {
            command.current_dir(cwd);
        }
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining().max(Duration::from_millis(100)));
        let output = run_process(&mut command, timeout).await?;
        let detail = json!({
            "program": self.config.program,
            "exit_code": output.status.code(),
            "stdout": output.stdout,
            "stderr": output.stderr
        });
        if !output.status.success() {
            let stderr: String = output.stderr.chars().take(512).collect();
            return Err(DriverError::Remote(format!(
                "custom script exited with {:?}: {}",
                output.status.code(),
                stderr
            )));
        }
        Ok(PowerOutcome {
            driver: DriverKind::CustomScript,
            channel: None,
            effective_ms: None,
            detail,
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        self.config.validate()?;
        let metadata = std::fs::metadata(&self.config.program).map_err(|err| {
            DriverError::Unavailable(format!(
                "custom script {} is not accessible: {err}",
                self.config.program
            ))
        })?;
        if !metadata.is_file() {
            return Err(DriverError::InvalidConfig(
                "custom script program is not a regular file".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(DriverError::InvalidConfig(
                    "custom script program is not executable".into(),
                ));
            }
        }
        Ok(SelfTestReport {
            ok: true,
            detail: json!({"program": self.config.program, "message": "script is executable"}),
        })
    }
}
