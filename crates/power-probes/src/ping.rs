use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use power_core::{ObservedState, ProbeContext, ProbeKind, ProbeResult, StatusProbe};
use serde_json::json;

#[cfg(not(target_os = "linux"))]
use tokio::process::Command;

use crate::config::{latency_ms, PingProbeConfig};
#[cfg(not(target_os = "linux"))]
use crate::process::{run_command, ProcessFailure};

pub struct PingProbe {
    config: PingProbeConfig,
}

impl PingProbe {
    pub fn new(config: PingProbeConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self { config })
    }
}

#[async_trait]
impl StatusProbe for PingProbe {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Ping
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let started = Instant::now();
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining())
            .max(Duration::from_millis(100));

        #[cfg(target_os = "linux")]
        {
            linux_icmp::probe(&self.config, timeout, started).await
        }

        #[cfg(not(target_os = "linux"))]
        {
            probe_with_command(&self.config, timeout, started).await
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_icmp {
    use std::io::{self, Read};
    use std::net::{IpAddr, SocketAddr};
    use std::time::{Duration, Instant};

    use socket2::{Domain, Protocol, Socket, Type};

    use super::*;

    const PAYLOAD: &[u8] = b"powerd-ping";

    struct PingSummary {
        address: IpAddr,
        sent: u32,
        replies: u32,
    }

    enum PingError {
        Timeout { sent: u32 },
        PermissionDenied(String),
        Unavailable(String),
        Io { sent: u32, message: String },
    }

    pub(super) async fn probe(
        config: &PingProbeConfig,
        timeout: Duration,
        started: Instant,
    ) -> ProbeResult {
        let deadline = Instant::now() + timeout;
        let address = match resolve_host(&config.host, deadline).await {
            Ok(address) => address,
            Err(PingError::Timeout { .. }) => {
                return ProbeResult {
                    observed: ObservedState::Offline,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({
                        "host": config.host,
                        "timeout_ms": timeout.as_millis(),
                        "impl": "linux_icmp_dgram"
                    }),
                    error: Some("ping DNS lookup timed out".into()),
                };
            }
            Err(PingError::Unavailable(message)) | Err(PingError::PermissionDenied(message)) => {
                return ProbeResult {
                    observed: ObservedState::Error,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({
                        "host": config.host,
                        "impl": "linux_icmp_dgram"
                    }),
                    error: Some(message),
                };
            }
            Err(PingError::Io { message, .. }) => {
                return ProbeResult {
                    observed: ObservedState::Error,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({
                        "host": config.host,
                        "impl": "linux_icmp_dgram"
                    }),
                    error: Some(message),
                };
            }
        };

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return timeout_result(config, timeout, started, 0);
        }
        let count = config.count;
        let interval = Duration::from_millis(u64::from(config.interval_ms));
        let result =
            tokio::task::spawn_blocking(move || ping_blocking(address, count, interval, remaining))
                .await;

        match result {
            Ok(Ok(summary)) => ProbeResult {
                observed: ObservedState::Reachable,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": config.host,
                    "resolved": summary.address.to_string(),
                    "packets_sent": summary.sent,
                    "replies": summary.replies,
                    "timeout_ms": timeout.as_millis(),
                    "impl": "linux_icmp_dgram"
                }),
                error: None,
            },
            Ok(Err(PingError::Timeout { sent })) => timeout_result(config, timeout, started, sent),
            Ok(Err(PingError::PermissionDenied(message)))
            | Ok(Err(PingError::Unavailable(message))) => ProbeResult {
                observed: ObservedState::Error,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": config.host,
                    "resolved": address.to_string(),
                    "timeout_ms": timeout.as_millis(),
                    "impl": "linux_icmp_dgram"
                }),
                error: Some(message),
            },
            Ok(Err(PingError::Io { sent, message })) => ProbeResult {
                observed: ObservedState::Offline,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": config.host,
                    "resolved": address.to_string(),
                    "packets_sent": sent,
                    "timeout_ms": timeout.as_millis(),
                    "impl": "linux_icmp_dgram"
                }),
                error: Some(message),
            },
            Err(err) => ProbeResult {
                observed: ObservedState::Error,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({
                    "host": config.host,
                    "impl": "linux_icmp_dgram"
                }),
                error: Some(format!("ping worker failed: {err}")),
            },
        }
    }

    fn timeout_result(
        config: &PingProbeConfig,
        timeout: Duration,
        started: Instant,
        sent: u32,
    ) -> ProbeResult {
        ProbeResult {
            observed: ObservedState::Offline,
            latency_ms: Some(latency_ms(started)),
            checked_at: Utc::now(),
            detail: json!({
                "host": config.host,
                "packets_sent": sent,
                "timeout_ms": timeout.as_millis(),
                "impl": "linux_icmp_dgram"
            }),
            error: Some("ping timed out".into()),
        }
    }

    async fn resolve_host(host: &str, deadline: Instant) -> Result<IpAddr, PingError> {
        let lookup_name = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(PingError::Timeout { sent: 0 });
        }
        let addresses = tokio::time::timeout(remaining, tokio::net::lookup_host((lookup_name, 0)))
            .await
            .map_err(|_| PingError::Timeout { sent: 0 })?
            .map_err(|err| PingError::Unavailable(format!("could not resolve ping host: {err}")))?
            .collect::<Vec<_>>();
        Ok(addresses
            .iter()
            .find(|address| address.is_ipv4())
            .or_else(|| addresses.first())
            .map(|address| address.ip())
            .ok_or_else(|| {
                PingError::Unavailable(format!("ping host {host} resolved to no addresses"))
            })?)
    }

    fn ping_blocking(
        address: IpAddr,
        count: u32,
        interval: Duration,
        timeout: Duration,
    ) -> Result<PingSummary, PingError> {
        let deadline = Instant::now() + timeout;
        let ipv6 = address.is_ipv6();
        let (domain, protocol) = if ipv6 {
            (Domain::IPV6, Protocol::ICMPV6)
        } else {
            (Domain::IPV4, Protocol::ICMPV4)
        };
        let mut socket = Socket::new(domain, Type::DGRAM, Some(protocol)).map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                PingError::PermissionDenied(
                    "ICMP ping socket denied; allow the powerd group in net.ipv4.ping_group_range"
                        .into(),
                )
            } else {
                PingError::Unavailable(format!("create ICMP ping socket: {err}"))
            }
        })?;
        socket
            .connect(&SocketAddr::new(address, 0).into())
            .map_err(|err| PingError::Unavailable(format!("connect ICMP ping socket: {err}")))?;

        let mut sent = 0u32;
        for attempt in 0..count {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let attempts_left = count - attempt;
            let wait = (remaining / attempts_left)
                .max(Duration::from_millis(50))
                .min(remaining);
            socket
                .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
                .map_err(|err| PingError::Io {
                    sent,
                    message: format!("set ping read timeout: {err}"),
                })?;
            let sequence = (attempt + 1) as u16;
            let request = echo_request(ipv6, sequence);
            socket.send(&request).map_err(|err| PingError::Io {
                sent,
                message: format!("send ICMP echo request: {err}"),
            })?;
            sent += 1;

            let attempt_deadline = deadline.min(Instant::now() + wait);
            let mut received = false;
            loop {
                let now = Instant::now();
                if now >= attempt_deadline {
                    break;
                }
                let receive_wait = attempt_deadline
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1));
                socket
                    .set_read_timeout(Some(receive_wait))
                    .map_err(|err| PingError::Io {
                        sent,
                        message: format!("set ping receive timeout: {err}"),
                    })?;
                let mut buffer = [0u8; 1500];
                let received_bytes = match socket.read(&mut buffer) {
                    Ok(bytes) => bytes,
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        return Err(PingError::Io {
                            sent,
                            message: format!("receive ICMP echo reply: {err}"),
                        });
                    }
                };
                if is_echo_reply(&buffer[..received_bytes], ipv6, sequence) {
                    received = true;
                    break;
                }
            }
            if received {
                return Ok(PingSummary {
                    address,
                    sent,
                    replies: 1,
                });
            }
            if attempt + 1 < count {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                std::thread::sleep(interval.min(deadline.saturating_duration_since(now)));
            }
        }
        Err(PingError::Timeout { sent })
    }

    fn echo_request(ipv6: bool, sequence: u16) -> Vec<u8> {
        let mut packet = Vec::with_capacity(8 + PAYLOAD.len());
        packet.push(if ipv6 { 128 } else { 8 });
        packet.push(0);
        packet.extend_from_slice(&[0, 0, 0, 0]);
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(PAYLOAD);
        packet
    }

    fn is_echo_reply(packet: &[u8], ipv6: bool, sequence: u16) -> bool {
        packet.len() >= 8
            && packet[0] == if ipv6 { 129 } else { 0 }
            && packet[1] == 0
            && u16::from_be_bytes([packet[6], packet[7]]) == sequence
    }
}

