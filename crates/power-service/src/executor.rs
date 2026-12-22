use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use power_core::{
    DriverError, DriverKind, Esp32c3Config, LocalGpioConfig, LocalHidRelayConfig,
    LocalSerialRelayConfig, PowerAction, PowerCommand, PowerContext, SelfTestReport,
};
use power_drivers::DriverFactory;
use power_store::models::{now_iso, Device, DeviceActionWithSteps, NewOperationLog, OperationLog};
use power_store::{Store, StoreError};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::directory::StoreNodeDirectory;
use crate::error::ServiceError;
use crate::events::ServiceEvent;
use crate::snapshot::RuntimeSettings;

const MAX_STEP_OUTPUT_CHARS: usize = 4096;

#[derive(Debug, Clone)]
pub struct ExecuteActionRequest {
    pub device_id: String,
    pub action: PowerAction,
    pub trigger_source: String,
    pub actor_user_id: Option<i64>,
    pub request_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub client_ip: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct StepRecord {
    seq: usize,
    driver: String,
    command: String,
    status: String,
    effective_ms: Option<u32>,
    detail: Value,
    error: Option<String>,
}

struct PreparedStep {
    seq: usize,
    driver: DriverKind,
    config: Value,
    wait_after_ms: i64,
    timeout_ms: i64,
    continue_on_error: bool,
    channel_key: Option<String>,
}

struct StepRunResult {
    records: Vec<StepRecord>,
    output: String,
    error: Option<String>,
    timed_out: bool,
}

fn channel_key(kind: DriverKind, config: &Value) -> Option<String> {
    match kind {
        DriverKind::LocalGpio => serde_json::from_value::<LocalGpioConfig>(config.clone())
            .ok()
            .map(|cfg| format!("local_gpio:{}:{}", cfg.gpiochip, cfg.line)),
        DriverKind::LocalSerialRelay => {
            serde_json::from_value::<LocalSerialRelayConfig>(config.clone())
                .ok()
                .map(|cfg| format!("serial:{}:{}", cfg.port, cfg.channel))
        }
        DriverKind::LocalHidRelay => serde_json::from_value::<LocalHidRelayConfig>(config.clone())
            .ok()
            .map(|cfg| {
                format!(
                    "hid:{}:{}:{}:{}",
                    cfg.vendor_id,
                    cfg.product_id,
                    cfg.serial.unwrap_or_default(),
                    cfg.channel
                )
            }),
        DriverKind::Esp32c3Node => serde_json::from_value::<Esp32c3Config>(config.clone())
            .ok()
            .map(|cfg| format!("node:{}:{}", cfg.node_id, cfg.channel)),
        _ => None,
    }
}

fn command_name(action: PowerAction, kind: DriverKind) -> String {
    if !kind.is_hardware() {
        return "execute".into();
    }
    match action {
        PowerAction::HardReset => "reset",
        PowerAction::ForcePowerOff => "hold",
        PowerAction::PowerOn | PowerAction::PowerOff | PowerAction::Restart => "pulse",
    }
    .into()
}

fn command_for(action: PowerAction, device: &Device, kind: DriverKind) -> PowerCommand {
    if !kind.is_hardware() {
        return PowerCommand::Execute;
    }
    match action {
        PowerAction::HardReset => PowerCommand::Reset {
            duration_ms: device.pulse_ms.max(0) as u32,
        },
        PowerAction::ForcePowerOff => PowerCommand::Hold {
            duration_ms: device.force_off_ms.max(0) as u32,
        },
        PowerAction::PowerOn | PowerAction::PowerOff | PowerAction::Restart => {
            PowerCommand::Pulse {
                duration_ms: device.pulse_ms.max(0) as u32,
            }
        }
    }
}

fn context_for(
    device_id: &str,
    action: PowerAction,
    request_id: &str,
    timeout: Duration,
    settings: &RuntimeSettings,
    store: &Arc<Store>,
    directory: &Arc<StoreNodeDirectory>,
) -> PowerContext {
    PowerContext {
        device_id: device_id.to_string(),
        action,
        request_id: request_id.to_string(),
        deadline: Instant::now() + timeout,
        max_pulse_ms: settings.global_max_pulse_ms,
        force_off_min_ms: power_core::MIN_FORCE_OFF_MS,
        force_off_max_ms: power_core::MAX_FORCE_OFF_MS,
        secrets: Arc::clone(store) as Arc<dyn power_core::SecretResolver>,
        nodes: Arc::clone(directory) as Arc<dyn power_core::NodeDirectory>,
    }
}

fn truncate_output(value: &str) -> String {
    value.chars().take(MAX_STEP_OUTPUT_CHARS).collect()
}

pub struct ActionExecutor {
    store: Arc<Store>,
    drivers: DriverFactory,
    directory: Arc<StoreNodeDirectory>,
    events: broadcast::Sender<ServiceEvent>,
    device_locks: DashMap<String, Arc<Mutex<()>>>,
    channel_locks: DashMap<String, Arc<Mutex<()>>>,
}

impl ActionExecutor {
    pub fn new(
        store: Arc<Store>,
        drivers: DriverFactory,
        events: broadcast::Sender<ServiceEvent>,
    ) -> Self {
        let directory = Arc::new(StoreNodeDirectory::new(Arc::clone(&store)));
        Self {
            store,
            drivers,
            directory,
            events,
            device_locks: DashMap::new(),
            channel_locks: DashMap::new(),
        }
    }

