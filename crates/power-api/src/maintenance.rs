//! Backup, restore and upgrade support for the powerd server.
//!
//! Backups are self-contained `.tar.gz` archives holding a consistent SQLite
//! snapshot (`VACUUM INTO`), the secret-encryption key, the JWT key and an
//! optional copy of the OTA firmware store. Restores are validated and staged
//! and only swapped in by `powerd serve` at the next start, because replacing
//! an open SQLite database underneath the running service would corrupt it.
//!
//! Upgrading the binary needs root, while the API runs as the unprivileged
//! `powerd` user. The API therefore writes a small request file that the root
//! owned `powerd self-update loop` picks up and executes; its status file is
//! read back by the API.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use power_core::node_protocol::now_ms;
use power_store::crypto::SecretCipher;
use power_store::models::now_iso;
use power_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::runtime::default_firmware_dir;

pub const BACKUP_FORMAT: &str = "powerd-backup";
pub const BACKUP_FORMAT_VERSION: u32 = 1;
pub const BACKUP_EXTENSION: &str = ".tar.gz";
pub const MAX_BACKUP_UPLOAD_BYTES: usize = 128 * 1024 * 1024;
const MAX_BACKUP_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DATABASE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_KEY_BYTES: u64 = 4096;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_FIRMWARE_FILE_BYTES: u64 = 8 * 1024 * 1024;
const STATUS_FILE: &str = "status.json";
const REQUEST_FILE: &str = "request.json";
const MARKER_FILE: &str = "staged.json";
const HELPER_FRESH_MS: i64 = 120_000;
const KEEP_PREVIOUS_RESTORES: usize = 3;

const UPDATE_ACTIONS: [&str; 4] = ["check", "apply", "rollback", "restart"];

#[derive(Debug, Clone)]
pub struct MaintenancePaths {
    pub database: PathBuf,
    pub master_key: PathBuf,
    pub jwt_key: PathBuf,
    pub firmware_dir: PathBuf,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|value| !value.as_os_str().is_empty())
}

impl MaintenancePaths {
    pub fn from_env() -> Self {
        Self {
            database: env_path("POWERD_DB")
                .unwrap_or_else(|| PathBuf::from("/var/lib/powerd/powerd.db")),
            master_key: env_path("POWERD_MASTER_KEY_FILE")
                .unwrap_or_else(|| PathBuf::from("/var/lib/powerd/master.key")),
            jwt_key: env_path("POWERD_JWT_KEY_FILE")
                .unwrap_or_else(|| PathBuf::from("/var/lib/powerd/jwt.key")),
            firmware_dir: default_firmware_dir(),
        }
    }

    pub fn new(
        database: PathBuf,
        master_key: PathBuf,
        jwt_key: PathBuf,
        firmware_dir: PathBuf,
    ) -> Self {
        Self {
            database,
            master_key,
            jwt_key,
            firmware_dir,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        match self.database.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("/var/lib/powerd"),
        }
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir().join("backups")
    }

    pub fn update_dir(&self) -> PathBuf {
        env_path("POWERD_UPDATE_REQUEST_DIR").unwrap_or_else(|| self.data_dir().join("update"))
    }

    pub fn restore_dir(&self) -> PathBuf {
        self.data_dir().join("restore")
    }

    /// Create the directories the service writes backups, restore staging and
    /// update requests into. Called once at startup; failures are not fatal
    /// for the rest of the service.
    pub fn ensure_runtime_dirs(&self) -> std::io::Result<()> {
        for dir in [self.backups_dir(), self.update_dir(), self.restore_dir()] {
            fs::create_dir_all(&dir)?;
            set_mode(&dir, 0o700).ok();
        }
        Ok(())
    }
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn internal_error(context: &str, err: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %err, "maintenance operation failed");
    ApiError::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "maintenance_failed",
        format!("{context}: {err}"),
    )
}

fn sync_dir(path: &Path) {
    if let Ok(directory) = File::open(path) {
        let _ = directory.sync_all();
    }
}

/// Write `data` to `dir/name` atomically with restrictive permissions.
fn write_atomic(dir: &Path, name: &str, data: &[u8], mode: u32) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{name}.{}.tmp", Uuid::new_v4().simple()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        set_mode(&tmp, mode)?;
        fs::rename(&tmp, dir.join(name))?;
        sync_dir(dir);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn file_mtime_secs(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0)
        })
}

