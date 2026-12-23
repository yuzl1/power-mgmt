use anyhow::{anyhow, bail, Context, Result};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use tracing::warn;

pub const DEFAULT_HOSTNAME: &str = "powerd";
pub const DEFAULT_HTTP_PORT: u16 = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsConfig {
    hostname: String,
    port: u16,
}

impl MdnsConfig {
    pub fn new(hostname: &str, port: u16) -> Result<Self> {
        if port == 0 {
            bail!("mDNS port must be between 1 and 65535");
        }
        Ok(Self {
            hostname: normalize_hostname(hostname)?,
            port,
        })
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> String {
        public_url(&self.hostname, self.port)
    }
}

pub struct MdnsResponder {
    daemon: ServiceDaemon,
    fullname: String,
    config: MdnsConfig,
}

impl MdnsResponder {
    pub fn start(hostname: &str, port: u16) -> Result<Self> {
        let config = MdnsConfig::new(hostname, port)?;
        let daemon = ServiceDaemon::new().context("could not start mDNS daemon")?;
        let host_fqdn = format!("{}.local.", config.hostname());
        let properties = [
            ("service", "powerd"),
            ("path", "/"),
            ("version", env!("CARGO_PKG_VERSION")),
        ];
        let service = match ServiceInfo::new(
            "_http._tcp.local.",
            config.hostname(),
            &host_fqdn,
            "",
            config.port(),
            &properties[..],
        ) {
            Ok(service) => service.enable_addr_auto(),
            Err(err) => {
                let _ = daemon.shutdown();
                return Err(anyhow!("could not build mDNS service info: {err}"));
            }
        };
        let fullname = service.get_fullname().to_string();
        if let Err(err) = daemon.register(service) {
            let _ = daemon.shutdown();
            return Err(anyhow!("could not register mDNS service: {err}"));
        }
        Ok(Self {
            daemon,
            fullname,
            config,
        })
    }

    pub fn hostname(&self) -> &str {
        self.config.hostname()
    }

    pub fn port(&self) -> u16 {
        self.config.port()
    }

    pub fn url(&self) -> String {
        self.config.url()
    }

    pub fn shutdown(self) {
        if let Err(err) = self.daemon.unregister(&self.fullname) {
            warn!(%err, "could not unregister mDNS service");
        }
        if let Err(err) = self.daemon.shutdown() {
            warn!(%err, "could not stop mDNS daemon");
        }
    }
}

pub fn normalize_hostname(input: &str) -> Result<String> {
    let trimmed = input.trim().trim_end_matches('.');
    let lowered = trimmed.to_ascii_lowercase();
    let label = lowered.strip_suffix(".local").unwrap_or(&lowered);
    if label.is_empty() {
        bail!("mDNS hostname must not be empty");
    }
    if label.len() > 63 {
        bail!("mDNS hostname must be at most 63 characters");
    }
    if label.starts_with('-') || label.ends_with('-') {
        bail!("mDNS hostname must start and end with a letter or digit");
    }
    if label == "local" {
        bail!("mDNS hostname 'local' is reserved");
    }
    if !label
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        bail!("mDNS hostname may only contain letters, digits, and hyphens");
    }
    Ok(label.to_string())
}

pub fn public_url(hostname: &str, port: u16) -> String {
    let host = format!("{hostname}.local");
    if port == DEFAULT_HTTP_PORT {
        format!("http://{host}")
    } else {
        format!("http://{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_mdns_hostname() {
        assert_eq!(normalize_hostname("PowerD").unwrap(), "powerd");
        assert_eq!(normalize_hostname("powerd.local.").unwrap(), "powerd");
        assert_eq!(
            normalize_hostname("living-room-1").unwrap(),
            "living-room-1"
        );
    }

    #[test]
    fn rejects_invalid_mdns_hostname() {
        assert!(normalize_hostname("").is_err());
        assert!(normalize_hostname("-powerd").is_err());
        assert!(normalize_hostname("powerd-").is_err());
        assert!(normalize_hostname("power d").is_err());
        assert!(normalize_hostname("powerd.lan").is_err());
        assert!(normalize_hostname("local").is_err());
        assert!(normalize_hostname(&"a".repeat(64)).is_err());
    }

    #[test]
    fn omits_default_http_port_from_url() {
        assert_eq!(public_url("powerd", 80), "http://powerd.local");
        assert_eq!(public_url("powerd", 18080), "http://powerd.local:18080");
    }

    #[test]
    fn rejects_zero_mdns_port() {
        assert!(MdnsConfig::new("powerd", 0).is_err());
    }
}