#[cfg(not(target_os = "linux"))]
async fn probe_with_command(
    config: &PingProbeConfig,
    timeout: Duration,
    started: Instant,
) -> ProbeResult {
    let mut command = Command::new("ping");
    command
        .arg("-n")
        .arg("-c")
        .arg(config.count.to_string())
        .arg("-i")
        .arg(format!("{:.3}", config.interval_ms as f64 / 1000.0));
    #[cfg(target_os = "macos")]
    {
        command.arg("-W").arg(config.timeout_ms.to_string());
    }
    command.arg(&config.host);

    match run_command(&mut command, timeout).await {
        Ok(output) => {
            let detail = json!({
                "host": config.host,
                "exit_code": output.exit_code,
                "stdout": output.stdout.chars().take(512).collect::<String>(),
                "stderr": output.stderr.chars().take(512).collect::<String>(),
            });
            if output.success {
                ProbeResult {
                    observed: ObservedState::Reachable,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail,
                    error: None,
                }
            } else {
                ProbeResult {
                    observed: ObservedState::Offline,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail,
                    error: Some("ping did not receive a reply".into()),
                }
            }
        }
        Err(ProcessFailure::Timeout) => ProbeResult {
            observed: ObservedState::Offline,
            latency_ms: Some(latency_ms(started)),
            checked_at: Utc::now(),
            detail: json!({"host": config.host, "timeout_ms": timeout.as_millis()}),
            error: Some("ping timed out".into()),
        },
        Err(ProcessFailure::Unavailable(message)) | Err(ProcessFailure::Io(message)) => {
            ProbeResult {
                observed: ObservedState::Error,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail: json!({"host": config.host}),
                error: Some(message),
            }
        }
    }
}
