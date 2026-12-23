mod directory;
mod error;
mod events;
mod executor;
mod nodes;
mod probes;
mod snapshot;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use power_core::{DriverKind, ProbeResult, SelfTestReport};
use power_drivers::DriverFactory;
use power_probes::ProbeRegistry;
use power_store::models::{now_iso, OperationLog};
use power_store::Store;
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

pub use directory::StoreNodeDirectory;
pub use error::ServiceError;
pub use events::{event_channel, ServiceEvent};
pub use executor::{ActionExecutor, ExecuteActionRequest};
pub use nodes::NodeMonitor;
pub use probes::ProbeRunner;
pub use snapshot::{load_runtime_settings, RuntimeSettings};

#[derive(Clone)]
pub struct Service {
    store: Arc<Store>,
    drivers: DriverFactory,
    probe_registry: ProbeRegistry,
    settings: Arc<ArcSwap<RuntimeSettings>>,
    events: broadcast::Sender<ServiceEvent>,
    executor: Arc<ActionExecutor>,
    node_monitor: Arc<NodeMonitor>,
    probe_runner: Arc<ProbeRunner>,
    shutdown: Arc<watch::Sender<bool>>,
    background: Arc<std::sync::Mutex<Vec<JoinHandle<()>>>>,
    background_started: Arc<AtomicBool>,
}

impl Service {
    pub async fn new(store: Arc<Store>) -> Result<Self, ServiceError> {
        let drivers = DriverFactory::new(Default::default());
        let probes = ProbeRegistry::new();
        Self::from_parts(store, drivers, probes).await
    }

