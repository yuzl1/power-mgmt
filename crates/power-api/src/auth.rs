use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use dashmap::DashMap;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use power_store::models::{NewRefreshToken, RotateRefreshToken, User};
use power_store::Store;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::ApiError;
use crate::AppState;

pub const REFRESH_COOKIE: &str = "powerd_refresh";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub username: String,
    pub role: String,
    pub iat: i64,
    pub exp: i64,
    pub auth_time: i64,
    pub jti: String,
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: i64,
    pub username: String,
    pub role: String,
    pub auth_time: i64,
}

impl AuthUser {
    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.role == "admin" {
            Ok(())
        } else {
            Err(ApiError::forbidden("administrator role required"))
        }
    }

    pub fn require_operator(&self) -> Result<(), ApiError> {
        if matches!(self.role.as_str(), "admin" | "operator") {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "operator or administrator role required",
            ))
        }
    }

    pub fn recently_authenticated(&self, max_age: Duration) -> bool {
        Utc::now().timestamp() - self.auth_time <= max_age.as_secs() as i64
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let value = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| ApiError::unauthorized("missing bearer token"))?;
        let token = value
            .strip_prefix("Bearer ")
            .ok_or_else(|| ApiError::unauthorized("authorization must use Bearer scheme"))?;
        let claims = state.auth.decode_access(token)?;
        let user_id = claims
            .sub
            .parse::<i64>()
            .map_err(|_| ApiError::unauthorized("invalid token subject"))?;
        let user = state
            .auth
            .store
            .get_user(user_id)
            .await
            .map_err(ApiError::from)?
            .ok_or_else(|| ApiError::unauthorized("account no longer exists"))?;
        if user.disabled {
            return Err(ApiError::unauthorized("account is disabled"));
        }
        Ok(Self {
            id: user.id,
            username: user.username,
            role: user.role,
            auth_time: claims.auth_time,
        })
    }
}

#[derive(Debug, Clone)]
pub struct WsTicket {
    pub user_id: i64,
    pub username: String,
    pub role: String,
    pub expires_at: Instant,
}

#[derive(Debug)]
struct LoginAttempt {
    failures: u32,
    window_started: Instant,
}

pub struct AuthState {
    pub store: Arc<Store>,
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    pub access_ttl: Duration,
    pub refresh_ttl: Duration,
    pub cookie_secure: bool,
    tickets: DashMap<String, WsTicket>,
    login_attempts: DashMap<String, LoginAttempt>,
}

