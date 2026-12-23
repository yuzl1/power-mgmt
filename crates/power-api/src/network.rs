use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use power_core::node_protocol::{NodeGpioStatus, NodePortStatus};
use power_store::models::{now_iso, Node, NodeChannel};
use serde::Serialize;
use serde_json::{json, Value};

use crate::error::ApiResult;
use crate::AppState;

const ARP_CONFIDENCE: u8 = 80;
const NEIGH_CONFIDENCE: u8 = 76;
const DHCP_CONFIDENCE: u8 = 90;
const NODE_CONFIDENCE: u8 = 96;
const STATIC_CONFIDENCE: u8 = 100;
const MANUAL_ASSOCIATION_CONFIDENCE: u8 = 70;

const RV06_BOARD: &str = "Luckfox Pico RV1106 (LubanCat RV06)";
const RV06_PIN_NOTE: &str = "RV06 30-pin 引脚映射依据鲁班猫 RV06 引脚图与 SDK 设备树（rv1106g-lubancat-rv06.dts / rv1106-pinctrl.dtsi）；GPIO5 实为 PCA9535 I2C 扩展器（gpiochip5 line 8/9）。line_verified=true 表示本机 /sys/class/gpio 实测存在对应 gpiochip 与 line；执行前仍应在 gpioinfo 中确认该 line 未被其他驱动占用。";
const RV06_LOGIC_NOTE: &str = "RV06 排针同时提供 3.3V（引脚 1、17）与 5V（引脚 2、4）电源轨，GND 为引脚 6、9、14、20、25、30。GPIO 逻辑电平为 3.3V：5V 只能给继电器模块线圈供电，严禁把 5V 接入 GPIO 或电脑主板；继电器触点侧必须保持无源干接点，电脑主板只接继电器 COM/NO。";

#[derive(Debug, Clone, Serialize)]
pub struct PeerCandidate {
    pub mac: String,
    pub ip: Option<String>,
    pub hostname: Option<String>,
    pub source: String,
    pub confidence: u8,
    pub last_seen: Option<String>,
    pub expires_at: Option<String>,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedPeer {
    pub mac: String,
    pub ip: Option<String>,
    pub hostname: Option<String>,
    pub source: String,
    pub confidence: u8,
    pub last_seen: Option<String>,
    pub stale: bool,
    pub candidates: Vec<PeerCandidate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServicePort {
    pub port: u16,
    pub transport: String,
    pub address: String,
    pub state: String,
    pub occupied: bool,
    pub pid: Option<i32>,
    pub process: Option<String>,
    pub service: String,
    pub managed: bool,
    pub inferred: bool,
}

fn normalize_mac(input: &str) -> Option<String> {
    let digits: String = input
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if digits.len() != 12 || (input.len() != 12 && input.len() != 17) {
        return None;
    }
    if digits.chars().all(|ch| ch == '0') || digits.chars().all(|ch| ch == 'f') {
        return None;
    }
    let mut output = String::with_capacity(17);
    for (index, pair) in digits.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            output.push(':');
        }
        output.push(pair[0] as char);
        output.push(pair[1] as char);
    }
    Some(output)
}

fn is_stale(timestamp: Option<&str>, max_age: Duration) -> bool {
    let Some(timestamp) = timestamp else {
        return false;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(timestamp) else {
        return false;
    };
    let age = Utc::now().signed_duration_since(parsed.with_timezone(&Utc));
    age.num_seconds() > max_age.as_secs() as i64
}

fn parse_arp_table(content: &str) -> Vec<PeerCandidate> {
    let observed = now_iso();
    let mut output = Vec::new();
    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let ip = fields[0];
        if ip.parse::<IpAddr>().is_err() {
            continue;
        }
        let flags = u32::from_str_radix(fields[2].trim_start_matches("0x"), 16).unwrap_or(0);
        if flags & 0x2 == 0 {
            continue;
        }
        let Some(mac) = normalize_mac(fields[3]) else {
            continue;
        };
        output.push(PeerCandidate {
            mac,
            ip: Some(ip.to_string()),
            hostname: None,
            source: "arp".into(),
            confidence: ARP_CONFIDENCE,
            last_seen: Some(observed.clone()),
            expires_at: None,
            stale: false,
        });
    }
    output
}

fn parse_ip_neigh(content: &str) -> Vec<PeerCandidate> {
    let observed = now_iso();
    let mut output = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() || fields[0].parse::<IpAddr>().is_err() {
            continue;
        }
        let Some(lladdr) = fields.iter().position(|field| *field == "lladdr") else {
            continue;
        };
        let Some(mac_raw) = fields.get(lladdr + 1) else {
            continue;
        };
        let Some(mac) = normalize_mac(mac_raw) else {
            continue;
        };
        let state = fields.last().copied().unwrap_or("UNKNOWN");
        let stale = matches!(state, "STALE" | "DELAY" | "PROBE" | "INCOMPLETE");
        output.push(PeerCandidate {
            mac,
            ip: Some(fields[0].to_string()),
            hostname: None,
            source: "ip_neigh".into(),
            confidence: if stale { 68 } else { NEIGH_CONFIDENCE },
            last_seen: Some(observed.clone()),
            expires_at: None,
            stale,
        });
    }
    output
}

fn parse_dnsmasq_leases(content: &str, now_epoch: i64) -> Vec<PeerCandidate> {
    let observed = now_iso();
    let mut output = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let Ok(expiry) = fields[0].parse::<i64>() else {
            continue;
        };
        if fields[2].parse::<IpAddr>().is_err() {
            continue;
        }
        let Some(mac) = normalize_mac(fields[1]) else {
            continue;
        };
        let expired = expiry > 0 && expiry <= now_epoch;
        let hostname = (!fields[3].is_empty() && fields[3] != "*").then(|| fields[3].to_string());
        let expires_at = (expiry > 0).then(|| {
            DateTime::from_timestamp(expiry, 0)
                .unwrap_or_else(Utc::now)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        });
        output.push(PeerCandidate {
            mac,
            ip: Some(fields[2].to_string()),
            hostname,
            source: "dhcp_lease".into(),
            confidence: if expired { 40 } else { DHCP_CONFIDENCE },
            last_seen: Some(observed.clone()),
            expires_at,
            stale: expired,
        });
    }
    output
}

fn parse_kea_leases(content: &str, now_epoch: i64) -> Vec<PeerCandidate> {
    let observed = now_iso();
    let mut output = Vec::new();
    let mut lines = content.lines();
    let Some(header) = lines.next() else {
        return output;
    };
    let headers: Vec<&str> = header.split(',').collect();
    let address_index = headers.iter().position(|value| *value == "address");
    let hw_index = headers.iter().position(|value| *value == "hwaddr");
    let expire_index = headers.iter().position(|value| *value == "expire");
    let (Some(address_index), Some(hw_index)) = (address_index, hw_index) else {
        return output;
    };
    for line in lines {
        let fields: Vec<&str> = line.split(',').collect();
        let Some(ip) = fields.get(address_index) else {
            continue;
        };
        let Some(hw) = fields.get(hw_index) else {
            continue;
        };
        if ip.parse::<IpAddr>().is_err() {
            continue;
        }
        let Some(mac) = normalize_mac(hw) else {
            continue;
        };
        let expire = expire_index
            .and_then(|index| fields.get(index))
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let expired = expire > 0 && expire <= now_epoch;
        output.push(PeerCandidate {
            mac,
            ip: Some(ip.to_string()),
            hostname: None,
            source: "dhcp_lease".into(),
            confidence: if expired { 40 } else { DHCP_CONFIDENCE },
            last_seen: Some(observed.clone()),
            expires_at: (expire > 0)
                .then(|| DateTime::from_timestamp(expire, 0).map(|dt| dt.to_rfc3339()))
                .flatten(),
            stale: expired,
        });
    }
    output
}