    pub async fn from_parts(
        store: Arc<Store>,
        drivers: DriverFactory,
        probe_registry: ProbeRegistry,
    ) -> Result<Self, ServiceError> {
        let settings = load_runtime_settings(&store).await?;
        drivers.set_runtime(settings.driver_runtime());
        probe_registry.set_scripts_enabled(settings.scripts_enabled);
        let settings = Arc::new(ArcSwap::from_pointee(settings));
        let (events, _) = event_channel();
        let executor = Arc::new(ActionExecutor::new(
            Arc::clone(&store),
            drivers.clone(),
            events.clone(),
        ));
        let directory = executor.directory();
        let node_monitor = Arc::new(NodeMonitor::new(
            Arc::clone(&store),
            Arc::clone(&directory),
            Arc::clone(&settings),
            events.clone(),
        ));
        let probe_runner = Arc::new(ProbeRunner::new(
            Arc::clone(&store),
            directory,
            probe_registry.clone(),
            Arc::clone(&settings),
            events.clone(),
        ));
        let (shutdown, _) = watch::channel(false);
        Ok(Self {
            store,
            drivers,
            probe_registry,
            settings,
            events,
            executor,
            node_monitor,
            probe_runner,
            shutdown: Arc::new(shutdown),
            background: Arc::new(std::sync::Mutex::new(Vec::new())),
            background_started: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn store(&self) -> Arc<Store> {
        Arc::clone(&self.store)
    }

    pub fn drivers(&self) -> DriverFactory {
        self.drivers.clone()
    }

    pub fn probe_registry(&self) -> ProbeRegistry {
        self.probe_registry.clone()
    }

    pub fn settings(&self) -> Arc<RuntimeSettings> {
        self.settings.load_full()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServiceEvent> {
        self.events.subscribe()
    }

    pub fn publish_event(&self, event: ServiceEvent) {
        let _ = self.events.send(event);
    }

    pub async fn reload_settings(&self) -> Result<Arc<RuntimeSettings>, ServiceError> {
        let next = load_runtime_settings(&self.store).await?;
        self.drivers.set_runtime(next.driver_runtime());
        self.probe_registry
            .set_scripts_enabled(next.scripts_enabled);
        let next = Arc::new(next);
        self.settings.store(Arc::clone(&next));
        Ok(next)
    }

    pub async fn update_settings(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<Arc<RuntimeSettings>, ServiceError> {
        self.store.set_settings(values).await?;
        self.reload_settings().await
    }

    pub async fn execute_action(
        &self,
        request: ExecuteActionRequest,
    ) -> Result<OperationLog, ServiceError> {
        let events = self.events.clone();
        let probe_runner = Arc::clone(&self.probe_runner);
        let mut receiver = events.subscribe();
        let log = self.executor.execute(request).await?;
        let log_id = log.id;
        if let Some(device_id) = log.device_id.clone() {
            tokio::spawn(async move {
                let finished = tokio::time::timeout(Duration::from_secs(130), async {
                    loop {
                        match receiver.recv().await {
                            Ok(ServiceEvent::DeviceAction {
                                log_id: event_log, ..
                            }) if event_log == log_id => {
                                break;
                            }
                            Ok(_) => {}
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })
                .await;
                if finished.is_err() {
                    tracing::warn!(log_id, "timed out waiting for action completion event");
                }
                if let Err(err) = probe_runner.refresh_after_action(&device_id).await {
                    tracing::warn!(%err, %device_id, "post-action status refresh failed");
                }
            });
        }
        Ok(log)
    }

    pub async fn test_driver(
        &self,
        device_id: &str,
        kind: DriverKind,
        config: &Value,
    ) -> Result<SelfTestReport, ServiceError> {
        self.executor
            .self_test_driver(device_id, kind, config)
            .await
    }

    pub async fn test_node_connection(
        &self,
        node_id: &str,
    ) -> Result<power_core::node_protocol::NodeStatusResponse, ServiceError> {
        self.node_monitor.check(node_id).await
    }

    pub async fn test_node_channel(
        &self,
        node_id: &str,
        channel: i64,
        duration_ms: u32,
    ) -> Result<power_core::PowerOutcome, ServiceError> {
        self.executor
            .test_node_channel(node_id, channel, duration_ms)
            .await
    }

    pub async fn test_probe(
        &self,
        device_id: &str,
        probe_id: &str,
    ) -> Result<ProbeResult, ServiceError> {
        let probe = self.store.get_probe(device_id, probe_id).await?;
        self.probe_runner.test_probe(&probe).await
    }

    pub async fn run_device_probes(
        &self,
        device_id: &str,
        persist: bool,
    ) -> Result<power_core::DeviceStatus, ServiceError> {
        self.probe_runner
            .run_device_probes(device_id, persist)
            .await
    }

    pub async fn recompute_device_status(
        &self,
        device_id: &str,
    ) -> Result<power_core::DeviceStatus, ServiceError> {
        self.probe_runner.recompute_device_status(device_id).await
    }

    pub fn probe_runner(&self) -> Arc<ProbeRunner> {
        Arc::clone(&self.probe_runner)
    }

    pub async fn start_background_tasks(&self) {
        if self.background_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.store.mark_stale_running_logs(&now_iso()).await;
        self.executor.release_all_hardware().await;
        let handle = (*self.node_monitor)
            .clone()
            .spawn(self.shutdown.subscribe());
        if let Ok(mut handles) = self.background.lock() {
            handles.push(handle);
        }
        let handle = (*self.probe_runner)
            .clone()
            .spawn(self.shutdown.subscribe());
        if let Ok(mut handles) = self.background.lock() {
            handles.push(handle);
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown.send(true);
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Ok(mut handles) = self.background.lock() {
            for handle in handles.drain(..) {
                handle.abort();
            }
        }
        self.executor.release_all_hardware().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use power_core::{DriverKind, ObservedState, ProbeKind, ProbeResult};
    use power_drivers::MockPowerDriver;
    use power_probes::MockStatusProbe;
    use power_store::models::{now_iso, Device, NewActionStep, Probe};
    use power_store::SecretCipher;
    use serde_json::json;
    use std::time::Duration;
    use uuid::Uuid;

    async fn setup() -> (Service, Arc<Store>, Arc<MockPowerDriver>) {
        let store = Arc::new(
            Store::connect_memory(SecretCipher::generate())
                .await
                .expect("in-memory store"),
        );
        let factory = DriverFactory::new(Default::default());
        let mock = Arc::new(MockPowerDriver::new(DriverKind::LocalGpio));
        factory.register_mock(DriverKind::LocalGpio, mock.clone());
        let service = Service::from_parts(store.clone(), factory, ProbeRegistry::new())
            .await
            .expect("service");
        (service, store, mock)
    }

    async fn create_device(store: &Store, name: &str) -> Device {
        let now = now_iso();
        let device = store
            .create_device(&Device {
                id: Uuid::new_v4().to_string(),
                name: name.into(),
                description: "service test".into(),
                form_factor: "desktop".into(),
                enabled: true,
                sort_order: 0,
                tags: "[]".into(),
                power_driver_type: "local_gpio".into(),
                power_node_id: None,
                power_channel: None,
                reset_driver_type: None,
                reset_node_id: None,
                reset_channel: None,
                power_local_gpiochip: None,
                power_local_line: None,
                reset_local_gpiochip: None,
                reset_local_line: None,
                pulse_ms: 150,
                active_level: 1,
                force_off_ms: 5000,
                status: "unknown".into(),
                status_aggregation: "any_online".into(),
                status_aggregation_config: "{\"threshold\":0.8}".into(),
                status_detail: "{}".into(),
                last_status_at: None,
                last_online_at: None,
                created_at: now.clone(),
                updated_at: now,
            })
            .await
            .expect("device");
        for action in ["power_on", "power_off", "restart", "force_power_off"] {
            store
                .replace_device_action(
                    &device.id,
                    action,
                    true,
                    true,
                    10_000,
                    &[NewActionStep {
                        driver_type: "local_gpio".into(),
                        config: json!({
                            "gpiochip": "/dev/gpiochip0",
                            "line": 17,
                            "active_level": 1,
                            "idle_level": 0,
                            "pulse_ms": 150,
                            "max_pulse_ms": 1000
                        }),
                        wait_after_ms: 0,
                        timeout_ms: 2000,
                        continue_on_error: false,
                    }],
                )
                .await
                .expect("action");
        }
        device
    }

    async fn wait_for_finish(store: &Store, id: i64) -> OperationLog {
        for _ in 0..200 {
            let log = store.get_log(id).await.expect("log");
            if log.status != "running" {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("action did not finish");
    }

    #[tokio::test]
    async fn action_executes_once_logs_and_blocks_concurrent_click() {
        let (service, store, mock) = setup().await;
        let device = create_device(&store, "desktop-a").await;
        mock.set_delay_ms(150);
        let first = service
            .execute_action(ExecuteActionRequest {
                device_id: device.id.clone(),
                action: power_core::PowerAction::PowerOn,
                trigger_source: "web".into(),
                actor_user_id: None,
                request_id: None,
                idempotency_key: None,
                client_ip: None,
                reason: None,
            })
            .await
            .expect("first action");
        let second = service
            .execute_action(ExecuteActionRequest {
                device_id: device.id.clone(),
                action: power_core::PowerAction::PowerOn,
                trigger_source: "web".into(),
                actor_user_id: None,
                request_id: None,
                idempotency_key: None,
                client_ip: None,
                reason: None,
            })
            .await;
        assert!(matches!(second, Err(ServiceError::Busy(_))));
        let finished = wait_for_finish(&store, first.id).await;
        assert_eq!(finished.status, "success");
        assert_eq!(mock.call_count(), 1);
        let call = mock.last_call().expect("mock call");
        assert_eq!(call.command, "pulse");
        assert_eq!(call.duration_ms, Some(150));
        assert_eq!(
            mock.release_count(),
            0,
            "successful scheduler must not release a pulse before its deadline"
        );
    }

    #[tokio::test]
    async fn idempotency_key_returns_original_log_without_second_pulse() {
        let (service, store, mock) = setup().await;
        let device = create_device(&store, "desktop-idem").await;
        let request = ExecuteActionRequest {
            device_id: device.id.clone(),
            action: power_core::PowerAction::PowerOn,
            trigger_source: "api".into(),
            actor_user_id: None,
            request_id: None,
            idempotency_key: Some("same-request".into()),
            client_ip: None,
            reason: None,
        };
        let first = service
            .execute_action(request.clone())
            .await
            .expect("first");
        let _ = wait_for_finish(&store, first.id).await;
        let second = service.execute_action(request).await.expect("second");
        assert_eq!(first.id, second.id);
        assert_eq!(mock.call_count(), 1);
    }

    #[tokio::test]
    async fn force_power_off_uses_validated_hold_command() {
        let (service, store, mock) = setup().await;
        let device = create_device(&store, "desktop-force").await;
        let log = service
            .execute_action(ExecuteActionRequest {
                device_id: device.id.clone(),
                action: power_core::PowerAction::ForcePowerOff,
                trigger_source: "web".into(),
                actor_user_id: None,
                request_id: None,
                idempotency_key: None,
                client_ip: None,
                reason: None,
            })
            .await
            .expect("force off");
        let finished = wait_for_finish(&store, log.id).await;
        assert_eq!(finished.status, "success");
        let call = mock.last_call().expect("mock call");
        assert_eq!(call.command, "hold");
        assert_eq!(call.duration_ms, Some(5000));
    }

    #[tokio::test]
    async fn probe_result_aggregates_and_updates_device_status() {
        let store = Arc::new(
            Store::connect_memory(SecretCipher::generate())
                .await
                .expect("in-memory store"),
        );
        let registry = ProbeRegistry::new();
        let mock_probe = MockStatusProbe::new(
            ProbeKind::Ping,
            ProbeResult {
                observed: ObservedState::Online,
                latency_ms: Some(3),
                checked_at: chrono::Utc::now(),
                detail: json!({"mock": true}),
                error: None,
            },
        );
        registry.register_mock(ProbeKind::Ping, Arc::new(mock_probe));
        let service = Service::from_parts(
            store.clone(),
            DriverFactory::new(Default::default()),
            registry,
        )
        .await
        .expect("service");
        let device = create_device(&store, "desktop-probe").await;
        let now = now_iso();
        store
            .create_probe(&Probe {
                id: Uuid::new_v4().to_string(),
                device_id: device.id.clone(),
                name: "ping".into(),
                kind: "ping".into(),
                enabled: true,
                config: "{\"host\":\"127.0.0.1\"}".into(),
                expect: "{}".into(),
                interval_ms: 15_000,
                timeout_ms: 1000,
                retry: 0,
                priority: 10,
                weight: 1.0,
                last_state: "unknown".into(),
                last_checked_at: None,
                last_latency_ms: None,
                last_detail: "{}".into(),
                last_error: None,
                created_at: now.clone(),
                updated_at: now,
            })
            .await
            .expect("probe");
        let status = service
            .run_device_probes(&device.id, true)
            .await
            .expect("run probes");
        assert_eq!(status, power_core::DeviceStatus::Online);
        let refreshed = store.get_device(&device.id).await.expect("device");
        assert_eq!(refreshed.status, "online");
    }
}
