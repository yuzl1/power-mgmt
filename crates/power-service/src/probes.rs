use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use power_core::{
    aggregate_status, DeviceStatus, ObservedState, ProbeContext, ProbeObservation, ProbeResult,
};
use power_probes::ProbeRegistry;
use power_store::models::{now_iso, Device, Probe};
use power_store::Store;
use serde_json::json;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::directory::StoreNodeDirectory;
use crate::error::ServiceError;
use crate::events::ServiceEvent;
use crate::snapshot::RuntimeSettings;

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

#[derive(Clone)]
pub struct ProbeRunner {
    store: Arc<Store>,
    directory: Arc<StoreNodeDirectory>,
    registry: ProbeRegistry,
    settings: Arc<ArcSwap<RuntimeSettings>>,
    events: broadcast::Sender<ServiceEvent>,
    checked_at: Arc<DashMap<String, Instant>>,
    in_flight: Arc<DashMap<String, ()>>,
}

impl ProbeRunner {
    pub fn new(
        store: Arc<Store>,
        directory: Arc<StoreNodeDirectory>,
        registry: ProbeRegistry,
        settings: Arc<ArcSwap<RuntimeSettings>>,
        events: broadcast::Sender<ServiceEvent>,
    ) -> Self {
        Self {
            store,
            directory,
            registry,
            settings,
            events,
            checked_at: Arc::new(DashMap::new()),
            in_flight: Arc::new(DashMap::new()),
        }
    }

    async fn try_probe(&self, probe: &Probe) -> ProbeResult {
        let kind = probe.kind_enum();
        let config = probe.config_value();
        let expect = probe.expect_value();
        let built = self
            .registry
            .build(kind, &config, &expect, probe.timeout_ms.max(100) as u32);
        let inner = match built {
            Ok(inner) => inner,
            Err(err) => return ProbeResult::error(err.to_string()),
        };
        let timeout_ms = probe.timeout_ms.clamp(100, 60_000) as u32;
        let mut last = ProbeResult::unknown();
        for attempt in 0..=probe.retry.max(0) {
            let ctx = ProbeContext {
                device_id: probe.device_id.clone(),
                probe_id: probe.id.clone(),
                deadline: Instant::now() + Duration::from_millis(u64::from(timeout_ms)),
                secrets: Arc::clone(&self.store) as Arc<dyn power_core::SecretResolver>,
                nodes: Arc::clone(&self.directory) as Arc<dyn power_core::NodeDirectory>,
            };
            last = inner.probe(&ctx).await;
            if attempt < probe.retry.max(0)
                && matches!(
                    last.observed,
                    ObservedState::Offline | ObservedState::Error | ObservedState::Unknown
                )
            {
                continue;
            }
            break;
        }
        last
    }

    pub async fn test_probe(&self, probe: &Probe) -> Result<ProbeResult, ServiceError> {
        Ok(self.try_probe(probe).await)
    }

    pub async fn run_probe(
        &self,
        probe: &Probe,
        persist: bool,
    ) -> Result<ProbeResult, ServiceError> {
        let result = self.try_probe(probe).await;
        if persist {
            let checked_at = result.checked_at.to_rfc3339();
            self.store
                .update_probe_result(
                    &probe.id,
                    result.observed,
                    &checked_at,
                    result.latency_ms.map(i64::from),
                    &result.detail,
                    result.error.as_deref(),
                )
                .await?;
            let _ = self.recompute_device_status(&probe.device_id).await;
        }
        Ok(result)
    }

    pub async fn run_device_probes(
        &self,
        device_id: &str,
        persist: bool,
    ) -> Result<DeviceStatus, ServiceError> {
        let probes = self.store.list_probes(device_id).await?;
        for probe in probes.into_iter().filter(|probe| probe.enabled) {
            let _ = self.run_probe(&probe, persist).await;
        }
        if persist {
            self.recompute_device_status(device_id).await
        } else {
            let device = self.store.get_device(device_id).await?;
            Ok(device.status_enum())
        }
    }

    pub async fn recompute_device_status(
        &self,
        device_id: &str,
    ) -> Result<DeviceStatus, ServiceError> {
        self.recompute_device_status_inner(device_id, false).await
    }

