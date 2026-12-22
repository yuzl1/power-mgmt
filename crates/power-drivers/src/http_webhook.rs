use std::time::Duration;

use power_core::{
    DriverCaps, DriverError, DriverKind, HttpWebhookConfig, PowerCommand, PowerContext,
    PowerDriver, PowerOutcome, SelfTestReport,
};
use reqwest::{Client, Method};
use serde_json::json;

#[derive(Clone)]
pub struct HttpWebhookDriver {
    config: HttpWebhookConfig,
}

impl HttpWebhookDriver {
    pub fn new(config: HttpWebhookConfig) -> Self {
        Self { config }
    }

    fn method(&self) -> Result<Method, DriverError> {
        self.config.method.parse::<Method>().map_err(|_| {
            DriverError::InvalidConfig(format!("invalid HTTP method: {}", self.config.method))
        })
    }

    fn client(&self, timeout: Duration) -> Result<Client, DriverError> {
        Client::builder()
            .timeout(timeout.max(Duration::from_millis(100)))
            .danger_accept_invalid_certs(!self.config.verify_tls)
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .map_err(|err| DriverError::InvalidConfig(format!("HTTP client: {err}")))
    }
}

#[async_trait::async_trait]
impl PowerDriver for HttpWebhookDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::HttpWebhook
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
        let method = self.method()?;
        let client = self.client(ctx.remaining())?;
        let mut request = client.request(method.clone(), &self.config.url);
        let mut has_authorization = false;
        for (name, value) in &self.config.headers {
            if name.eq_ignore_ascii_case("authorization") {
                has_authorization = true;
            }
            request = request.header(name, value);
        }
        if let Some(secret_id) = &self.config.auth_secret_id {
            if has_authorization {
                return Err(DriverError::InvalidConfig(
                    "Authorization header cannot be set both in headers and auth_secret_id".into(),
                ));
            }
            let secret = ctx.secrets.resolve(secret_id).await?;
            let token = secret.as_text()?;
            request = request.bearer_auth(token);
        }
        if method != Method::GET && method != Method::HEAD {
            request = request.json(&self.config.body);
        }
        let response = tokio::time::timeout(
            ctx.remaining().max(Duration::from_millis(100)),
            request.send(),
        )
        .await
        .map_err(|_| DriverError::Timeout(ctx.remaining()))?
        .map_err(|err| {
            if err.is_timeout() {
                DriverError::Timeout(ctx.remaining())
            } else {
                DriverError::Remote(format!("webhook request failed: {err}"))
            }
        })?;
        let status = response.status().as_u16();
        if !self.config.expect_status.contains(&status) {
            return Err(DriverError::Remote(format!(
                "webhook returned unexpected HTTP status {status}"
            )));
        }
        Ok(PowerOutcome {
            driver: DriverKind::HttpWebhook,
            channel: None,
            effective_ms: None,
            detail: json!({"status": status, "method": method.as_str(), "url": self.config.url}),
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        Ok(())
    }

    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        let _ = self.method()?;
        let _ = self.client(ctx.remaining())?;
        if let Some(secret_id) = &self.config.auth_secret_id {
            let secret = ctx.secrets.resolve(secret_id).await?;
            let _ = secret.as_text()?;
        }
        Ok(SelfTestReport {
            ok: true,
            detail: json!({"message": "configuration is valid; no webhook was sent during dry-run"}),
        })
    }
}
