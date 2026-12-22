use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use power_core::{ObservedState, ProbeContext, ProbeKind, ProbeResult, StatusProbe};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use reqwest::Method;
use serde_json::json;

use crate::config::{latency_ms, HttpProbeConfig};

const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct HttpProbe {
    config: HttpProbeConfig,
    method: Method,
    headers: Vec<(HeaderName, HeaderValue)>,
    client: reqwest::Client,
}

impl HttpProbe {
    pub fn new(mut config: HttpProbeConfig) -> Result<Self, String> {
        if config.expect_status.is_empty() {
            config.expect_status = vec![200];
        }
        config.validate()?;
        let method = Method::from_bytes(config.method.to_ascii_uppercase().as_bytes())
            .map_err(|_| "invalid HTTP probe method".to_string())?;
        let mut headers = Vec::new();
        for (name, value) in &config.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("invalid HTTP header name: {name}"))?;
            let value = HeaderValue::from_str(value)
                .map_err(|_| format!("invalid HTTP header value for {name}"))?;
            headers.push((name, value));
        }
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(!config.verify_tls)
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .map_err(|err| format!("failed to build HTTP probe client: {err}"))?;
        Ok(Self {
            config,
            method,
            headers,
            client,
        })
    }
}

async fn read_limited(mut response: reqwest::Response) -> Result<(Vec<u8>, bool), String> {
    let mut body = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("read HTTP probe response: {err}"))?
    {
        let remaining = MAX_RESPONSE_BYTES.saturating_sub(body.len());
        if chunk.len() > remaining {
            body.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    Ok((body, truncated))
}

#[async_trait]
impl StatusProbe for HttpProbe {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Http
    }

    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult {
        let started = Instant::now();
        let timeout = Duration::from_millis(u64::from(self.config.timeout_ms))
            .min(ctx.remaining())
            .max(Duration::from_millis(100));
        let mut request = self
            .client
            .request(self.method.clone(), &self.config.url)
            .timeout(timeout);
        let mut headers = HeaderMap::new();
        for (name, value) in &self.headers {
            headers.insert(name.clone(), value.clone());
        }
        if let Some(secret_id) = &self.config.auth_secret_id {
            match ctx.secrets.resolve(secret_id).await {
                Ok(secret) => match secret.as_text() {
                    Ok(value) => match HeaderValue::from_str(&format!("Bearer {value}")) {
                        Ok(value) => {
                            headers.insert(AUTHORIZATION, value);
                        }
                        Err(_) => {
                            return ProbeResult::error(
                                "HTTP probe auth secret is not a valid header value",
                            );
                        }
                    },
                    Err(err) => return ProbeResult::error(err.to_string()),
                },
                Err(err) => return ProbeResult::error(err.to_string()),
            }
        }
        request = request.headers(headers);
        if let Some(body) = &self.config.body {
            if !self.method.eq(&Method::HEAD) {
                request = request.json(body);
            }
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                let offline = err.is_timeout() || err.is_connect();
                return ProbeResult {
                    observed: if offline {
                        ObservedState::Offline
                    } else {
                        ObservedState::Error
                    },
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({"url": self.config.url}),
                    error: Some(err.to_string()),
                };
            }
        };
        let status = response.status().as_u16();
        let status_ok = self.config.expect_status.contains(&status);
        let expect_body = self.config.expect_body_contains.as_deref();
        let (body, truncated) = match read_limited(response).await {
            Ok(body) => body,
            Err(message) => {
                return ProbeResult {
                    observed: ObservedState::Offline,
                    latency_ms: Some(latency_ms(started)),
                    checked_at: Utc::now(),
                    detail: json!({"url": self.config.url, "status": status}),
                    error: Some(message),
                }
            }
        };
        let body_matched = if self.method.eq(&Method::HEAD) {
            None
        } else {
            expect_body.map(|expected| String::from_utf8_lossy(&body).contains(expected))
        };
        let matched = status_ok && body_matched.unwrap_or(true);
        let detail = json!({
            "url": self.config.url,
            "status": status,
            "body_bytes": body.len(),
            "body_truncated": truncated,
            "body_matched": body_matched
        });
        if matched {
            ProbeResult {
                observed: ObservedState::Online,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail,
                error: None,
            }
        } else {
            ProbeResult {
                observed: ObservedState::Reachable,
                latency_ms: Some(latency_ms(started)),
                checked_at: Utc::now(),
                detail,
                error: Some("HTTP response did not match the configured expectation".into()),
            }
        }
    }
}