fn file_mtime_iso(metadata: &fs::Metadata) -> String {
    metadata
        .modified()
        .ok()
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or_else(chrono::Utc::now)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

// ---------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

pub fn valid_backup_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.starts_with("powerd-backup-")
        && id.ends_with(BACKUP_EXTENSION)
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn backup_path(paths: &MaintenancePaths, id: &str) -> ApiResult<PathBuf> {
    if !valid_backup_id(id) {
        return Err(ApiError::bad_request("invalid backup id"));
    }
    let path = paths.backups_dir().join(id);
    let metadata =
        fs::symlink_metadata(&path).map_err(|_| ApiError::not_found("backup not found"))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(ApiError::not_found("backup not found"));
    }
    Ok(path)
}

pub fn list_backups(paths: &MaintenancePaths) -> ApiResult<Vec<BackupInfo>> {
    let dir = paths.backups_dir();
    let mut items = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(items),
        Err(err) => return Err(internal_error("读取备份目录失败", err)),
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        if !valid_backup_id(&file_name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        items.push(BackupInfo {
            id: file_name.clone(),
            file_name,
            size_bytes: metadata.len(),
            modified_at: file_mtime_iso(&metadata),
        });
    }
    items.sort_by(|left, right| right.modified_at.cmp(&left.modified_at));
    Ok(items)
}

pub fn read_backup(paths: &MaintenancePaths, id: &str) -> ApiResult<(String, Vec<u8>)> {
    let path = backup_path(paths, id)?;
    let metadata = fs::metadata(&path).map_err(|err| internal_error("读取备份失败", err))?;
    if metadata.len() > MAX_BACKUP_DOWNLOAD_BYTES {
        return Err(ApiError::unprocessable("备份文件过大，无法通过接口下载"));
    }
    let bytes = fs::read(&path).map_err(|err| internal_error("读取备份失败", err))?;
    Ok((id.to_string(), bytes))
}

pub fn delete_backup(paths: &MaintenancePaths, id: &str) -> ApiResult<()> {
    let path = backup_path(paths, id)?;
    fs::remove_file(&path).map_err(|err| internal_error("删除备份失败", err))
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupManifest {
    format: String,
    format_version: u32,
    created_at: String,
    service_version: String,
    hostname: String,
    database_bytes: u64,
    #[serde(default)]
    includes: BackupIncludes,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BackupIncludes {
    #[serde(default)]
    database: bool,
    #[serde(default)]
    master_key: bool,
    #[serde(default)]
    jwt_key: bool,
    #[serde(default)]
    firmware: bool,
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "powerd".into())
}

struct ArchiveInputs {
    manifest: Vec<u8>,
    settings: Vec<u8>,
    database: PathBuf,
    master_key: Option<PathBuf>,
    jwt_key: Option<PathBuf>,
    firmware: Vec<(String, PathBuf)>,
}

fn append_bytes<W: Write>(
    tar: &mut tar::Builder<W>,
    name: &str,
    data: &[u8],
    mode: u32,
    mtime: u64,
) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header.set_cksum();
    tar.append_data(&mut header, name, data)
}

fn append_file<W: Write>(
    tar: &mut tar::Builder<W>,
    name: &str,
    path: &Path,
    mode: u32,
) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut header = tar::Header::new_gnu();
    header.set_size(metadata.len());
    header.set_mode(mode);
    header.set_mtime(file_mtime_secs(&metadata));
    header.set_cksum();
    tar.append_data(&mut header, name, &mut file)
}

fn build_archive(dest: &Path, inputs: ArchiveInputs) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(dest)?;
    let encoder = GzEncoder::new(file, Compression::default());
    let mut tar = tar::Builder::new(encoder);
    let now = fs::metadata(dest)
        .map(|metadata| file_mtime_secs(&metadata))
        .unwrap_or(0);
    append_bytes(&mut tar, "manifest.json", &inputs.manifest, 0o600, now)?;
    append_file(&mut tar, "powerd.db", &inputs.database, 0o600)?;
    if let Some(path) = &inputs.master_key {
        append_file(&mut tar, "master.key", path, 0o600)?;
    }
    if let Some(path) = &inputs.jwt_key {
        append_file(&mut tar, "jwt.key", path, 0o600)?;
    }
    append_bytes(&mut tar, "settings.json", &inputs.settings, 0o600, now)?;
    for (name, path) in &inputs.firmware {
        append_file(&mut tar, &format!("firmware/{name}"), path, 0o600)?;
    }
    let encoder = tar.into_inner()?;
    let file = encoder.finish()?;
    file.sync_all()?;
    Ok(())
}

