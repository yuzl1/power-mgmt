use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use dashmap::DashMap;
use power_core::node_protocol::{
    now_ms, timestamp_within_skew, verify_node_signature, HEADER_NODE_ID, HEADER_NONCE,
    HEADER_SIGNATURE, HEADER_TIMESTAMP,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::error::{ApiError, ApiResult};

const REPLAY_WINDOW: Duration = Duration::from_secs(300);
const MAX_REPLAY_ENTRIES: usize = 100_000;

#[derive(Clone, Default)]
pub struct NodeOperationLocks {
    locks: Arc<DashMap<String, Arc<Mutex<()>>>>,
}

impl NodeOperationLocks {
    pub async fn lock(&self, node_id: &str) -> OwnedMutexGuard<()> {
        let lock = self
            .locks
            .entry(node_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        lock.lock_owned().await
    }
}

#[derive(Clone, Default)]
pub struct ReplayCache {
    seen: Arc<DashMap<String, Instant>>,
}

impl ReplayCache {
    pub fn accept(&self, scope: &str, nonce: &str) -> bool {
        let now = Instant::now();
        self.seen.retain(|_, expires_at| *expires_at > now);
        if self.seen.len() >= MAX_REPLAY_ENTRIES {
            return false;
        }
        let key = format!("{scope}:{nonce}");
        if self.seen.contains_key(&key) {
            return false;
        }
        self.seen.insert(key, now + REPLAY_WINDOW);
        true
    }
}

#[derive(Clone, Debug)]
pub struct OtaDownloadGrant {
    pub node_id: String,
    pub firmware_id: String,
    pub expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct OtaDownloadStore {
    grants: Arc<DashMap<String, OtaDownloadGrant>>,
}

impl OtaDownloadStore {
    pub fn insert(&self, token: String, grant: OtaDownloadGrant) {
        let now = Instant::now();
        self.grants.retain(|_, value| value.expires_at > now);
        self.grants.insert(token, grant);
    }

    pub fn lookup(&self, token: &str) -> Option<OtaDownloadGrant> {
        let grant = self.grants.get(token).map(|value| value.clone())?;
        if grant.expires_at <= Instant::now() {
            self.grants.remove(token);
            return None;
        }
        Some(grant)
    }
}

fn required_header<'a>(headers: &'a HeaderMap, name: &str) -> ApiResult<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::unauthorized(format!("missing {name} header")))
}

#[allow(clippy::too_many_arguments)]
pub fn verify_signed_request(
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &[u8],
    token: &str,
    expected_node_id: Option<&str>,
    scope: &str,
    replay_cache: &ReplayCache,
) -> ApiResult<()> {
    if let Some(expected) = expected_node_id {
        let supplied = required_header(headers, HEADER_NODE_ID)?;
        if supplied != expected {
            return Err(ApiError::unauthorized("node identity does not match"));
        }
    }
    let timestamp_text = required_header(headers, HEADER_TIMESTAMP)?;
    let timestamp = timestamp_text
        .parse::<i64>()
        .map_err(|_| ApiError::unauthorized("invalid timestamp header"))?;
    if !timestamp_within_skew(timestamp, now_ms()) {
        return Err(ApiError::unauthorized(
            "timestamp is outside the allowed window",
        ));
    }
    let nonce = required_header(headers, HEADER_NONCE)?;
    if nonce.len() > 128 || nonce.chars().any(|ch| !ch.is_ascii_graphic()) {
        return Err(ApiError::unauthorized("invalid nonce header"));
    }
    let signature = required_header(headers, HEADER_SIGNATURE)?;
    if !verify_node_signature(token, method, path, timestamp, nonce, body, signature) {
        return Err(ApiError::unauthorized("invalid request signature"));
    }
    if !replay_cache.accept(scope, nonce) {
        return Err(ApiError::unauthorized("replayed request nonce"));
    }
    Ok(())
}

pub fn default_firmware_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("POWERD_FIRMWARE_DIR") {
        return PathBuf::from(dir);
    }
    // Keep the firmware store next to the database so a relocated
    // POWERD_DB (sandbox, non-root installs) does not try to write
    // /var/lib/powerd, which is usually not writable by the caller.
    let database = std::env::var_os("POWERD_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/lib/powerd/powerd.db"));
    match database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("firmware"),
        _ => PathBuf::from("/var/lib/powerd/firmware"),
    }
}