fn static_peer_candidates() -> Vec<PeerCandidate> {
    let Ok(spec) = std::env::var("POWERD_STATIC_PEERS") else {
        return Vec::new();
    };
    let mut output = Vec::new();
    for entry in spec.split([';', '\n']) {
        let entry = entry.trim();
        let Some((mac_raw, rest)) = entry.split_once('=') else {
            continue;
        };
        let Some(mac) = normalize_mac(mac_raw) else {
            continue;
        };
        let mut parts = rest.split(',');
        let Some(ip_raw) = parts.next() else {
            continue;
        };
        let ip = ip_raw
            .trim()
            .parse::<IpAddr>()
            .ok()
            .map(|value| value.to_string());
        let hostname = parts
            .next()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if ip.is_none() && hostname.is_none() {
            continue;
        }
        output.push(PeerCandidate {
            mac,
            ip,
            hostname,
            source: "static_config".into(),
            confidence: STATIC_CONFIDENCE,
            last_seen: None,
            expires_at: None,
            stale: false,
        });
    }
    output
}

async fn read_proc_file(path: &str) -> Option<String> {
    tokio::fs::read_to_string(path).await.ok()
}

async fn neighbor_candidates() -> Vec<PeerCandidate> {
    let mut output = Vec::new();
    let arp_path = std::env::var("POWERD_ARP_FILE").unwrap_or_else(|_| "/proc/net/arp".to_string());
    if let Some(content) = read_proc_file(&arp_path).await {
        output.extend(parse_arp_table(&content));
    }
    if let Ok(program) = std::env::var("POWERD_IP_COMMAND") {
        if let Ok(result) = tokio::process::Command::new(program)
            .args(["neigh", "show"])
            .output()
            .await
        {
            if result.status.success() {
                output.extend(parse_ip_neigh(&String::from_utf8_lossy(&result.stdout)));
            }
        }
    } else {
        let program = if Path::new("/usr/sbin/ip").exists() {
            "/usr/sbin/ip"
        } else if Path::new("/sbin/ip").exists() {
            "/sbin/ip"
        } else {
            "ip"
        };
        if let Ok(result) = tokio::process::Command::new(program)
            .args(["neigh", "show"])
            .output()
            .await
        {
            if result.status.success() {
                output.extend(parse_ip_neigh(&String::from_utf8_lossy(&result.stdout)));
            }
        }
    }
    output
}

async fn dhcp_candidates() -> Vec<PeerCandidate> {
    let paths: Vec<String> = match std::env::var("POWERD_DHCP_LEASES") {
        Ok(value) => value
            .split(':')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect(),
        Err(_) => [
            "/var/lib/misc/dnsmasq.leases",
            "/tmp/dhcp.leases",
            "/var/lib/NetworkManager/dnsmasq.leases",
            "/var/lib/kea/kea-leases4.csv",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect(),
    };
    let now = Utc::now().timestamp();
    let mut output = Vec::new();
    for path in paths {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        if path.ends_with(".csv") {
            output.extend(parse_kea_leases(&content, now));
        } else {
            output.extend(parse_dnsmasq_leases(&content, now));
        }
    }
    output
}

async fn collect_peer_candidates(state: &AppState) -> Vec<PeerCandidate> {
    let mut candidates = Vec::new();
    candidates.extend(static_peer_candidates());
    candidates.extend(neighbor_candidates().await);
    candidates.extend(dhcp_candidates().await);

    if let Ok(nodes) = state.service.store().list_nodes().await {
        for node in nodes {
            let (Some(mac_raw), Some(ip)) = (&node.mac_address, &node.ip_address) else {
                continue;
            };
            let Some(mac) = normalize_mac(mac_raw) else {
                continue;
            };
            candidates.push(PeerCandidate {
                mac,
                ip: Some(ip.clone()),
                hostname: Some(node.name.clone()),
                source: "node_heartbeat".into(),
                confidence: NODE_CONFIDENCE,
                last_seen: node.last_seen.clone(),
                expires_at: None,
                stale: !node.online
                    || is_stale(
                        node.last_seen.as_deref(),
                        Duration::from_millis(
                            node.heartbeat_interval_ms.clamp(1000, 60_000) as u64 * 3,
                        ),
                    ),
            });
        }
    }

    if let Ok(devices) = state.service.store().list_devices().await {
        for device in devices {
            if let Ok(actions) = state.service.store().list_device_actions(&device.id).await {
                let probe_host = state
                    .service
                    .store()
                    .list_probes(&device.id)
                    .await
                    .ok()
                    .and_then(|probes| {
                        probes.into_iter().find_map(|probe| {
                            let cfg = probe.config_value();
                            cfg.get("host")
                                .or_else(|| cfg.get("url"))
                                .and_then(Value::as_str)
                                .and_then(extract_host)
                                .and_then(|value| value.parse::<IpAddr>().ok())
                                .map(|value| value.to_string())
                        })
                    });
                for action in actions {
                    for step in action.steps {
                        if step.driver_type != "wol" {
                            continue;
                        }
                        let cfg = step.config_value();
                        let Some(mac) = cfg
                            .get("mac")
                            .and_then(Value::as_str)
                            .and_then(normalize_mac)
                        else {
                            continue;
                        };
                        if let Some(ip) = &probe_host {
                            candidates.push(PeerCandidate {
                                mac,
                                ip: Some(ip.clone()),
                                hostname: Some(device.name.clone()),
                                source: "manual_association".into(),
                                confidence: MANUAL_ASSOCIATION_CONFIDENCE,
                                last_seen: device.last_status_at.clone(),
                                expires_at: None,
                                stale: true,
                            });
                        }
                    }
                }
            }
        }
    }
    candidates
}

fn merge_peer_candidates(candidates: Vec<PeerCandidate>) -> Vec<ResolvedPeer> {
    let mut grouped: BTreeMap<String, Vec<PeerCandidate>> = BTreeMap::new();
    for candidate in candidates {
        grouped
            .entry(candidate.mac.clone())
            .or_default()
            .push(candidate);
    }
    grouped
        .into_iter()
        .map(|(mac, mut items)| {
            items.sort_by(|a, b| {
                b.confidence
                    .cmp(&a.confidence)
                    .then_with(|| b.last_seen.cmp(&a.last_seen))
            });
            let best = items[0].clone();
            ResolvedPeer {
                mac,
                ip: best.ip,
                hostname: best.hostname,
                source: best.source,
                confidence: best.confidence,
                last_seen: best.last_seen,
                stale: best.stale,
                candidates: items,
            }
        })
        .collect()
}

pub async fn resolve_network_peers(
    state: &AppState,
    mac_filter: Option<&str>,
) -> Vec<ResolvedPeer> {
    let candidates = collect_peer_candidates(state).await;
    let mut peers = merge_peer_candidates(candidates);
    if let Some(mac) = mac_filter.and_then(normalize_mac) {
        peers.retain(|peer| peer.mac == mac);
    }
    peers.sort_by(|a, b| a.mac.cmp(&b.mac));
    peers
}

fn decode_proc_address(hex: &str, ipv6: bool) -> Option<String> {
    if !ipv6 {
        if hex.len() != 8 {
            return None;
        }
        let raw = hex::decode(hex).ok()?;
        if raw.len() != 4 {
            return None;
        }
        return Some(format!("{}.{}.{}.{}", raw[3], raw[2], raw[1], raw[0]));
    }
    if hex.len() != 32 {
        return None;
    }
    let raw = hex::decode(hex).ok()?;
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        let start = word * 4;
        bytes[start] = raw[start + 3];
        bytes[start + 1] = raw[start + 2];
        bytes[start + 2] = raw[start + 1];
        bytes[start + 3] = raw[start];
    }
    Some(std::net::Ipv6Addr::from(bytes).to_string())
}