fn collect_firmware(paths: &MaintenancePaths) -> std::io::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    let entries = match fs::read_dir(&paths.firmware_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(err) => return Err(err),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !valid_archive_name(&name) {
            continue;
        }
        if entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            files.push((name, entry.path()));
        }
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn valid_archive_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// Create a backup archive on the device and return its metadata.
pub async fn create_backup(
    store: &Store,
    paths: &MaintenancePaths,
    include_firmware: bool,
) -> ApiResult<BackupInfo> {
    paths
        .ensure_runtime_dirs()
        .map_err(|err| internal_error("创建备份目录失败", err))?;

    let dir = paths.backups_dir();
    let snapshot = dir.join(format!(".snapshot-{}.db", Uuid::new_v4().simple()));
    store
        .vacuum_into(&snapshot)
        .await
        .map_err(|err| internal_error("生成数据库快照失败", err))?;

    let cleanup = |path: PathBuf| {
        let _ = fs::remove_file(path);
    };

    let database_bytes = match fs::metadata(&snapshot) {
        Ok(metadata) => metadata.len(),
        Err(err) => {
            cleanup(snapshot);
            return Err(internal_error("读取数据库快照失败", err));
        }
    };

    let master_key = fs::metadata(&paths.master_key)
        .ok()
        .map(|_| paths.master_key.clone());
    let jwt_key = fs::metadata(&paths.jwt_key)
        .ok()
        .map(|_| paths.jwt_key.clone());
    let firmware = if include_firmware {
        match collect_firmware(paths) {
            Ok(files) => files,
            Err(err) => {
                cleanup(snapshot);
                return Err(internal_error("读取固件目录失败", err));
            }
        }
    } else {
        Vec::new()
    };

    let settings = match store.get_settings().await {
        Ok(values) => serde_json::to_vec_pretty(&values).unwrap_or_else(|_| b"{}".to_vec()),
        Err(err) => {
            cleanup(snapshot);
            return Err(ApiError::from(err));
        }
    };

    let manifest = BackupManifest {
        format: BACKUP_FORMAT.into(),
        format_version: BACKUP_FORMAT_VERSION,
        created_at: now_iso(),
        service_version: env!("CARGO_PKG_VERSION").into(),
        hostname: hostname(),
        database_bytes,
        includes: BackupIncludes {
            database: true,
            master_key: master_key.is_some(),
            jwt_key: jwt_key.is_some(),
            firmware: !firmware.is_empty(),
        },
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| internal_error("序列化备份清单失败", err))?;
    let inputs = ArchiveInputs {
        manifest: manifest_bytes,
        settings,
        database: snapshot.clone(),
        master_key,
        jwt_key,
        firmware,
    };

    let temp_archive = dir.join(format!(".backup-{}.tar.gz", Uuid::new_v4().simple()));
    let build_path = temp_archive.clone();
    let build_result =
        tokio::task::spawn_blocking(move || build_archive(&build_path, inputs)).await;
    cleanup(snapshot);
    match build_result {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            cleanup(temp_archive);
            return Err(internal_error("写入备份归档失败", err));
        }
        Err(err) => {
            cleanup(temp_archive);
            return Err(internal_error("备份任务失败", err));
        }
    }

    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let mut id = format!("powerd-backup-{stamp}{BACKUP_EXTENSION}");
    let mut counter = 2;
    while dir.join(&id).exists() {
        id = format!("powerd-backup-{stamp}-{counter}{BACKUP_EXTENSION}");
        counter += 1;
    }
    let final_path = dir.join(&id);
    if let Err(err) = fs::rename(&temp_archive, &final_path) {
        cleanup(temp_archive);
        return Err(internal_error("保存备份文件失败", err));
    }
    sync_dir(&dir);
    let metadata = fs::metadata(&final_path).map_err(|err| internal_error("读取备份失败", err))?;

    Ok(BackupInfo {
        id: id.clone(),
        file_name: id,
        size_bytes: metadata.len(),
        modified_at: file_mtime_iso(&metadata),
    })
}

// ---------------------------------------------------------------------
// Restore staging
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct StagedRestore {
    pub source: String,
    pub backup_id: Option<String>,
    pub staged_at: String,
    pub service_version: String,
    pub created_at: String,
    pub database_bytes: u64,
    pub includes_master_key: bool,
    pub includes_jwt_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RestoreMarker {
    staged_at: String,
    source: String,
    backup_id: Option<String>,
    staging: String,
    restore_database: bool,
    restore_master_key: bool,
    restore_jwt_key: bool,
    manifest_service_version: String,
}

fn staging_dir_name() -> String {
    format!("staging-{}", Uuid::new_v4().simple())
}

fn valid_staging_name(name: &str) -> bool {
    name.starts_with("staging-")
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

fn entry_name(entry_path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for component in entry_path.components() {
        match component {
            Component::Normal(value) => parts.push(value.to_string_lossy().to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn extract_limited<R: Read>(reader: &mut R, size: u64, limit: u64) -> std::io::Result<Vec<u8>> {
    if size > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "archive entry is too large",
        ));
    }
    let mut buffer = Vec::with_capacity(size as usize);
    reader.take(limit + 1).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "archive entry is too large",
        ));
    }
    Ok(buffer)
}

