use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use power_core::{
    DriverCaps, DriverError, DriverKind, PowerCommand, PowerContext, PowerDriver, PowerOutcome,
    SecretResolver, SelfTestReport, SshConfig,
};
use serde_json::json;
use tempfile::NamedTempFile;
use tokio::process::Command;

use crate::process::run_process;

#[derive(Debug, Clone)]
pub struct SshCommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone)]
pub struct SshRunnerConfig {
    config: SshConfig,
    deadline: Instant,
    timeout: Duration,
}

impl SshRunnerConfig {
    pub fn new_driver(config: SshConfig, deadline: Instant, timeout_ms: u32) -> Self {
        Self {
            config,
            deadline,
            timeout: Duration::from_millis(u64::from(timeout_ms)),
        }
    }
}

fn validate_host(host: &str) -> Result<(), DriverError> {
    if host.is_empty()
        || host.starts_with('-')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == '@' || c == '\0')
    {
        return Err(DriverError::InvalidConfig(
            "SSH host contains forbidden characters".into(),
        ));
    }
    Ok(())
}

fn validate_user(user: &str) -> Result<(), DriverError> {
    if user.is_empty()
        || user
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '@' || c == '/' || c == '\0')
    {
        return Err(DriverError::InvalidConfig(
            "SSH user contains forbidden characters".into(),
        ));
    }
    Ok(())
}

fn normalize_fingerprint(value: &str) -> String {
    let value = value.trim();
    let value = value
        .strip_prefix("SHA256:")
        .or_else(|| value.strip_prefix("sha256:"))
        .unwrap_or(value);
    value.trim_end_matches('=').to_string()
}

pub async fn resolve_host_key(
    config: &SshConfig,
    timeout: Duration,
) -> Result<String, DriverError> {
    validate_host(&config.host)?;
    let expected = config
        .host_key_sha256
        .as_deref()
        .ok_or_else(|| DriverError::InvalidConfig("SSH host key fingerprint is required".into()))?;
    let expected = normalize_fingerprint(expected);
    if expected.is_empty() {
        return Err(DriverError::InvalidConfig(
            "SSH host key fingerprint is empty".into(),
        ));
    }
    let mut scan = Command::new("ssh-keyscan");
    scan.arg("-T")
        .arg(
            Duration::from_millis(u64::from(config.connect_timeout_ms))
                .as_secs()
                .clamp(1, 30)
                .to_string(),
        )
        .arg("-p")
        .arg(config.port.to_string())
        .arg(&config.host);
    let scanned = run_process(&mut scan, timeout).await?;
    if !scanned.status.success() {
        return Err(DriverError::Remote(format!(
            "ssh-keyscan failed: {}",
            scanned.stderr.chars().take(512).collect::<String>()
        )));
    }
    let key_lines: Vec<&str> = scanned
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    if key_lines.is_empty() {
        return Err(DriverError::Remote(format!(
            "no SSH host keys returned by {}",
            config.host
        )));
    }
    let mut verified = Vec::new();
    for line in key_lines {
        let mut file = NamedTempFile::new().map_err(DriverError::Io)?;
        writeln!(file, "{line}").map_err(DriverError::Io)?;
        file.flush().map_err(DriverError::Io)?;
        let mut keygen = Command::new("ssh-keygen");
        keygen.arg("-E").arg("sha256").arg("-lf").arg(file.path());
        let checked = run_process(&mut keygen, timeout).await?;
        if !checked.status.success() {
            continue;
        }
        if let Some(token) = checked
            .stdout
            .split_whitespace()
            .find(|token| token.starts_with("SHA256:"))
        {
            if normalize_fingerprint(token) == expected {
                verified.push(line.to_string());
            }
        }
    }
    if verified.is_empty() {
        return Err(DriverError::Remote(
            "SSH host key does not match the pinned SHA-256 fingerprint".into(),
        ));
    }
    Ok(verified.join("\n"))
}

