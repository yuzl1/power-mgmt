use std::cmp::Ordering;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use power_core::node_protocol::now_ms;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_VERSION_BYTES: usize = 1024;
const MAX_UPDATE_BYTES: usize = 32 * 1024 * 1024;
const MAX_REQUEST_BYTES: u64 = 4096;
const REQUEST_MAX_AGE_MS: i64 = 300_000;
const STATUS_FILE: &str = "status.json";
const REQUEST_FILE: &str = "request.json";
const LOOP_POLL: Duration = Duration::from_secs(3);
const STATUS_HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
struct UpdateConfig {
    base_url: String,
    asset: String,
    checksum_asset: String,
    health_url: String,
    auto_update: bool,
    interval: Duration,
    initial_delay: Duration,
    bin_path: PathBuf,
    lock_dir: PathBuf,
    request_dir: PathBuf,
    skip_restart: bool,
    verify_binary: bool,
}

impl UpdateConfig {
    fn from_env() -> Result<Self> {
        let repo = env_or("POWERD_UPDATE_REPO", "yuzl1/power-mgmt");
        let base_url = env_or(
            "POWERD_UPDATE_BASE_URL",
            &format!("https://github.com/{repo}/releases/latest/download"),
        );
        let asset = env_or("POWERD_UPDATE_ASSET", "powerd-armv7-musleabihf");
        let checksum_asset = env_or("POWERD_UPDATE_CHECKSUM_ASSET", &format!("{asset}.sha256"));
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            asset,
            checksum_asset,
            health_url: env_or("POWERD_UPDATE_HEALTH_URL", "http://127.0.0.1/api/v1/health"),
            auto_update: env_bool("POWERD_AUTO_UPDATE", false)?,
            interval: Duration::from_secs(env_u64("POWERD_UPDATE_INTERVAL_SECS", 86_400, 60)?),
            initial_delay: Duration::from_secs(env_u64(
                "POWERD_UPDATE_INITIAL_DELAY_SECS",
                300,
                0,
            )?),
            bin_path: PathBuf::from(env_or("POWERD_BIN_PATH", "/usr/local/bin/powerd")),
            lock_dir: PathBuf::from(env_or(
                "POWERD_UPDATE_LOCK_DIR",
                "/var/run/powerd-upgrade.lock",
            )),
            request_dir: request_dir_from_env(),
            skip_restart: env_bool("POWERD_UPDATE_SKIP_RESTART", false)?,
            verify_binary: env_bool("POWERD_UPDATE_VERIFY_BINARY", true)?,
        })
    }
}

/// Directory shared with `powerd serve` for the upgrade request/status files.
/// It must default to the same path the API derives, otherwise a request from
/// the web panel would never be seen by this helper.
fn request_dir_from_env() -> PathBuf {
    if let Some(dir) = env::var_os("POWERD_UPDATE_REQUEST_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let database = env::var_os("POWERD_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/lib/powerd/powerd.db"));
    match database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("update"),
        _ => PathBuf::from("/var/lib/powerd/update"),
    }
}

fn env_or(name: &str, default: &str) -> String {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_bool(name: &str, default: bool) -> Result<bool> {
    match env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => bail!("{name} must be true or false"),
        },
        Err(_) => Ok(default),
    }
}

fn env_u64(name: &str, default: u64, minimum: u64) -> Result<u64> {
    let value = match env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse::<u64>()
            .with_context(|| format!("{name} must be an unsigned integer"))?,
        Err(_) => default,
    };
    if value < minimum {
        bail!("{name} must be at least {minimum}");
    }
    Ok(value)
}

struct UpgradeLock(PathBuf);