fn validate_master_key(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    SecretCipher::from_key_bytes(text.trim().as_bytes()).is_ok()
}

fn validate_jwt_key(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    match hex::decode(text.trim()) {
        Ok(key) => key.len() >= 32,
        Err(_) => false,
    }
}

async fn validate_database_snapshot(path: &Path) -> ApiResult<()> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|err| ApiError::unprocessable(format!("备份中的数据库无法打开：{err}")))?;

    let result = async {
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&pool)
            .await
            .map_err(|err| ApiError::unprocessable(format!("数据库完整性检查失败：{err}")))?;
        if integrity != "ok" {
            return Err(ApiError::unprocessable(format!(
                "备份中的数据库未通过完整性检查：{integrity}"
            )));
        }
        let version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
        )
        .fetch_one(&pool)
        .await
        .map_err(|err| ApiError::unprocessable(format!("读取数据库版本失败：{err}")))?;
        let latest = Store::latest_migration_version();
        if version > latest {
            return Err(ApiError::unprocessable(format!(
                "备份由更新的版本创建（数据库版本 {version} > 当前支持 {latest}），请先升级服务再恢复"
            )));
        }
        let admins: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled = 0")
                .fetch_one(&pool)
                .await
                .map_err(|err| ApiError::unprocessable(format!("读取用户表失败：{err}")))?;
        if admins < 1 {
            return Err(ApiError::unprocessable(
                "备份中没有可用的管理员账号，恢复后会无法登录，已拒绝",
            ));
        }
        Ok(())
    }
    .await;

    pool.close().await;
    result
}

/// Validate a backup archive and stage its database and keys for the next
/// service start. The archive is fully parsed in memory before anything is
/// written.
pub fn stage_restore(
    paths: &MaintenancePaths,
    archive: &[u8],
    source: &str,
    backup_id: Option<&str>,
) -> ApiResult<StagedRestore> {
    if archive.len() < 64 {
        return Err(ApiError::bad_request("备份文件过小，不是有效的归档"));
    }
    if archive.len() > MAX_BACKUP_UPLOAD_BYTES {
        return Err(ApiError::unprocessable("备份文件超过 128 MiB 上限"));
    }
    paths
        .ensure_runtime_dirs()
        .map_err(|err| internal_error("创建恢复目录失败", err))?;

    let staging_name = staging_dir_name();
    let staging = paths.restore_dir().join(&staging_name);
    fs::create_dir_all(&staging).map_err(|err| internal_error("创建恢复暂存目录失败", err))?;
    set_mode(&staging, 0o700).ok();

    let outcome = extract_archive(&staging, archive);
    let extracted = match outcome {
        Ok(value) => value,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    };

    let manifest: BackupManifest = match serde_json::from_slice(&extracted.manifest) {
        Ok(value) => value,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(ApiError::unprocessable(format!("备份清单无法解析：{err}")));
        }
    };
    if manifest.format != BACKUP_FORMAT {
        let _ = fs::remove_dir_all(&staging);
        return Err(ApiError::unprocessable("不是 powerd 备份归档"));
    }
    if manifest.format_version > BACKUP_FORMAT_VERSION {
        let _ = fs::remove_dir_all(&staging);
        return Err(ApiError::unprocessable(format!(
            "备份格式版本 {} 高于当前支持的 {}，请先升级服务",
            manifest.format_version, BACKUP_FORMAT_VERSION
        )));
    }

    if let Some(key) = &extracted.master_key {
        if !validate_master_key(key) {
            let _ = fs::remove_dir_all(&staging);
            return Err(ApiError::unprocessable("备份中的 master.key 格式无效"));
        }
    }
    if let Some(key) = &extracted.jwt_key {
        if !validate_jwt_key(key) {
            let _ = fs::remove_dir_all(&staging);
            return Err(ApiError::unprocessable("备份中的 jwt.key 格式无效"));
        }
    }

    let staged_at = now_iso();
    let marker = RestoreMarker {
        staged_at: staged_at.clone(),
        source: source.to_string(),
        backup_id: backup_id.map(str::to_string),
        staging: staging_name.clone(),
        restore_database: true,
        restore_master_key: extracted.master_key.is_some(),
        restore_jwt_key: extracted.jwt_key.is_some(),
        manifest_service_version: manifest.service_version.clone(),
    };
    let _ = extracted.manifest;

    Ok(StagedRestore {
        source: source.to_string(),
        backup_id: backup_id.map(str::to_string),
        staged_at,
        service_version: manifest.service_version,
        created_at: manifest.created_at,
        database_bytes: manifest.database_bytes,
        includes_master_key: marker.restore_master_key,
        includes_jwt_key: marker.restore_jwt_key,
    })
    .and_then(|staged| {
        let marker_bytes = serde_json::to_vec_pretty(&marker)
            .map_err(|err| internal_error("序列化恢复标记失败", err))?;
        write_atomic(&paths.restore_dir(), MARKER_FILE, &marker_bytes, 0o600)
            .map_err(|err| internal_error("写入恢复标记失败", err))?;
        prune_staging(paths, &staging_name);
        Ok(staged)
    })
}

