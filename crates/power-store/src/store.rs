use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use power_core::{DeviceStatus, DriverError, ObservedState, SecretResolver, SecretValue};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use uuid::Uuid;

use crate::crypto::SecretCipher;
use crate::error::StoreError;
use crate::models::{
    now_iso, ActionStep, Device, DeviceAction, DeviceActionWithSteps, EnrollmentToken,
    FirmwareImage, NewActionStep, NewOperationLog, Node, NodeChannel, OperationLog, OtaJob, Probe,
    RefreshToken, SecretMeta, SecretRecord, SettingRow, User,
};

#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub device_id: Option<String>,
    pub node_id: Option<String>,
    pub action: Option<String>,
    pub status: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

pub struct Store {
    pool: SqlitePool,
    cipher: Arc<SecretCipher>,
}

impl Store {
    pub async fn connect_file(
        path: impl AsRef<Path>,
        cipher: SecretCipher,
    ) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path.as_ref())
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        let store = Self {
            pool,
            cipher: Arc::new(cipher),
        };
        store.migrate().await?;
        Ok(store)
    }

    pub async fn connect_memory(cipher: SecretCipher) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Memory)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let store = Self {
            pool,
            cipher: Arc::new(cipher),
        };
        store.migrate().await?;
        Ok(store)
    }

    pub async fn migrate(&self) -> Result<(), StoreError> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub fn cipher(&self) -> &SecretCipher {
        &self.cipher
    }

    pub async fn ping(&self) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .is_ok()
    }

    pub async fn database_size_bytes(&self) -> Result<i64, StoreError> {
        let page_count = sqlx::query_scalar::<_, i64>("PRAGMA page_count")
            .fetch_one(&self.pool)
            .await?;
        let page_size = sqlx::query_scalar::<_, i64>("PRAGMA page_size")
            .fetch_one(&self.pool)
            .await?;
        Ok(page_count.saturating_mul(page_size))
    }

    /// Highest migration version compiled into this binary. Used to refuse
    /// restoring a database snapshot written by a newer release.
    pub fn latest_migration_version() -> i64 {
        sqlx::migrate!("./migrations")
            .migrations
            .iter()
            .map(|migration| migration.version)
            .max()
            .unwrap_or(0)
    }

    /// Write a consistent snapshot of the live database to `path` using
    /// SQLite's `VACUUM INTO`. Works while the service keeps using the
    /// original database and produces a standalone file without WAL.
    ///
    /// Only file-backed stores can be snapshotted: for sqlx's shared in-memory
    /// databases `VACUUM INTO` succeeds without writing anything.
    pub async fn vacuum_into(&self, path: impl AsRef<Path>) -> Result<(), StoreError> {
        let path = path.as_ref();
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        let target = path
            .to_str()
            .ok_or_else(|| StoreError::Validation("snapshot path is not valid UTF-8".into()))?;
        sqlx::query("VACUUM INTO ?")
            .bind(target)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Users
    // ------------------------------------------------------------------

    pub async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        role: &str,
    ) -> Result<User, StoreError> {
        let username = username.trim();
        if username.is_empty() {
            return Err(StoreError::Validation("username must not be empty".into()));
        }
        if !matches!(role, "admin" | "operator" | "viewer") {
            return Err(StoreError::Validation(format!("invalid role: {role}")));
        }
        let now = now_iso();
        sqlx::query_as::<_, User>(
            "INSERT INTO users (username, password_hash, role, disabled, created_at, updated_at) \
             VALUES (?, ?, ?, 0, ?, ?) \
             RETURNING id, username, password_hash, role, disabled, created_at, updated_at, last_login_at",
        )
        .bind(username)
        .bind(password_hash)
        .bind(role)
        .bind(&now)
        .bind(&now)
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn get_user(&self, id: i64) -> Result<Option<User>, StoreError> {
        sqlx::query_as::<_, User>(
            "SELECT id, username, password_hash, role, disabled, created_at, updated_at, last_login_at \
             FROM users WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn find_user_by_username(&self, username: &str) -> Result<Option<User>, StoreError> {
        sqlx::query_as::<_, User>(
            "SELECT id, username, password_hash, role, disabled, created_at, updated_at, last_login_at \
             FROM users WHERE username = ?",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn count_users(&self) -> Result<i64, StoreError> {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(StoreError::from)
    }

    pub async fn list_users(&self) -> Result<Vec<User>, StoreError> {
        sqlx::query_as::<_, User>(
            "SELECT id, username, password_hash, role, disabled, created_at, updated_at, last_login_at \
             FROM users ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn update_last_login(&self, id: i64) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query("UPDATE users SET last_login_at = ?, updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn update_password_hash(
        &self,
        id: i64,
        password_hash: &str,
    ) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
            .bind(password_hash)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn update_user(
        &self,
        id: i64,
        role: &str,
        disabled: bool,
        password_hash: Option<&str>,
    ) -> Result<User, StoreError> {
        if !matches!(role, "admin" | "operator" | "viewer") {
            return Err(StoreError::Validation(format!("invalid role: {role}")));
        }
        let now = now_iso();
        let result = if let Some(password_hash) = password_hash {
            sqlx::query(
                "UPDATE users SET role = ?, disabled = ?, password_hash = ?, updated_at = ? WHERE id = ?",
            )
            .bind(role)
            .bind(disabled)
            .bind(password_hash)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?
        } else {
            sqlx::query("UPDATE users SET role = ?, disabled = ?, updated_at = ? WHERE id = ?")
                .bind(role)
                .bind(disabled)
                .bind(&now)
                .bind(id)
                .execute(&self.pool)
                .await?
        };
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("user {id}")));
        }
        self.get_user(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("user {id}")))
    }

    pub async fn delete_user(&self, id: i64) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("user {id}")));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Refresh tokens
    // ------------------------------------------------------------------

    pub async fn insert_refresh_token(
        &self,
        token: crate::models::NewRefreshToken<'_>,
    ) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query(
            "INSERT INTO refresh_tokens (id, user_id, auth_time, token_hash, expires_at, created_at, user_agent, client_ip) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(token.id)
        .bind(token.user_id)
        .bind(token.auth_time)
        .bind(token.token_hash)
        .bind(token.expires_at)
        .bind(&now)
        .bind(token.user_agent)
        .bind(token.client_ip)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn find_refresh_token_by_hash(
        &self,
        token_hash: &[u8],
    ) -> Result<Option<RefreshToken>, StoreError> {
        sqlx::query_as::<_, RefreshToken>(
            "SELECT id, user_id, auth_time, token_hash, expires_at, revoked_at, created_at, user_agent, client_ip \
             FROM refresh_tokens WHERE token_hash = ?",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn revoke_refresh_token(&self, id: &str) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query("UPDATE refresh_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn revoke_refresh_token_by_hash(&self, token_hash: &[u8]) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query(
            "UPDATE refresh_tokens SET revoked_at = ? WHERE token_hash = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(token_hash)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn revoke_all_refresh_tokens(&self, user_id: i64) -> Result<(), StoreError> {
        let now = now_iso();
        sqlx::query(
            "UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn rotate_refresh_token(
        &self,
        token: crate::models::RotateRefreshToken<'_>,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let now = now_iso();
        let result = sqlx::query(
            "UPDATE refresh_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(token.old_id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::Conflict(
                "refresh token already used or revoked".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO refresh_tokens (id, user_id, auth_time, token_hash, expires_at, created_at, user_agent, client_ip) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(token.new_id)
        .bind(token.user_id)
        .bind(token.auth_time)
        .bind(token.new_hash)
        .bind(token.expires_at)
        .bind(&now)
        .bind(token.user_agent)
        .bind(token.client_ip)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Secrets
    // ------------------------------------------------------------------

    fn mask_secret(plaintext: &str) -> String {
        let chars: Vec<char> = plaintext.chars().collect();
        if chars.len() >= 4 {
            let tail: String = chars[chars.len() - 4..].iter().collect();
            format!("****{tail}")
        } else {
            "****".into()
        }
    }

    pub async fn create_secret(
        &self,
        name: &str,
        kind: &str,
        plaintext: &str,
    ) -> Result<SecretMeta, StoreError> {
        if !matches!(kind, "password" | "ssh_private_key" | "token" | "generic") {
            return Err(StoreError::Validation(format!(
                "invalid secret kind: {kind}"
            )));
        }
        if name.trim().is_empty() {
            return Err(StoreError::Validation(
                "secret name must not be empty".into(),
            ));
        }
        if plaintext.is_empty() {
            return Err(StoreError::Validation(
                "secret value must not be empty".into(),
            ));
        }
        let id = Uuid::new_v4().to_string();
        let (ciphertext, nonce) = self.cipher.encrypt(&id, kind, plaintext)?;
        let hint = Self::mask_secret(plaintext);
        let now = now_iso();
        sqlx::query(
            "INSERT INTO secrets (id, name, kind, ciphertext, nonce, hint, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name.trim())
        .bind(kind)
        .bind(ciphertext)
        .bind(nonce)
        .bind(&hint)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(SecretMeta {
            id,
            name: name.trim().to_string(),
            kind: kind.to_string(),
            hint: Some(hint),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub async fn get_secret_meta(&self, id: &str) -> Result<SecretMeta, StoreError> {
        sqlx::query_as::<_, SecretMeta>(
            "SELECT id, name, kind, hint, created_at, updated_at FROM secrets WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("secret {id}")))
    }

    pub async fn list_secrets(&self) -> Result<Vec<SecretMeta>, StoreError> {
        sqlx::query_as::<_, SecretMeta>(
            "SELECT id, name, kind, hint, created_at, updated_at FROM secrets ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn decrypt_secret(&self, id: &str) -> Result<SecretValue, StoreError> {
        let record = sqlx::query_as::<_, SecretRecord>(
            "SELECT id, name, kind, ciphertext, nonce, hint, created_at, updated_at \
             FROM secrets WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Secret(format!("secret {id} not found")))?;
        let plaintext =
            self.cipher
                .decrypt(&record.id, &record.kind, &record.ciphertext, &record.nonce)?;
        Ok(SecretValue::Text(plaintext))
    }

    pub async fn update_secret_value(
        &self,
        id: &str,
        plaintext: &str,
    ) -> Result<SecretMeta, StoreError> {
        if plaintext.is_empty() {
            return Err(StoreError::Validation(
                "secret value must not be empty".into(),
            ));
        }
        let record = sqlx::query_as::<_, SecretRecord>(
            "SELECT id, name, kind, ciphertext, nonce, hint, created_at, updated_at \
             FROM secrets WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("secret {id}")))?;
        let (ciphertext, nonce) = self.cipher.encrypt(id, &record.kind, plaintext)?;
        let hint = Self::mask_secret(plaintext);
        let now = now_iso();
        sqlx::query(
            "UPDATE secrets SET ciphertext = ?, nonce = ?, hint = ?, updated_at = ? WHERE id = ?",
        )
        .bind(ciphertext)
        .bind(nonce)
        .bind(&hint)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.get_secret_meta(id).await
    }

    pub async fn secret_reference_count(&self, id: &str) -> Result<i64, StoreError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT \
               (SELECT COUNT(*) FROM nodes WHERE token_secret_id = ? OR force_token_secret_id = ?) + \
               (SELECT COUNT(*) FROM enrollment_tokens WHERE secret_id = ?) + \
               (SELECT COUNT(*) FROM action_steps WHERE instr(config, ?) > 0) + \
               (SELECT COUNT(*) FROM probes WHERE instr(config, ?) > 0 OR instr(expect, ?) > 0)",
        )
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    pub async fn delete_secret(&self, id: &str) -> Result<(), StoreError> {
        if self.secret_reference_count(id).await? > 0 {
            return Err(StoreError::Conflict(
                "secret is still referenced by a node, action, or probe".into(),
            ));
        }
        let result = sqlx::query("DELETE FROM secrets WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("secret {id}")));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Nodes
    // ------------------------------------------------------------------

    pub async fn create_node(&self, node: &Node) -> Result<Node, StoreError> {
        sqlx::query(
            "INSERT INTO nodes (id, name, type, base_url, token_secret_id, force_token_secret_id, \
               allow_cidrs, online, last_seen, firmware_version, ip_address, mac_address, rssi, \
               ip_source, ip_updated_at, ports_json, gpios_json, channel_count, max_pulse_ms, \
               heartbeat_interval_ms, tls_verify, tls_fingerprint, enabled, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&node.id)
        .bind(&node.name)
        .bind(&node.node_type)
        .bind(&node.base_url)
        .bind(&node.token_secret_id)
        .bind(&node.force_token_secret_id)
        .bind(&node.allow_cidrs)
        .bind(node.online)
        .bind(&node.last_seen)
        .bind(&node.firmware_version)
        .bind(&node.ip_address)
        .bind(&node.mac_address)
        .bind(node.rssi)
        .bind(&node.ip_source)
        .bind(&node.ip_updated_at)
        .bind(&node.ports_json)
        .bind(&node.gpios_json)
        .bind(node.channel_count)
        .bind(node.max_pulse_ms)
        .bind(node.heartbeat_interval_ms)
        .bind(node.tls_verify)
        .bind(&node.tls_fingerprint)
        .bind(node.enabled)
        .bind(&node.created_at)
        .bind(&node.updated_at)
        .execute(&self.pool)
        .await?;
        self.get_node(&node.id).await
    }

    pub async fn get_node(&self, id: &str) -> Result<Node, StoreError> {
        sqlx::query_as::<_, Node>(
            "SELECT id, name, type, base_url, token_secret_id, force_token_secret_id, allow_cidrs, \
                    online, last_seen, firmware_version, ip_address, mac_address, rssi, ip_source, \
                    ip_updated_at, ports_json, gpios_json, channel_count, max_pulse_ms, heartbeat_interval_ms, \
                    tls_verify, tls_fingerprint, enabled, created_at, updated_at \
             FROM nodes WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("node {id}")))
    }

    pub async fn list_nodes(&self) -> Result<Vec<Node>, StoreError> {
        sqlx::query_as::<_, Node>(
            "SELECT id, name, type, base_url, token_secret_id, force_token_secret_id, allow_cidrs, \
                    online, last_seen, firmware_version, ip_address, mac_address, rssi, ip_source, \
                    ip_updated_at, ports_json, gpios_json, channel_count, max_pulse_ms, heartbeat_interval_ms, \
                    tls_verify, tls_fingerprint, enabled, created_at, updated_at \
             FROM nodes ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn find_node_by_mac(&self, mac_address: &str) -> Result<Option<Node>, StoreError> {
        sqlx::query_as::<_, Node>(
            "SELECT id, name, type, base_url, token_secret_id, force_token_secret_id, allow_cidrs, \
                    online, last_seen, firmware_version, ip_address, mac_address, rssi, ip_source, \
                    ip_updated_at, ports_json, gpios_json, channel_count, max_pulse_ms, heartbeat_interval_ms, \
                    tls_verify, tls_fingerprint, enabled, created_at, updated_at \
             FROM nodes WHERE mac_address = ?",
        )
        .bind(mac_address)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn save_node(&self, node: &Node) -> Result<Node, StoreError> {
        let now = now_iso();
        let result = sqlx::query(
            "UPDATE nodes SET name = ?, base_url = ?, allow_cidrs = ?, channel_count = ?, \
               max_pulse_ms = ?, heartbeat_interval_ms = ?, tls_verify = ?, tls_fingerprint = ?, \
               enabled = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&node.name)
        .bind(&node.base_url)
        .bind(&node.allow_cidrs)
        .bind(node.channel_count)
        .bind(node.max_pulse_ms)
        .bind(node.heartbeat_interval_ms)
        .bind(node.tls_verify)
        .bind(&node.tls_fingerprint)
        .bind(node.enabled)
        .bind(&now)
        .bind(&node.id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("node {}", node.id)));
        }
        self.get_node(&node.id).await
    }

    pub async fn update_node_heartbeat(
        &self,
        id: &str,
        online: bool,
        last_seen: Option<&str>,
        firmware_version: Option<&str>,
        ip_address: Option<&str>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE nodes SET online = ?, last_seen = ?, \
               firmware_version = COALESCE(?, firmware_version), \
               ip_address = COALESCE(?, ip_address), \
               ip_source = CASE WHEN ? IS NOT NULL THEN 'heartbeat' ELSE ip_source END, \
               ip_updated_at = CASE WHEN ? IS NOT NULL THEN ? ELSE ip_updated_at END \
             WHERE id = ?",
        )
        .bind(online)
        .bind(last_seen)
        .bind(firmware_version)
        .bind(ip_address)
        .bind(ip_address)
        .bind(ip_address)
        .bind(last_seen)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_node_telemetry(
        &self,
        id: &str,
        online: bool,
        seen_at: Option<&str>,
        firmware_version: Option<&str>,
        ip_address: Option<&str>,
        mac_address: Option<&str>,
        rssi: Option<i64>,
        ports_json: &str,
        gpios_json: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE nodes SET online = ?, last_seen = ?, \
               firmware_version = COALESCE(?, firmware_version), \
               ip_address = COALESCE(?, ip_address), \
               mac_address = COALESCE(?, mac_address), \
               rssi = COALESCE(?, rssi), \
               ip_source = CASE WHEN ? IS NOT NULL THEN 'heartbeat' ELSE ip_source END, \
               ip_updated_at = CASE WHEN ? IS NOT NULL THEN ? ELSE ip_updated_at END, \
               ports_json = ?, \
               gpios_json = CASE WHEN ? <> '[]' THEN ? ELSE gpios_json END \
             WHERE id = ?",
        )
        .bind(online)
        .bind(seen_at)
        .bind(firmware_version)
        .bind(ip_address)
        .bind(mac_address)
        .bind(rssi)
        .bind(ip_address)
        .bind(ip_address)
        .bind(seen_at)
        .bind(ports_json)
        .bind(gpios_json)
        .bind(gpios_json)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_node_force_token_secret(
        &self,
        id: &str,
        secret_id: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE nodes SET force_token_secret_id = ?, updated_at = ? WHERE id = ?")
            .bind(secret_id)
            .bind(now_iso())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_node(&self, id: &str) -> Result<(), StoreError> {
        if self.node_reference_count(id).await? > 0 {
            return Err(StoreError::Conflict(
                "node is referenced by a device, action, or probe".into(),
            ));
        }
        let result = sqlx::query("DELETE FROM nodes WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("node {id}")));
        }
        Ok(())
    }

    pub async fn node_reference_count(&self, id: &str) -> Result<i64, StoreError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT \
               (SELECT COUNT(*) FROM devices WHERE power_node_id = ? OR reset_node_id = ?) + \
               (SELECT COUNT(*) FROM action_steps WHERE json_valid(config) \
                    AND json_extract(config, '$.node_id') = ?) + \
               (SELECT COUNT(*) FROM probes WHERE json_valid(config) \
                    AND json_extract(config, '$.node_id') = ?)",
        )
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    pub async fn list_node_channels(&self, node_id: &str) -> Result<Vec<NodeChannel>, StoreError> {
        sqlx::query_as::<_, NodeChannel>(
            "SELECT node_id, channel, name, gpio, idle_level, active_level, pulse_ms, max_pulse_ms \
             FROM node_channels WHERE node_id = ? ORDER BY channel",
        )
        .bind(node_id)
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn list_all_node_channels(&self) -> Result<Vec<NodeChannel>, StoreError> {
        sqlx::query_as::<_, NodeChannel>(
            "SELECT node_id, channel, name, gpio, idle_level, active_level, pulse_ms, max_pulse_ms \
             FROM node_channels ORDER BY node_id, channel",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn replace_node_channels(
        &self,
        node_id: &str,
        channels: &[NodeChannel],
    ) -> Result<Vec<NodeChannel>, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM node_channels WHERE node_id = ?")
            .bind(node_id)
            .execute(&mut *tx)
            .await?;
        for ch in channels {
            sqlx::query(
                "INSERT INTO node_channels (node_id, channel, name, gpio, idle_level, active_level, \
                   pulse_ms, max_pulse_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(node_id)
            .bind(ch.channel)
            .bind(&ch.name)
            .bind(ch.gpio)
            .bind(ch.idle_level)
            .bind(ch.active_level)
            .bind(ch.pulse_ms)
            .bind(ch.max_pulse_ms)
            .execute(&mut *tx)
            .await?;
        }
        let channel_count = channels
            .iter()
            .map(|ch| ch.channel)
            .max()
            .map(|max| (max + 1).clamp(1, 16))
            .unwrap_or(1);
        let now = now_iso();
        sqlx::query("UPDATE nodes SET channel_count = ?, updated_at = ? WHERE id = ?")
            .bind(channel_count)
            .bind(&now)
            .bind(node_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.list_node_channels(node_id).await
    }

    // ------------------------------------------------------------------
    // Enrollment tokens
    // ------------------------------------------------------------------

    pub async fn create_enrollment_token(
        &self,
        token: &EnrollmentToken,
    ) -> Result<EnrollmentToken, StoreError> {
        sqlx::query(
            "INSERT INTO enrollment_tokens \
               (id, name, secret_id, allowed_cidrs, expires_at, max_uses, use_count, revoked_at, \
                created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&token.id)
        .bind(&token.name)
        .bind(&token.secret_id)
        .bind(&token.allowed_cidrs)
        .bind(&token.expires_at)
        .bind(token.max_uses)
        .bind(token.use_count)
        .bind(&token.revoked_at)
        .bind(&token.created_at)
        .bind(&token.updated_at)
        .execute(&self.pool)
        .await?;
        self.get_enrollment_token(&token.id).await
    }

    pub async fn get_enrollment_token(&self, id: &str) -> Result<EnrollmentToken, StoreError> {
        sqlx::query_as::<_, EnrollmentToken>(
            "SELECT id, name, secret_id, allowed_cidrs, expires_at, max_uses, use_count, \
                    revoked_at, created_at, updated_at \
             FROM enrollment_tokens WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("enrollment token {id}")))
    }

    pub async fn list_enrollment_tokens(&self) -> Result<Vec<EnrollmentToken>, StoreError> {
        sqlx::query_as::<_, EnrollmentToken>(
            "SELECT id, name, secret_id, allowed_cidrs, expires_at, max_uses, use_count, \
                    revoked_at, created_at, updated_at \
             FROM enrollment_tokens ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn consume_enrollment_token(&self, id: &str, now: &str) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE enrollment_tokens SET use_count = use_count + 1, updated_at = ? \
             WHERE id = ? AND revoked_at IS NULL AND use_count < max_uses \
               AND (expires_at IS NULL OR expires_at > ?)",
        )
        .bind(now)
        .bind(id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn revoke_enrollment_token(
        &self,
        id: &str,
        now: &str,
    ) -> Result<EnrollmentToken, StoreError> {
        let result = sqlx::query(
            "UPDATE enrollment_tokens SET revoked_at = COALESCE(revoked_at, ?), updated_at = ? \
             WHERE id = ?",
        )
        .bind(now)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("enrollment token {id}")));
        }
        self.get_enrollment_token(id).await
    }

    pub async fn set_enrollment_token_expiry(
        &self,
        id: &str,
        expires_at: Option<&str>,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE enrollment_tokens SET expires_at = ?, updated_at = ? WHERE id = ?")
            .bind(expires_at)
            .bind(now_iso())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Firmware images and OTA jobs
    // ------------------------------------------------------------------

    pub async fn create_firmware_image(
        &self,
        image: &FirmwareImage,
    ) -> Result<FirmwareImage, StoreError> {
        sqlx::query(
            "INSERT INTO firmware_images \
               (id, version, filename, path, sha256, size_bytes, notes, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&image.id)
        .bind(&image.version)
        .bind(&image.filename)
        .bind(&image.path)
        .bind(&image.sha256)
        .bind(image.size_bytes)
        .bind(&image.notes)
        .bind(&image.created_at)
        .execute(&self.pool)
        .await?;
        self.get_firmware_image(&image.id).await
    }

    pub async fn get_firmware_image(&self, id: &str) -> Result<FirmwareImage, StoreError> {
        sqlx::query_as::<_, FirmwareImage>(
            "SELECT id, version, filename, path, sha256, size_bytes, notes, created_at \
             FROM firmware_images WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("firmware image {id}")))
    }

    pub async fn list_firmware_images(&self) -> Result<Vec<FirmwareImage>, StoreError> {
        sqlx::query_as::<_, FirmwareImage>(
            "SELECT id, version, filename, path, sha256, size_bytes, notes, created_at \
             FROM firmware_images ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn delete_firmware_image(&self, id: &str) -> Result<FirmwareImage, StoreError> {
        let image = self.get_firmware_image(id).await?;
        let references: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ota_jobs WHERE firmware_id = ?")
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        if references > 0 {
            return Err(StoreError::Conflict(
                "firmware image is referenced by an OTA job".into(),
            ));
        }
        sqlx::query("DELETE FROM firmware_images WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(image)
    }

    pub async fn create_ota_job(&self, job: &OtaJob) -> Result<OtaJob, StoreError> {
        sqlx::query(
            "INSERT INTO ota_jobs (id, node_id, firmware_id, state, message, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&job.id)
        .bind(&job.node_id)
        .bind(&job.firmware_id)
        .bind(&job.state)
        .bind(&job.message)
        .bind(&job.created_at)
        .bind(&job.updated_at)
        .execute(&self.pool)
        .await?;
        self.get_ota_job(&job.id).await
    }

    pub async fn get_ota_job(&self, id: &str) -> Result<OtaJob, StoreError> {
        sqlx::query_as::<_, OtaJob>(
            "SELECT id, node_id, firmware_id, state, message, created_at, updated_at \
             FROM ota_jobs WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("OTA job {id}")))
    }

    pub async fn latest_ota_job(&self, node_id: &str) -> Result<Option<OtaJob>, StoreError> {
        sqlx::query_as::<_, OtaJob>(
            "SELECT id, node_id, firmware_id, state, message, created_at, updated_at \
             FROM ota_jobs WHERE node_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn update_ota_job(
        &self,
        id: &str,
        state: &str,
        message: &str,
    ) -> Result<OtaJob, StoreError> {
        let now = now_iso();
        let result =
            sqlx::query("UPDATE ota_jobs SET state = ?, message = ?, updated_at = ? WHERE id = ?")
                .bind(state)
                .bind(message.chars().take(2000).collect::<String>())
                .bind(&now)
                .bind(id)
                .execute(&self.pool)
                .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("OTA job {id}")));
        }
        self.get_ota_job(id).await
    }

    // ------------------------------------------------------------------
    // Devices
    // ------------------------------------------------------------------

    pub async fn create_device(&self, device: &Device) -> Result<Device, StoreError> {
        sqlx::query(
            "INSERT INTO devices (id, name, description, form_factor, enabled, sort_order, tags, \
               power_driver_type, power_node_id, power_channel, reset_driver_type, reset_node_id, \
               reset_channel, power_local_gpiochip, power_local_line, reset_local_gpiochip, \
               reset_local_line, pulse_ms, active_level, force_off_ms, status, status_aggregation, \
               status_aggregation_config, status_detail, last_status_at, last_online_at, \
               created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&device.id)
        .bind(&device.name)
        .bind(&device.description)
        .bind(&device.form_factor)
        .bind(device.enabled)
        .bind(device.sort_order)
        .bind(&device.tags)
        .bind(&device.power_driver_type)
        .bind(&device.power_node_id)
        .bind(device.power_channel)
        .bind(&device.reset_driver_type)
        .bind(&device.reset_node_id)
        .bind(device.reset_channel)
        .bind(&device.power_local_gpiochip)
        .bind(device.power_local_line)
        .bind(&device.reset_local_gpiochip)
        .bind(device.reset_local_line)
        .bind(device.pulse_ms)
        .bind(device.active_level)
        .bind(device.force_off_ms)
        .bind(&device.status)
        .bind(&device.status_aggregation)
        .bind(&device.status_aggregation_config)
        .bind(&device.status_detail)
        .bind(&device.last_status_at)
        .bind(&device.last_online_at)
        .bind(&device.created_at)
        .bind(&device.updated_at)
        .execute(&self.pool)
        .await?;
        self.get_device(&device.id).await
    }

    pub async fn get_device(&self, id: &str) -> Result<Device, StoreError> {
        sqlx::query_as::<_, Device>(
            "SELECT id, name, description, form_factor, enabled, sort_order, tags, \
                    power_driver_type, power_node_id, power_channel, reset_driver_type, reset_node_id, \
                    reset_channel, power_local_gpiochip, power_local_line, reset_local_gpiochip, \
                    reset_local_line, pulse_ms, active_level, force_off_ms, status, status_aggregation, \
                    status_aggregation_config, status_detail, last_status_at, last_online_at, \
                    created_at, updated_at \
             FROM devices WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("device {id}")))
    }

    pub async fn list_devices(&self) -> Result<Vec<Device>, StoreError> {
        sqlx::query_as::<_, Device>(
            "SELECT id, name, description, form_factor, enabled, sort_order, tags, \
                    power_driver_type, power_node_id, power_channel, reset_driver_type, reset_node_id, \
                    reset_channel, power_local_gpiochip, power_local_line, reset_local_gpiochip, \
                    reset_local_line, pulse_ms, active_level, force_off_ms, status, status_aggregation, \
                    status_aggregation_config, status_detail, last_status_at, last_online_at, \
                    created_at, updated_at \
             FROM devices ORDER BY sort_order, name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn save_device(&self, device: &Device) -> Result<Device, StoreError> {
        let now = now_iso();
        let result = sqlx::query(
            "UPDATE devices SET name = ?, description = ?, form_factor = ?, enabled = ?, \
               sort_order = ?, tags = ?, power_driver_type = ?, power_node_id = ?, power_channel = ?, \
               reset_driver_type = ?, reset_node_id = ?, reset_channel = ?, \
               power_local_gpiochip = ?, power_local_line = ?, reset_local_gpiochip = ?, \
               reset_local_line = ?, pulse_ms = ?, \
               active_level = ?, force_off_ms = ?, status_aggregation = ?, \
               status_aggregation_config = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&device.name)
        .bind(&device.description)
        .bind(&device.form_factor)
        .bind(device.enabled)
        .bind(device.sort_order)
        .bind(&device.tags)
        .bind(&device.power_driver_type)
        .bind(&device.power_node_id)
        .bind(device.power_channel)
        .bind(&device.reset_driver_type)
        .bind(&device.reset_node_id)
        .bind(device.reset_channel)
        .bind(&device.power_local_gpiochip)
        .bind(device.power_local_line)
        .bind(&device.reset_local_gpiochip)
        .bind(device.reset_local_line)
        .bind(device.pulse_ms)
        .bind(device.active_level)
        .bind(device.force_off_ms)
        .bind(&device.status_aggregation)
        .bind(&device.status_aggregation_config)
        .bind(&now)
        .bind(&device.id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("device {}", device.id)));
        }
        self.get_device(&device.id).await
    }

    pub async fn update_device_status(
        &self,
        id: &str,
        status: DeviceStatus,
        detail: &serde_json::Value,
        checked_at: &str,
        mark_online: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE devices SET status = ?, status_detail = ?, last_status_at = ?, \
               last_online_at = CASE WHEN ? THEN ? ELSE last_online_at END WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(detail.to_string())
        .bind(checked_at)
        .bind(mark_online)
        .bind(checked_at)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_device(&self, id: &str) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM devices WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("device {id}")));
        }
        Ok(())
    }

    pub async fn set_device_enabled(&self, id: &str, enabled: bool) -> Result<Device, StoreError> {
        let now = now_iso();
        let result = sqlx::query("UPDATE devices SET enabled = ?, updated_at = ? WHERE id = ?")
            .bind(enabled)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("device {id}")));
        }
        self.get_device(id).await
    }

    // ------------------------------------------------------------------
    // Device actions
    // ------------------------------------------------------------------

    pub async fn get_device_action(
        &self,
        device_id: &str,
        action: &str,
    ) -> Result<Option<DeviceActionWithSteps>, StoreError> {
        let Some(action_row) = sqlx::query_as::<_, DeviceAction>(
            "SELECT id, device_id, action, enabled, confirm_required, timeout_ms, created_at, updated_at \
             FROM device_actions WHERE device_id = ? AND action = ?",
        )
        .bind(device_id)
        .bind(action)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let steps = sqlx::query_as::<_, ActionStep>(
            "SELECT id, action_id, seq, driver_type, config, wait_after_ms, timeout_ms, continue_on_error \
             FROM action_steps WHERE action_id = ? ORDER BY seq",
        )
        .bind(&action_row.id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Some(DeviceActionWithSteps {
            action: action_row,
            steps,
        }))
    }

    pub async fn list_device_actions(
        &self,
        device_id: &str,
    ) -> Result<Vec<DeviceActionWithSteps>, StoreError> {
        let actions = sqlx::query_as::<_, DeviceAction>(
            "SELECT id, device_id, action, enabled, confirm_required, timeout_ms, created_at, updated_at \
             FROM device_actions WHERE device_id = ? ORDER BY action",
        )
        .bind(device_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(actions.len());
        for action in actions {
            let steps = sqlx::query_as::<_, ActionStep>(
                "SELECT id, action_id, seq, driver_type, config, wait_after_ms, timeout_ms, continue_on_error \
                 FROM action_steps WHERE action_id = ? ORDER BY seq",
            )
            .bind(&action.id)
            .fetch_all(&self.pool)
            .await?;
            out.push(DeviceActionWithSteps { action, steps });
        }
        Ok(out)
    }

    pub async fn list_all_device_actions(&self) -> Result<Vec<DeviceActionWithSteps>, StoreError> {
        let actions = sqlx::query_as::<_, DeviceAction>(
            "SELECT id, device_id, action, enabled, confirm_required, timeout_ms, created_at, updated_at \
             FROM device_actions ORDER BY device_id, action",
        )
        .fetch_all(&self.pool)
        .await?;
        let steps = sqlx::query_as::<_, ActionStep>(
            "SELECT id, action_id, seq, driver_type, config, wait_after_ms, timeout_ms, continue_on_error \
             FROM action_steps ORDER BY action_id, seq",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut grouped: std::collections::HashMap<String, Vec<ActionStep>> =
            std::collections::HashMap::new();
        for step in steps {
            grouped
                .entry(step.action_id.clone())
                .or_default()
                .push(step);
        }
        Ok(actions
            .into_iter()
            .map(|action| {
                let steps = grouped.remove(&action.id).unwrap_or_default();
                DeviceActionWithSteps { action, steps }
            })
            .collect())
    }

    pub async fn replace_device_action(
        &self,
        device_id: &str,
        action: &str,
        enabled: bool,
        confirm_required: bool,
        timeout_ms: i64,
        steps: &[NewActionStep],
    ) -> Result<DeviceActionWithSteps, StoreError> {
        let mut tx = self.pool.begin().await?;
        let exists: Option<String> = sqlx::query_scalar("SELECT id FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(StoreError::NotFound(format!("device {device_id}")));
        }
        let now = now_iso();
        let action_id: String = if let Some(existing) = sqlx::query_scalar::<_, String>(
            "SELECT id FROM device_actions WHERE device_id = ? AND action = ?",
        )
        .bind(device_id)
        .bind(action)
        .fetch_optional(&mut *tx)
        .await?
        {
            sqlx::query(
                "UPDATE device_actions SET enabled = ?, confirm_required = ?, timeout_ms = ?, updated_at = ? WHERE id = ?",
            )
            .bind(enabled)
            .bind(confirm_required)
            .bind(timeout_ms)
            .bind(&now)
            .bind(&existing)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM action_steps WHERE action_id = ?")
                .bind(&existing)
                .execute(&mut *tx)
                .await?;
            existing
        } else {
            let id = Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO device_actions (id, device_id, action, enabled, confirm_required, timeout_ms, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(device_id)
            .bind(action)
            .bind(enabled)
            .bind(confirm_required)
            .bind(timeout_ms)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            id
        };
        for (seq, step) in steps.iter().enumerate() {
            let step_id = Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO action_steps (id, action_id, seq, driver_type, config, wait_after_ms, timeout_ms, continue_on_error) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&step_id)
            .bind(&action_id)
            .bind(seq as i64)
            .bind(&step.driver_type)
            .bind(step.config.to_string())
            .bind(step.wait_after_ms)
            .bind(step.timeout_ms)
            .bind(step.continue_on_error)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.get_device_action(device_id, action)
            .await?
            .ok_or_else(|| StoreError::NotFound("action just written was not found".into()))
    }

    pub async fn delete_device_action(
        &self,
        device_id: &str,
        action: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM device_actions WHERE device_id = ? AND action = ?")
            .bind(device_id)
            .bind(action)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    // ------------------------------------------------------------------
    // Probes
    // ------------------------------------------------------------------

    pub async fn create_probe(&self, probe: &Probe) -> Result<Probe, StoreError> {
        sqlx::query(
            "INSERT INTO probes (id, device_id, name, kind, enabled, config, expect, interval_ms, \
               timeout_ms, retry, priority, weight, last_state, last_checked_at, last_latency_ms, \
               last_detail, last_error, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&probe.id)
        .bind(&probe.device_id)
        .bind(&probe.name)
        .bind(&probe.kind)
        .bind(probe.enabled)
        .bind(&probe.config)
        .bind(&probe.expect)
        .bind(probe.interval_ms)
        .bind(probe.timeout_ms)
        .bind(probe.retry)
        .bind(probe.priority)
        .bind(probe.weight)
        .bind(&probe.last_state)
        .bind(&probe.last_checked_at)
        .bind(probe.last_latency_ms)
        .bind(&probe.last_detail)
        .bind(&probe.last_error)
        .bind(&probe.created_at)
        .bind(&probe.updated_at)
        .execute(&self.pool)
        .await?;
        self.get_probe(&probe.device_id, &probe.id).await
    }

    pub async fn get_probe(&self, device_id: &str, probe_id: &str) -> Result<Probe, StoreError> {
        sqlx::query_as::<_, Probe>(
            "SELECT id, device_id, name, kind, enabled, config, expect, interval_ms, timeout_ms, retry, \
                    priority, weight, last_state, last_checked_at, last_latency_ms, last_detail, \
                    last_error, created_at, updated_at \
             FROM probes WHERE device_id = ? AND id = ?",
        )
        .bind(device_id)
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("probe {probe_id}")))
    }

    pub async fn list_probes(&self, device_id: &str) -> Result<Vec<Probe>, StoreError> {
        sqlx::query_as::<_, Probe>(
            "SELECT id, device_id, name, kind, enabled, config, expect, interval_ms, timeout_ms, retry, \
                    priority, weight, last_state, last_checked_at, last_latency_ms, last_detail, \
                    last_error, created_at, updated_at \
             FROM probes WHERE device_id = ? ORDER BY priority, created_at",
        )
        .bind(device_id)
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn list_all_probes(&self) -> Result<Vec<Probe>, StoreError> {
        sqlx::query_as::<_, Probe>(
            "SELECT id, device_id, name, kind, enabled, config, expect, interval_ms, timeout_ms, retry, \
                    priority, weight, last_state, last_checked_at, last_latency_ms, last_detail, \
                    last_error, created_at, updated_at \
             FROM probes ORDER BY device_id, priority, created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn save_probe(&self, probe: &Probe) -> Result<Probe, StoreError> {
        let now = now_iso();
        let result = sqlx::query(
            "UPDATE probes SET name = ?, kind = ?, enabled = ?, config = ?, expect = ?, \
               interval_ms = ?, timeout_ms = ?, retry = ?, priority = ?, weight = ?, updated_at = ? \
             WHERE device_id = ? AND id = ?",
        )
        .bind(&probe.name)
        .bind(&probe.kind)
        .bind(probe.enabled)
        .bind(&probe.config)
        .bind(&probe.expect)
        .bind(probe.interval_ms)
        .bind(probe.timeout_ms)
        .bind(probe.retry)
        .bind(probe.priority)
        .bind(probe.weight)
        .bind(&now)
        .bind(&probe.device_id)
        .bind(&probe.id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("probe {}", probe.id)));
        }
        self.get_probe(&probe.device_id, &probe.id).await
    }

    pub async fn delete_probe(&self, device_id: &str, probe_id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM probes WHERE device_id = ? AND id = ?")
            .bind(device_id)
            .bind(probe_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn update_probe_result(
        &self,
        probe_id: &str,
        observed: ObservedState,
        checked_at: &str,
        latency_ms: Option<i64>,
        detail: &serde_json::Value,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE probes SET last_state = ?, last_checked_at = ?, last_latency_ms = ?, \
               last_detail = ?, last_error = ? WHERE id = ?",
        )
        .bind(observed.as_str())
        .bind(checked_at)
        .bind(latency_ms)
        .bind(detail.to_string())
        .bind(error)
        .bind(probe_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Operation logs
    // ------------------------------------------------------------------

    pub async fn create_log(&self, log: &NewOperationLog) -> Result<OperationLog, StoreError> {
        let now = now_iso();
        sqlx::query_as::<_, OperationLog>(
            "INSERT INTO operation_logs (device_id, node_id, action, trigger_source, actor_user_id, \
               request_id, idempotency_key, client_ip, start_time, status, output, detail, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '', ?, ?) \
             RETURNING id, device_id, node_id, action, trigger_source, actor_user_id, request_id, \
               idempotency_key, client_ip, start_time, end_time, status, output, error, detail, created_at",
        )
        .bind(&log.device_id)
        .bind(&log.node_id)
        .bind(&log.action)
        .bind(&log.trigger_source)
        .bind(log.actor_user_id)
        .bind(&log.request_id)
        .bind(&log.idempotency_key)
        .bind(&log.client_ip)
        .bind(&log.start_time)
        .bind(&log.status)
        .bind(&log.detail)
        .bind(&now)
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn finish_log(
        &self,
        id: i64,
        status: &str,
        end_time: &str,
        output: &str,
        error: Option<&str>,
        detail: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let output: String = output.chars().take(64 * 1024).collect();
        sqlx::query(
            "UPDATE operation_logs SET status = ?, end_time = ?, output = ?, error = ?, detail = ? WHERE id = ?",
        )
        .bind(status)
        .bind(end_time)
        .bind(output)
        .bind(error)
        .bind(detail.to_string())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_log(&self, id: i64) -> Result<OperationLog, StoreError> {
        sqlx::query_as::<_, OperationLog>(
            "SELECT id, device_id, node_id, action, trigger_source, actor_user_id, request_id, \
                    idempotency_key, client_ip, start_time, end_time, status, output, error, detail, created_at \
             FROM operation_logs WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("log {id}")))
    }

    pub async fn find_log_by_idempotency(
        &self,
        key: &str,
    ) -> Result<Option<OperationLog>, StoreError> {
        sqlx::query_as::<_, OperationLog>(
            "SELECT id, device_id, node_id, action, trigger_source, actor_user_id, request_id, \
                    idempotency_key, client_ip, start_time, end_time, status, output, error, detail, created_at \
             FROM operation_logs WHERE idempotency_key = ?",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    pub async fn list_logs(&self, filter: &LogFilter) -> Result<Vec<OperationLog>, StoreError> {
        let limit = filter.limit.clamp(1, 200);
        let offset = filter.offset.max(0);
        let mut builder: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT id, device_id, node_id, action, trigger_source, actor_user_id, request_id, \
                    idempotency_key, client_ip, start_time, end_time, status, output, error, detail, created_at \
             FROM operation_logs WHERE 1 = 1",
        );
        if let Some(device_id) = &filter.device_id {
            builder
                .push(" AND device_id = ")
                .push_bind(device_id.as_str());
        }
        if let Some(node_id) = &filter.node_id {
            builder.push(" AND node_id = ").push_bind(node_id.as_str());
        }
        if let Some(action) = &filter.action {
            builder.push(" AND action = ").push_bind(action.as_str());
        }
        if let Some(status) = &filter.status {
            builder.push(" AND status = ").push_bind(status.as_str());
        }
        builder
            .push(" ORDER BY id DESC LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);
        builder
            .build_query_as::<OperationLog>()
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::from)
    }

    pub async fn mark_stale_running_logs(&self, end_time: &str) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "UPDATE operation_logs SET status = 'failed', end_time = ?, \
               error = COALESCE(error, 'interrupted by service restart') WHERE status = 'running'",
        )
        .bind(end_time)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    pub async fn get_settings(&self) -> Result<BTreeMap<String, String>, StoreError> {
        let rows = sqlx::query_as::<_, SettingRow>("SELECT key, value, updated_at FROM settings")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    pub async fn get_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(StoreError::from)
    }

    pub async fn set_settings(&self, values: &BTreeMap<String, String>) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let now = now_iso();
        for (key, value) in values {
            sqlx::query(
                "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(key)
            .bind(value)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl SecretResolver for Store {
    async fn resolve(&self, secret_id: &str) -> Result<SecretValue, DriverError> {
        self.decrypt_secret(secret_id)
            .await
            .map_err(|err| DriverError::Secret(err.to_string()))
    }
}

pub fn parse_device_status(value: &str) -> DeviceStatus {
    DeviceStatus::from_str(value).unwrap_or(DeviceStatus::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::SecretCipher;
    use crate::models::NewActionStep;

    async fn test_store() -> Store {
        Store::connect_memory(SecretCipher::generate())
            .await
            .expect("in-memory store should migrate")
    }

    #[tokio::test]
    async fn vacuum_into_writes_a_consistent_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::connect_file(dir.path().join("source.db"), SecretCipher::generate())
            .await
            .expect("file store");
        let target = dir.path().join("snapshot.db");
        store.vacuum_into(&target).await.expect("vacuum snapshot");
        assert!(
            target.exists(),
            "VACUUM INTO did not create {}",
            target.display()
        );
        let restored = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&target)
                    .read_only(true),
            )
            .await
            .expect("open snapshot");
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'users'",
        )
        .fetch_one(&restored)
        .await
        .expect("count tables");
        assert_eq!(tables, 1);
    }

    fn sample_device(node_id: Option<&str>) -> Device {
        let now = now_iso();
        Device {
            id: Uuid::new_v4().to_string(),
            name: format!("device-{}", Uuid::new_v4().simple()),
            description: "test device".into(),
            form_factor: "desktop".into(),
            enabled: true,
            sort_order: 0,
            tags: "[]".into(),
            power_driver_type: if node_id.is_some() {
                "esp32c3_node".into()
            } else {
                "local_gpio".into()
            },
            power_node_id: node_id.map(str::to_string),
            power_channel: node_id.map(|_| 0),
            reset_driver_type: None,
            reset_node_id: None,
            reset_channel: None,
            power_local_gpiochip: None,
            power_local_line: None,
            reset_local_gpiochip: None,
            reset_local_line: None,
            pulse_ms: 150,
            active_level: 0,
            force_off_ms: 5000,
            status: "unknown".into(),
            status_aggregation: "any_online".into(),
            status_aggregation_config: "{\"threshold\":0.8}".into(),
            status_detail: "{}".into(),
            last_status_at: None,
            last_online_at: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn migrations_and_defaults_are_ready() {
        let store = test_store().await;
        assert!(store.ping().await);
        let settings = store.get_settings().await.unwrap();
        assert_eq!(
            settings.get("power.max_pulse_ms").map(String::as_str),
            Some("1000")
        );
        assert_eq!(
            settings.get("security.scripts_enabled").map(String::as_str),
            Some("false")
        );
    }

    #[tokio::test]
    async fn secret_roundtrip_and_reference_protection() {
        let store = test_store().await;
        let meta = store
            .create_secret("node-token", "token", "abcdef123456")
            .await
            .unwrap();
        let listed = store.list_secrets().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].hint.as_deref(), Some("****3456"));
        assert_eq!(
            store
                .decrypt_secret(&meta.id)
                .await
                .unwrap()
                .as_text()
                .unwrap(),
            "abcdef123456"
        );
        let now = now_iso();
        let node = Node {
            id: Uuid::new_v4().to_string(),
            name: "desk-node".into(),
            node_type: "esp32c3".into(),
            base_url: "http://127.0.0.1:9000".into(),
            token_secret_id: meta.id.clone(),
            force_token_secret_id: None,
            allow_cidrs: "[]".into(),
            online: false,
            last_seen: None,
            firmware_version: None,
            ip_address: None,
            mac_address: None,
            rssi: None,
            ip_source: "unknown".into(),
            ip_updated_at: None,
            ports_json: "[]".into(),
            gpios_json: "[]".into(),
            channel_count: 1,
            max_pulse_ms: 1000,
            heartbeat_interval_ms: 5000,
            tls_verify: true,
            tls_fingerprint: None,
            enabled: true,
            created_at: now.clone(),
            updated_at: now,
        };
        store.create_node(&node).await.unwrap();
        assert!(matches!(
            store.delete_secret(&meta.id).await,
            Err(StoreError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn device_actions_are_replaced_atomically() {
        let store = test_store().await;
        let device = store.create_device(&sample_device(None)).await.unwrap();
        let step = |line: u32| NewActionStep {
            driver_type: "local_gpio".into(),
            config: serde_json::json!({
                "gpiochip": "/dev/gpiochip0",
                "line": line,
                "active_level": 1,
                "idle_level": 0,
                "pulse_ms": 150,
                "max_pulse_ms": 1000
            }),
            wait_after_ms: 0,
            timeout_ms: 1500,
            continue_on_error: false,
        };
        let first = store
            .replace_device_action(&device.id, "power_on", true, false, 5000, &[step(17)])
            .await
            .unwrap();
        assert_eq!(first.steps.len(), 1);
        let second = store
            .replace_device_action(
                &device.id,
                "power_on",
                true,
                false,
                5000,
                &[step(18), step(19)],
            )
            .await
            .unwrap();
        assert_eq!(second.action.id, first.action.id);
        assert_eq!(second.steps.len(), 2);
        assert_eq!(second.steps[0].seq, 0);
        assert_eq!(second.steps[1].seq, 1);
        let loaded = store
            .get_device_action(&device.id, "power_on")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.steps.len(), 2);
    }

    #[tokio::test]
    async fn idempotency_key_is_enforced_by_database() {
        let store = test_store().await;
        let log = NewOperationLog {
            device_id: None,
            node_id: None,
            action: "power_on".into(),
            trigger_source: "api".into(),
            actor_user_id: None,
            request_id: Some("req-1".into()),
            idempotency_key: Some("idem-1".into()),
            client_ip: None,
            start_time: now_iso(),
            status: "running".into(),
            detail: "{}".into(),
        };
        let first = store.create_log(&log).await.unwrap();
        assert!(matches!(
            store.create_log(&log).await,
            Err(StoreError::Conflict(_))
        ));
        let found = store
            .find_log_by_idempotency("idem-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.id, first.id);
    }
}