impl AuthState {
    pub fn new(
        store: Arc<Store>,
        jwt_secret: &[u8],
        access_ttl: Duration,
        refresh_ttl: Duration,
        cookie_secure: bool,
    ) -> Result<Self, ApiError> {
        if jwt_secret.len() < 32 {
            return Err(ApiError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "configuration_error",
                "JWT signing key must contain at least 32 bytes",
            ));
        }
        Ok(Self {
            store,
            encoding_key: EncodingKey::from_secret(jwt_secret),
            decoding_key: DecodingKey::from_secret(jwt_secret),
            access_ttl,
            refresh_ttl,
            cookie_secure,
            tickets: DashMap::new(),
            login_attempts: DashMap::new(),
        })
    }

    pub fn issue_access(
        &self,
        user: &User,
        auth_time: DateTime<Utc>,
    ) -> Result<(String, i64), ApiError> {
        let now = Utc::now();
        let claims = Claims {
            sub: user.id.to_string(),
            username: user.username.clone(),
            role: user.role.clone(),
            iat: now.timestamp(),
            exp: now.timestamp() + self.access_ttl.as_secs() as i64,
            auth_time: auth_time.timestamp(),
            jti: Uuid::new_v4().to_string(),
        };
        let token =
            encode(&Header::new(Algorithm::HS256), &claims, &self.encoding_key).map_err(|err| {
                tracing::error!(%err, "could not sign access token");
                ApiError::new(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "could not issue access token",
                )
            })?;
        Ok((token, self.access_ttl.as_secs() as i64))
    }

    pub fn decode_access(&self, token: &str) -> Result<Claims, ApiError> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.validate_exp = true;
        validation.leeway = 5;
        decode::<Claims>(token, &self.decoding_key, &validation)
            .map(|data| data.claims)
            .map_err(|_| ApiError::unauthorized("invalid or expired access token"))
    }

    pub async fn create_refresh(
        &self,
        user_id: i64,
        auth_time: i64,
        user_agent: Option<&str>,
        client_ip: Option<&str>,
    ) -> Result<String, ApiError> {
        let refresh_token = random_token()?;
        let hash = refresh_hash(&refresh_token);
        let expires_at =
            (Utc::now() + ChronoDuration::seconds(self.refresh_ttl.as_secs() as i64)).to_rfc3339();
        let id = Uuid::new_v4().to_string();
        self.store
            .insert_refresh_token(NewRefreshToken {
                id: &id,
                user_id,
                auth_time,
                token_hash: &hash,
                expires_at: &expires_at,
                user_agent,
                client_ip,
            })
            .await?;
        Ok(refresh_token)
    }

    pub async fn rotate_refresh(
        &self,
        old_token: &str,
        user_agent: Option<&str>,
        client_ip: Option<&str>,
    ) -> Result<(User, String, i64), ApiError> {
        let old_hash = refresh_hash(old_token);
        let record = self
            .store
            .find_refresh_token_by_hash(&old_hash)
            .await?
            .ok_or_else(|| ApiError::unauthorized("invalid refresh token"))?;
        if record.revoked_at.is_some() {
            let _ = self.store.revoke_all_refresh_tokens(record.user_id).await;
            return Err(ApiError::unauthorized("refresh token has been revoked"));
        }
        let expires = DateTime::parse_from_rfc3339(&record.expires_at)
            .map_err(|_| ApiError::unauthorized("invalid refresh token expiry"))?;
        if expires.with_timezone(&Utc) <= Utc::now() {
            return Err(ApiError::unauthorized("refresh token has expired"));
        }
        let user = self
            .store
            .get_user(record.user_id)
            .await?
            .ok_or_else(|| ApiError::unauthorized("account no longer exists"))?;
        if user.disabled {
            return Err(ApiError::unauthorized("account is disabled"));
        }
        let new_token = random_token()?;
        let new_hash = refresh_hash(&new_token);
        let expires_at =
            (Utc::now() + ChronoDuration::seconds(self.refresh_ttl.as_secs() as i64)).to_rfc3339();
        let new_id = Uuid::new_v4().to_string();
        self.store
            .rotate_refresh_token(RotateRefreshToken {
                old_id: &record.id,
                new_id: &new_id,
                user_id: user.id,
                auth_time: record.auth_time,
                new_hash: &new_hash,
                expires_at: &expires_at,
                user_agent,
                client_ip,
            })
            .await?;
        Ok((user, new_token, record.auth_time))
    }

    pub async fn revoke_refresh(&self, token: &str) -> Result<(), ApiError> {
        self.store
            .revoke_refresh_token_by_hash(&refresh_hash(token))
            .await?;
        Ok(())
    }

    pub fn refresh_cookie(&self, token: &str) -> String {
        let mut cookie = format!(
            "{REFRESH_COOKIE}={token}; Path=/api/v1/auth; HttpOnly; SameSite=Strict; Max-Age={}",
            self.refresh_ttl.as_secs()
        );
        if self.cookie_secure {
            cookie.push_str("; Secure");
        }
        cookie
    }

    pub fn clear_refresh_cookie(&self) -> String {
        let mut cookie =
            format!("{REFRESH_COOKIE}=; Path=/api/v1/auth; HttpOnly; SameSite=Strict; Max-Age=0");
        if self.cookie_secure {
            cookie.push_str("; Secure");
        }
        cookie
    }

    pub fn issue_ws_ticket(&self, user: &AuthUser) -> String {
        self.cleanup_tickets();
        let ticket = random_token().unwrap_or_else(|_| Uuid::new_v4().to_string());
        self.tickets.insert(
            ticket.clone(),
            WsTicket {
                user_id: user.id,
                username: user.username.clone(),
                role: user.role.clone(),
                expires_at: Instant::now() + Duration::from_secs(60),
            },
        );
        ticket
    }

    pub fn consume_ws_ticket(&self, ticket: &str) -> Option<WsTicket> {
        let (_, entry) = self.tickets.remove(ticket)?;
        if entry.expires_at < Instant::now() {
            None
        } else {
            Some(entry)
        }
    }

    pub fn check_login_allowed(&self, username: &str) -> Result<(), ApiError> {
        let key = username.trim().to_ascii_lowercase();
        let now = Instant::now();
        if let Some(mut attempt) = self.login_attempts.get_mut(&key) {
            if now.duration_since(attempt.window_started) > Duration::from_secs(300) {
                attempt.failures = 0;
                attempt.window_started = now;
            }
            if attempt.failures >= 10 {
                return Err(ApiError::too_many_requests(
                    "too many failed sign-in attempts; try again later",
                ));
            }
        }
        Ok(())
    }

    pub fn record_login_failure(&self, username: &str) {
        let key = username.trim().to_ascii_lowercase();
        let now = Instant::now();
        let mut attempt = self.login_attempts.entry(key).or_insert(LoginAttempt {
            failures: 0,
            window_started: now,
        });
        if now.duration_since(attempt.window_started) > Duration::from_secs(300) {
            attempt.failures = 0;
            attempt.window_started = now;
        }
        attempt.failures = attempt.failures.saturating_add(1);
    }

    pub fn clear_login_failures(&self, username: &str) {
        self.login_attempts
            .remove(&username.trim().to_ascii_lowercase());
    }

    fn cleanup_tickets(&self) {
        let now = Instant::now();
        self.tickets.retain(|_, ticket| ticket.expires_at > now);
    }
}

fn random_token() -> Result<String, ApiError> {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn refresh_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn extract_refresh_cookie(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == REFRESH_COOKIE && !value.is_empty()).then(|| value.to_string())
        })
}

pub fn client_ip_from_headers(headers: &axum::http::HeaderMap) -> Option<String> {
    const HEADERS: [&str; 2] = ["x-real-ip", "x-forwarded-for"];
    for name in HEADERS {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            let first = value.split(',').next().unwrap_or(value).trim();
            if first.parse::<IpAddr>().is_ok() {
                return Some(first.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_is_http_only_and_strict() {
        let store = Arc::new(
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(Store::connect_memory(power_store::SecretCipher::generate()))
                .unwrap(),
        );
        let state = AuthState::new(
            store,
            &[7u8; 32],
            Duration::from_secs(900),
            Duration::from_secs(3600),
            true,
        )
        .unwrap();
        let cookie = state.refresh_cookie("abc");
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        assert!(cookie.contains("Secure"));
        assert_eq!(refresh_hash("abc").len(), 32);
    }
}
