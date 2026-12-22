use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use power_core::{ObservedState, ProbeContext, ProbeKind, ProbeResult, StatusProbe};
use serde_json::json;
use tokio::process::Command;

use crate::config::{latency_ms, parse_observed, ScriptProbeConfig};
use crate::process::{run_command, ProcessFailure};

pub struct ScriptProbe {
    config: ScriptProbeConfig,
}

impl ScriptProbe {
    pub fn new(config: ScriptProbeConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self { config })
    }
}

#[async_trait]
impl StatusProbe for ScriptProbe {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Script
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let started = Instant::now();
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining())
            .max(Duration::from_millis(100));
        let mut command = Command::new(&self.config.program);
        command.args(&self.config.args);
        command.env_clear();
        command.env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        );
        command.env("POWERD_DEVICE_ID", &ctx.device_id);
        command.env("POWERD_PROBE_ID", &ctx.probe_id);
        for (key, value) in &self.config.env {
            command.env(key, value);
        }
        if let Some(cwd) = &self.config.cwd {
            command.current_dir(cwd);
        }
        match run_command(&mut command, timeout).await {
            Ok(output) => {
                let code = output.exit_code;
                let observed = code
                    .and_then(|value| {
                        self.config
                            .exit_code_map
                            .get(&value.to_string())
                            .and_then(|state| parse_observed(state))
                    })
                    .unwrap_or(if output.success {
                        ObservedState::Online
                    } else if code == Some(1) {
                        ObservedState::Offline
                    } else {
                        ObservedState::Error
                    });
                ProbeResult {
                    observed,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({
                        "program": self.config.program,
                        "exit_code": code,
                        "stdout": output.stdout.chars().take(512).collect::<String>(),
                        "stderr": output.stderr.chars().take(512).collect::<String>(),
                    }),
                    error: if output.success {
                        None
                    } else {
                        Some(format!("probe script exited with {code:?}"))
                    },
                }
            }
            Err(ProcessFailure::Timeout) => ProbeResult {
                observed: ObservedState::Error,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "program": self.config.program,
                    "timeout_ms": timeout.as_millis()
                }),
                error: Some("probe script timed out".into()),
            },
            Err(ProcessFailure::Unavailable(message)) | Err(ProcessFailure::Io(message)) => {
                ProbeResult {
                    observed: ObservedState::Error,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({"program": self.config.program}),
                    error: Some(message),
                }
            }
        }
    }
}