fn parse_proc_net(content: &str, transport: &str, ipv6: bool) -> Vec<(ServicePort, u64)> {
    let mut output = Vec::new();
    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let Some((address_hex, port_hex)) = fields[1].split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let state_code = fields[3];
        let state = if transport == "tcp" {
            if state_code != "0A" {
                continue;
            }
            "listening"
        } else {
            if state_code != "07" {
                continue;
            }
            "bound"
        };
        let Some(address) = decode_proc_address(address_hex, ipv6) else {
            continue;
        };
        let inode = fields[9].parse::<u64>().unwrap_or(0);
        output.push((
            ServicePort {
                port,
                transport: transport.to_string(),
                address,
                state: state.to_string(),
                occupied: true,
                pid: None,
                process: None,
                service: classify_service(port, None),
                managed: false,
                inferred: false,
            },
            inode,
        ));
    }
    output
}

fn classify_service(port: u16, process: Option<&str>) -> String {
    if process.is_some_and(|name| name.contains("powerd")) {
        return "powerd".into();
    }
    match port {
        22 => "ssh".into(),
        53 => "dns".into(),
        67 | 68 => "dhcp".into(),
        80 => "http".into(),
        443 => "https".into(),
        1883 => "mqtt".into(),
        5353 => "mdns".into(),
        18080 => "powerd (legacy)".into(),
        _ => process.unwrap_or("unknown").to_string(),
    }
}

fn socket_owners() -> HashMap<u64, (i32, String)> {
    let mut owners = HashMap::new();
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return owners;
    };
    for process in processes.flatten() {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let process_name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|_| "unknown".into());
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            let target = target.to_string_lossy();
            let Some(inode) = target
                .strip_prefix("socket:[")
                .and_then(|value| value.strip_suffix(']'))
                .and_then(|value| value.parse::<u64>().ok())
            else {
                continue;
            };
            owners.insert(inode, (pid, process_name.clone()));
        }
    }
    owners
}

fn expected_powerd_port() -> u16 {
    let bind = std::env::var("POWERD_BIND").unwrap_or_else(|_| "0.0.0.0:80".into());
    bind.rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(80)
}

pub fn collect_live_service_ports() -> Vec<ServicePort> {
    let owners = socket_owners();
    let mut raw = Vec::new();
    for (path, transport, ipv6) in [
        ("/proc/net/tcp", "tcp", false),
        ("/proc/net/tcp6", "tcp", true),
        ("/proc/net/udp", "udp", false),
        ("/proc/net/udp6", "udp", true),
    ] {
        if let Ok(content) = std::fs::read_to_string(path) {
            raw.extend(parse_proc_net(&content, transport, ipv6));
        }
    }
    let expected_port = expected_powerd_port();
    let mut ports: Vec<ServicePort> = raw
        .into_iter()
        .map(|(mut port, inode)| {
            if let Some((pid, process)) = owners.get(&inode) {
                port.pid = Some(*pid);
                port.process = Some(process.clone());
                port.service = classify_service(port.port, Some(process));
                port.managed = port.service == "powerd";
            }
            port
        })
        .collect();
    ports.sort_by_key(|port| (port.transport != "tcp", port.port, port.address.clone()));
    if !ports
        .iter()
        .any(|port| port.port == expected_port && port.service == "powerd")
    {
        ports.push(ServicePort {
            port: expected_port,
            transport: "tcp".into(),
            address: "configured".into(),
            state: "not_listening".into(),
            occupied: false,
            pid: None,
            process: Some("powerd".into()),
            service: "powerd".into(),
            managed: true,
            inferred: true,
        });
    }
    ports
}

fn network_interfaces() -> Vec<Value> {
    let mut output = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return output;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let base = entry.path();
        let address = std::fs::read_to_string(base.join("address"))
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let state = std::fs::read_to_string(base.join("operstate"))
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|_| "unknown".into());
        let wireless = base.join("wireless").exists();
        output.push(json!({
            "name": name,
            "mac": address,
            "state": state,
            "type": if wireless { "wifi" } else if name == "lo" { "loopback" } else { "ethernet" },
            "up": state == "up",
        }));
    }
    output
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".into())
}

fn extract_host(value: &str) -> Option<String> {
    if let Ok(url) = url::Url::parse(value) {
        return url.host_str().map(str::to_string);
    }
    value
        .split_once(':')
        .map(|(host, _)| host.to_string())
        .or_else(|| (!value.is_empty()).then(|| value.to_string()))
}

fn normalize_gpiochip(value: &str) -> String {
    value.trim().trim_start_matches("/dev/").to_string()
}

#[derive(Debug, Clone)]
struct PinTemplate {
    pin: Option<u8>,
    label: &'static str,
    kind: &'static str,
    function: &'static str,
    gpiochip: Option<&'static str>,
    line: Option<i64>,
}

