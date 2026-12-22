use std::time::Duration;

use power_core::{
    effective_short_pulse,
    node_protocol::{
        generate_nonce, now_ms, sign_node_request, ForceOffRequest, NodeReply, NodeStatusResponse,
        PulseRequest, ReleaseRequest, ResetPulseRequest, HEADER_NODE_ID, HEADER_NONCE,
        HEADER_SIGNATURE, HEADER_TIMESTAMP,
    },
    validate_hold_pulse, DriverCaps, DriverError, DriverKind, Esp32c3Config, NodeEndpoint,
    PowerCommand, PowerContext, PowerDriver, PowerOutcome, SelfTestReport, MAX_FORCE_OFF_MS,
    MIN_FORCE_OFF_MS,
};
use reqwest::{Client, Method, Response};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;

const MAX_NODE_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct Esp32NodeDriver {
    config: Esp32c3Config,
}

impl Esp32NodeDriver {
    pub fn new(config: Esp32c3Config) -> Self {
        Self { config }
    }

    fn client(endpoint: &NodeEndpoint, timeout: Duration) -> Result<Client, DriverError> {
        if endpoint.tls_fingerprint.is_some() {
            return Err(DriverError::Unsupported(
                "TLS certificate fingerprint pinning is not available in this build".into(),
            ));
        }
        Client::builder()
            .timeout(timeout.max(Duration::from_millis(100)))
            .danger_accept_invalid_certs(!endpoint.tls_verify)
            .build()
            .map_err(|err| DriverError::InvalidConfig(format!("HTTP client: {err}")))
    }

    async fn endpoint(&self, ctx: &PowerContext) -> Result<NodeEndpoint, DriverError> {
        let endpoint = ctx.nodes.endpoint(&self.config.node_id).await?;
        let channel = endpoint
            .channels
            .iter()
            .find(|channel| channel.channel == self.config.channel)
            .ok_or(DriverError::ChannelNotFound(self.config.channel))?;
        if channel.active_level != self.config.active_level
            || channel.idle_level != self.config.idle_level
        {
            return Err(DriverError::ConfigMismatch(format!(
                "node channel {} levels ({}/{}) differ from step config ({}/{})",
                self.config.channel,
                channel.active_level,
                channel.idle_level,
                self.config.active_level,
                self.config.idle_level
            )));
        }
        Ok(endpoint)
    }

    async fn send_signed<B: Serialize, R: DeserializeOwned>(
        &self,
        ctx: &PowerContext,
        endpoint: &NodeEndpoint,
        method: Method,
        path: &str,
        body: Option<&B>,
        force: bool,
    ) -> Result<R, DriverError> {
        let token = if force {
            endpoint
                .force_token
                .as_deref()
                .ok_or_else(|| DriverError::Secret("node force token is not configured".into()))?
        } else {
            endpoint.token.as_str()
        };
        let body_bytes = match body {
            Some(value) => serde_json::to_vec(value).map_err(|err| {
                DriverError::InvalidConfig(format!("serialize node request: {err}"))
            })?,
            None => Vec::new(),
        };
        let timestamp = now_ms();
        let nonce = generate_nonce();
        let signature =
            sign_node_request(token, method.as_str(), path, timestamp, &nonce, &body_bytes);
        let client = Self::client(endpoint, ctx.remaining())?;
        let mut request = client
            .request(
                method,
                format!("{}{}", endpoint.base_url.trim_end_matches('/'), path),
            )
            .header(HEADER_NODE_ID, &endpoint.id)
            .header(HEADER_TIMESTAMP, timestamp.to_string())
            .header(HEADER_NONCE, nonce)
            .header(HEADER_SIGNATURE, signature);
        if !body_bytes.is_empty() {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body_bytes);
        }
        let response = request.send().await.map_err(|err| {
            if err.is_timeout() {
                DriverError::Timeout(ctx.remaining())
            } else {
                DriverError::Remote(format!("request to node failed: {err}"))
            }
        })?;
        let status = response.status();
        let bytes = read_limited(response, MAX_NODE_RESPONSE_BYTES).await?;
        if status.as_u16() == 423 || status.as_u16() == 409 {
            return Err(DriverError::Busy(format!(
                "node rejected command as busy: {}",
                String::from_utf8_lossy(&bytes)
            )));
        }
        if !status.is_success() {
            return Err(DriverError::Remote(format!(
                "node returned HTTP {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&bytes)
            )));
        }
        serde_json::from_slice(&bytes)
            .map_err(|err| DriverError::Remote(format!("invalid JSON response from node: {err}")))
    }

    async fn best_effort_release(&self, ctx: &PowerContext, endpoint: &NodeEndpoint) {
        let body = ReleaseRequest {
            channel: self.config.channel,
        };
        if let Err(err) = self
            .send_signed::<_, NodeReply>(
                ctx,
                endpoint,
                Method::POST,
                "/relay/release",
                Some(&body),
                false,
            )
            .await
        {
            tracing::warn!(%err, node_id = %endpoint.id, "best-effort node relay release failed");
        }
    }
}