impl UpgradeLock {
    fn acquire(path: &Path) -> Result<Self> {
        match fs::create_dir(path) {
            Ok(()) => {
                let _ = fs::write(path.join("pid"), format!("{}\n", std::process::id()));
                Ok(Self(path.to_path_buf()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!("another upgrade process is already running")
            }
            Err(err) => Err(err).with_context(|| format!("could not create {}", path.display())),
        }
    }
}

impl Drop for UpgradeLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn log(message: &str) {
    println!("powerd-upgrade: {message}");
}

fn normalize_version(input: &str) -> String {
    input.trim().trim_start_matches(['v', 'V']).to_string()
}

fn validate_version(version: &str) -> Result<()> {
    if version.is_empty() || version.len() > 64 {
        bail!("release version must contain 1 to 64 characters");
    }
    if !version
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
    {
        bail!("release version contains invalid characters");
    }
    Ok(())
}

fn version_parts(version: &str) -> Vec<u64> {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    core.split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

fn compare_versions(left: &str, right: &str) -> Ordering {
    let left_parts = version_parts(left);
    let right_parts = version_parts(right);
    let length = left_parts.len().max(right_parts.len());
    for index in 0..length {
        let l = left_parts.get(index).copied().unwrap_or(0);
        let r = right_parts.get(index).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    left.cmp(right)
}

fn build_client() -> Result<Client> {
    Client::builder()
        .user_agent(format!("powerd/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .build()
        .context("could not create HTTPS client")
}

async fn fetch_text(client: &Client, url: &str) -> Result<String> {
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET {url} failed"))?;
    if !response.status().is_success() {
        bail!("GET {url} returned HTTP {}", response.status());
    }
    let bytes = response
        .bytes()
        .await
        .with_context(|| format!("could not read {url}"))?;
    if bytes.len() > MAX_VERSION_BYTES {
        bail!("response from {url} is too large");
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

async fn fetch_latest_version(client: &Client, config: &UpdateConfig) -> Result<String> {
    let url = format!("{}/VERSION", config.base_url);
    let version = normalize_version(&fetch_text(client, &url).await?);
    validate_version(&version)?;
    Ok(version)
}

async fn download_binary(client: &Client, config: &UpdateConfig, version: &str) -> Result<Vec<u8>> {
    let asset_url = format!("{}/{}", config.base_url, config.asset);
    let checksum_url = format!("{}/{}", config.base_url, config.checksum_asset);
    let response = client
        .get(&asset_url)
        .send()
        .await
        .with_context(|| format!("GET {asset_url} failed"))?;
    if !response.status().is_success() {
        bail!("GET {asset_url} returned HTTP {}", response.status());
    }
    if let Some(length) = response.content_length() {
        if length > MAX_UPDATE_BYTES as u64 {
            bail!("update download is too large");
        }
    }
    let binary = response
        .bytes()
        .await
        .with_context(|| format!("could not read {asset_url}"))?;
    if binary.is_empty() || binary.len() > MAX_UPDATE_BYTES {
        bail!("downloaded update has an invalid size");
    }
    let checksum_text = fetch_text(client, &checksum_url).await?;
    let expected = checksum_text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("release checksum file is invalid");
    }
    let actual = hex::encode(Sha256::digest(&binary));
    if actual != expected {
        bail!("checksum mismatch for release {version}; refusing to install");
    }
    Ok(binary.to_vec())
}

fn sync_directory(path: &Path) {
    if let Ok(directory) = File::open(path) {
        let _ = directory.sync_all();
    }
}

fn verify_binary_version(path: &Path, expected: &str) -> Result<()> {
    let output = Command::new(path)
        .arg("--version")
        .output()
        .with_context(|| format!("could not execute {}", path.display()))?;
    if !output.status.success() {
        bail!("downloaded binary failed --version validation");
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reported = stdout
        .split_whitespace()
        .nth(1)
        .map(normalize_version)
        .unwrap_or_default();
    if reported != normalize_version(expected) {
        bail!("downloaded binary reports version '{reported}', expected '{expected}'");
    }
    Ok(())
}

fn install_binary(config: &UpdateConfig, binary: &[u8], version: &str) -> Result<PathBuf> {
    let parent = config
        .bin_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("could not create {}", parent.display()))?;
    let file_name = config
        .bin_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("invalid POWERD_BIN_PATH"))?;
    let stamp = std::process::id();
    let new_path = parent.join(format!(".{file_name}.new.{stamp}"));
    let backup_path = parent.join(format!("{file_name}.prev"));

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&new_path)
            .with_context(|| format!("could not create {}", new_path.display()))?;
        file.write_all(binary)
            .with_context(|| format!("could not write {}", new_path.display()))?;
        file.sync_all()?;
        fs::set_permissions(&new_path, fs::Permissions::from_mode(0o755))?;
        if config.verify_binary {
            verify_binary_version(&new_path, version)?;
        }

        if config.bin_path.exists() {
            let backup_tmp = parent.join(format!(".{file_name}.prev.{stamp}"));
            fs::copy(&config.bin_path, &backup_tmp).context("could not back up current binary")?;
            fs::set_permissions(&backup_tmp, fs::Permissions::from_mode(0o755))?;
            fs::rename(&backup_tmp, &backup_path).context("could not store binary backup")?;
        }
        fs::rename(&new_path, &config.bin_path)
            .with_context(|| format!("could not install {}", config.bin_path.display()))?;
        sync_directory(parent);
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&new_path);
    }
    write_result?;
    Ok(backup_path)
}

fn restart_service() -> Result<()> {
    if Path::new("/run/systemd/system").is_dir() {
        let status = Command::new("systemctl")
            .args(["restart", "powerd"])
            .status()
            .context("could not run systemctl")?;
        if !status.success() {
            bail!("systemctl restart powerd failed");
        }
        return Ok(());
    }
    let init_script = Path::new("/etc/init.d/powerd");
    if init_script.is_file() {
        let status = Command::new(init_script)
            .arg("restart")
            .status()
            .context("could not run /etc/init.d/powerd")?;
        if !status.success() {
            bail!("/etc/init.d/powerd restart failed");
        }
        return Ok(());
    }
    bail!("no supported service manager found")
}

async fn health_ok(client: &Client, url: &str) -> bool {
    match client.get(url).timeout(Duration::from_secs(4)).send().await {
        Ok(response) => response.status().is_success(),
        Err(_) => false,
    }
}

async fn wait_for_health(client: &Client, url: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(40);
    while Instant::now() < deadline {
        if health_ok(client, url).await {
            return true;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    false
}

fn rollback_binary(config: &UpdateConfig, backup_path: &Path) -> Result<()> {
    if !backup_path.is_file() {
        bail!("no previous binary is available for rollback");
    }
    let parent = config
        .bin_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let rollback_path = parent.join(format!(".powerd.rollback.{}", std::process::id()));
    fs::copy(backup_path, &rollback_path).context("could not prepare rollback binary")?;
    fs::set_permissions(&rollback_path, fs::Permissions::from_mode(0o755))?;
    fs::rename(&rollback_path, &config.bin_path).context("could not restore previous binary")?;
    sync_directory(parent);
    Ok(())
}

async fn apply_update(client: &Client, config: &UpdateConfig, wanted: &str) -> Result<()> {
    log(&format!("downloading powerd {wanted}"));
    let binary = download_binary(client, config, wanted).await?;
    let backup_path = install_binary(config, &binary, wanted)?;
    log(&format!(
        "installed {wanted} to {}",
        config.bin_path.display()
    ));

    if config.skip_restart {
        log("restart skipped by POWERD_UPDATE_SKIP_RESTART");
        return Ok(());
    }

    let restart_result = restart_service();
    if restart_result.is_ok() && wait_for_health(client, &config.health_url).await {
        log(&format!("upgrade to {wanted} succeeded"));
        return Ok(());
    }

    log("new version failed health check; rolling back");
    rollback_binary(config, &backup_path)?;
    if let Err(err) = restart_service() {
        log(&format!("rollback restart failed: {err:#}"));
    } else if wait_for_health(client, &config.health_url).await {
        log("rollback succeeded");
    } else {
        log("rollback completed but health check still fails");
    }
    bail!("upgrade to {wanted} failed and was rolled back")
}

async fn run_once(client: &Client, config: &UpdateConfig, force: bool) -> Result<()> {
    let _lock = UpgradeLock::acquire(&config.lock_dir)?;
    if !force && !config.auto_update {
        log("automatic updates are disabled");
        return Ok(());
    }

    let current = normalize_version(env!("CARGO_PKG_VERSION"));
    let wanted = fetch_latest_version(client, config).await?;
    match compare_versions(&wanted, &current) {
        Ordering::Equal if !force => {
            log(&format!("already running latest version {current}"));
            return Ok(());
        }
        Ordering::Less if !force => {
            log(&format!(
                "latest release {wanted} is older than installed {current}; refusing downgrade"
            ));
            return Ok(());
        }
        _ => {}
    }
    log(&format!("update available: {current} -> {wanted}"));
    apply_update(client, config, &wanted).await
}

// ---------------------------------------------------------------------
// Request/status protocol with `powerd serve`
// ---------------------------------------------------------------------
//
// The web panel runs as the unprivileged `powerd` user and cannot replace the
// binary or restart the service. It writes a small JSON request into the
// shared update directory; this root-owned loop validates and executes it and
// publishes a status file the panel polls.

#[derive(Debug, Deserialize)]
struct UpdateRequest {
    id: String,
    action: String,
    requested_at_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
struct Handling {
    id: String,
    action: String,
    started_at_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateResult {
    id: String,
    action: String,
    ok: bool,
    message: String,
    finished_at_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
struct HelperStatus {
    updated_at_ms: i64,
    current_version: String,
    installed_version: Option<String>,
    auto_update: bool,
    interval_secs: u64,
    last_check_at_ms: Option<i64>,
    latest_version: Option<String>,
    handling: Option<Handling>,
    last_result: Option<UpdateResult>,
}

fn installed_version(config: &UpdateConfig) -> Option<String> {
    let output = Command::new(&config.bin_path)
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout.split_whitespace().nth(1).map(normalize_version)?;
    if validate_version(&version).is_ok() {
        Some(version)
    } else {
        None
    }
}

fn write_status(config: &UpdateConfig, status: &HelperStatus) -> Result<()> {
    let dir = &config.request_dir;
    ensure_request_dir(dir)
        .with_context(|| format!("could not create update directory {}", dir.display()))?;
    let payload = serde_json::to_vec_pretty(status).context("could not encode update status")?;
    let target = dir.join(STATUS_FILE);
    let temp = dir.join(format!(".{STATUS_FILE}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temp);
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&temp)
            .with_context(|| format!("could not create {}", temp.display()))?;
        file.write_all(&payload)?;
        file.sync_all()?;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o644))?;
        fs::rename(&temp, &target)
            .with_context(|| format!("could not publish {}", target.display()))?;
        sync_directory(dir);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// The helper runs as root and often starts before the service, so a directory
/// it creates would be root-owned and the unprivileged web panel could not
/// write requests into it. Hand a freshly created directory to the owner of
/// the data directory it lives in (the service user).
fn ensure_request_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    if let Some(parent) = dir.parent() {
        if let Ok(meta) = fs::metadata(parent) {
            use std::os::unix::fs::MetadataExt;
            let _ = std::os::unix::fs::chown(dir, Some(meta.uid()), Some(meta.gid()));
        }
    }
    Ok(())
}

/// Atomically claim and validate a pending request. Anything that is not a
/// small regular file with a whitelisted action and a fresh timestamp is
/// dropped without being acted on.
fn take_request(config: &UpdateConfig) -> Option<UpdateRequest> {
    let path = config.request_dir.join(REQUEST_FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_REQUEST_BYTES {
        log("discarding invalid upgrade request file");
        let _ = fs::remove_file(&path);
        return None;
    }
    let claimed = config
        .request_dir
        .join(format!("request.claimed.{}.json", std::process::id()));
    if fs::rename(&path, &claimed).is_err() {
        return None;
    }
    let meta = fs::symlink_metadata(&claimed).ok();
    let valid = match &meta {
        Some(meta) => meta.file_type().is_file() && meta.len() <= MAX_REQUEST_BYTES,
        None => false,
    };
    if !valid {
        let _ = fs::remove_file(&claimed);
        return None;
    }
    let bytes = fs::read(&claimed).ok();
    let _ = fs::remove_file(&claimed);
    let request: UpdateRequest = match bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
        Some(request) => request,
        None => {
            log("discarding unparsable upgrade request");
            return None;
        }
    };
    if request.id.is_empty()
        || request.id.len() > 64
        || !request
            .id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        log("discarding upgrade request with invalid id");
        return None;
    }
    if !matches!(
        request.action.as_str(),
        "check" | "apply" | "rollback" | "restart"
    ) {
        log("discarding upgrade request with unknown action");
        return None;
    }
    let age = now_ms() - request.requested_at_ms;
    if !(-REQUEST_MAX_AGE_MS..=REQUEST_MAX_AGE_MS).contains(&age) {
        log("discarding stale upgrade request");
        return None;
    }
    Some(request)
}

fn previous_binary_path(config: &UpdateConfig) -> PathBuf {
    match config.bin_path.file_name() {
        Some(name) => config
            .bin_path
            .with_file_name(format!("{}.prev", name.to_string_lossy())),
        None => config.bin_path.with_extension("prev"),
    }
}

async fn perform_restart(client: &Client, config: &UpdateConfig) -> Result<String> {
    if config.skip_restart {
        return Ok("已跳过重启（POWERD_UPDATE_SKIP_RESTART=true）".into());
    }
    restart_service()?;
    if wait_for_health(client, &config.health_url).await {
        Ok("服务已重启并通过健康检查".into())
    } else {
        Err(anyhow!("服务已重启，但健康检查未通过"))
    }
}

async fn perform_rollback(client: &Client, config: &UpdateConfig) -> Result<String> {
    let backup = previous_binary_path(config);
    let current =
        installed_version(config).unwrap_or_else(|| normalize_version(env!("CARGO_PKG_VERSION")));
    rollback_binary(config, &backup)?;
    let restored = installed_version(config).unwrap_or_default();
    log(&format!("rolled back {current} -> {restored}"));
    if config.skip_restart {
        return Ok(format!("已回退 {current} → {restored}（跳过重启）"));
    }
    restart_service()?;
    if wait_for_health(client, &config.health_url).await {
        Ok(format!("已回退 {current} → {restored} 并重启服务"))
    } else {
        Err(anyhow!("已回退到 {restored}，但服务健康检查未通过"))
    }
}

struct HandleOutcome {
    message: Result<String>,
    latest_version: Option<String>,
}

fn outcome(message: Result<String>) -> HandleOutcome {
    HandleOutcome {
        message,
        latest_version: None,
    }
}

async fn handle_request(
    client: &Client,
    config: &UpdateConfig,
    request: &UpdateRequest,
) -> HandleOutcome {
    match request.action.as_str() {
        "check" => match fetch_latest_version(client, config).await {
            Ok(wanted) => {
                let current = installed_version(config)
                    .unwrap_or_else(|| normalize_version(env!("CARGO_PKG_VERSION")));
                let message = if compare_versions(&wanted, &current) == Ordering::Greater {
                    format!("发现新版本 {wanted}（当前 {current}）")
                } else {
                    format!("已是最新版本 {current}（最新发布 {wanted}）")
                };
                HandleOutcome {
                    message: Ok(message),
                    latest_version: Some(wanted),
                }
            }
            Err(err) => outcome(Err(err)),
        },
        "apply" => match fetch_latest_version(client, config).await {
            Ok(wanted) => {
                let current = installed_version(config)
                    .unwrap_or_else(|| normalize_version(env!("CARGO_PKG_VERSION")));
                if compare_versions(&wanted, &current) != Ordering::Greater {
                    return HandleOutcome {
                        message: Ok(format!("已是最新版本 {current}（最新发布 {wanted}）")),
                        latest_version: Some(wanted),
                    };
                }
                let message = match UpgradeLock::acquire(&config.lock_dir) {
                    Ok(_lock) => match apply_update(client, config, &wanted).await {
                        Ok(()) => Ok(format!("已升级 {current} → {wanted}")),
                        Err(err) => Err(err),
                    },
                    Err(err) => Err(err),
                };
                HandleOutcome {
                    message,
                    latest_version: Some(wanted),
                }
            }
            Err(err) => outcome(Err(err)),
        },
        "rollback" => outcome(perform_rollback(client, config).await),
        "restart" => outcome(perform_restart(client, config).await),
        other => outcome(Err(anyhow!("unknown upgrade action '{other}'"))),
    }
}

async fn run_loop(client: Client, config: UpdateConfig) -> Result<()> {
    let mut status = HelperStatus {
        updated_at_ms: now_ms(),
        current_version: normalize_version(env!("CARGO_PKG_VERSION")),
        installed_version: installed_version(&config),
        auto_update: config.auto_update,
        interval_secs: config.interval.as_secs(),
        last_check_at_ms: None,
        latest_version: None,
        handling: None,
        last_result: None,
    };
    write_status(&config, &status)?;
    log(&format!(
        "upgrade helper running: version {}, request dir {}, auto update {} (initial delay {}s, interval {}s)",
        status.current_version,
        config.request_dir.display(),
        if config.auto_update { "on" } else { "off" },
        config.initial_delay.as_secs(),
        config.interval.as_secs()
    ));

    let mut next_auto = Instant::now() + config.initial_delay;
    let mut last_heartbeat = Instant::now();
    loop {
        if let Some(request) = take_request(&config) {
            log(&format!(
                "handling '{}' request {}",
                request.action, request.id
            ));
            status.handling = Some(Handling {
                id: request.id.clone(),
                action: request.action.clone(),
                started_at_ms: now_ms(),
            });
            status.updated_at_ms = now_ms();
            let _ = write_status(&config, &status);

            let outcome = handle_request(&client, &config, &request).await;
            if let Some(latest) = outcome.latest_version {
                status.latest_version = Some(latest);
            }
            let result = match &outcome.message {
                Ok(message) => {
                    log(message);
                    UpdateResult {
                        id: request.id.clone(),
                        action: request.action.clone(),
                        ok: true,
                        message: message.clone(),
                        finished_at_ms: now_ms(),
                    }
                }
                Err(err) => {
                    let message = format!("{err:#}");
                    log(&format!("'{}' failed: {message}", request.action));
                    UpdateResult {
                        id: request.id.clone(),
                        action: request.action.clone(),
                        ok: false,
                        message,
                        finished_at_ms: now_ms(),
                    }
                }
            };
            status.last_result = Some(result);
            status.handling = None;
            status.installed_version = installed_version(&config);
            status.updated_at_ms = now_ms();
            let _ = write_status(&config, &status);
            last_heartbeat = Instant::now();
            continue;
        }

        if config.auto_update && Instant::now() >= next_auto {
            if let Err(err) = run_once(&client, &config, false).await {
                log(&format!("automatic update check failed: {err:#}"));
            }
            if let Ok(latest) = fetch_latest_version(&client, &config).await {
                status.latest_version = Some(latest);
            }
            status.last_check_at_ms = Some(now_ms());
            status.installed_version = installed_version(&config);
            status.updated_at_ms = now_ms();
            let _ = write_status(&config, &status);
            last_heartbeat = Instant::now();
            next_auto = Instant::now() + config.interval;
        }

        if last_heartbeat.elapsed() >= STATUS_HEARTBEAT {
            status.updated_at_ms = now_ms();
            status.installed_version = installed_version(&config);
            let _ = write_status(&config, &status);
            last_heartbeat = Instant::now();
        }

        tokio::time::sleep(LOOP_POLL).await;
    }
}

pub async fn run_cli(args: &[String]) -> Result<()> {
    let action = args.first().map(String::as_str).unwrap_or("run");
    let config = UpdateConfig::from_env()?;
    let client = build_client()?;
    match action {
        "check" => {
            let current = normalize_version(env!("CARGO_PKG_VERSION"));
            let wanted = fetch_latest_version(&client, &config).await?;
            println!("current={current} latest={wanted}");
            if compare_versions(&wanted, &current) == Ordering::Greater {
                log(&format!("update available: {current} -> {wanted}"));
            } else {
                log("already running the latest release");
            }
            Ok(())
        }
        "apply" => {
            let _lock = UpgradeLock::acquire(&config.lock_dir)?;
            let wanted = fetch_latest_version(&client, &config).await?;
            apply_update(&client, &config, &wanted).await
        }
        "run" => {
            // Honour a single request from the web panel if one is waiting,
            // otherwise perform one regular update check.
            if let Some(request) = take_request(&config) {
                let result = handle_request(&client, &config, &request).await;
                match result.message {
                    Ok(message) => log(&message),
                    Err(err) => log(&format!("'{}' failed: {err:#}", request.action)),
                }
                Ok(())
            } else {
                run_once(&client, &config, false).await
            }
        }
        "loop" => run_loop(client, config).await,
        other => bail!("unknown self-update command '{other}'; use check, apply, run or loop"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use tempfile::tempdir;

    #[test]
    fn request_dir_created_by_the_helper_matches_the_data_dir_owner() {
        let directory = tempdir().expect("temp dir");
        let data_dir = directory.path().join("data");
        fs::create_dir(&data_dir).expect("data dir");
        let request_dir = data_dir.join("update");

        ensure_request_dir(&request_dir).expect("create request dir");
        assert!(request_dir.is_dir());
        // Callers use this directory for requests, so it is idempotent.
        ensure_request_dir(&request_dir).expect("existing request dir");

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let data = fs::metadata(&data_dir).expect("data metadata");
            let created = fs::metadata(&request_dir).expect("request metadata");
            assert_eq!(created.uid(), data.uid());
            assert_eq!(created.gid(), data.gid());
        }
    }

    #[test]
    fn version_normalization_and_comparison_are_strict() {
        assert_eq!(normalize_version(" v0.2.0\n"), "0.2.0");
        assert!(validate_version("0.2.0-rc.1").is_ok());
        assert!(validate_version("0.2.0/../../bad").is_err());
        assert_eq!(compare_versions("0.2.0", "0.1.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "0.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.1.0", "0.1.1"), Ordering::Less);
    }

    #[tokio::test]
    async fn downloadable_update_is_hash_checked_installed_and_backed_up() {
        let payload = b"new-powerd-binary".to_vec();
        let digest = hex::encode(Sha256::digest(&payload));
        let app = Router::new()
            .route("/VERSION", get(|| async { "9.9.9\n" }))
            .route(
                "/powerd-test",
                get({
                    let payload = payload.clone();
                    move || async move { payload }
                }),
            )
            .route(
                "/powerd-test.sha256",
                get({
                    let digest = digest.clone();
                    move || async move { format!("{digest}  powerd-test\n") }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve mock");
        });

        let directory = tempdir().expect("temp dir");
        let bin_path = directory.path().join("powerd");
        fs::write(&bin_path, b"old-powerd-binary").expect("write old binary");
        let config = UpdateConfig {
            base_url: format!("http://{address}"),
            asset: "powerd-test".into(),
            checksum_asset: "powerd-test.sha256".into(),
            health_url: format!("http://{address}/health"),
            auto_update: true,
            interval: Duration::from_secs(60),
            initial_delay: Duration::from_secs(0),
            bin_path: bin_path.clone(),
            lock_dir: directory.path().join("upgrade.lock"),
            request_dir: directory.path().join("update"),
            skip_restart: true,
            verify_binary: false,
        };
        let client = build_client().expect("client");
        let wanted = fetch_latest_version(&client, &config)
            .await
            .expect("latest version");
        assert_eq!(wanted, "9.9.9");
        apply_update(&client, &config, &wanted)
            .await
            .expect("apply update");
        assert_eq!(fs::read(&bin_path).expect("read new binary"), payload);
        assert_eq!(
            fs::read(directory.path().join("powerd.prev")).expect("read backup"),
            b"old-powerd-binary"
        );
        assert_eq!(
            fs::read_to_string(&bin_path).expect("read binary as text"),
            "new-powerd-binary"
        );
        server.abort();
    }

    #[tokio::test]
    async fn checksum_mismatch_never_replaces_binary() {
        let app = Router::new()
            .route("/VERSION", get(|| async { "9.9.9\n" }))
            .route("/powerd-test", get(|| async { "tampered" }))
            .route(
                "/powerd-test.sha256",
                get(|| async { "0000000000000000000000000000000000000000000000000000000000000000  powerd-test\n" }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve mock");
        });
        let directory = tempdir().expect("temp dir");
        let bin_path = directory.path().join("powerd");
        fs::write(&bin_path, b"old").expect("write old binary");
        let config = UpdateConfig {
            base_url: format!("http://{address}"),
            asset: "powerd-test".into(),
            checksum_asset: "powerd-test.sha256".into(),
            health_url: format!("http://{address}/health"),
            auto_update: true,
            interval: Duration::from_secs(60),
            initial_delay: Duration::from_secs(0),
            bin_path: bin_path.clone(),
            lock_dir: directory.path().join("upgrade.lock"),
            request_dir: directory.path().join("update"),
            skip_restart: true,
            verify_binary: false,
        };
        let client = build_client().expect("client");
        let error = apply_update(&client, &config, "9.9.9")
            .await
            .expect_err("checksum mismatch must fail");
        assert!(error.to_string().contains("checksum mismatch"));
        assert_eq!(fs::read(&bin_path).expect("read old binary"), b"old");
        server.abort();
    }
}