    pub fn directory(&self) -> Arc<StoreNodeDirectory> {
        Arc::clone(&self.directory)
    }

    fn device_lock(&self, device_id: &str) -> Arc<Mutex<()>> {
        self.device_locks
            .entry(device_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn channel_lock(&self, key: &str) -> Arc<Mutex<()>> {
        self.channel_locks
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn prepare_steps(
        &self,
        device: &Device,
        action: PowerAction,
        action_config: &DeviceActionWithSteps,
    ) -> Result<Vec<PreparedStep>, ServiceError> {
        if action_config.steps.is_empty() {
            return Err(ServiceError::BadRequest(format!(
                "action {} has no configured steps",
                action.as_str()
            )));
        }
        let mut prepared = Vec::with_capacity(action_config.steps.len());
        for (index, step) in action_config.steps.iter().enumerate() {
            let kind = DriverKind::from_str(&step.driver_type)
                .map_err(|err| ServiceError::BadRequest(format!("step {}: {err}", index + 1)))?;
            if kind == DriverKind::None {
                return Err(ServiceError::BadRequest(format!(
                    "step {} has driver none",
                    index + 1
                )));
            }
            let config = step.config_value();
            self.drivers
                .validate_config(kind, &config)
                .map_err(|err| ServiceError::BadRequest(format!("step {}: {err}", index + 1)))?;
            if action == PowerAction::ForcePowerOff && kind.is_hardware() {
                let duration = device.force_off_ms.max(0) as u32;
                power_core::validate_hold_pulse(
                    duration,
                    power_core::MIN_FORCE_OFF_MS,
                    power_core::MAX_FORCE_OFF_MS,
                )
                .map_err(|err| ServiceError::BadRequest(err.to_string()))?;
            }
            if step.timeout_ms < 100 || step.timeout_ms > 120_000 {
                return Err(ServiceError::BadRequest(format!(
                    "step {} timeout_ms is outside 100..=120000",
                    index + 1
                )));
            }
            if step.wait_after_ms < 0 || step.wait_after_ms > 60_000 {
                return Err(ServiceError::BadRequest(format!(
                    "step {} wait_after_ms is outside 0..=60000",
                    index + 1
                )));
            }
            prepared.push(PreparedStep {
                seq: index,
                driver: kind,
                config,
                wait_after_ms: step.wait_after_ms,
                timeout_ms: step.timeout_ms,
                continue_on_error: step.continue_on_error,
                channel_key: channel_key(kind, &step.config_value()),
            });
        }
        Ok(prepared)
    }

    fn acquire_locks(
        &self,
        device_id: &str,
        prepared: &[PreparedStep],
    ) -> Result<Vec<OwnedMutexGuard<()>>, ServiceError> {
        let device_lock = self.device_lock(device_id);
        let device_guard = device_lock.try_lock_owned().map_err(|_| {
            ServiceError::Busy(format!("device {device_id} already has a running action"))
        })?;
        let mut guards = vec![device_guard];
        let mut keys: Vec<String> = prepared
            .iter()
            .filter_map(|step| step.channel_key.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        keys.sort();
        for key in keys {
            let lock = self.channel_lock(&key);
            let guard = lock
                .try_lock_owned()
                .map_err(|_| ServiceError::Busy(format!("hardware channel {key} is busy")))?;
            guards.push(guard);
        }
        Ok(guards)
    }

    async fn run_steps(
        &self,
        device: &Device,
        action: PowerAction,
        request_id: &str,
        prepared: &[PreparedStep],
        settings: &RuntimeSettings,
        deadline: Instant,
    ) -> StepRunResult {
        let mut records = Vec::with_capacity(prepared.len());
        let mut output = String::new();
        let mut fatal_error: Option<String> = None;
        let mut timed_out = false;

        for step in prepared {
            if Instant::now() >= deadline {
                timed_out = true;
                fatal_error = Some("action timeout elapsed before next step".into());
                break;
            }
            let ctx = PowerContext {
                device_id: device.id.clone(),
                action,
                request_id: format!("{request_id}-{}", step.seq),
                deadline,
                max_pulse_ms: settings.global_max_pulse_ms,
                force_off_min_ms: power_core::MIN_FORCE_OFF_MS,
                force_off_max_ms: power_core::MAX_FORCE_OFF_MS,
                secrets: Arc::clone(&self.store) as Arc<dyn power_core::SecretResolver>,
                nodes: Arc::clone(&self.directory) as Arc<dyn power_core::NodeDirectory>,
            };
            let driver = match self.drivers.build(step.driver, &step.config, &ctx) {
                Ok(driver) => driver,
                Err(err) => {
                    let message = err.to_string();
                    records.push(StepRecord {
                        seq: step.seq,
                        driver: step.driver.as_str().into(),
                        command: command_name(action, step.driver),
                        status: "failed".into(),
                        effective_ms: None,
                        detail: json!({}),
                        error: Some(message.clone()),
                    });
                    if step.continue_on_error {
                        output.push_str(&format!(
                            "step {} failed (continued): {message}\n",
                            step.seq + 1
                        ));
                        continue;
                    }
                    fatal_error = Some(format!("step {}: {message}", step.seq + 1));
                    break;
                }
            };
            let command = command_for(action, device, step.driver);
            let remaining = deadline.saturating_duration_since(Instant::now());
            let step_limit = Duration::from_millis(step.timeout_ms.max(0) as u64);
            let limit = step_limit.min(remaining);
            let result = if limit.is_zero() {
                Err(DriverError::Timeout(Duration::ZERO))
            } else {
                tokio::time::timeout(limit, driver.execute(command, &ctx))
                    .await
                    .unwrap_or_else(|_| {
                        Err(DriverError::Timeout(Duration::from_millis(
                            step.timeout_ms as u64,
                        )))
                    })
            };

            // An ESP32 node acknowledges a scheduled pulse before the relay has
            // returned to idle. Releasing it on the success path would cancel
            // the pulse the node is still timing out. Only compensate when the
            // command timed out or failed; local drivers recover on their own
            // exit paths, while the node's watchdog owns the normal idle reset.
            if step.driver.is_hardware() && result.is_err() {
                let release_ctx = PowerContext {
                    deadline: Instant::now() + Duration::from_secs(2),
                    ..ctx.clone()
                };
                if let Err(err) = driver.release(&release_ctx).await {
                    tracing::warn!(
                        %err,
                        device_id = %device.id,
                        driver = %step.driver,
                        "error-path relay release failed"
                    );
                    output.push_str(&format!("step {} release warning: {err}\n", step.seq + 1));
                }
            }

            match result {
                Ok(outcome) => {
                    let detail = outcome.detail;
                    let effective_ms = outcome.effective_ms;
                    let rendered =
                        truncate_output(&serde_json::to_string(&detail).unwrap_or_default());
                    records.push(StepRecord {
                        seq: step.seq,
                        driver: step.driver.as_str().into(),
                        command: command_name(action, step.driver),
                        status: "success".into(),
                        effective_ms,
                        detail,
                        error: None,
                    });
                    output.push_str(&format!(
                        "step {} {} {}: {}\n",
                        step.seq + 1,
                        step.driver,
                        if effective_ms.is_some() {
                            "ok"
                        } else {
                            "completed"
                        },
                        rendered
                    ));
                }
                Err(err) => {
                    let is_timeout = matches!(err, DriverError::Timeout(_));
                    if is_timeout {
                        timed_out = Instant::now() >= deadline
                            || matches!(err, DriverError::Timeout(d) if d == step_limit);
                    }
                    let message = err.to_string();
                    records.push(StepRecord {
                        seq: step.seq,
                        driver: step.driver.as_str().into(),
                        command: command_name(action, step.driver),
                        status: if is_timeout { "timeout" } else { "failed" }.into(),
                        effective_ms: None,
                        detail: json!({}),
                        error: Some(message.clone()),
                    });
                    if step.continue_on_error {
                        output.push_str(&format!(
                            "step {} failed (continued): {message}\n",
                            step.seq + 1
                        ));
                    } else {
                        fatal_error = Some(format!("step {}: {message}", step.seq + 1));
                        break;
                    }
                }
            }

            if step.wait_after_ms > 0 {
                let wait = Duration::from_millis(step.wait_after_ms as u64);
                if Instant::now() + wait > deadline {
                    timed_out = true;
                    fatal_error = Some("action timeout elapsed during wait_after_ms".into());
                    break;
                }
                tokio::time::sleep(wait).await;
            }
        }

        StepRunResult {
            records,
            output,
            error: fatal_error,
            timed_out,
        }
    }

    pub async fn execute(
        &self,
        request: ExecuteActionRequest,
    ) -> Result<OperationLog, ServiceError> {
        if let Some(key) = &request.idempotency_key {
            if let Some(existing) = self.store.find_log_by_idempotency(key).await? {
                return Ok(existing);
            }
        }
        let device = self.store.get_device(&request.device_id).await?;
        if !device.enabled {
            return Err(ServiceError::Conflict(format!(
                "device {} is disabled",
                device.name
            )));
        }
        let action_row = self
            .store
            .get_device_action(&device.id, request.action.as_str())
            .await?
            .ok_or_else(|| {
                ServiceError::BadRequest(format!(
                    "action {} is not configured for device {}",
                    request.action, device.name
                ))
            })?;
        if !action_row.action.enabled {
            return Err(ServiceError::Conflict(format!(
                "action {} is disabled for device {}",
                request.action, device.name
            )));
        }
        if action_row.action.timeout_ms < 100 || action_row.action.timeout_ms > 120_000 {
            return Err(ServiceError::BadRequest(
                "action timeout_ms is outside 100..=120000".into(),
            ));
        }

        let settings = crate::snapshot::load_runtime_settings(&self.store).await?;
        let prepared = self.prepare_steps(&device, request.action, &action_row)?;
        let guards = self.acquire_locks(&device.id, &prepared)?;
        let request_id = request
            .request_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let log = match self
            .store
            .create_log(&NewOperationLog {
                device_id: Some(device.id.clone()),
                node_id: device.power_node_id.clone(),
                action: request.action.as_str().into(),
                trigger_source: request.trigger_source.clone(),
                actor_user_id: request.actor_user_id,
                request_id: Some(request_id.clone()),
                idempotency_key: request.idempotency_key.clone(),
                client_ip: request.client_ip.clone(),
                start_time: now_iso(),
                status: "running".into(),
                detail: json!({
                    "device_name": device.name,
                    "reason": request.reason,
                    "steps": prepared.iter().map(|step| json!({
                        "seq": step.seq,
                        "driver": step.driver.as_str(),
                        "timeout_ms": step.timeout_ms,
                        "wait_after_ms": step.wait_after_ms,
                        "continue_on_error": step.continue_on_error
                    })).collect::<Vec<_>>()
                })
                .to_string(),
            })
            .await
        {
            Ok(log) => log,
            Err(StoreError::Conflict(message)) => {
                if let Some(key) = &request.idempotency_key {
                    if let Some(existing) = self.store.find_log_by_idempotency(key).await? {
                        return Ok(existing);
                    }
                }
                return Err(ServiceError::Conflict(message));
            }
            Err(err) => return Err(err.into()),
        };

        let _ = self
            .store
            .update_device_status(
                &device.id,
                power_core::DeviceStatus::Transitioning,
                &json!({"current_action": request.action.as_str(), "log_id": log.id}),
                &now_iso(),
                false,
            )
            .await;
        let _ = self.events.send(ServiceEvent::DeviceStatus {
            device_id: device.id.clone(),
            status: power_core::DeviceStatus::Transitioning.as_str().into(),
            detail: json!({"current_action": request.action.as_str(), "log_id": log.id}),
            checked_at: now_iso(),
        });
        let _ = self.events.send(ServiceEvent::LogAppended {
            log_id: log.id,
            device_id: Some(device.id.clone()),
            node_id: device.power_node_id.clone(),
            action: request.action.as_str().into(),
            status: "running".into(),
        });

        let store = Arc::clone(&self.store);
        let drivers = self.drivers.clone();
        let directory = Arc::clone(&self.directory);
        let events = self.events.clone();
        let task_device = device.clone();
        let action = request.action;
        let log_id = log.id;
        tokio::spawn(async move {
            let _guards = guards;
            let executor = ActionExecutor {
                store: Arc::clone(&store),
                drivers,
                directory,
                events: events.clone(),
                device_locks: DashMap::new(),
                channel_locks: DashMap::new(),
            };
            let deadline =
                Instant::now() + Duration::from_millis(action_row.action.timeout_ms as u64);
            let run = executor
                .run_steps(
                    &task_device,
                    action,
                    &request_id,
                    &prepared,
                    &settings,
                    deadline,
                )
                .await;
            let status = if run.timed_out {
                "timeout"
            } else if run.error.is_some() {
                "failed"
            } else {
                "success"
            };
            let detail = json!({
                "steps": run.records,
                "timed_out": run.timed_out,
                "device_name": task_device.name,
            });
            if let Err(err) = store
                .finish_log(
                    log_id,
                    status,
                    &now_iso(),
                    &run.output,
                    run.error.as_deref(),
                    &detail,
                )
                .await
            {
                tracing::error!(%err, log_id, "failed to finish operation log");
            }
            let _ = events.send(ServiceEvent::LogAppended {
                log_id,
                device_id: Some(task_device.id.clone()),
                node_id: task_device.power_node_id.clone(),
                action: action.as_str().into(),
                status: status.into(),
            });
            let _ = events.send(ServiceEvent::DeviceAction {
                device_id: task_device.id.clone(),
                action: action.as_str().into(),
                log_id,
                status: status.into(),
                error: run.error,
            });
            tracing::info!(
                log_id,
                device_id = %task_device.id,
                action = %action,
                status,
                "power action finished"
            );
        });

        Ok(log)
    }

    pub async fn self_test_driver(
        &self,
        device_id: &str,
        kind: DriverKind,
        config: &Value,
    ) -> Result<SelfTestReport, ServiceError> {
        let settings = crate::snapshot::load_runtime_settings(&self.store).await?;
        let ctx = context_for(
            device_id,
            PowerAction::PowerOn,
            &Uuid::new_v4().to_string(),
            Duration::from_secs(10),
            &settings,
            &self.store,
            &self.directory,
        );
        let driver = self.drivers.build(kind, config, &ctx)?;
        driver.self_test(&ctx).await.map_err(ServiceError::from)
    }

    pub async fn test_node_channel(
        &self,
        node_id: &str,
        channel_number: i64,
        duration_ms: u32,
    ) -> Result<power_core::PowerOutcome, ServiceError> {
        let node = self.store.get_node(node_id).await?;
        if !node.enabled {
            return Err(ServiceError::Conflict(format!(
                "node {} is disabled",
                node.name
            )));
        }
        let channel = self
            .store
            .list_node_channels(node_id)
            .await?
            .into_iter()
            .find(|item| item.channel == channel_number)
            .ok_or_else(|| {
                ServiceError::NotFound(format!("node {node_id} channel {channel_number}"))
            })?;
        let settings = crate::snapshot::load_runtime_settings(&self.store).await?;
        let limit = settings
            .global_max_pulse_ms
            .min(node.max_pulse_ms.max(0) as u32)
            .min(channel.max_pulse_ms.max(0) as u32);
        if duration_ms < power_core::MIN_PULSE_MS || duration_ms > limit {
            return Err(ServiceError::BadRequest(format!(
                "test pulse must be between {} and {limit} ms",
                power_core::MIN_PULSE_MS
            )));
        }
        let config = json!({
            "node_id": node.id,
            "channel": channel.channel,
            "active_level": channel.active_level,
            "idle_level": channel.idle_level,
            "pulse_ms": duration_ms,
            "max_pulse_ms": limit,
        });
        let ctx = context_for(
            &format!("node:{node_id}:channel:{channel_number}"),
            PowerAction::PowerOn,
            &Uuid::new_v4().to_string(),
            Duration::from_secs(10),
            &settings,
            &self.store,
            &self.directory,
        );
        let key = format!("node:{}:{}", node.id, channel.channel);
        let lock = self.channel_lock(&key);
        let _guard = lock
            .try_lock_owned()
            .map_err(|_| ServiceError::Busy(format!("hardware channel {key} is busy")))?;
        let driver = self.drivers.build(DriverKind::Esp32c3Node, &config, &ctx)?;
        let result = driver
            .execute(PowerCommand::Pulse { duration_ms }, &ctx)
            .await;
        if result.is_err() {
            let _ = driver.release(&ctx).await;
        }
        result.map_err(ServiceError::from)
    }

    pub async fn release_all_hardware(&self) {
        let settings = crate::snapshot::load_runtime_settings(&self.store)
            .await
            .unwrap_or_default();
        let actions = match self.store.list_all_device_actions().await {
            Ok(actions) => actions,
            Err(err) => {
                tracing::error!(%err, "could not enumerate actions for relay release");
                return;
            }
        };
        let mut seen = HashSet::new();
        for action in actions {
            for step in action.steps {
                let Ok(kind) = DriverKind::from_str(&step.driver_type) else {
                    continue;
                };
                if !kind.is_hardware() {
                    continue;
                }
                let config = step.config_value();
                let key = format!("{kind}:{config}");
                if !seen.insert(key) {
                    continue;
                }
                let ctx = context_for(
                    &action.action.device_id,
                    PowerAction::PowerOn,
                    "shutdown-release",
                    Duration::from_secs(2),
                    &settings,
                    &self.store,
                    &self.directory,
                );
                match self.drivers.build(kind, &config, &ctx) {
                    Ok(driver) => {
                        if let Err(err) = driver.release(&ctx).await {
                            tracing::warn!(%err, driver = %kind, "shutdown relay release failed");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, driver = %kind, "could not build driver for shutdown release");
                    }
                }
            }
        }
    }
}
