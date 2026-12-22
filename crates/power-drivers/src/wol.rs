use std::time::Duration;

use power_core::{
    parse_mac, DriverCaps, DriverError, DriverKind, PowerAction, PowerCommand, PowerContext,
    PowerDriver, PowerOutcome, SelfTestReport, WolConfig,
};
use serde_json::json;

#[derive(Clone)]
pub struct WolDriver {
    config: WolConfig,
}

impl WolDriver {
    pub fn new(config: WolConfig) -> Self {
        Self { config }
    }
}

fn magic_packet(mac: [u8; 6], secure_on: Option<&str>) -> Vec<u8> {
    let mut packet = Vec::with_capacity(102 + 6);
    packet.extend_from_slice(&[0xFF; 6]);
    for _ in 0..16 {
        packet.extend_from_slice(&mac);
    }
    if let Some(password) = secure_on {
        packet.extend_from_slice(password.as_bytes());
    }
    packet
}

#[async_trait::async_trait]
impl PowerDriver for WolDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Wol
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
        if ctx.action != PowerAction::PowerOn {
            return Err(DriverError::InvalidConfig(
                "WOL is a wake-up driver and can only be used for power_on".into(),
            ));
        }
        let mac = parse_mac(&self.config.mac)?;
        let packet = magic_packet(mac, self.config.secure_on.as_deref());
        let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|err| DriverError::Unavailable(format!("bind WOL socket: {err}")))?;
        socket
            .set_broadcast(true)
            .map_err(|err| DriverError::Unavailable(format!("enable UDP broadcast: {err}")))?;
        let destination = format!("{}:{}", self.config.broadcast, self.config.port);
        tokio::time::timeout(
            ctx.remaining().max(Duration::from_millis(100)),
            socket.send_to(&packet, &destination),
        )
        .await
        .map_err(|_| DriverError::Timeout(ctx.remaining()))?
        .map_err(|err| DriverError::Unavailable(format!("send WOL packet: {err}")))?;
        Ok(PowerOutcome {
            driver: DriverKind::Wol,
            channel: None,
            effective_ms: None,
            detail: json!({
                "mac": self.config.mac,
                "broadcast": self.config.broadcast,
                "port": self.config.port,
                "bytes": packet.len()
            }),
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        let mac = parse_mac(&self.config.mac)?;
        Ok(SelfTestReport {
            ok: true,
            detail: json!({"mac": mac, "broadcast": self.config.broadcast, "port": self.config.port}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packet_has_expected_shape() {
        let packet = magic_packet([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF], None);
        assert_eq!(packet.len(), 102);
        assert_eq!(&packet[..6], &[0xFF; 6]);
        assert_eq!(&packet[6..12], &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    }
}