async fn read_limited(mut response: Response, limit: usize) -> Result<Vec<u8>, DriverError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| DriverError::Remote(format!("read node response: {err}")))?
    {
        if body.len() + chunk.len() > limit {
            return Err(DriverError::Remote(
                "node response exceeded size limit".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[async_trait::async_trait]
impl PowerDriver for Esp32NodeDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Esp32c3Node
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 1,
            max_pulse_ms: self.config.max_pulse_ms,
            supports_hold: true,
            supports_reset: true,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError> {
        let endpoint = self.endpoint(ctx).await?;
        let channel = endpoint
            .channels
            .iter()
            .find(|channel| channel.channel == self.config.channel)
            .ok_or(DriverError::ChannelNotFound(self.config.channel))?;

        let (path, body, expected_ms, hold) = match cmd {
            PowerCommand::Pulse { duration_ms } => {
                let ms = effective_short_pulse(
                    Some(duration_ms),
                    self.config.pulse_ms,
                    self.config.max_pulse_ms,
                    ctx.max_pulse_ms,
                    Some(endpoint.max_pulse_ms),
                    Some(channel.max_pulse_ms),
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?;
                (
                    "/power/pulse",
                    serde_json::to_value(PulseRequest {
                        channel: self.config.channel,
                        duration_ms: ms,
                        active_level: self.config.active_level,
                        request_id: ctx.request_id.clone(),
                    })
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                    ms,
                    false,
                )
            }
            PowerCommand::Reset { duration_ms } => {
                let ms = effective_short_pulse(
                    Some(duration_ms),
                    self.config.pulse_ms,
                    self.config.max_pulse_ms,
                    ctx.max_pulse_ms,
                    Some(endpoint.max_pulse_ms),
                    Some(channel.max_pulse_ms),
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?;
                (
                    "/reset/pulse",
                    serde_json::to_value(ResetPulseRequest {
                        channel: self.config.channel,
                        duration_ms: ms,
                        request_id: ctx.request_id.clone(),
                    })
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                    ms,
                    false,
                )
            }
            PowerCommand::Hold { duration_ms } => {
                let ms = validate_hold_pulse(
                    duration_ms,
                    ctx.force_off_min_ms.max(MIN_FORCE_OFF_MS),
                    ctx.force_off_max_ms.min(MAX_FORCE_OFF_MS),
                )
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?;
                (
                    "/force-off",
                    serde_json::to_value(ForceOffRequest {
                        channel: self.config.channel,
                        duration_ms: ms,
                        request_id: ctx.request_id.clone(),
                    })
                    .map_err(|err| DriverError::InvalidConfig(err.to_string()))?,
                    ms,
                    true,
                )
            }
            PowerCommand::Execute => {
                return Err(DriverError::Unsupported(
                    "ESP32 node driver only supports pulse, reset and hold commands".into(),
                ))
            }
        };
        // Keep force-off on its dedicated token/permission path.
        let force_path = matches!(cmd, PowerCommand::Hold { .. });
        let reply: NodeReply = self
            .send_signed(ctx, &endpoint, Method::POST, path, Some(&body), force_path)
            .await?;
        if !reply.ok {
            return Err(DriverError::Remote(
                reply
                    .error
                    .unwrap_or_else(|| "node rejected the command".into()),
            ));
        }
        if reply.request_id.as_deref() != Some(ctx.request_id.as_str()) {
            self.best_effort_release(ctx, &endpoint).await;
            return Err(DriverError::Remote(
                "node response request_id does not match request".into(),
            ));
        }
        if reply.channel != Some(self.config.channel) {
            self.best_effort_release(ctx, &endpoint).await;
            return Err(DriverError::ConfigMismatch(
                "node response channel does not match request".into(),
            ));
        }
        let applied = reply
            .applied_ms
            .ok_or_else(|| DriverError::Remote("node response omitted applied_ms".into()))?;
        let valid_ms = if hold {
            (MIN_FORCE_OFF_MS..=MAX_FORCE_OFF_MS).contains(&applied) && applied <= expected_ms
        } else {
            applied >= power_core::MIN_PULSE_MS && applied <= expected_ms
        };
        if !valid_ms {
            self.best_effort_release(ctx, &endpoint).await;
            return Err(DriverError::ConfigMismatch(format!(
                "node applied {applied}ms outside the allowed bound (requested {expected_ms}ms)"
            )));
        }
        Ok(PowerOutcome {
            driver: DriverKind::Esp32c3Node,
            channel: Some(self.config.channel),
            effective_ms: Some(applied),
            detail: json!({
                "node_id": endpoint.id,
                "path": path,
                "scheduled": reply.scheduled,
                "busy_until_ms": reply.busy_until_ms,
                "requested_ms": expected_ms,
                "applied_ms": applied
            }),
        })
    }

    async fn release(&self, ctx: &PowerContext) -> Result<(), DriverError> {
        let endpoint = self.endpoint(ctx).await?;
        let body = ReleaseRequest {
            channel: self.config.channel,
        };
        let reply: NodeReply = self
            .send_signed(
                ctx,
                &endpoint,
                Method::POST,
                "/relay/release",
                Some(&body),
                false,
            )
            .await?;
        if !reply.ok {
            return Err(DriverError::Remote(
                reply
                    .error
                    .unwrap_or_else(|| "node failed to release relay".into()),
            ));
        }
        Ok(())
    }

    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        let endpoint = self.endpoint(ctx).await?;
        let status: NodeStatusResponse = self
            .send_signed::<(), _>(ctx, &endpoint, Method::GET, "/status", None, false)
            .await?;
        if !status.ok {
            return Ok(SelfTestReport {
                ok: false,
                detail: json!({"error": "node status returned ok=false"}),
            });
        }
        let channel = status
            .channels
            .iter()
            .find(|channel| channel.channel == self.config.channel)
            .ok_or(DriverError::ChannelNotFound(self.config.channel))?;
        let ok = !channel.fault && !channel.busy;
        Ok(SelfTestReport {
            ok,
            detail: json!({
                "node_id": status.node_id,
                "firmware": status.firmware,
                "ip": status.ip,
                "channel": channel.channel,
                "gpio": channel.gpio,
                "level": channel.level,
                "idle_level": channel.idle_level,
                "busy": channel.busy,
                "fault": channel.fault
            }),
        })
    }
}