fn rv06_pins() -> Vec<PinTemplate> {
    vec![
        PinTemplate {
            pin: Some(1),
            label: "3.3V",
            kind: "power",
            function: "3.3V 电源输出",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(2),
            label: "5V",
            kind: "power",
            function: "5V 电源轨",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(3),
            label: "I2C3_SDA",
            kind: "function",
            function: "I2C3 数据（复用 GPIO3_D2）",
            gpiochip: Some("gpiochip3"),
            line: Some(26),
        },
        PinTemplate {
            pin: Some(4),
            label: "5V",
            kind: "power",
            function: "5V 电源轨",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(5),
            label: "I2C3_SCL",
            kind: "function",
            function: "I2C3 时钟（复用 GPIO3_D1）",
            gpiochip: Some("gpiochip3"),
            line: Some(25),
        },
        PinTemplate {
            pin: Some(6),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(7),
            label: "GPIO0_A0",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO0_A0）",
            gpiochip: Some("gpiochip0"),
            line: Some(0),
        },
        PinTemplate {
            pin: Some(8),
            label: "UART3_TX",
            kind: "function",
            function: "UART3 发送（复用 GPIO1_A0）",
            gpiochip: Some("gpiochip1"),
            line: Some(0),
        },
        PinTemplate {
            pin: Some(9),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(10),
            label: "UART3_RX",
            kind: "function",
            function: "UART3 接收（复用 GPIO1_A1）",
            gpiochip: Some("gpiochip1"),
            line: Some(1),
        },
        PinTemplate {
            pin: Some(11),
            label: "GPIO0_A1",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO0_A1）",
            gpiochip: Some("gpiochip0"),
            line: Some(1),
        },
        PinTemplate {
            pin: Some(12),
            label: "PWM7",
            kind: "function",
            function: "PWM7（复用 GPIO1_B1）",
            gpiochip: Some("gpiochip1"),
            line: Some(9),
        },
        PinTemplate {
            pin: Some(13),
            label: "GPIO0_A2",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO0_A2）",
            gpiochip: Some("gpiochip0"),
            line: Some(2),
        },
        PinTemplate {
            pin: Some(14),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(15),
            label: "GPIO0_A4",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO0_A4）",
            gpiochip: Some("gpiochip0"),
            line: Some(4),
        },
        PinTemplate {
            pin: Some(16),
            label: "GPIO0_A5",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO0_A5）",
            gpiochip: Some("gpiochip0"),
            line: Some(5),
        },
        PinTemplate {
            pin: Some(17),
            label: "3.3V",
            kind: "power",
            function: "3.3V 电源输出",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(18),
            label: "GPIO5_B0",
            kind: "gpio",
            function: "PCA9535 I2C 扩展 GPIO（B0 / gpiochip5 line 8）",
            gpiochip: Some("gpiochip5"),
            line: Some(8),
        },
        PinTemplate {
            pin: Some(19),
            label: "MOSI",
            kind: "function",
            function: "SPI1 MOSI（复用 GPIO4_A1）",
            gpiochip: Some("gpiochip4"),
            line: Some(1),
        },
        PinTemplate {
            pin: Some(20),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(21),
            label: "MISO",
            kind: "function",
            function: "SPI1 MISO（复用 GPIO4_A0）",
            gpiochip: Some("gpiochip4"),
            line: Some(0),
        },
        PinTemplate {
            pin: Some(22),
            label: "GPIO5_B1",
            kind: "gpio",
            function: "PCA9535 I2C 扩展 GPIO（B1，与 SPI1 CS1 共用）",
            gpiochip: Some("gpiochip5"),
            line: Some(9),
        },
        PinTemplate {
            pin: Some(23),
            label: "SCLK",
            kind: "function",
            function: "SPI1 SCLK（复用 GPIO4_A7）",
            gpiochip: Some("gpiochip4"),
            line: Some(7),
        },
        PinTemplate {
            pin: Some(24),
            label: "CS0",
            kind: "function",
            function: "SPI1 CS0（GPIO4_A4，实机标记 spi1 CS0）",
            gpiochip: Some("gpiochip4"),
            line: Some(4),
        },
        PinTemplate {
            pin: Some(25),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: Some(26),
            label: "CS1",
            kind: "function",
            function: "SPI1 CS1（PCA9535 B1 / gpiochip5 line 9）",
            gpiochip: Some("gpiochip5"),
            line: Some(9),
        },
        PinTemplate {
            pin: Some(27),
            label: "I2C4_SDA",
            kind: "function",
            function: "I2C4 数据（复用 GPIO3_D0）",
            gpiochip: Some("gpiochip3"),
            line: Some(24),
        },
        PinTemplate {
            pin: Some(28),
            label: "I2C4_SCL",
            kind: "function",
            function: "I2C4 时钟（复用 GPIO3_C7）",
            gpiochip: Some("gpiochip3"),
            line: Some(23),
        },
        PinTemplate {
            pin: Some(29),
            label: "GPIO1_B0",
            kind: "gpio",
            function: "通用 GPIO（SoC GPIO1_B0）",
            gpiochip: Some("gpiochip1"),
            line: Some(8),
        },
        PinTemplate {
            pin: Some(30),
            label: "GND",
            kind: "ground",
            function: "地",
            gpiochip: None,
            line: None,
        },
    ]
}

fn esp32_pins() -> Vec<PinTemplate> {
    const GPIO_LABELS: [&str; 13] = [
        "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9",
        "GPIO10", "GPIO20", "GPIO21",
    ];
    let mut pins = vec![
        PinTemplate {
            pin: None,
            label: "5V",
            kind: "power",
            function: "USB VBUS / 外部 5V 电源轨，非 GPIO",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: None,
            label: "GND",
            kind: "ground",
            function: "输入侧地；禁止与电脑主板 GND 强制相连",
            gpiochip: None,
            line: None,
        },
        PinTemplate {
            pin: None,
            label: "3V3",
            kind: "power",
            function: "板载 LDO 3.3V 输出",
            gpiochip: None,
            line: None,
        },
    ];
    for (index, gpio) in (0..=10).chain([20, 21]).enumerate() {
        let (kind, function) = match gpio {
            8 => ("gpio", "GPIO（常为板载 LED，通道占用时禁用 LED）"),
            9 => ("reserved", "BOOT 按键 / 临时配网 / 长按恢复；禁止接继电器"),
            2 => ("gpio", "GPIO（启动 strapping 引脚，谨慎使用）"),
            0 | 1 => ("gpio", "GPIO（启动/串口复用，需确认板卡）"),
            10 => ("gpio", "GPIO"),
            20 => ("gpio", "GPIO / UART0 RX"),
            21 => ("gpio", "GPIO / UART0 TX"),
            _ => ("gpio", "3.3V 逻辑 GPIO，禁止输入 5V"),
        };
        pins.push(PinTemplate {
            pin: None,
            label: GPIO_LABELS[index],
            kind,
            function,
            gpiochip: None,
            line: Some(i64::from(gpio)),
        });
    }
    pins
}

/// Pin view for an ESP32-C3 node. Prefers the GPIO list the node reported in
/// its status/heartbeat (firmware >= 2.1.0) and falls back to the static board
/// layout for older firmware.
struct NodePinView {
    pin: Option<u8>,
    label: String,
    kind: &'static str,
    function: String,
    line: Option<i64>,
}

fn node_pin_views(node: &Node) -> Vec<NodePinView> {
    let fixed = || {
        vec![
            NodePinView {
                pin: None,
                label: "5V".into(),
                kind: "power",
                function: "USB VBUS / 外部 5V 电源轨，非 GPIO".into(),
                line: None,
            },
            NodePinView {
                pin: None,
                label: "GND".into(),
                kind: "ground",
                function: "输入侧地；禁止与电脑主板 GND 强制相连".into(),
                line: None,
            },
            NodePinView {
                pin: None,
                label: "3V3".into(),
                kind: "power",
                function: "板载 LDO 3.3V 输出".into(),
                line: None,
            },
        ]
    };
    let reported: Vec<NodeGpioStatus> = serde_json::from_str(&node.gpios_json).unwrap_or_default();
    if reported.is_empty() {
        return fixed()
            .into_iter()
            .chain(
                esp32_pins()
                    .into_iter()
                    .filter(|pin| pin.line.is_some())
                    .map(|pin| NodePinView {
                        pin: pin.pin,
                        label: pin.label.to_string(),
                        kind: pin.kind,
                        function: pin.function.to_string(),
                        line: pin.line,
                    }),
            )
            .collect();
    }
    fixed()
        .into_iter()
        .chain(reported.into_iter().map(|gpio| NodePinView {
            pin: None,
            label: format!("GPIO{}", gpio.gpio),
            kind: if gpio.usable && !gpio.reserved {
                "gpio"
            } else {
                "reserved"
            },
            function: if gpio.note.is_empty() {
                "3.3V 逻辑 GPIO，禁止输入 5V".into()
            } else {
                gpio.note
            },
            line: Some(gpio.gpio),
        }))
        .collect()
}

fn pin_matches(pin: &PinTemplate, chip: &str, line: i64) -> bool {
    pin.line == Some(line)
        && pin
            .gpiochip
            .is_none_or(|expected| normalize_gpiochip(expected) == normalize_gpiochip(chip))
}

