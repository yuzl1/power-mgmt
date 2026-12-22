use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ServiceEvent {
    DeviceStatus {
        device_id: String,
        status: String,
        detail: Value,
        checked_at: String,
    },
    DeviceAction {
        device_id: String,
        action: String,
        log_id: i64,
        status: String,
        error: Option<String>,
    },
    NodeStatus {
        node_id: String,
        online: bool,
        firmware_version: Option<String>,
        ip_address: Option<String>,
        mac_address: Option<String>,
        rssi: Option<i64>,
        channels: Value,
        ports: Value,
    },
    LogAppended {
        log_id: i64,
        device_id: Option<String>,
        node_id: Option<String>,
        action: String,
        status: String,
    },
}

pub fn event_channel() -> (
    broadcast::Sender<ServiceEvent>,
    broadcast::Receiver<ServiceEvent>,
) {
    broadcast::channel(256)
}
