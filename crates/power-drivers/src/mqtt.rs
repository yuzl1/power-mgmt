use std::time::Duration;

use power_core::{
    DriverCaps, DriverError, DriverKind, MqttConfig, PowerCommand, PowerContext, PowerDriver,
    PowerOutcome, SelfTestReport,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

#[derive(Clone)]
pub struct MqttDriver {
    config: MqttConfig,
}

impl MqttDriver {
    pub fn new(config: MqttConfig) -> Self {
        Self { config }
    }

    fn host_port(&self) -> Result<(String, u16), DriverError> {
        let parsed = Url::parse(&self.config.broker)
            .map_err(|_| DriverError::InvalidConfig("invalid MQTT broker URL".into()))?;
        let host = match parsed.host() {
            Some(url::Host::Domain(host)) => host.to_string(),
            Some(url::Host::Ipv4(ip)) => ip.to_string(),
            Some(url::Host::Ipv6(ip)) => ip.to_string(),
            None => return Err(DriverError::InvalidConfig("MQTT broker has no host".into())),
        };
        Ok((host, parsed.port().unwrap_or(self.config.port)))
    }
}

fn push_utf8(buffer: &mut Vec<u8>, value: &[u8]) -> Result<(), DriverError> {
    let len = u16::try_from(value.len())
        .map_err(|_| DriverError::InvalidConfig("MQTT field is too long".into()))?;
    buffer.extend_from_slice(&len.to_be_bytes());
    buffer.extend_from_slice(value);
    Ok(())
}

fn push_remaining_length(buffer: &mut Vec<u8>, mut len: usize) {
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        buffer.push(byte);
        if len == 0 {
            break;
        }
    }
}

fn packet(packet_type_flags: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![packet_type_flags];
    push_remaining_length(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

async fn read_packet(
    stream: &mut TcpStream,
    timeout: Duration,
) -> Result<(u8, Vec<u8>), DriverError> {
    tokio::time::timeout(timeout, async {
        let header = stream
            .read_u8()
            .await
            .map_err(|err| DriverError::Remote(format!("read MQTT header: {err}")))?;
        let mut remaining = 0usize;
        let mut multiplier = 1usize;
        for _ in 0..4 {
            let byte = stream
                .read_u8()
                .await
                .map_err(|err| DriverError::Remote(format!("read MQTT length: {err}")))?;
            remaining += usize::from(byte & 0x7F) * multiplier;
            if byte & 0x80 == 0 {
                break;
            }
            multiplier *= 128;
        }
        if remaining > 64 * 1024 {
            return Err(DriverError::Remote(
                "MQTT response exceeded size limit".into(),
            ));
        }
        let mut body = vec![0u8; remaining];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|err| DriverError::Remote(format!("read MQTT body: {err}")))?;
        Ok((header, body))
    })
    .await
    .map_err(|_| DriverError::Timeout(timeout))?
}

#[async_trait::async_trait]
impl PowerDriver for MqttDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Mqtt
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 1,
            max_pulse_ms: 0,
            supports_hold: false,
            supports_reset: false,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        _cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError> {
        let (host, port) = self.host_port()?;
        let timeout = ctx.remaining().max(Duration::from_millis(100));
        let mut stream = tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| DriverError::Timeout(timeout))?
            .map_err(|err| DriverError::Remote(format!("connect MQTT broker: {err}")))?;
        let _ = stream.set_nodelay(true);

        let client_id = format!("powerd-{}", uuid::Uuid::new_v4().simple());
        let mut body = Vec::new();
        push_utf8(&mut body, b"MQTT")?;
        body.push(4);
        let password = match &self.config.password_secret_id {
            Some(secret_id) => Some(ctx.secrets.resolve(secret_id).await?.as_text()?.to_string()),
            None => None,
        };
        let mut flags = 0x02u8;
        if self.config.username.is_some() {
            flags |= 0x80;
        }
        if password.is_some() {
            flags |= 0x40;
        }
        body.push(flags);
        body.extend_from_slice(&15u16.to_be_bytes());
        push_utf8(&mut body, client_id.as_bytes())?;
        if let Some(username) = &self.config.username {
            push_utf8(&mut body, username.as_bytes())?;
        }
        if let Some(password) = &password {
            push_utf8(&mut body, password.as_bytes())?;
        }
        stream
            .write_all(&packet(0x10, &body))
            .await
            .map_err(|err| DriverError::Remote(format!("send MQTT CONNECT: {err}")))?;
        let (header, connack) = read_packet(&mut stream, timeout).await?;
        if header >> 4 != 2 || connack.len() != 2 || connack[1] != 0 {
            return Err(DriverError::Remote(format!(
                "MQTT broker rejected connection (code {})",
                connack.get(1).copied().unwrap_or(255)
            )));
        }

        let payload = if self.config.payload.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(&self.config.payload)
                .map_err(|err| DriverError::InvalidConfig(err.to_string()))?
        };
        let mut publish = Vec::new();
        push_utf8(&mut publish, self.config.topic.as_bytes())?;
        if self.config.qos == 1 {
            publish.extend_from_slice(&1u16.to_be_bytes());
        }
        publish.extend_from_slice(&payload);
        let flags = 0x30 | (self.config.qos << 1) | u8::from(self.config.retain);
        stream
            .write_all(&packet(flags, &publish))
            .await
            .map_err(|err| DriverError::Remote(format!("send MQTT PUBLISH: {err}")))?;
        if self.config.qos == 1 {
            let (ack_header, ack) = read_packet(&mut stream, timeout).await?;
            if ack_header >> 4 != 4 || ack.len() < 2 || ack[..2] != [0, 1] {
                return Err(DriverError::Remote(
                    "MQTT broker did not acknowledge PUBLISH".into(),
                ));
            }
        } else {
            let _ = tokio::time::timeout(Duration::from_millis(50), stream.flush()).await;
        }
        let _ = stream.write_all(&[0xE0, 0x00]).await;
        Ok(PowerOutcome {
            driver: DriverKind::Mqtt,
            channel: None,
            effective_ms: None,
            detail: json!({
                "broker": self.config.broker,
                "topic": self.config.topic,
                "qos": self.config.qos,
                "retain": self.config.retain,
                "payload_bytes": payload.len()
            }),
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        self.config.validate()?;
        if let Some(secret_id) = &self.config.password_secret_id {
            let _ = ctx.secrets.resolve(secret_id).await?.as_text()?;
        }
        let (host, port) = self.host_port()?;
        let timeout = ctx.remaining().max(Duration::from_millis(100));
        let _ = tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| DriverError::Timeout(timeout))?
            .map_err(|err| DriverError::Remote(format!("connect MQTT broker: {err}")))?;
        Ok(SelfTestReport {
            ok: true,
            detail: json!({"broker": self.config.broker, "message": "TCP connection to broker succeeded"}),
        })
    }
}
