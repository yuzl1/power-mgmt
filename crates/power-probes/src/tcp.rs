use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use power_core::{ObservedState, ProbeContext, ProbeKind, ProbeResult, StatusProbe};
use serde_json::json;
use tokio::net::{lookup_host, TcpStream};

use crate::config::{latency_ms, TcpProbeConfig};

pub struct TcpProbe {
    config: TcpProbeConfig,
}

impl TcpProbe {
    pub fn new(config: TcpProbeConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self { config })
    }
}

async fn connect_any(host: &str, port: u16) -> Result<(), String> {
    let addresses: Vec<_> = lookup_host((host, port))
        .await
        .map_err(|err| format!("DNS lookup failed: {err}"))?
        .collect();
    if addresses.is_empty() {
        return Err("host resolved to no addresses".into());
    }
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                drop(stream);
                return Ok(());
            }
            Err(err) => last_error = Some(err.to_string()),
        }
    }
    Err(last_error.unwrap_or_else(|| "connection failed".into()))
}

#[async_trait]
impl StatusProbe for TcpProbe {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Tcp
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let started = Instant::now();
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining())
            .max(Duration::from_millis(100));
        match tokio::time::timeout(timeout, connect_any(&self.config.host, self.config.port)).await
        {
            Ok(Ok(())) => ProbeResult {
                observed: ObservedState::Reachable,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": self.config.host,
                    "port": self.config.port
                }),
                error: None,
            },
            Ok(Err(message)) => ProbeResult {
                observed: ObservedState::Offline,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": self.config.host,
                    "port": self.config.port
                }),
                error: Some(message),
            },
            Err(_) => ProbeResult {
                observed: ObservedState::Offline,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": self.config.host,
                    "port": self.config.port,
                    "timeout_ms": timeout.as_millis()
                }),
                error: Some("TCP connection timed out".into()),
            },
        }
    }
}