async fn write_private_key(secret: &str) -> Result<NamedTempFile, DriverError> {
    let mut file = NamedTempFile::new().map_err(DriverError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600))
            .map_err(DriverError::Io)?;
    }
    file.write_all(secret.as_bytes()).map_err(DriverError::Io)?;
    file.flush().map_err(DriverError::Io)?;
    Ok(file)
}

fn destination(host: &str, user: &str) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("{user}@{host}")
}

pub async fn execute_ssh(
    secrets: &dyn SecretResolver,
    config: &SshConfig,
    timeout: Duration,
) -> Result<SshCommandOutput, DriverError> {
    config.validate()?;
    validate_host(&config.host)?;
    validate_user(&config.user)?;
    let secret = secrets.resolve(&config.auth_secret_id).await?;
    let private_key = secret.as_text()?;
    let key_file = write_private_key(private_key).await?;

    let host_lines = resolve_host_key(config, timeout).await?;
    let mut known_hosts = NamedTempFile::new().map_err(DriverError::Io)?;
    known_hosts
        .write_all(host_lines.as_bytes())
        .map_err(DriverError::Io)?;
    known_hosts.write_all(b"\n").map_err(DriverError::Io)?;
    known_hosts.flush().map_err(DriverError::Io)?;

    let connect_timeout = Duration::from_millis(u64::from(config.connect_timeout_ms))
        .as_secs()
        .clamp(1, 30)
        .to_string();
    let mut ssh = Command::new("ssh");
    ssh.arg("-F")
        .arg("/dev/null")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("IdentitiesOnly=yes")
        .arg("-o")
        .arg("PasswordAuthentication=no")
        .arg("-o")
        .arg("KbdInteractiveAuthentication=no")
        .arg("-o")
        .arg("StrictHostKeyChecking=yes")
        .arg("-o")
        .arg(format!(
            "UserKnownHostsFile={}",
            known_hosts.path().display()
        ))
        .arg("-o")
        .arg("GlobalKnownHostsFile=/dev/null")
        .arg("-o")
        .arg(format!("ConnectTimeout={connect_timeout}"))
        .arg("-o")
        .arg("LogLevel=ERROR")
        .arg("-i")
        .arg(key_file.path())
        .arg("-p")
        .arg(config.port.to_string())
        .arg("--")
        .arg(destination(&config.host, &config.user))
        .arg(&config.command);
    let output = run_process(&mut ssh, timeout).await?;
    Ok(SshCommandOutput {
        exit_code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

#[async_trait::async_trait]
impl PowerDriver for SshRunnerConfig {
    fn kind(&self) -> DriverKind {
        DriverKind::Ssh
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
        let timeout = self
            .timeout
            .min(ctx.remaining())
            .min(self.deadline.saturating_duration_since(Instant::now()));
        let output = execute_ssh(ctx.secrets.as_ref(), &self.config, timeout).await?;
        let detail = json!({
            "host": self.config.host,
            "port": self.config.port,
            "user": self.config.user,
            "exit_code": output.exit_code,
            "stdout": output.stdout,
            "stderr": output.stderr
        });
        if output.exit_code != Some(0) {
            return Err(DriverError::Remote(format!(
                "SSH command exited with {:?}: {}",
                output.exit_code,
                output.stderr.chars().take(512).collect::<String>()
            )));
        }
        Ok(PowerOutcome {
            driver: DriverKind::Ssh,
            channel: None,
            effective_ms: None,
            detail,
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        let secret = ctx.secrets.resolve(&self.config.auth_secret_id).await?;
        let _ = secret.as_text()?;
        if !Path::new("/usr/bin/ssh").exists() && !Path::new("/usr/local/bin/ssh").exists() {
            let mut check = Command::new("ssh");
            check.arg("-V");
            let output = run_process(&mut check, Duration::from_secs(3)).await?;
            if !output.status.success() {
                return Err(DriverError::Unavailable(
                    "OpenSSH client is unavailable".into(),
                ));
            }
        }
        Ok(SelfTestReport {
            ok: true,
            detail: json!({
                "host": self.config.host,
                "message": "configuration and private key reference are valid; no remote command was run"
            }),
        })
    }
}