#[allow(clippy::too_many_arguments)]
fn control_path(
    action: &str,
    step_seq: i64,
    driver: &str,
    cfg: &Value,
    nodes: &HashMap<String, Node>,
    channels: &HashMap<(String, i64), NodeChannel>,
    peers: &[ResolvedPeer],
    rv_pins: &[PinTemplate],
) -> Value {
    let node_id = cfg.get("node_id").and_then(Value::as_str);
    let channel = cfg.get("channel").and_then(Value::as_i64);
    let mut summary;
    let mut gpio = None;
    let mut physical_pin = None;
    let mut resolved_ip = None;
    match driver {
        "esp32c3_node" => {
            let node_name = node_id
                .and_then(|id| nodes.get(id))
                .map(|node| node.name.as_str())
                .unwrap_or("未绑定节点");
            let channel_row = node_id
                .zip(channel)
                .and_then(|(node_id, channel)| channels.get(&(node_id.to_string(), channel)));
            gpio = channel_row.and_then(|row| row.gpio);
            summary = format!(
                "{} · CH{} · GPIO{} · {}",
                node_name,
                channel.unwrap_or(-1),
                gpio.map(|value| value.to_string())
                    .unwrap_or_else(|| "?".into()),
                channel_row
                    .map(|row| row.name.as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or("POWER SW")
            );
        }
        "local_gpio" => {
            let chip = cfg
                .get("gpiochip")
                .and_then(Value::as_str)
                .unwrap_or("/dev/gpiochip0");
            let line = cfg.get("line").and_then(Value::as_i64);
            physical_pin = line.and_then(|line| {
                rv_pins
                    .iter()
                    .find(|pin| pin_matches(pin, chip, line))
                    .and_then(|pin| pin.pin)
            });
            summary = format!(
                "鲁班猫 {} · line {}",
                normalize_gpiochip(chip),
                line.map(|value| value.to_string())
                    .unwrap_or_else(|| "?".into())
            );
            if let Some(pin) = physical_pin {
                summary.push_str(&format!(" · 物理引脚 {pin}"));
            }
        }
        "local_serial_relay" => {
            summary = format!(
                "串口继电器 {} · CH{}",
                cfg.get("port").and_then(Value::as_str).unwrap_or("?"),
                cfg.get("channel").and_then(Value::as_i64).unwrap_or(0)
            );
        }
        "local_hid_relay" => {
            summary = format!(
                "USB HID 继电器 {:04x}:{:04x} · CH{}",
                cfg.get("vendor_id")
                    .and_then(Value::as_str)
                    .and_then(|value| u16::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(0),
                cfg.get("product_id")
                    .and_then(Value::as_str)
                    .and_then(|value| u16::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(0),
                cfg.get("channel").and_then(Value::as_i64).unwrap_or(0)
            );
        }
        "wol" => {
            let mac = cfg
                .get("mac")
                .and_then(Value::as_str)
                .and_then(normalize_mac)
                .unwrap_or_default();
            resolved_ip = peers
                .iter()
                .find(|peer| peer.mac == mac)
                .and_then(|peer| peer.ip.clone());
            summary = format!(
                "WOL · MAC {}{}",
                if mac.is_empty() { "?" } else { &mac },
                resolved_ip
                    .as_ref()
                    .map(|ip| format!(" · IP {ip}"))
                    .unwrap_or_default()
            );
        }
        "ssh" => {
            let host = cfg.get("host").and_then(Value::as_str).unwrap_or("?");
            let user = cfg.get("user").and_then(Value::as_str).unwrap_or("");
            let port = cfg.get("port").and_then(Value::as_i64).unwrap_or(22);
            resolved_ip = host.parse::<IpAddr>().ok().map(|value| value.to_string());
            summary = format!(
                "SSH · {}{}:{}",
                if user.is_empty() {
                    String::new()
                } else {
                    format!("{user}@")
                },
                host,
                port
            );
        }
        "http_webhook" => {
            let raw = cfg.get("url").and_then(Value::as_str).unwrap_or("?");
            let endpoint = url::Url::parse(raw)
                .map(|url| {
                    format!(
                        "{}://{}{}",
                        url.scheme(),
                        url.host_str().unwrap_or("?"),
                        url.path()
                    )
                })
                .unwrap_or_else(|_| "?".into());
            summary = format!("HTTP Webhook · {endpoint}");
        }
        "mqtt" => {
            summary = format!(
                "MQTT · {}:{} · {}",
                cfg.get("broker").and_then(Value::as_str).unwrap_or("?"),
                cfg.get("port").and_then(Value::as_i64).unwrap_or(1883),
                cfg.get("topic").and_then(Value::as_str).unwrap_or("")
            );
        }
        "custom_script" => {
            summary = format!(
                "自定义脚本 · {}",
                cfg.get("program")
                    .and_then(Value::as_str)
                    .unwrap_or("未配置")
            );
        }
        "none" => summary = "无驱动".into(),
        other => summary = other.to_string(),
    }
    json!({
        "action": action,
        "step": step_seq,
        "driver_type": driver,
        "summary": summary,
        "node_id": node_id,
        "channel": channel,
        "gpio": gpio,
        "local_gpiochip": cfg.get("gpiochip"),
        "local_line": cfg.get("line"),
        "physical_pin": physical_pin,
        "discovered_ip": resolved_ip,
    })
}

fn default_node_ports(node: &Node, online: bool) -> Vec<Value> {
    let reported: Vec<NodePortStatus> = serde_json::from_str(&node.ports_json).unwrap_or_default();
    if !reported.is_empty() {
        return reported
            .into_iter()
            .map(|port| {
                json!({
                    "port": port.port,
                    "transport": port.transport,
                    "service": port.service,
                    "state": if online { port.state.clone() } else { "unknown".to_string() },
                    "occupied": online && port.state != "not_listening",
                    "inferred": false,
                    "managed": true,
                })
            })
            .collect();
    }
    let parsed = url::Url::parse(&node.base_url).ok();
    let port = parsed
        .as_ref()
        .and_then(url::Url::port_or_known_default)
        .unwrap_or(80);
    let transport = if parsed.as_ref().is_some_and(|url| url.scheme() == "https") {
        "tcp-tls"
    } else {
        "tcp"
    };
    vec![json!({
        "port": port,
        "transport": transport,
        "service": "node-http",
        "state": if online { "listening" } else { "unknown" },
        "occupied": online,
        "inferred": true,
        "managed": true,
    })]
}

#[derive(Debug, Clone, Serialize)]
struct GpioChipInfo {
    index: usize,
    base: u32,
    ngpio: i64,
    label: String,
}

fn probe_gpiochips() -> Vec<GpioChipInfo> {
    let Ok(entries) = std::fs::read_dir("/sys/class/gpio") else {
        return Vec::new();
    };
    let mut chips = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("gpiochip") {
            continue;
        }
        let path = entry.path();
        let base = std::fs::read_to_string(path.join("base"))
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok());
        let ngpio = std::fs::read_to_string(path.join("ngpio"))
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok());
        let label = std::fs::read_to_string(path.join("label"))
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        if let (Some(base), Some(ngpio)) = (base, ngpio) {
            chips.push(GpioChipInfo {
                index: 0,
                base,
                ngpio,
                label,
            });
        }
    }
    chips.sort_by_key(|chip| chip.base);
    for (index, chip) in chips.iter_mut().enumerate() {
        chip.index = index;
    }
    chips
}

