use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use power_api::{build_router, AppState, AuthState};
use power_drivers::{run_gpio_pulse_helper, GPIO_PULSE_HELPER_COMMAND};
use power_service::Service;
use power_store::password::hash_password;
use power_store::{SecretCipher, Store};
use rand::RngCore;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

mod mdns;
mod self_update;

const HELP: &str = "powerd - remote power management service

Usage:
  powerd init    Initialize key files and database
  powerd serve   Start the HTTP service and background monitors; creates the
                 first administrator when no users exist
  powerd self-update [check|apply|run|loop]
                 Check for or install signed-release powerd updates from GitHub
                 Releases, verify SHA-256, restart and roll back on failure
  powerd --version
                 Print the compiled service version

Environment:
  POWERD_BIND              Listen address (default 0.0.0.0:80)
  POWERD_MDNS_ENABLED      Publish the HTTP service via mDNS
                           (default true for non-loopback listeners)
  POWERD_MDNS_HOSTNAME     Single-label mDNS hostname (default powerd,
                           published as powerd.local)
  POWERD_MDNS_PORT         Port published in the mDNS SRV record
                           (default: actual POWERD_BIND port)
  POWERD_DB                SQLite database path (default /var/lib/powerd/powerd.db)
  POWERD_FIRMWARE_DIR      OTA firmware store (default: firmware/ beside POWERD_DB)
  POWERD_UPDATE_REQUEST_DIR  Directory shared with the root upgrade helper
                           (default: update/ beside POWERD_DB)
  POWERD_BIN_PATH          Installed binary replaced by self-update
                           (default /usr/local/bin/powerd)
  POWERD_MASTER_KEY_FILE   Secret encryption key file (0600)
  POWERD_JWT_KEY_FILE      JWT signing key file (0600)
  POWERD_ADMIN_USERNAME    Bootstrap administrator name when no users exist
  POWERD_ADMIN_PASSWORD    Bootstrap administrator password (minimum 8 chars)
  POWERD_COOKIE_SECURE     Set true when served through HTTPS
  POWERD_ACCESS_TTL_SECS   Access token lifetime (default 900)
  POWERD_REFRESH_TTL_SECS  Refresh cookie lifetime (default 2592000)
  POWERD_LOG_FORMAT        Set json for structured logs (default text)
  RUST_LOG                 Log filter (default powerd=info,tower_http=info,power_service=info)
  POWERD_AUTO_UPDATE       Let the upgrade helper run automatic periodic
                           update checks (true/false); on-demand requests from
                           the web panel are handled either way
  POWERD_UPDATE_BASE_URL   Release download base (default: GitHub latest)
  POWERD_UPDATE_INTERVAL_SECS      Automatic update check interval (default 86400)
  POWERD_UPDATE_INITIAL_DELAY_SECS Automatic loop startup delay (default 300)
";

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("powerd: {err:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let command = std::env::args().nth(1).unwrap_or_else(|| "serve".into());
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("powerd {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "init" => {
            init_tracing(false);
            initialize(false).await.map(|_| ())
        }
        "serve" => {
            init_tracing(true);
            serve().await
        }
        "self-update" => {
            let args = std::env::args().skip(2).collect::<Vec<_>>();
            self_update::run_cli(&args).await
        }
        GPIO_PULSE_HELPER_COMMAND => {
            let args = std::env::args().skip(2).collect::<Vec<_>>();
            run_gpio_pulse_helper(&args).map_err(|err| anyhow!(err))
        }
        other => bail!("unknown command '{other}'. Run 'powerd --help'."),
    }
}

fn init_tracing(include_http: bool) {
    let default_filter = if include_http {
        "powerd=info,tower_http=info,power_service=info"
    } else {
        "powerd=info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if matches!(
        std::env::var("POWERD_LOG_FORMAT")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "json"
    ) {
        builder.json().init();
    } else {
        builder.init();
    }
}

#[derive(Debug, Clone)]
struct Paths {
    database: PathBuf,
    master_key: PathBuf,
    jwt_key: PathBuf,
}

impl Paths {
    fn from_env() -> Self {
        Self {
            database: PathBuf::from(env_or("POWERD_DB", "/var/lib/powerd/powerd.db")),
            master_key: PathBuf::from(env_or(
                "POWERD_MASTER_KEY_FILE",
                "/var/lib/powerd/master.key",
            )),
            jwt_key: PathBuf::from(env_or("POWERD_JWT_KEY_FILE", "/var/lib/powerd/jwt.key")),
        }
    }
}

