use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use power_core::{
    DriverError, ObservedState, ProbeContext, ProbeKind, ProbeResult, SshConfig, StatusProbe,
};
use serde_json::json;

use crate::config::{latency_ms, SshProbeConfig};

pub struct SshProbe {
    config: SshProbeConfig,
    ssh: SshConfig,
}

impl SshProbe {
    pub fn new(config: SshProbeConfig) -> Result<Self, String> {
        config.validate()?;
        let ssh = SshConfig {
            host: config.host.clone(),
            port: config.port,
            user: config.user.clone(),
            auth_secret_id: config.auth_secret_id.clone(),
            host_key_sha256: config.host_key_sha256.clone(),
            command: config.command.clone(),
            connect_timeout_ms: config.connect_timeout_ms,
            command_timeout_ms: config.timeout_ms,
        };
        Ok(Self { config, ssh })
    }
}

#[async_trait]
impl StatusProbe for SshProbe {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Ssh
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let started = Instant::now();
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining())
            .max(Duration::from_millis(100));
        match power_drivers::execute_ssh(ctx.secrets.as_ref(), &self.ssh, timeout).await {
            Ok(output) => {
                let detail = json!({
                    "host": self.config.host,
                    "port": self.config.port,
                    "exit_code": output.exit_code,
                    "stdout": output.stdout.chars().take(512).collect::<String>(),
                    "stderr": output.stderr.chars().take(512).collect::<String>(),
                });
                if output.exit_code == Some(0) {
                    ProbeResult {
                        observed: ObservedState::Online,
                        latency_ms: Some(latency_ms(started)),
                        checked_at: Utc::now(),
                        detail,
                        error: None,
                    }
                } else {
                    ProbeResult {
                        observed: ObservedState::Error,
                        latency_ms: Some(latency_ms(started)),
                        checked_at: Utc::now(),
                        detail,
                        error: Some(format!(
                            "SSH probe command exited with {:?}",
                            output.exit_code
                        )),
                    }
                }
            }
            Err(err) => {
                let observed = match &err {
                    DriverError::Secret(_)
                    | DriverError::InvalidConfig(_)
                    | DriverError::Unsupported(_) => ObservedState::Error,
                    DriverError::Remote(message)
                        if message.to_ascii_lowercase().contains("permission denied")
                            || message.to_ascii_lowercase().contains("host key")
                            || message.to_ascii_lowercase().contains("authentication") =>
                    {
                        ObservedState::Error
                    }
                    _ => ObservedState::Offline,
                };
                ProbeResult {
                    observed,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({
                        "host": self.config.host,
                        "port": self.config.port
                    }),
                    error: Some(err.to_string()),
                }
            }
        }
    }
}