struct Extracted {
    manifest: Vec<u8>,
    master_key: Option<Vec<u8>>,
    jwt_key: Option<Vec<u8>>,
}

fn extract_archive(staging: &Path, archive: &[u8]) -> ApiResult<Extracted> {
    let decoder = GzDecoder::new(archive);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|err| ApiError::unprocessable(format!("备份归档无法读取：{err}")))?;

    let mut manifest: Option<Vec<u8>> = None;
    let mut database_written = false;
    let mut master_key: Option<Vec<u8>> = None;
    let mut jwt_key: Option<Vec<u8>> = None;
    let mut total: u64 = 0;

    for entry in entries {
        let mut entry =
            entry.map_err(|err| ApiError::unprocessable(format!("备份归档条目无效：{err}")))?;
        let path = entry
            .path()
            .map_err(|err| ApiError::unprocessable(format!("备份归档条目路径无效：{err}")))?
            .to_path_buf();
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            return Err(ApiError::unprocessable(
                "备份归档包含不支持的条目前类型（仅允许普通文件）",
            ));
        }
        let parts =
            entry_name(&path).ok_or_else(|| ApiError::unprocessable("备份归档条目路径无效"))?;
        let size = entry.header().size().unwrap_or(0);
        total = total.saturating_add(size);
        if total > MAX_DECOMPRESSED_BYTES {
            return Err(ApiError::unprocessable("备份归档解压后超过 256 MiB 上限"));
        }

        match parts.as_slice() {
            [name] if name == "manifest.json" => {
                manifest = Some(
                    extract_limited(&mut entry, size, MAX_MANIFEST_BYTES)
                        .map_err(|err| ApiError::unprocessable(format!("读取清单失败：{err}")))?,
                );
            }
            [name] if name == "powerd.db" => {
                if database_written {
                    return Err(ApiError::unprocessable("备份归档包含重复的数据库"));
                }
                let bytes = extract_limited(&mut entry, size, MAX_DATABASE_BYTES)
                    .map_err(|err| ApiError::unprocessable(format!("读取数据库失败：{err}")))?;
                if bytes.len() < 4096 {
                    return Err(ApiError::unprocessable("备份中的数据库文件过小"));
                }
                let target = staging.join("powerd.db");
                write_bytes(&target, &bytes)?;
                database_written = true;
            }
            [name] if name == "master.key" => {
                let bytes = extract_limited(&mut entry, size, MAX_KEY_BYTES).map_err(|err| {
                    ApiError::unprocessable(format!("读取 master.key 失败：{err}"))
                })?;
                write_bytes(&staging.join("master.key"), &bytes)?;
                master_key = Some(bytes);
            }
            [name] if name == "jwt.key" => {
                let bytes = extract_limited(&mut entry, size, MAX_KEY_BYTES)
                    .map_err(|err| ApiError::unprocessable(format!("读取 jwt.key 失败：{err}")))?;
                write_bytes(&staging.join("jwt.key"), &bytes)?;
                jwt_key = Some(bytes);
            }
            [name] if name == "settings.json" => {
                // Human-readable copy of the settings table; not required.
                let _ = extract_limited(&mut entry, size, MAX_MANIFEST_BYTES);
            }
            [dir, name] if dir == "firmware" && valid_archive_name(name) => {
                // Firmware images are archived for safekeeping but restoring
                // them is not supported; the current firmware directory stays.
                if size > MAX_FIRMWARE_FILE_BYTES {
                    return Err(ApiError::unprocessable("备份中的固件文件过大"));
                }
                let mut sink = std::io::sink();
                let _ = std::io::copy(&mut entry, &mut sink);
            }
            _ => {
                return Err(ApiError::unprocessable(format!(
                    "备份归档包含未知条目：{}",
                    path.display()
                )));
            }
        }
    }

    let manifest = manifest.ok_or_else(|| ApiError::unprocessable("备份缺少 manifest.json"))?;
    if !database_written {
        return Err(ApiError::unprocessable("备份缺少 powerd.db"));
    }
    Ok(Extracted {
        manifest,
        master_key,
        jwt_key,
    })
}