fn maintenance_paths(paths: &Paths) -> power_api::maintenance::MaintenancePaths {
    power_api::maintenance::MaintenancePaths::new(
        paths.database.clone(),
        paths.master_key.clone(),
        paths.jwt_key.clone(),
        power_api::default_firmware_dir(),
    )
}

/// Commit a restore that an administrator staged from the web panel. This must
/// run before the database (and the keys) are opened. A failure is reported
/// but does not stop the service: the stage routine rolls back, so the current
/// database is still intact.
fn apply_pending_restore(
    maintenance: &power_api::maintenance::MaintenancePaths,
    fatal: bool,
) -> Result<()> {
    if let Err(err) = maintenance.ensure_runtime_dirs() {
        tracing::warn!(error = %err, "could not create maintenance directories");
    }
    match power_api::maintenance::apply_staged_restore(maintenance) {
        Ok(Some(applied)) => {
            tracing::warn!(
                source = %applied.source,
                backup_id = ?applied.backup_id,
                staged_at = %applied.staged_at,
                "staged database restore applied"
            );
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(err) => {
            tracing::error!(
                error = %err.message,
                "staged restore failed and was rolled back; continuing with the current database"
            );
            if fatal {
                return Err(anyhow!("staged restore failed: {}", err.message));
            }
            Ok(())
        }
    }
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_bool(name: &str, default: bool) -> Result<bool> {
    match std::env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => bail!("{name} must be true or false"),
        },
        Err(_) => Ok(default),
    }
}

fn env_u64(name: &str, default: u64) -> Result<u64> {
    match std::env::var(name) {
        Ok(value) => value
            .trim()
            .parse::<u64>()
            .with_context(|| format!("{name} must be an unsigned integer")),
        Err(_) => Ok(default),
    }
}

fn env_port(name: &str, default: u16) -> Result<u16> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => {
            let port = value
                .trim()
                .parse::<u16>()
                .with_context(|| format!("{name} must be a port between 1 and 65535"))?;
            if port == 0 {
                bail!("{name} must be a port between 1 and 65535");
            }
            Ok(port)
        }
        _ => Ok(default),
    }
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("could not protect {}", parent.display()))?;
            }
        }
    }
    Ok(())
}

fn check_private_file(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("could not inspect {}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        bail!("{} must be a regular file, not a symlink", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o600 {
            bail!(
                "{} has permissions {:04o}; run chmod 600 {}",
                path.display(),
                mode,
                path.display()
            );
        }
    }
    Ok(())
}

fn load_master_cipher(path: &Path) -> Result<SecretCipher> {
    if path.exists() {
        check_private_file(path)?;
        let content = fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        return SecretCipher::from_key_bytes(content.trim().as_bytes())
            .map_err(|err| anyhow!(err.to_string()));
    }
    ensure_parent(path)?;
    SecretCipher::load_or_create(path).map_err(|err| anyhow!(err.to_string()))
}

fn load_or_create_jwt_key(path: &Path) -> Result<Vec<u8>> {
    if path.exists() {
        check_private_file(path)?;
        let content = fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let key = hex::decode(content.trim())
            .with_context(|| format!("{} must contain hexadecimal bytes", path.display()))?;
        if key.len() < 32 {
            bail!("{} must contain at least 32 key bytes", path.display());
        }
        return Ok(key);
    }
    ensure_parent(path)?;
    let mut key = vec![0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            writeln!(file, "{}", hex::encode(&key))
                .with_context(|| format!("could not write {}", path.display()))?;
            file.sync_all()?;
            Ok(key)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => load_or_create_jwt_key(path),
        Err(err) => Err(err).with_context(|| format!("could not create {}", path.display())),
    }
}

async fn connect_store(paths: &Paths) -> Result<Arc<Store>> {
    let cipher = load_master_cipher(&paths.master_key)?;
    ensure_parent(&paths.database)?;
    let store = Arc::new(
        Store::connect_file(&paths.database, cipher)
            .await
            .with_context(|| format!("could not open {}", paths.database.display()))?,
    );
    #[cfg(unix)]
    if paths.database.exists() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&paths.database, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("could not protect {}", paths.database.display()))?;
    }
    Ok(store)
}

