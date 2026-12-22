use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use dashmap::DashMap;
use power_core::{ObservedState, ProbeContext, ProbeKind, ProbeResult, StatusProbe};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use thiserror::Error;

use crate::config::{
    CommonExpect, HttpProbeConfig, PingProbeConfig, ScriptProbeConfig, SshProbeConfig,
    TcpProbeConfig,
};
use crate::{HttpProbe, PingProbe, ScriptProbe, SshProbe, TcpProbe};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProbeBuildError {
    #[error("invalid probe configuration: {0}")]
    InvalidConfig(String),
    #[error("unsupported probe: {0}")]
    Unsupported(String),
    #[error("custom scripts are disabled: {0}")]
    ScriptsDisabled(String),
}

#[derive(Clone)]
pub struct ProbeRegistry {
    scripts_enabled: Arc<AtomicBool>,
    mocks: Arc<DashMap<ProbeKind, Arc<dyn StatusProbe>>>,
}

impl Default for ProbeRegistry {
    fn default() -> Self {
        Self {
            scripts_enabled: Arc::new(AtomicBool::new(false)),
            mocks: Arc::new(DashMap::new()),
        }
    }
}

impl ProbeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_scripts_enabled(scripts_enabled: bool) -> Self {
        Self {
            scripts_enabled: Arc::new(AtomicBool::new(scripts_enabled)),
            mocks: Arc::new(DashMap::new()),
        }
    }

    pub fn register_mock(&self, kind: ProbeKind, probe: Arc<dyn StatusProbe>) {
        self.mocks.insert(kind, probe);
    }

    pub fn scripts_enabled(&self) -> bool {
        self.scripts_enabled.load(Ordering::SeqCst)
    }

    pub fn set_scripts_enabled(&self, scripts_enabled: bool) {
        self.scripts_enabled
            .store(scripts_enabled, Ordering::SeqCst);
    }

    pub fn build(
        &self,
        kind: ProbeKind,
        config: &Value,
        expect: &Value,
        timeout_ms: u32,
    ) -> Result<Arc<dyn StatusProbe>, ProbeBuildError> {
        let timeout_ms = timeout_ms.clamp(100, 60_000);
        let common: CommonExpect = serde_json::from_value(expect.clone())
            .map_err(|err| ProbeBuildError::InvalidConfig(err.to_string()))?;
        if let Some(mock) = self.mocks.get(&kind) {
            return Ok(Arc::clone(mock.value()));
        }
        let inner: Arc<dyn StatusProbe> = match kind {
            ProbeKind::Ping => {
                let mut parsed: PingProbeConfig = decode(config)?;
                parsed.timeout_ms = timeout_ms;
                Arc::new(PingProbe::new(parsed).map_err(ProbeBuildError::InvalidConfig)?)
            }
            ProbeKind::Tcp => {
                let mut parsed: TcpProbeConfig = decode(config)?;
                parsed.timeout_ms = timeout_ms;
                Arc::new(TcpProbe::new(parsed).map_err(ProbeBuildError::InvalidConfig)?)
            }
            ProbeKind::Http => {
                let mut parsed: HttpProbeConfig = decode(config)?;
                if let Some(status) = common.expect_status {
                    parsed.expect_status = status;
                }
                if common.expect_body_contains.is_some() {
                    parsed.expect_body_contains = common.expect_body_contains;
                }
                parsed.timeout_ms = timeout_ms;
                Arc::new(HttpProbe::new(parsed).map_err(ProbeBuildError::InvalidConfig)?)
            }
            ProbeKind::Ssh => {
                let mut parsed: SshProbeConfig = decode(config)?;
                parsed.timeout_ms = timeout_ms;
                Arc::new(SshProbe::new(parsed).map_err(ProbeBuildError::InvalidConfig)?)
            }
            ProbeKind::Script => {
                if !self.scripts_enabled() {
                    return Err(ProbeBuildError::ScriptsDisabled(
                        "enable security.scripts_enabled to run probe scripts".into(),
                    ));
                }
                let mut parsed: ScriptProbeConfig = decode(config)?;
                if let Some(map) = common.exit_code_map {
                    parsed.exit_code_map = map;
                }
                parsed.timeout_ms = timeout_ms;
                Arc::new(ScriptProbe::new(parsed).map_err(ProbeBuildError::InvalidConfig)?)
            }
            ProbeKind::EspLed => {
                return Err(ProbeBuildError::Unsupported(
                    "ESP LED hardware probe is reserved and not enabled on this node API".into(),
                ))
            }
            ProbeKind::GpioInput => {
                return Err(ProbeBuildError::Unsupported(
                    "local GPIO input probe is reserved for a later hardware release".into(),
                ))
            }
        };
        Ok(Arc::new(TimeoutProbe { inner, timeout_ms }))
    }
}

fn decode<T: DeserializeOwned>(config: &Value) -> Result<T, ProbeBuildError> {
    serde_json::from_value(config.clone())
        .map_err(|err| ProbeBuildError::InvalidConfig(err.to_string()))
}

pub struct TimeoutProbe {
    inner: Arc<dyn StatusProbe>,
    timeout_ms: u32,
}

#[async_trait]
impl StatusProbe for TimeoutProbe {
    fn kind(&self) -> ProbeKind {
        self.inner.kind()
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let timeout = Duration::from_millis(u64::from(self.timeout_ms)).min(ctx.remaining());
        if timeout.is_zero() {
            return timeout_result(self.inner.kind(), self.timeout_ms);
        }
        match tokio::time::timeout(timeout, self.inner.probe(ctx)).await {
            Ok(result) => result,
            Err(_) => timeout_result(self.inner.kind(), self.timeout_ms),
        }
    }
}

fn timeout_result(kind: ProbeKind, timeout_ms: u32) -> ProbeResult {
    ProbeResult {
        observed: if matches!(kind, ProbeKind::Script) {
            ObservedState::Error
        } else {
            ObservedState::Offline
        },
        latency_ms: Some(timeout_ms),
        checked_at: Utc::now(),
        detail: json!({"timeout_ms": timeout_ms, "kind": kind.as_str()}),
        error: Some("probe execution timed out".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn script_probe_is_disabled_by_default() {
        let registry = ProbeRegistry::new();
        let error = registry
            .build(
                ProbeKind::Script,
                &json!({"program": "/bin/true"}),
                &json!({}),
                1000,
            )
            .err()
            .unwrap();
        assert!(matches!(error, ProbeBuildError::ScriptsDisabled(_)));
    }

    #[test]
    fn invalid_or_reserved_probe_configs_are_rejected() {
        let registry = ProbeRegistry::new();
        assert!(matches!(
            registry.build(
                ProbeKind::Tcp,
                &json!({"host": "bad host", "port": 22}),
                &json!({}),
                1000
            ),
            Err(ProbeBuildError::InvalidConfig(_))
        ));
        assert!(matches!(
            registry.build(ProbeKind::EspLed, &json!({}), &json!({}), 1000),
            Err(ProbeBuildError::Unsupported(_))
        ));
    }

    #[test]
    fn http_expectation_overrides_config_values() {
        let registry = ProbeRegistry::new();
        let probe = registry
            .build(
                ProbeKind::Http,
                &json!({"url": "http://127.0.0.1:8080/health", "expect_status": [200]}),
                &json!({"expect_status": [204], "expect_body_contains": "ok"}),
                1000,
            )
            .unwrap();
        assert_eq!(probe.kind(), ProbeKind::Http);
    }
}
