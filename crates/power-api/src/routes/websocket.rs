use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use power_service::ServiceEvent;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::AppState;

#[derive(Debug, Deserialize)]
struct TicketQuery {
    ticket: Option<String>,
}

pub fn ws_route() -> Router<AppState> {
    Router::new().route("/ws", get(ws_handler))
}

async fn ws_handler(
    websocket: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(query): Query<TicketQuery>,
) -> ApiResult<Response> {
    let ticket = query
        .ticket
        .ok_or_else(|| ApiError::unauthorized("missing WebSocket ticket"))?;
    let granted = state.auth.consume_ws_ticket(&ticket).ok_or_else(|| {
        ApiError::unauthorized("invalid, expired, or already used WebSocket ticket")
    })?;
    Ok(websocket.on_upgrade(move |socket| handle_socket(socket, state, granted.username)))
}

fn event_payload(event: ServiceEvent) -> Value {
    match event {
        ServiceEvent::DeviceStatus {
            device_id,
            status,
            detail,
            checked_at,
        } => json!({
            "type": "device.status",
            "data": {
                "device_id": device_id,
                "status": status,
                "detail": detail,
                "at": checked_at,
            }
        }),
        ServiceEvent::DeviceAction {
            device_id,
            action,
            log_id,
            status,
            error,
        } => json!({
            "type": "device.action",
            "data": {
                "device_id": device_id,
                "action": action,
                "log_id": log_id,
                "status": status,
                "error": error,
            }
        }),
        ServiceEvent::NodeStatus {
            node_id,
            online,
            firmware_version,
            ip_address,
            mac_address,
            rssi,
            channels,
            ports,
        } => json!({
            "type": "node.status",
            "data": {
                "node_id": node_id,
                "online": online,
                "firmware_version": firmware_version,
                "ip_address": ip_address,
                "mac_address": mac_address,
                "rssi": rssi,
                "channels": channels,
                "ports": ports,
            }
        }),
        ServiceEvent::LogAppended {
            log_id,
            device_id,
            node_id,
            action,
            status,
        } => json!({
            "type": "log.appended",
            "data": {
                "id": log_id,
                "device_id": device_id,
                "node_id": node_id,
                "action": action,
                "status": status,
            }
        }),
    }
}

async fn handle_socket(socket: WebSocket, state: AppState, username: String) {
    let (mut sender, mut receiver) = socket.split();
    let mut events = state.service.subscribe();
    let hello = json!({
        "type": "connected",
        "data": {
            "username": username,
            "at": chrono::Utc::now().to_rfc3339(),
        }
    });
    if sender
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            event = events.recv() => {
                let payload = match event {
                    Ok(event) => event_payload(event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        json!({
                            "type": "resync",
                            "data": {"skipped": skipped}
                        })
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if sender
                    .send(Message::Text(payload.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if sender.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            _ = heartbeat.tick() => {
                let ping = json!({"type": "ping", "data": {"at": chrono::Utc::now().to_rfc3339()}});
                if sender
                    .send(Message::Text(ping.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}