    pub async fn refresh_after_action(
        &self,
        device_id: &str,
    ) -> Result<DeviceStatus, ServiceError> {
        self.recompute_device_status_inner(device_id, true).await
    }

    async fn recompute_device_status_inner(
        &self,
        device_id: &str,
        ignore_transitioning: bool,
    ) -> Result<DeviceStatus, ServiceError> {
        let device = self.store.get_device(device_id).await?;
        let settings = self.settings.load();
        if !device.enabled {
            return Ok(device.status_enum());
        }
        if !ignore_transitioning && device.status_enum() == DeviceStatus::Transitioning {
            if let Some(last_status) = device.last_status_at.as_deref().and_then(parse_time) {
                let elapsed = Utc::now()
                    .signed_duration_since(last_status)
                    .num_milliseconds();
                if elapsed >= 0 && elapsed < settings.transitioning_grace_ms as i64 {
                    return Ok(DeviceStatus::Transitioning);
                }
            }
        }
        let probes = self.store.list_probes(device_id).await?;
        let mut observations = Vec::with_capacity(probes.len());
        let mut detail_rows = Vec::with_capacity(probes.len());
        for probe in &probes {
            let observed = probe.last_observed();
            observations.push(ProbeObservation {
                probe_id: probe.id.clone(),
                kind: probe.kind_enum(),
                observed,
                priority: probe.priority,
                weight: probe.weight,
                enabled: probe.enabled,
            });
            detail_rows.push(json!({
                "probe_id": probe.id,
                "name": probe.name,
                "kind": probe.kind,
                "enabled": probe.enabled,
                "observed": observed.as_str(),
                "latency_ms": probe.last_latency_ms,
                "checked_at": probe.last_checked_at,
                "error": probe.last_error,
            }));
        }
        let status = aggregate_status(
            device.aggregation_strategy(),
            &device.aggregation_config(),
            &observations,
        );
        let detail = json!({
            "strategy": device.status_aggregation,
            "probes": detail_rows,
            "last_action": device.status_detail_value().get("current_action").cloned(),
        });
        let checked_at = now_iso();
        let previous = device.status_enum();
        self.store
            .update_device_status(
                device_id,
                status,
                &detail,
                &checked_at,
                status == DeviceStatus::Online,
            )
            .await?;
        if previous != status {
            let _ = self.events.send(ServiceEvent::DeviceStatus {
                device_id: device_id.to_string(),
                status: status.as_str().into(),
                detail: detail.clone(),
                checked_at,
            });
        }
        Ok(status)
    }

    async fn background_probe(&self, probe: Probe) {
        if let Err(err) = self.run_probe(&probe, true).await {
            tracing::warn!(%err, probe_id = %probe.id, "probe execution failed");
        }
    }

    pub async fn refresh_all(&self) {
        let probes = match self.store.list_all_probes().await {
            Ok(probes) => probes,
            Err(err) => {
                tracing::warn!(%err, "probe runner could not list probes");
                return;
            }
        };
        let devices = match self.store.list_devices().await {
            Ok(devices) => devices,
            Err(err) => {
                tracing::warn!(%err, "probe runner could not list devices");
                return;
            }
        };
        let enabled_by_id: HashMap<String, Device> = devices
            .into_iter()
            .filter(|device| device.enabled)
            .map(|device| (device.id.clone(), device))
            .collect();
        let now = Instant::now();
        for probe in probes.into_iter().filter(|probe| probe.enabled) {
            if !enabled_by_id.contains_key(&probe.device_id) {
                continue;
            }
            let due = self
                .checked_at
                .get(&probe.id)
                .map(|last| now.duration_since(*last).as_millis() as i64 >= probe.interval_ms)
                .unwrap_or(true);
            if !due || self.in_flight.contains_key(&probe.id) {
                continue;
            }
            self.checked_at.insert(probe.id.clone(), now);
            if self.in_flight.insert(probe.id.clone(), ()).is_some() {
                continue;
            }
            let runner = self.clone();
            tokio::spawn(async move {
                runner.background_probe(probe.clone()).await;
                runner.in_flight.remove(&probe.id);
            });
        }
    }

    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if *shutdown.borrow() {
                        break;
                    }
                    self.refresh_all().await;
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    }

    pub fn spawn(self, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        tokio::spawn(self.run(shutdown))
    }
}