async fn bootstrap_admin(store: &Store) -> Result<()> {
    if store.count_users().await? > 0 {
        return Ok(());
    }
    let username = std::env::var("POWERD_ADMIN_USERNAME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let password = std::env::var("POWERD_ADMIN_PASSWORD")
        .ok()
        .filter(|value| !value.is_empty());
    match (username, password) {
        (Some(username), Some(password)) => {
            if password.len() < 8 {
                bail!("POWERD_ADMIN_PASSWORD must contain at least 8 characters");
            }
            let hash = hash_password(&password).map_err(|err| anyhow!(err.to_string()))?;
            store
                .create_user(&username, &hash, "admin")
                .await
                .with_context(|| format!("could not create bootstrap administrator {username}"))?;
            tracing::info!(%username, "bootstrap administrator created");
            Ok(())
        }
        (None, None) => bail!(
            "no users exist; set POWERD_ADMIN_USERNAME and POWERD_ADMIN_PASSWORD for the first start"
        ),
        _ => bail!(
            "POWERD_ADMIN_USERNAME and POWERD_ADMIN_PASSWORD must be provided together"
        ),
    }
}

async fn initialize(bootstrap: bool) -> Result<Paths> {
    let paths = Paths::from_env();
    apply_pending_restore(&maintenance_paths(&paths), true)?;
    let _ = load_master_cipher(&paths.master_key)?;
    let _ = load_or_create_jwt_key(&paths.jwt_key)?;
    let store = connect_store(&paths).await?;
    if bootstrap {
        bootstrap_admin(&store).await?;
    }
    tracing::info!(
        database = %paths.database.display(),
        "database initialized"
    );
    Ok(paths)
}

async fn serve() -> Result<()> {
    let paths = Paths::from_env();
    let maintenance = Arc::new(maintenance_paths(&paths));
    apply_pending_restore(&maintenance, false)?;
    let jwt_key = load_or_create_jwt_key(&paths.jwt_key)?;
    let store = connect_store(&paths).await?;
    bootstrap_admin(&store).await?;

    let access_ttl = env_u64("POWERD_ACCESS_TTL_SECS", 900)?;
    let refresh_ttl = env_u64("POWERD_REFRESH_TTL_SECS", 30 * 24 * 60 * 60)?;
    if !(60..=86_400).contains(&access_ttl) {
        bail!("POWERD_ACCESS_TTL_SECS must be between 60 and 86400");
    }
    if refresh_ttl < access_ttl || refresh_ttl > 366 * 24 * 60 * 60 {
        bail!("POWERD_REFRESH_TTL_SECS must be at least the access TTL and no more than one year");
    }
    let auth = Arc::new(AuthState::new(
        Arc::clone(&store),
        &jwt_key,
        Duration::from_secs(access_ttl),
        Duration::from_secs(refresh_ttl),
        env_bool("POWERD_COOKIE_SECURE", false)?,
    )?);

    let service = Arc::new(Service::new(Arc::clone(&store)).await?);
    service.start_background_tasks().await;
    let mut state = AppState::new(Arc::clone(&service), auth);
    state.maintenance = Arc::clone(&maintenance);
    let app = build_router(state);
    let bind = env_or("POWERD_BIND", "0.0.0.0:80");
    let listener = TcpListener::bind(&bind)
        .await
        .with_context(|| format!("could not bind {bind}"))?;
    let listener_addr = listener
        .local_addr()
        .context("could not read the listener address")?;
    tracing::info!(
        %bind,
        listen_port = listener_addr.port(),
        database = %paths.database.display(),
        version = env!("CARGO_PKG_VERSION"),
        "powerd listening"
    );
    let mdns = if env_bool("POWERD_MDNS_ENABLED", !listener_addr.ip().is_loopback())? {
        let hostname = env_or("POWERD_MDNS_HOSTNAME", mdns::DEFAULT_HOSTNAME);
        let port = env_port("POWERD_MDNS_PORT", listener_addr.port())?;
        match mdns::MdnsResponder::start(&hostname, port) {
            Ok(responder) => {
                tracing::info!(
                    hostname = %responder.hostname(),
                    port = responder.port(),
                    url = %responder.url(),
                    "mDNS responder active"
                );
                Some(responder)
            }
            Err(err) => {
                tracing::warn!(
                    error = %format!("{err:#}"),
                    "mDNS responder unavailable; HTTP service continues"
                );
                None
            }
        }
    } else {
        tracing::info!("mDNS responder disabled");
        None
    };
    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("HTTP server failed");
    if let Some(responder) = mdns {
        responder.shutdown();
    }
    tracing::info!("shutdown requested; releasing hardware relays");
    service.shutdown().await;
    serve_result?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "could not install Ctrl+C handler");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "could not install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
