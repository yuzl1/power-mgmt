use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use dashmap::DashMap;
use power_core::node_protocol::{
    generate_nonce, now_ms, sign_node_request, NodeStatusResponse, HEADER_NODE_ID, HEADER_NONCE,
    HEADER_SIGNATURE, HEADER_TIMESTAMP,
};
use power_core::NodeDirectory;
use power_store::models::{now_iso, Node};
use power_store::Store;
use serde_json::json;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::directory::StoreNodeDirectory;
use crate::error::ServiceError;
use crate::events::ServiceEvent;
use crate::snapshot::RuntimeSettings;

const MAX_STATUS_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct NodeMonitor {
    store: Arc<Store>,
    directory: Arc<StoreNodeDirectory>,
    settings: Arc<ArcSwap<RuntimeSettings>>,
    events: broadcast::Sender<ServiceEvent>,
    failures: Arc<DashMap<String, u32>>,
    checked_at: Arc<DashMap<String, Instant>>,
    in_flight: Arc<DashMap<String, ()>>,
}

impl NodeMonitor {
    pub fn new(
        store: Arc<Store>,
        directory: Arc<StoreNodeDirectory>,
        settings: Arc<ArcSwap<RuntimeSettings>>,
        events: broadcast::Sender<ServiceEvent>,
    ) -> Self {
        Self {
            store,
            directory,
            settings,
            events,
            failures: Arc::new(DashMap::new()),
            checked_at: Arc::new(DashMap::new()),
            in_flight: Arc::new(DashMap::new()),
        }
    }