fn verify_gpio_line(chips: &[GpioChipInfo], gpiochip: &str, line: i64) -> (bool, Option<String>) {
    let Some(index) = normalize_gpiochip(gpiochip)
        .strip_prefix("gpiochip")
        .and_then(|rest| rest.parse::<usize>().ok())
    else {
        return (false, None);
    };
    let Some(chip) = chips.iter().find(|chip| chip.index == index) else {
        return (false, None);
    };
    let label = (!chip.label.is_empty()).then(|| chip.label.clone());
    (line >= 0 && line < chip.ngpio, label)
}

pub async fn build_topology(state: &AppState) -> ApiResult<Value> {
    let nodes = state.service.store().list_nodes().await?;
    let all_channels = state.service.store().list_all_node_channels().await?;
    let devices = state.service.store().list_devices().await?;
    let peers = resolve_network_peers(state, None).await;
    let rv_pins = rv06_pins();
    let gpio_chips = probe_gpiochips();
    let node_map: HashMap<String, Node> = nodes
        .iter()
        .cloned()
        .map(|node| (node.id.clone(), node))
        .collect();
    let channel_map: HashMap<(String, i64), NodeChannel> = all_channels
        .iter()
        .cloned()
        .map(|channel| ((channel.node_id.clone(), channel.channel), channel))
        .collect();

    let mut server_assignments: HashMap<(String, i64), Vec<Value>> = HashMap::new();
    let mut node_assignments: HashMap<(String, i64), Vec<Value>> = HashMap::new();
    let mut unmapped_local: Vec<Value> = Vec::new();
    let mut device_views = Vec::new();
    let mut all_wol_macs: HashMap<String, Vec<String>> = HashMap::new();

    for device in &devices {
        if device.power_driver_type == "local_gpio" {
            for (slot, chip, line) in [
                (
                    "power",
                    device.power_local_gpiochip.as_deref(),
                    device.power_local_line,
                ),
                (
                    "reset",
                    device.reset_local_gpiochip.as_deref(),
                    device.reset_local_line,
                ),
            ] {
                let Some((chip, line)) = chip.zip(line) else {
                    continue;
                };
                if rv_pins.iter().any(|pin| pin_matches(pin, chip, line)) {
                    server_assignments
                        .entry((normalize_gpiochip(chip), line))
                        .or_default()
                        .push(json!({
                            "device_id": device.id,
                            "device_name": device.name,
                            "action": "device_binding",
                            "slot": slot,
                            "step": 0,
                        }));
                } else {
                    unmapped_local.push(json!({
                        "gpiochip": chip,
                        "line": line,
                        "device_id": device.id,
                        "device_name": device.name,
                        "action": "device_binding",
                        "slot": slot,
                    }));
                }
            }
        }
        let actions = state
            .service
            .store()
            .list_device_actions(&device.id)
            .await?;
        let probes = state.service.store().list_probes(&device.id).await?;
        let mut paths = Vec::new();
        for action in &actions {
            for step in &action.steps {
                let cfg = step.config_value();
                let path = control_path(
                    &action.action.action,
                    step.seq,
                    &step.driver_type,
                    &cfg,
                    &node_map,
                    &channel_map,
                    &peers,
                    &rv_pins,
                );
                if step.driver_type == "esp32c3_node" {
                    if let (Some(node_id), Some(channel), Some(gpio)) = (
                        cfg.get("node_id").and_then(Value::as_str),
                        cfg.get("channel").and_then(Value::as_i64),
                        path.get("gpio").and_then(Value::as_i64),
                    ) {
                        node_assignments
                            .entry((node_id.to_string(), gpio))
                            .or_default()
                            .push(json!({
                                "device_id": device.id,
                                "device_name": device.name,
                                "action": action.action.action,
                                "channel": channel,
                                "step": step.seq,
                            }));
                    }
                } else if step.driver_type == "local_gpio" {
                    if let (Some(chip), Some(line)) = (
                        cfg.get("gpiochip").and_then(Value::as_str),
                        cfg.get("line").and_then(Value::as_i64),
                    ) {
                        if rv_pins.iter().any(|pin| pin_matches(pin, chip, line)) {
                            server_assignments
                                .entry((normalize_gpiochip(chip), line))
                                .or_default()
                                .push(json!({
                                    "device_id": device.id,
                                    "device_name": device.name,
                                    "action": action.action.action,
                                    "step": step.seq,
                                }));
                        } else {
                            unmapped_local.push(json!({
                                "gpiochip": chip,
                                "line": line,
                                "device_id": device.id,
                                "device_name": device.name,
                                "action": action.action.action,
                            }));
                        }
                    }
                }
                if step.driver_type == "wol" {
                    if let Some(mac) = cfg
                        .get("mac")
                        .and_then(Value::as_str)
                        .and_then(normalize_mac)
                    {
                        all_wol_macs.entry(mac).or_default().push(device.id.clone());
                    }
                }
                paths.push(path);
            }
        }
        if actions.is_empty() && device.power_driver_type != "none" {
            let synthetic = if device.power_driver_type == "esp32c3_node" {
                json!({
                    "node_id": device.power_node_id,
                    "channel": device.power_channel,
                })
            } else if device.power_driver_type == "local_gpio" {
                json!({
                    "gpiochip": device.power_local_gpiochip,
                    "line": device.power_local_line,
                })
            } else {
                json!({})
            };
            let path = control_path(
                "legacy_power",
                0,
                &device.power_driver_type,
                &synthetic,
                &node_map,
                &channel_map,
                &peers,
                &rv_pins,
            );
            if let (Some(node_id), Some(channel), Some(gpio)) = (
                device.power_node_id.as_deref(),
                device.power_channel,
                path.get("gpio").and_then(Value::as_i64),
            ) {
                node_assignments
                    .entry((node_id.to_string(), gpio))
                    .or_default()
                    .push(json!({
                        "device_id": device.id,
                        "device_name": device.name,
                        "action": "legacy_power",
                        "channel": channel,
                        "step": 0,
                    }));
            }
            paths.push(path);
        }
        let device_macs: Vec<String> = {
            let mut seen = HashSet::new();
            all_wol_macs
                .iter()
                .filter(|(_, ids)| ids.contains(&device.id))
                .map(|(mac, _)| mac.clone())
                .filter(|mac| seen.insert(mac.clone()))
                .collect()
        };
        let resolved = device_macs.iter().find_map(|mac| {
            peers
                .iter()
                .find(|peer| &peer.mac == mac && peer.ip.is_some())
        });
        let probe_summaries: Vec<Value> = probes
            .iter()
            .map(|probe| {
                let cfg = probe.config_value();
                let target = cfg
                    .get("host")
                    .or_else(|| cfg.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("未配置");
                json!({
                    "id": probe.id,
                    "name": probe.name,
                    "kind": probe.kind,
                    "enabled": probe.enabled,
                    "target": target,
                    "state": probe.last_state,
                    "checked_at": probe.last_checked_at,
                })
            })
            .collect();
        device_views.push(json!({
            "id": device.id,
            "name": device.name,
            "description": device.description,
            "form_factor": device.form_factor,
            "enabled": device.enabled,
            "status": device.status,
            "last_status_at": device.last_status_at,
            "macs": device_macs,
            "discovered_ip": resolved.and_then(|peer| peer.ip.clone()),
            "ip_source": resolved.map(|peer| peer.source.clone()),
            "ip_confidence": resolved.map(|peer| peer.confidence),
            "ip_last_seen": resolved.and_then(|peer| peer.last_seen.clone()),
            "ip_stale": resolved.map(|peer| peer.stale).unwrap_or(false),
            "control_paths": paths,
            "probes": probe_summaries,
        }));
    }

    let server_pins: Vec<Value> = rv_pins
        .iter()
        .map(|pin| {
            let assignments = pin
                .line
                .map(|line| {
                    server_assignments
                        .get(&(
                            pin.gpiochip.map(normalize_gpiochip).unwrap_or_default(),
                            line,
                        ))
                        .cloned()
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            let status = if !assignments.is_empty() {
                "assigned"
            } else {
                match pin.kind {
                    "power" | "ground" => "fixed",
                    "function" => "available",
                    _ => "free",
                }
            };
            let (line_verified, chip_label) = match (pin.gpiochip, pin.line) {
                (Some(chip), Some(line)) => verify_gpio_line(&gpio_chips, chip, line),
                _ => (false, None),
            };
            json!({
                "pin": pin.pin,
                "label": pin.label,
                "kind": pin.kind,
                "function": pin.function,
                "gpiochip": pin.gpiochip,
                "line": pin.line,
                "chip_label": chip_label,
                "line_verified": line_verified,
                "status": status,
                "assignments": assignments,
            })
        })
        .collect();

    let server_ports = collect_live_service_ports();
    let server = json!({
        "hostname": hostname(),
        "board": RV06_BOARD,
        "powerd_port": expected_powerd_port(),
        "ports": server_ports,
        "interfaces": network_interfaces(),
        "pins": server_pins,
        "gpio_chips": gpio_chips,
        "pin_template_note": RV06_PIN_NOTE,
        "logic_note": RV06_LOGIC_NOTE,
        "unmapped_local_gpios": unmapped_local,
    });

    let node_views: Vec<Value> = nodes
        .iter()
        .map(|node| {
            let channels: Vec<&NodeChannel> = all_channels
                .iter()
                .filter(|channel| channel.node_id == node.id)
                .collect();
            let pins: Vec<Value> = node_pin_views(node)
                .into_iter()
                .map(|pin| {
                    let gpio = pin.line;
                    let mut assignments = gpio
                        .and_then(|gpio| {
                            node_assignments.get(&(node.id.clone(), gpio)).cloned()
                        })
                        .unwrap_or_default();
                    let unbound_channel = if assignments.is_empty() {
                        gpio.and_then(|gpio| {
                            channels
                                .iter()
                                .find(|channel| channel.gpio == Some(gpio))
                                .map(|channel| {
                                    json!({
                                        "device_id": null,
                                        "device_name": "未绑定设备",
                                        "action": "unassigned",
                                        "channel": channel.channel,
                                        "step": 0,
                                        "bound": false,
                                    })
                                })
                        })
                    } else {
                        None
                    };
                    let has_unbound_channel = unbound_channel.is_some();
                    if let Some(entry) = unbound_channel {
                        assignments.push(entry);
                    }
                    let status = if !assignments.is_empty() && has_unbound_channel {
                        "channel_only"
                    } else if !assignments.is_empty() {
                        "assigned"
                    } else if pin.kind == "reserved" {
                        "reserved"
                    } else {
                        match pin.kind {
                            "power" | "ground" => "fixed",
                            _ if pin.function.contains("strapping") => "caution",
                            _ => "free",
                        }
                    };
                    json!({
                        "pin": pin.pin,
                        "label": pin.label,
                        "kind": pin.kind,
                        "function": pin.function,
                        "gpio": gpio,
                        "status": status,
                        "assignments": assignments,
                    })
                })
                .collect();
            json!({
                "id": node.id,
                "name": node.name,
                "type": node.node_type,
                "base_url": node.base_url,
                "online": node.online,
                "enabled": node.enabled,
                "ip_address": node.ip_address,
                "mac_address": node.mac_address,
                "rssi": node.rssi,
                "firmware_version": node.firmware_version,
                "last_seen": node.last_seen,
                "heartbeat_interval_ms": node.heartbeat_interval_ms,
                "ports": default_node_ports(node, node.online),
                "gpios": node.gpios_value(),
                "pins": pins,
                "channels": channels,
                "board": "ESP32-C3 Super Mini",
                "pin_note": "ESP32-C3 GPIO 全部为 3.3V 逻辑，禁止输入 5V；GPIO9 为 BOOT/恢复键，不用于继电器。",
            })
        })
        .collect();

    Ok(json!({
        "generated_at": now_iso(),
        "server": server,
        "nodes": node_views,
        "devices": device_views,
        "peers": peers,
        "ip_resolution": {
            "strategy": [
                {"source": "static_config", "priority": STATIC_CONFIDENCE, "description": "POWERD_STATIC_PEERS 手工绑定，最稳定"},
                {"source": "node_heartbeat", "priority": NODE_CONFIDENCE, "description": "ESP32-C3 自动注册/心跳上报"},
                {"source": "dhcp_lease", "priority": DHCP_CONFIDENCE, "description": "dnsmasq / Kea 本地租约"},
                {"source": "arp", "priority": ARP_CONFIDENCE, "description": "Linux /proc/net/arp 邻居缓存"},
                {"source": "ip_neigh", "priority": NEIGH_CONFIDENCE, "description": "ip neigh 邻居表"},
                {"source": "manual_association", "priority": MANUAL_ASSOCIATION_CONFIDENCE, "description": "WOL MAC 与设备探测器地址的关联，仅供辅助"}
            ],
            "hint": "推荐在路由器中为电脑 MAC 配置 DHCP 静态绑定；离线后 IP 可能过期，页面会显示来源、置信度和 stale 状态。"
        }
    }))
}

/// Pin inventory for the server-side GPIO picker. Only scans the local pin
/// template plus `local_gpio` device bindings and action steps, so editors can
/// load it without paying for the full topology sweep.
pub async fn build_server_gpio_pins(state: &AppState) -> ApiResult<Value> {
    let rv_pins = rv06_pins();
    let gpio_chips = probe_gpiochips();
    let mut assignments: HashMap<(String, i64), Vec<Value>> = HashMap::new();
    let mut unmapped: Vec<Value> = Vec::new();

    let record = |rv_pins: &[PinTemplate],
                  assignments: &mut HashMap<(String, i64), Vec<Value>>,
                  unmapped: &mut Vec<Value>,
                  chip: &str,
                  line: i64,
                  entry: Value| {
        if rv_pins.iter().any(|pin| pin_matches(pin, chip, line)) {
            assignments
                .entry((normalize_gpiochip(chip), line))
                .or_default()
                .push(entry);
        } else {
            let mut fallback = entry;
            if let Value::Object(ref mut map) = fallback {
                map.insert("gpiochip".into(), json!(chip));
                map.insert("line".into(), json!(line));
            }
            unmapped.push(fallback);
        }
    };

    for device in state.service.store().list_devices().await? {
        if device.power_driver_type == "local_gpio" {
            if let (Some(chip), Some(line)) = (
                device.power_local_gpiochip.as_deref(),
                device.power_local_line,
            ) {
                record(
                    &rv_pins,
                    &mut assignments,
                    &mut unmapped,
                    chip,
                    line,
                    json!({
                        "device_id": device.id,
                        "device_name": device.name,
                        "action": "device_binding",
                        "slot": "power",
                        "step": 0,
                    }),
                );
            }
        }
        if device.reset_driver_type.as_deref() == Some("local_gpio") {
            if let (Some(chip), Some(line)) = (
                device.reset_local_gpiochip.as_deref(),
                device.reset_local_line,
            ) {
                record(
                    &rv_pins,
                    &mut assignments,
                    &mut unmapped,
                    chip,
                    line,
                    json!({
                        "device_id": device.id,
                        "device_name": device.name,
                        "action": "device_binding",
                        "slot": "reset",
                        "step": 0,
                    }),
                );
            }
        }
        for action in state
            .service
            .store()
            .list_device_actions(&device.id)
            .await?
        {
            for step in &action.steps {
                if step.driver_type != "local_gpio" {
                    continue;
                }
                let cfg = step.config_value();
                let (Some(chip), Some(line)) = (
                    cfg.get("gpiochip").and_then(Value::as_str),
                    cfg.get("line").and_then(Value::as_i64),
                ) else {
                    continue;
                };
                record(
                    &rv_pins,
                    &mut assignments,
                    &mut unmapped,
                    chip,
                    line,
                    json!({
                        "device_id": device.id,
                        "device_name": device.name,
                        "action": action.action.action,
                        "step": step.seq,
                    }),
                );
            }
        }
    }

    let pins: Vec<Value> = rv_pins
        .iter()
        .map(|pin| {
            let owned_chip = pin.gpiochip.map(normalize_gpiochip);
            let pin_assignments = pin
                .line
                .and_then(|line| {
                    owned_chip
                        .as_ref()
                        .and_then(|chip| assignments.get(&(chip.clone(), line)))
                })
                .cloned()
                .unwrap_or_default();
            let status = if !pin_assignments.is_empty() {
                "assigned"
            } else {
                match pin.kind {
                    "power" | "ground" => "fixed",
                    "function" => "available",
                    _ => "free",
                }
            };
            let (line_verified, chip_label) = match (pin.gpiochip, pin.line) {
                (Some(chip), Some(line)) => verify_gpio_line(&gpio_chips, chip, line),
                _ => (false, None),
            };
            json!({
                "pin": pin.pin,
                "label": pin.label,
                "kind": pin.kind,
                "function": pin.function,
                "gpiochip": pin.gpiochip.map(|chip| format!("/dev/{}", normalize_gpiochip(chip))),
                "line": pin.line,
                "chip_label": chip_label,
                "line_verified": line_verified,
                "selectable": pin.line.is_some() && pin.kind == "gpio",
                "status": status,
                "assignments": pin_assignments,
            })
        })
        .collect();

    Ok(json!({
        "board": RV06_BOARD,
        "pin_template_note": RV06_PIN_NOTE,
        "logic_note": RV06_LOGIC_NOTE,
        "gpio_chips": gpio_chips,
        "pins": pins,
        "unmapped_local_gpios": unmapped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arp_and_dhcp_candidates_and_prefers_dhcp() {
        let arp = parse_arp_table(
            "IP address       HW type     Flags       HW address            Mask     Device\n\
             192.168.1.20     0x1         0x2         aa:bb:cc:dd:ee:01     *        eth0\n\
             192.168.1.21     0x1         0x0         00:00:00:00:00:00     *        eth0\n",
        );
        assert_eq!(arp.len(), 1);
        let leases = parse_dnsmasq_leases(
            "2000000000 aa:bb:cc:dd:ee:01 192.168.1.30 desktop *\n",
            1_900_000_000,
        );
        assert_eq!(leases[0].source, "dhcp_lease");
        let merged = merge_peer_candidates([arp, leases].concat());
        assert_eq!(merged[0].ip.as_deref(), Some("192.168.1.30"));
        assert_eq!(merged[0].source, "dhcp_lease");
    }

    #[test]
    fn expired_dhcp_lease_is_stale() {
        let leases = parse_dnsmasq_leases(
            "1500000000 aa:bb:cc:dd:ee:01 192.168.1.30 desktop *\n",
            1_900_000_000,
        );
        assert!(leases[0].stale);
        assert_eq!(leases[0].confidence, 40);
    }

    #[test]
    fn parses_proc_listen_ports_and_decodes_ipv4() {
        let sample = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
          0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 12345 1 0\n\
          1: 0100007F:1F90 00000000:0000 01 00000000:00000000 00:00000000 00000000     0        0 12346 1 0\n";
        let rows = parse_proc_net(sample, "tcp", false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.port, 8080);
        assert_eq!(rows[0].0.address, "127.0.0.1");
        assert_eq!(rows[0].0.state, "listening");
    }

    #[test]
    fn decodes_proc_ipv6_mapped_loopback() {
        let hex = "00000000000000000000000001000000";
        assert_eq!(decode_proc_address(hex, true).as_deref(), Some("::1"));
    }

    #[test]
    fn rv06_pin_template_matches_soc_and_pca9535_mapping() {
        let pins = rv06_pins();
        let by_pin = |number: u8| {
            pins.iter()
                .find(|pin| pin.pin == Some(number))
                .expect("pin template exists")
        };
        assert_eq!(by_pin(7).gpiochip, Some("gpiochip0"));
        assert_eq!(by_pin(7).line, Some(0));
        assert_eq!(by_pin(8).gpiochip, Some("gpiochip1"));
        assert_eq!(by_pin(8).line, Some(0));
        assert_eq!(by_pin(12).gpiochip, Some("gpiochip1"));
        assert_eq!(by_pin(12).line, Some(9));
        assert_eq!(by_pin(18).gpiochip, Some("gpiochip5"));
        assert_eq!(by_pin(18).line, Some(8));
        assert_eq!(by_pin(22).gpiochip, Some("gpiochip5"));
        assert_eq!(by_pin(22).line, Some(9));
        assert_eq!(by_pin(24).gpiochip, Some("gpiochip4"));
        assert_eq!(by_pin(24).line, Some(4));
        assert_eq!(by_pin(27).gpiochip, Some("gpiochip3"));
        assert_eq!(by_pin(27).line, Some(24));
        assert_eq!(by_pin(29).gpiochip, Some("gpiochip1"));
        assert_eq!(by_pin(29).line, Some(8));
        let all_chip_lines: Vec<(String, i64)> = pins
            .iter()
            .filter_map(|pin| Some((pin.gpiochip?.to_string(), pin.line?)))
            .collect();
        assert!(all_chip_lines.iter().all(|(chip, line)| {
            let max = match chip.as_str() {
                "gpiochip0" | "gpiochip1" | "gpiochip2" | "gpiochip3" => 32,
                "gpiochip4" => 24,
                "gpiochip5" => 16,
                _ => 0,
            };
            *line >= 0 && *line < max
        }));
    }

    #[test]
    fn gpio_line_verification_checks_live_chip_range() {
        let chips = vec![
            GpioChipInfo {
                index: 0,
                base: 0,
                ngpio: 32,
                label: "gpio0".into(),
            },
            GpioChipInfo {
                index: 5,
                base: 272,
                ngpio: 16,
                label: "3-0021".into(),
            },
        ];
        assert_eq!(
            verify_gpio_line(&chips, "/dev/gpiochip0", 17),
            (true, Some("gpio0".into()))
        );
        assert_eq!(
            verify_gpio_line(&chips, "gpiochip5", 8),
            (true, Some("3-0021".into()))
        );
        assert_eq!(
            verify_gpio_line(&chips, "gpiochip5", 16),
            (false, Some("3-0021".into()))
        );
        assert_eq!(verify_gpio_line(&chips, "gpiochip3", 0), (false, None));
    }
}