fn write_bytes(path: &Path, data: &[u8]) -> ApiResult<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|err| internal_error("写入暂存文件失败", err))?;
    file.write_all(data)
        .map_err(|err| internal_error("写入暂存文件失败", err))?;
    file.sync_all()
        .map_err(|err| internal_error("写入暂存文件失败", err))?;
    Ok(())
}

fn prune_staging(paths: &MaintenancePaths, keep: &str) {
    let Ok(entries) = fs::read_dir(paths.restore_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if valid_staging_name(&name) && name != keep {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Validate a staged archive right before it is committed. Splitting this out
/// keeps the async database validation out of the synchronous staging path.
pub async fn validate_staged_restore(paths: &MaintenancePaths) -> ApiResult<()> {
    let marker =
        read_marker(paths)?.ok_or_else(|| ApiError::not_found("没有等待应用的恢复任务"))?;
    let staging = paths.restore_dir().join(&marker.staging);
    let database = staging.join("powerd.db");
    if !database.is_file() {
        return Err(ApiError::internal("恢复暂存目录已损坏"));
    }
    validate_database_snapshot(&database).await
}

/// Stage an archive and immediately run the database validation that cannot
/// happen inside the (synchronous) archive parser. Invalid archives are
/// removed again so the next service start does not try to apply them.
pub async fn stage_and_verify(
    paths: &MaintenancePaths,
    archive: Vec<u8>,
    source: &str,
    backup_id: Option<&str>,
) -> ApiResult<StagedRestore> {
    let owned = paths.clone();
    let source = source.to_string();
    let backup_id = backup_id.map(str::to_string);
    let staged = tokio::task::spawn_blocking(move || {
        stage_restore(&owned, &archive, &source, backup_id.as_deref())
    })
    .await
    .map_err(|err| internal_error("恢复任务失败", err))??;

    if let Err(err) = validate_staged_restore(paths).await {
        discard_staged_restore(paths);
        return Err(err);
    }
    Ok(staged)
}

pub fn discard_staged_restore(paths: &MaintenancePaths) {
    if let Ok(Some(marker)) = read_marker(paths) {
        let _ = fs::remove_dir_all(paths.restore_dir().join(&marker.staging));
    }
    let _ = fs::remove_file(paths.restore_dir().join(MARKER_FILE));
}

fn read_marker(paths: &MaintenancePaths) -> ApiResult<Option<RestoreMarker>> {
    let path = paths.restore_dir().join(MARKER_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(internal_error("读取恢复标记失败", err)),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(internal_error("恢复标记不是普通文件", "symlink"));
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(internal_error("恢复标记过大", metadata.len()));
    }
    let bytes = fs::read(&path).map_err(|err| internal_error("读取恢复标记失败", err))?;
    let marker: RestoreMarker =
        serde_json::from_slice(&bytes).map_err(|err| internal_error("恢复标记无法解析", err))?;
    if !valid_staging_name(&marker.staging) {
        return Err(internal_error("恢复标记中的暂存目录无效", &marker.staging));
    }
    Ok(Some(marker))
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreApplied {
    pub source: String,
    pub backup_id: Option<String>,
    pub staged_at: String,
}

/// Swap a staged restore into place. Must run before the database is opened
/// (that is, from `powerd serve` at startup or `powerd init`).
pub fn apply_staged_restore(paths: &MaintenancePaths) -> ApiResult<Option<RestoreApplied>> {
    let Some(marker) = read_marker(paths)? else {
        return Ok(None);
    };
    let restore_dir = paths.restore_dir();
    let staging = restore_dir.join(&marker.staging);
    if !staging.is_dir() {
        let _ = fs::remove_file(restore_dir.join(MARKER_FILE));
        return Err(ApiError::internal("恢复暂存目录不存在，已放弃本次恢复"));
    }

    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let previous = restore_dir.join(format!("previous-{stamp}"));
    fs::create_dir_all(&previous).map_err(|err| internal_error("创建恢复备份目录失败", err))?;
    // The rollback copy holds the previous database, so keep it private.
    set_mode(&previous, 0o700).ok();

    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut placed: Vec<PathBuf> = Vec::new();

    let operation = (|| -> std::io::Result<()> {
        if marker.restore_database {
            // Move the live database and its WAL side files aside first.
            let db_name = paths
                .database
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "powerd.db".to_string());
            for suffix in ["", "-wal", "-shm"] {
                let source =
                    PathBuf::from(format!("{}{}", paths.database.to_string_lossy(), suffix));
                if source.exists() {
                    let target = previous.join(format!("{db_name}{suffix}"));
                    fs::rename(&source, &target)?;
                    moved.push((source, target));
                }
            }
            copy_into_place(&staging.join("powerd.db"), &paths.database)?;
            placed.push(paths.database.clone());
        }
        if marker.restore_master_key {
            copy_into_place(&staging.join("master.key"), &paths.master_key)?;
            placed.push(paths.master_key.clone());
        }
        if marker.restore_jwt_key {
            copy_into_place(&staging.join("jwt.key"), &paths.jwt_key)?;
            placed.push(paths.jwt_key.clone());
        }
        Ok(())
    })();

    if let Err(err) = operation {
        for path in placed.iter().rev() {
            let _ = fs::remove_file(path);
        }
        for (source, target) in moved.iter().rev() {
            let _ = fs::rename(target, source);
        }
        let _ = fs::remove_dir_all(&previous);
        return Err(internal_error("应用恢复失败，已回滚", err));
    }

    sync_dir(&paths.data_dir());
    let _ = fs::remove_file(restore_dir.join(MARKER_FILE));
    let _ = fs::remove_dir_all(&staging);
    prune_previous_restores(&restore_dir);

    Ok(Some(RestoreApplied {
        source: marker.source,
        backup_id: marker.backup_id,
        staged_at: marker.staged_at,
    }))
}

fn copy_into_place(source: &Path, target: &Path) -> std::io::Result<()> {
    let name = target
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let temp = target.with_file_name(format!(".{name}.restore.{}", Uuid::new_v4().simple()));
    let result = (|| -> std::io::Result<()> {
        fs::copy(source, &temp)?;
        set_mode(&temp, 0o600)?;
        File::open(&temp)?.sync_all()?;
        fs::rename(&temp, target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn prune_previous_restores(restore_dir: &Path) {
    let Ok(entries) = fs::read_dir(restore_dir) else {
        return;
    };
    let mut previous: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("previous-"))
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    previous.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in previous.into_iter().skip(KEEP_PREVIOUS_RESTORES) {
        let _ = fs::remove_dir_all(path);
    }
}

// ---------------------------------------------------------------------
// Update helper protocol
// ---------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct UpdateStatus {
    pub version: String,
    pub helper: Option<Value>,
    pub helper_fresh: bool,
    pub helper_running: bool,
}

fn status_age_ms(status: &Value) -> Option<i64> {
    status
        .get("updated_at_ms")
        .and_then(Value::as_i64)
        .map(|updated| now_ms() - updated)
}

pub fn helper_status(paths: &MaintenancePaths) -> Option<Value> {
    let path = paths.update_dir().join(STATUS_FILE);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 64 * 1024 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn is_helper_fresh(status: &Option<Value>) -> bool {
    status
        .as_ref()
        .and_then(status_age_ms)
        .map(|age| (-10_000..=HELPER_FRESH_MS).contains(&age))
        .unwrap_or(false)
}

pub fn update_status(paths: &MaintenancePaths) -> UpdateStatus {
    let helper = helper_status(paths);
    let fresh = is_helper_fresh(&helper);
    UpdateStatus {
        version: env!("CARGO_PKG_VERSION").into(),
        helper,
        helper_fresh: fresh,
        helper_running: fresh,
    }
}

pub fn submit_update_request(paths: &MaintenancePaths, action: &str) -> ApiResult<Value> {
    if !UPDATE_ACTIONS.contains(&action) {
        return Err(ApiError::bad_request(format!(
            "unknown update action '{action}'"
        )));
    }
    paths
        .ensure_runtime_dirs()
        .map_err(|err| internal_error("创建升级目录失败", err))?;

    let status = helper_status(paths);
    if !is_helper_fresh(&status) {
        return Err(ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "updater_unavailable",
            "升级助手（powerd self-update loop，root）未运行或状态已过期，无法执行升级操作",
        ));
    }
    if status
        .as_ref()
        .and_then(|value| value.get("handling"))
        .map(|value| !value.is_null())
        .unwrap_or(false)
    {
        return Err(ApiError::conflict("升级助手正在执行上一个任务，请稍后再试"));
    }
    if paths.update_dir().join(REQUEST_FILE).exists() {
        return Err(ApiError::conflict("已有一个升级请求在等待处理"));
    }

    let id = Uuid::new_v4().to_string();
    let payload = json!({
        "id": id,
        "action": action,
        "requested_at_ms": now_ms(),
    });
    let bytes =
        serde_json::to_vec(&payload).map_err(|err| internal_error("序列化升级请求失败", err))?;
    write_atomic(&paths.update_dir(), REQUEST_FILE, &bytes, 0o600)
        .map_err(|err| internal_error("写入升级请求失败", err))?;
    Ok(json!({
        "request_id": id,
        "action": action,
        "status": status,
    }))
}

pub fn pending_restore(paths: &MaintenancePaths) -> ApiResult<Option<Value>> {
    Ok(read_marker(paths)?.map(|marker| {
        json!({
            "staged_at": marker.staged_at,
            "source": marker.source,
            "backup_id": marker.backup_id,
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn test_paths(dir: &Path) -> (MaintenancePaths, SecretCipher) {
        let firmware_dir = dir.join("firmware");
        fs::create_dir_all(&firmware_dir).expect("firmware dir");
        let master_key = dir.join("master.key");
        let jwt_key = dir.join("jwt.key");
        let cipher = SecretCipher::load_or_create(&master_key).expect("master key");
        fs::write(&jwt_key, format!("{}\n", hex::encode([7u8; 32]))).expect("jwt key");
        set_mode(&jwt_key, 0o600).expect("jwt key mode");
        (
            MaintenancePaths::new(dir.join("powerd.db"), master_key, jwt_key, firmware_dir),
            cipher,
        )
    }

    #[test]
    fn backup_ids_are_strictly_validated() {
        assert!(valid_backup_id("powerd-backup-20261223-080000.tar.gz"));
        assert!(!valid_backup_id("../etc/passwd"));
        assert!(!valid_backup_id("powerd-backup-../x.tar.gz"));
        assert!(!valid_backup_id("powerd-backup-x.tar.gz/../y"));
        assert!(!valid_backup_id("status.json"));
    }

    #[test]
    fn staging_names_are_strictly_validated() {
        assert!(valid_staging_name("staging-2f1c9a"));
        assert!(!valid_staging_name("staging-../x"));
        assert!(!valid_staging_name("previous-1"));
    }

    #[tokio::test]
    async fn backup_can_be_staged_and_applied() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (paths, cipher) = test_paths(dir.path());
        fs::write(paths.firmware_dir.join("powernode.bin"), b"esp32-bin").expect("firmware");

        let store = Store::connect_file(&paths.database, cipher)
            .await
            .expect("store");
        let hash = power_store::password::hash_password("password123").expect("hash");
        store
            .create_user("admin", &hash, "admin")
            .await
            .expect("admin");
        let mut settings = BTreeMap::new();
        settings.insert("ui.title".to_string(), "Lab".to_string());
        store.set_settings(&settings).await.expect("settings");

        let info = create_backup(&store, &paths, true).await.expect("backup");
        assert!(info.size_bytes > 0);
        assert_eq!(list_backups(&paths).expect("list").len(), 1);

        // Staging must not touch the live database before the restart.
        let (_, bytes) = read_backup(&paths, &info.id).expect("read backup");
        let staged = stage_and_verify(&paths, bytes, "test", Some(&info.id))
            .await
            .expect("stage");
        assert!(staged.includes_master_key);
        assert!(staged.includes_jwt_key);
        assert!(pending_restore(&paths).expect("pending").is_some());
        assert_eq!(store.count_users().await.expect("users"), 1);

        drop(store);
        let applied = apply_staged_restore(&paths)
            .expect("apply")
            .expect("restore applied");
        assert_eq!(applied.backup_id.as_deref(), Some(info.id.as_str()));
        assert!(pending_restore(&paths).expect("pending").is_none());

        let key = fs::read_to_string(&paths.master_key).expect("master key");
        let cipher = SecretCipher::from_key_bytes(key.trim().as_bytes()).expect("cipher");
        let restored = Store::connect_file(&paths.database, cipher)
            .await
            .expect("reopen store");
        assert_eq!(restored.count_users().await.expect("users"), 1);
        assert_eq!(
            restored
                .get_settings()
                .await
                .expect("settings")
                .get("ui.title")
                .map(String::as_str),
            Some("Lab")
        );
        // Archived firmware is kept for safekeeping but never restored over the
        // live firmware directory.
        assert!(paths.firmware_dir.join("powernode.bin").exists());
        // The replaced database is kept aside for manual recovery, readable by
        // the service user only.
        let kept_previous = fs::read_dir(paths.restore_dir())
            .expect("restore dir")
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("previous-"));
        let kept_previous = kept_previous.expect("previous restore copy");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = kept_previous
                .metadata()
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o700,
                "previous restore copy must stay private"
            );
        }
    }

    #[tokio::test]
    async fn invalid_archives_are_rejected_without_staging() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (paths, cipher) = test_paths(dir.path());
        let store = Store::connect_file(&paths.database, cipher)
            .await
            .expect("store");

        let error = stage_and_verify(&paths, b"not a gzip archive".to_vec(), "bad", None)
            .await
            .expect_err("must reject");
        assert!(error.status.is_client_error());
        assert!(pending_restore(&paths).expect("pending").is_none());
        assert!(list_backups(&paths).expect("list").is_empty());
        assert!(apply_staged_restore(&paths).expect("apply").is_none());
        assert_eq!(store.count_users().await.expect("users"), 0);
    }
}