    async fn fetch_status(&self, node: &Node) -> Result<NodeStatusResponse, ServiceError> {
        let endpoint = self.directory.endpoint(&node.id).await?;
        if endpoint.tls_fingerprint.is_some() {
            return Err(ServiceError::BadRequest(
                "TLS certificate fingerprint pinning is not available in this build".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(
                node.heartbeat_interval_ms.clamp(1000, 10_000) as u64,
            ))
            .danger_accept_invalid_certs(!endpoint.tls_verify)
            .build()
            .map_err(|err| ServiceError::Internal(format!("build HTTP client: {err}")))?;
        let timestamp = now_ms();
        let nonce = generate_nonce();
        let signature =
            sign_node_request(&endpoint.token, "GET", "/status", timestamp, &nonce, &[]);
        let response = client
            .get(format!(
                "{}/status",
                endpoint.base_url.trim_end_matches('/')
            ))
            .header(HEADER_NODE_ID, &endpoint.id)
            .header(HEADER_TIMESTAMP, timestamp.to_string())
            .header(HEADER_NONCE, nonce)
            .header(HEADER_SIGNATURE, signature)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    ServiceError::Timeout(format!("node {} status timed out", node.id))
                } else {
                    ServiceError::Driver(power_core::DriverError::Remote(format!(
                        "node {} status request failed: {err}",
                        node.id
                    )))
                }
            })?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| ServiceError::Internal(format!("read node status: {err}")))?;
        if bytes.len() > MAX_STATUS_RESPONSE_BYTES {
            return Err(ServiceError::BadRequest(
                "node status response is too large".into(),
            ));
        }
        if !status.is_success() {
            return Err(ServiceError::Driver(power_core::DriverError::Remote(
                format!(
                    "node {} returned HTTP {}: {}",
                    node.id,
                    status.as_u16(),
                    String::from_utf8_lossy(&bytes)
                ),
            )));
        }
        let parsed: NodeStatusResponse = serde_json::from_slice(&bytes)
            .map_err(|err| ServiceError::Internal(format!("invalid node status JSON: {err}")))?;
        if !parsed.ok {
            return Err(ServiceError::Driver(power_core::DriverError::Remote(
                "node status response was not ok".into(),
            )));
        }
        if !parsed.node_id.is_empty() && parsed.node_id != node.id {
            return Err(ServiceError::Driver(
                power_core::DriverError::ConfigMismatch(format!(
                    "configured node id {} does not match device node_id {}",
                    node.id, parsed.node_id
                )),
            ));
        }
        Ok(parsed)
    }

    pub async fn check(&self, node_id: &str) -> Result<NodeStatusResponse, ServiceError> {
        let node = self.store.get_node(node_id).await?;
        if !node.enabled {
            return Err(ServiceError::Conflict(format!(
                "node {} is disabled",
                node.name
            )));
        }
        match self.fetch_status(&node).await {
            Ok(status) => {
                let now = now_iso();
                let firmware = (!status.firmware.is_empty()).then_some(status.firmware.as_str());
                let ip = (!status.ip.is_empty()).then_some(status.ip.as_str());
                let mac = (!status.mac.is_empty()).then_some(status.mac.as_str());
                let rssi = status.rssi.map(i64::from);
                let ports_json =
                    serde_json::to_string(&status.ports).unwrap_or_else(|_| "[]".into());
                let gpios_json =
                    serde_json::to_string(&status.gpios).unwrap_or_else(|_| "[]".into());
                self.store
                    .update_node_telemetry(
                        node_id,
                        true,
                        Some(&now),
                        firmware,
                        ip,
                        mac,
                        rssi,
                        &ports_json,
                        &gpios_json,
                    )
                    .await?;
                self.failures.remove(node_id);
                if !node.online
                    || firmware != node.firmware_version.as_deref()
                    || ip != node.ip_address.as_deref()
                    || mac != node.mac_address.as_deref()
                    || rssi != node.rssi
                    || ports_json != node.ports_json
                {
                    let _ = self.events.send(ServiceEvent::NodeStatus {
                        node_id: node.id.clone(),
                        online: true,
                        firmware_version: firmware.map(str::to_string),
                        ip_address: ip.map(str::to_string),
                        mac_address: mac.map(str::to_string),
                        rssi,
                        channels: json!(status.channels),
                        ports: serde_json::from_str(&ports_json).unwrap_or_else(|_| json!([])),
                    });
                }
                Ok(status)
            }
            Err(err) => {
                let failed = {
                    let mut entry = self.failures.entry(node_id.to_string()).or_insert(0);
                    *entry = entry.saturating_add(1);
                    *entry
                };
                let threshold = self.settings.load().node_offline_after_failures;
                if failed >= threshold && node.online {
                    self.store
                        .update_node_heartbeat(
                            node_id,
                            false,
                            node.last_seen.as_deref(),
                            None,
                            None,
                        )
                        .await?;
                    let _ = self.events.send(ServiceEvent::NodeStatus {
                        node_id: node.id.clone(),
                        online: false,
                        firmware_version: node.firmware_version.clone(),
                        ip_address: node.ip_address.clone(),
                        mac_address: node.mac_address.clone(),
                        rssi: node.rssi,
                        channels: json!([]),
                        ports: json!([]),
                    });
                }
                Err(err)
            }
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
                    let nodes = match self.store.list_nodes().await {
                        Ok(nodes) => nodes,
                        Err(err) => {
                            tracing::warn!(%err, "node monitor could not list nodes");
                            continue;
                        }
                    };
                    let now = Instant::now();
                    for node in nodes.into_iter().filter(|node| node.enabled) {
                        let due = self
                            .checked_at
                            .get(&node.id)
                            .map(|last| now.duration_since(*last).as_millis() as i64 >= node.heartbeat_interval_ms)
                            .unwrap_or(true);
                        if !due || self.in_flight.contains_key(&node.id) {
                            continue;
                        }
                        self.checked_at.insert(node.id.clone(), now);
                        if self.in_flight.insert(node.id.clone(), ()).is_some() {
                            continue;
                        }
                        let monitor = self.clone();
                        let id = node.id;
                        tokio::spawn(async move {
                            if let Err(err) = monitor.check(&id).await {
                                tracing::warn!(%err, node_id = %id, "node heartbeat failed");
                            }
                            monitor.in_flight.remove(&id);
                        });
                    }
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
