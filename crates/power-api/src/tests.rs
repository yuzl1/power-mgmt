use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use power_core::{DriverKind, ObservedState, ProbeKind, ProbeResult};
use power_drivers::{DriverFactory, MockPowerDriver};
use power_probes::{MockStatusProbe, ProbeRegistry};
use power_service::Service;
use power_store::password::hash_password;
use power_store::{SecretCipher, Store};
use powerd_mock_node::{MockChannelConfig, MockNode, MockNodeConfig};
use serde_json::{json, Value};
use tower::ServiceExt;

use super::{build_router, AppState, AuthState};

const ADMIN_PASSWORD: &str = "admin-pass-123";
const OPERATOR_PASSWORD: &str = "operator-pass-123";
const VIEWER_PASSWORD: &str = "viewer-pass-123";

struct TestContext {
    app: Router,
    state: AppState,
    mock_driver: Arc<MockPowerDriver>,
    mock_probe: Arc<MockStatusProbe>,
    _firmware_dir: tempfile::TempDir,
    _data_dir: tempfile::TempDir,
}

struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl TestResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

async fn setup() -> TestContext {
    // File-backed, like production: `VACUUM INTO` is a no-op on the shared
    // in-memory databases sqlx uses for `connect_memory`.
    let data_dir = tempfile::tempdir().expect("data dir");
    let store = Arc::new(
        Store::connect_file(data_dir.path().join("powerd.db"), SecretCipher::generate())
            .await
            .expect("file store"),
    );
    for (username, password, role) in [
        ("admin", ADMIN_PASSWORD, "admin"),
        ("operator", OPERATOR_PASSWORD, "operator"),
        ("viewer", VIEWER_PASSWORD, "viewer"),
    ] {
        let hash = hash_password(password).expect("password hash");
        store
            .create_user(username, &hash, role)
            .await
            .expect("create test user");
    }

    let drivers = DriverFactory::new(Default::default());
    let mock_driver = Arc::new(MockPowerDriver::new(DriverKind::LocalGpio));
    drivers.register_mock(DriverKind::LocalGpio, mock_driver.clone());
    let probes = ProbeRegistry::new();
    let mock_probe = Arc::new(MockStatusProbe::new(
        ProbeKind::Ping,
        ProbeResult {
            observed: ObservedState::Online,
            latency_ms: Some(2),
            checked_at: chrono::Utc::now(),
            detail: json!({"mock": true}),
            error: None,
        },
    ));
    probes.register_mock(ProbeKind::Ping, mock_probe.clone());

    let service = Arc::new(
        Service::from_parts(Arc::clone(&store), drivers, probes)
            .await
            .expect("service"),
    );
    let auth = Arc::new(
        AuthState::new(
            Arc::clone(&store),
            &[7u8; 32],
            Duration::from_secs(900),
            Duration::from_secs(3600),
            true,
        )
        .expect("auth state"),
    );
    let firmware_dir = tempfile::tempdir().expect("firmware dir");
    let mut state = AppState::new(service, auth);
    state.firmware_dir = Arc::new(firmware_dir.path().to_path_buf());
    state.maintenance = Arc::new(super::maintenance::MaintenancePaths::new(
        data_dir.path().join("powerd.db"),
        data_dir.path().join("master.key"),
        data_dir.path().join("jwt.key"),
        firmware_dir.path().to_path_buf(),
    ));
    let app = build_router(state.clone());
    TestContext {
        app,
        state,
        mock_driver,
        mock_probe,
        _firmware_dir: firmware_dir,
        _data_dir: data_dir,
    }
}

impl TestContext {
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> TestResponse {
        self.call_with_headers(method, path, token, body, &[]).await
    }

    async fn call_with_headers(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = match body {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&body).expect("serialize body"),
                ))
                .expect("request"),
            None => builder.body(Body::empty()).expect("request"),
        };
        let response = self
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
            .await
            .expect("response body");
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        TestResponse {
            status,
            headers,
            body,
        }
    }

    async fn login(&self, username: &str, password: &str) -> (String, TestResponse) {
        let response = self
            .call(
                Method::POST,
                "/api/v1/auth/login",
                None,
                Some(json!({"username": username, "password": password})),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.body);
        let token = response.body["access_token"]
            .as_str()
            .expect("access token")
            .to_string();
        (token, response)
    }

    #[allow(clippy::too_many_arguments)]
    async fn call_raw(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Vec<u8>,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::from(body)).expect("request");
        let response = self
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
            .await
            .expect("response body");
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        TestResponse {
            status,
            headers,
            body,
        }
    }

    async fn create_device(&self, admin: &str, name: &str, extra: Value) -> Value {
        let mut body = json!({
            "name": name,
            "form_factor": "desktop",
            "power_driver_type": "local_gpio",
            "pulse_ms": 150,
            "active_level": 0,
            "force_off_ms": 5000
        });
        for (key, value) in extra.as_object().expect("extra object") {
            body[key] = value.clone();
        }
        let response = self
            .call(Method::POST, "/api/v1/devices", Some(admin), Some(body))
            .await;
        assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
        response.body
    }

    async fn put_local_gpio_action(
        &self,
        admin: &str,
        device_id: &str,
        action: &str,
        confirm_required: bool,
    ) -> TestResponse {
        self.call(
            Method::PUT,
            &format!("/api/v1/devices/{device_id}/actions/{action}"),
            Some(admin),
            Some(json!({
                "enabled": true,
                "confirm_required": confirm_required,
                "timeout_ms": 10000,
                "steps": [{
                    "driver_type": "local_gpio",
                    "config": {
                        "gpiochip": "/dev/gpiochip0",
                        "line": 17,
                        "active_level": 0,
                        "idle_level": 1,
                        "pulse_ms": 150,
                        "max_pulse_ms": 1000
                    },
                    "wait_after_ms": 0,
                    "timeout_ms": 3000,
                    "continue_on_error": false
                }]
            })),
        )
        .await
    }

    async fn wait_log(&self, token: &str, log_id: i64) -> Value {
        for _ in 0..250 {
            let response = self
                .call(
                    Method::GET,
                    &format!("/api/v1/logs/{log_id}"),
                    Some(token),
                    None,
                )
                .await;
            assert_eq!(response.status, StatusCode::OK, "{}", response.body);
            if response.body["status"] != "running" {
                return response.body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("operation log {log_id} did not finish");
    }
}

fn session_cookie(response: &TestResponse) -> String {
    response
        .header("set-cookie")
        .expect("set-cookie header")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string()
}

#[tokio::test]
async fn login_and_refresh_rotate_tokens_and_revoke_family_on_replay() {
    let ctx = setup().await;
    let (access, login_response) = ctx.login("admin", ADMIN_PASSWORD).await;
    let set_cookie = login_response.header("set-cookie").expect("set-cookie");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Secure"));
    let first_cookie = session_cookie(&login_response);
    let original_auth_time = ctx
        .state
        .auth
        .decode_access(&access)
        .expect("decode access")
        .auth_time;

    let refreshed = ctx
        .call_with_headers(
            Method::POST,
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &first_cookie)],
        )
        .await;
    assert_eq!(refreshed.status, StatusCode::OK, "{}", refreshed.body);
    let second_cookie = session_cookie(&refreshed);
    assert_ne!(first_cookie, second_cookie);
    let refreshed_access = refreshed.body["access_token"]
        .as_str()
        .expect("refreshed access token");
    assert_eq!(
        ctx.state
            .auth
            .decode_access(refreshed_access)
            .expect("decode refreshed access")
            .auth_time,
        original_auth_time,
        "refresh must preserve the original authentication time"
    );

    let replay = ctx
        .call_with_headers(
            Method::POST,
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &first_cookie)],
        )
        .await;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED);

    let after_replay = ctx
        .call_with_headers(
            Method::POST,
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &second_cookie)],
        )
        .await;
    assert_eq!(
        after_replay.status,
        StatusCode::UNAUTHORIZED,
        "replaying a revoked token must revoke the entire refresh-token family"
    );
}

#[tokio::test]
async fn roles_confirmations_and_force_off_are_enforced() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let (operator, _) = ctx.login("operator", OPERATOR_PASSWORD).await;
    let (viewer, _) = ctx.login("viewer", VIEWER_PASSWORD).await;
    let device = ctx.create_device(&admin, "Lab desktop", json!({})).await;
    let device_id = device["id"].as_str().expect("device id");

    let configured = ctx
        .put_local_gpio_action(&admin, device_id, "power_on", false)
        .await;
    assert_eq!(configured.status, StatusCode::OK, "{}", configured.body);
    let denied = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/power_on/execute"),
            Some(&viewer),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    let accepted = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/power_on/execute"),
            Some(&operator),
            Some(json!({"confirm": true, "idempotency_key": "role-test-power-on"})),
        )
        .await;
    assert_eq!(accepted.status, StatusCode::ACCEPTED, "{}", accepted.body);
    let log_id = accepted.body["log_id"].as_i64().expect("log id");
    let finished = ctx.wait_log(&admin, log_id).await;
    assert_eq!(finished["status"], "success", "{finished}");
    assert_eq!(finished["actor_user_id"], json!(2));
    let pulse = ctx.mock_driver.last_call().expect("mock pulse");
    assert_eq!(pulse.command, "pulse");
    assert_eq!(pulse.duration_ms, Some(150));

    let force_configured = ctx
        .put_local_gpio_action(&admin, device_id, "force_power_off", true)
        .await;
    assert_eq!(
        force_configured.status,
        StatusCode::OK,
        "{}",
        force_configured.body
    );
    let operator_force = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/force_power_off/execute"),
            Some(&operator),
            Some(json!({"confirm": true, "confirm_device_name": "Lab desktop"})),
        )
        .await;
    assert_eq!(operator_force.status, StatusCode::FORBIDDEN);

    let missing_confirm = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/force_power_off/execute"),
            Some(&admin),
            Some(json!({"confirm": false, "confirm_device_name": "Lab desktop"})),
        )
        .await;
    assert_eq!(missing_confirm.status, StatusCode::BAD_REQUEST);

    let wrong_name = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/force_power_off/execute"),
            Some(&admin),
            Some(json!({"confirm": true, "confirm_device_name": "wrong"})),
        )
        .await;
    assert_eq!(wrong_name.status, StatusCode::BAD_REQUEST);

    let force_accepted = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/force_power_off/execute"),
            Some(&admin),
            Some(json!({
                "confirm": true,
                "confirm_device_name": "Lab desktop",
                "idempotency_key": "role-test-force"
            })),
        )
        .await;
    assert_eq!(
        force_accepted.status,
        StatusCode::ACCEPTED,
        "{}",
        force_accepted.body
    );
    let force_log = ctx
        .wait_log(
            &admin,
            force_accepted.body["log_id"]
                .as_i64()
                .expect("force log id"),
        )
        .await;
    assert_eq!(force_log["status"], "success", "{force_log}");
    let hold = ctx.mock_driver.last_call().expect("mock hold");
    assert_eq!(hold.command, "hold");
    assert_eq!(hold.duration_ms, Some(5000));
}

#[tokio::test]
async fn device_force_off_range_is_rejected_instead_of_clamped() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    for (name, value) in [
        ("Too short", 3999),
        ("Too long", 6001),
        ("Far too short", 1000),
    ] {
        let mut body = json!({
            "name": name,
            "form_factor": "desktop",
            "power_driver_type": "local_gpio"
        });
        body["force_off_ms"] = json!(value);
        let response = ctx
            .call(Method::POST, "/api/v1/devices", Some(&admin), Some(body))
            .await;
        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "force_off_ms={value} must be rejected"
        );
    }
    for (name, value) in [("Lower bound", 4000), ("Upper bound", 6000)] {
        let mut body = json!({
            "name": name,
            "form_factor": "desktop",
            "power_driver_type": "local_gpio"
        });
        body["force_off_ms"] = json!(value);
        let response = ctx
            .call(Method::POST, "/api/v1/devices", Some(&admin), Some(body))
            .await;
        assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    }
}

#[tokio::test]
async fn node_tokens_are_returned_once_and_never_leak_from_read_views() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let token = "node-token-0123456789abcdef";
    let force_token = "force-token-fedcba9876543210";
    let created = ctx
        .call(
            Method::POST,
            "/api/v1/nodes",
            Some(&admin),
            Some(json!({
                "name": "Workshop node",
                "base_url": "http://192.0.2.10",
                "token": token,
                "force_token": force_token
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["token"], token);
    assert_eq!(created.body["force_token"], force_token);
    let node_id = created.body["id"].as_str().expect("node id");

    let list = ctx
        .call(Method::GET, "/api/v1/nodes", Some(&admin), None)
        .await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(!list.body.to_string().contains(token));
    assert!(!list.body.to_string().contains(force_token));

    let detail = ctx
        .call(
            Method::GET,
            &format!("/api/v1/nodes/{node_id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(detail.status, StatusCode::OK);
    assert!(detail.body.get("token").is_none());
    assert!(!detail.body.to_string().contains(token));
    assert!(!detail.body.to_string().contains(force_token));

    let provisioning = ctx
        .call(
            Method::GET,
            &format!("/api/v1/nodes/{node_id}/provisioning"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(provisioning.status, StatusCode::OK);
    assert!(provisioning.body.get("token").is_none());
    assert!(provisioning.body.get("force_token").is_none());
    assert!(!provisioning.body.to_string().contains(token));
    assert!(!provisioning.body.to_string().contains(force_token));

    let rotated = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/token/rotate"),
            Some(&admin),
            Some(json!({"force": false})),
        )
        .await;
    assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
    let new_token = rotated.body["token"].as_str().expect("rotated token");
    assert_ne!(new_token, token);
    assert!(rotated.body.get("force_token").is_none());
    let after_rotate = ctx
        .call(
            Method::GET,
            &format!("/api/v1/nodes/{node_id}/provisioning"),
            Some(&admin),
            None,
        )
        .await;
    assert!(!after_rotate.body.to_string().contains(new_token));
}

#[tokio::test]
async fn esp32_node_device_and_action_execute_through_signed_http() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let node_id = "00000000-0000-4000-8000-000000000001";
    let token = "esp-node-token-0123456789abcdef";
    let force_token = "esp-force-token-fedcba9876543210";
    let mut node_config = MockNodeConfig::single_channel(node_id, token);
    node_config.force_token = force_token.into();
    node_config.channels = vec![MockChannelConfig {
        channel: 0,
        gpio: Some(4),
        name: Some("POWER SW".into()),
        idle_level: 0,
        active_level: 1,
        pulse_ms: 150,
        max_pulse_ms: 1000,
        fault: false,
    }];
    let mock_node = MockNode::new(node_config).expect("mock node");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock node");
    let address = listener.local_addr().expect("mock node address");
    let server = tokio::spawn(async move {
        axum::serve(listener, powerd_mock_node::router(mock_node))
            .await
            .expect("mock node server");
    });

    let created_node = ctx
        .call(
            Method::POST,
            "/api/v1/nodes",
            Some(&admin),
            Some(json!({
                "id": node_id,
                "name": "Workshop controller",
                "base_url": format!("http://{address}"),
                "token": token,
                "force_token": force_token,
                "channels": [{
                    "channel": 0,
                    "name": "POWER SW",
                    "gpio": 4,
                    "idle_level": 0,
                    "active_level": 1,
                    "pulse_ms": 150,
                    "max_pulse_ms": 1000
                }]
            })),
        )
        .await;
    assert_eq!(
        created_node.status,
        StatusCode::CREATED,
        "{}",
        created_node.body
    );

    let tested = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/test"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(tested.status, StatusCode::OK, "{}", tested.body);
    assert_eq!(tested.body["ok"], true);
    assert_eq!(tested.body["node_id"], node_id);

    let synced = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/sync"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(synced.status, StatusCode::OK, "{}", synced.body);
    assert_eq!(synced.body["channels"][0]["channel"], 0);

    let invalid_binding = ctx
        .call(
            Method::POST,
            "/api/v1/devices",
            Some(&admin),
            Some(json!({
                "name": "Invalid channel desktop",
                "form_factor": "desktop",
                "power_driver_type": "esp32c3_node",
                "power_node_id": node_id,
                "power_channel": 1
            })),
        )
        .await;
    assert_eq!(invalid_binding.status, StatusCode::UNPROCESSABLE_ENTITY);

    let device = ctx
        .create_device(
            &admin,
            "ESP32 controlled desktop",
            json!({
                "power_driver_type": "esp32c3_node",
                "power_node_id": node_id,
                "power_channel": 0
            }),
        )
        .await;
    let device_id = device["id"].as_str().expect("device id");
    let rejected_channel = ctx
        .call(
            Method::PUT,
            &format!("/api/v1/devices/{device_id}/actions/power_on"),
            Some(&admin),
            Some(json!({
                "enabled": true,
                "confirm_required": false,
                "timeout_ms": 10000,
                "steps": [{
                    "driver_type": "esp32c3_node",
                    "config": {
                        "node_id": node_id,
                        "channel": 5,
                        "active_level": 1,
                        "idle_level": 0,
                        "pulse_ms": 150,
                        "max_pulse_ms": 1000
                    }
                }]
            })),
        )
        .await;
    assert_eq!(rejected_channel.status, StatusCode::UNPROCESSABLE_ENTITY);
    let action = ctx
        .call(
            Method::PUT,
            &format!("/api/v1/devices/{device_id}/actions/power_on"),
            Some(&admin),
            Some(json!({
                "enabled": true,
                "confirm_required": false,
                "timeout_ms": 10000,
                "steps": [{
                    "driver_type": "esp32c3_node",
                    "config": {
                        "node_id": node_id,
                        "channel": 0,
                        "active_level": 1,
                        "idle_level": 0,
                        "pulse_ms": 150,
                        "max_pulse_ms": 1000
                    },
                    "wait_after_ms": 0,
                    "timeout_ms": 3000,
                    "continue_on_error": false
                }]
            })),
        )
        .await;
    assert_eq!(action.status, StatusCode::OK, "{}", action.body);

    let executed = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/actions/power_on/execute"),
            Some(&admin),
            Some(json!({"confirm": true, "idempotency_key": "esp32-chain"})),
        )
        .await;
    assert_eq!(executed.status, StatusCode::ACCEPTED, "{}", executed.body);
    let log = ctx
        .wait_log(
            &admin,
            executed.body["log_id"].as_i64().expect("esp log id"),
        )
        .await;
    assert_eq!(log["status"], "success", "{log}");
    assert_eq!(log["node_id"], node_id);
    tokio::time::sleep(Duration::from_millis(250)).await;
    let status = ctx
        .state
        .service
        .test_node_connection(node_id)
        .await
        .expect("node status after pulse");
    assert!(status.channels[0].pulses >= 1);
    assert!(!status.channels[0].busy);

    let relay_test = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/channels/0/test"),
            Some(&admin),
            Some(json!({"confirm": true, "duration_ms": 100})),
        )
        .await;
    assert_eq!(relay_test.status, StatusCode::OK, "{}", relay_test.body);
    server.abort();
}

#[tokio::test]
async fn probe_can_be_created_tested_and_aggregated() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let device = ctx.create_device(&admin, "Probe desktop", json!({})).await;
    let device_id = device["id"].as_str().expect("device id");
    let created = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/probes"),
            Some(&admin),
            Some(json!({
                "name": "ICMP",
                "kind": "ping",
                "config": {"host": "127.0.0.1"},
                "expect": {},
                "interval_ms": 15000,
                "timeout_ms": 1000,
                "retry": 0
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let probe_id = created.body["id"].as_str().expect("probe id");

    let tested = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/probes/{probe_id}/test"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(tested.status, StatusCode::OK, "{}", tested.body);
    assert_eq!(tested.body["observed"], "online");
    assert_eq!(ctx.mock_probe.calls(), 1);

    let refreshed = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/status/refresh"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(refreshed.status, StatusCode::OK, "{}", refreshed.body);
    assert_eq!(refreshed.body["status"], "online");

    let reserved = ctx
        .call(
            Method::POST,
            &format!("/api/v1/devices/{device_id}/probes"),
            Some(&admin),
            Some(json!({
                "name": "Power LED",
                "kind": "esp_led",
                "config": {}
            })),
        )
        .await;
    assert_eq!(reserved.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn websocket_ticket_is_authenticated_and_single_use() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let unauthorized = ctx
        .call(Method::POST, "/api/v1/auth/ws-ticket", None, None)
        .await;
    assert_eq!(unauthorized.status, StatusCode::UNAUTHORIZED);

    let issued = ctx
        .call(Method::POST, "/api/v1/auth/ws-ticket", Some(&admin), None)
        .await;
    assert_eq!(issued.status, StatusCode::OK, "{}", issued.body);
    let ticket = issued.body["ticket"].as_str().expect("ticket");
    let first = ctx.state.auth.consume_ws_ticket(ticket);
    assert!(first.is_some());
    assert!(ctx.state.auth.consume_ws_ticket(ticket).is_none());
}

#[tokio::test]
async fn settings_are_whitelisted_risk_gated_and_hot_reloaded() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    assert!(!ctx.state.service.settings().scripts_enabled);

    let unknown = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({"values": {"security.unknown": "true"}})),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);

    let invalid_hold = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({"values": {"power.force_off_ms": "3999"}})),
        )
        .await;
    assert_eq!(invalid_hold.status, StatusCode::UNPROCESSABLE_ENTITY);

    let no_ack = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({"values": {"security.scripts_enabled": "true"}})),
        )
        .await;
    assert_eq!(no_ack.status, StatusCode::BAD_REQUEST);
    assert!(!ctx.state.service.settings().scripts_enabled);

    let enabled = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({
                "values": {"security.scripts_enabled": "true"},
                "acknowledge_script_risk": true
            })),
        )
        .await;
    assert_eq!(enabled.status, StatusCode::OK, "{}", enabled.body);
    assert!(ctx.state.service.settings().scripts_enabled);

    let device = ctx.create_device(&admin, "Script desktop", json!({})).await;
    let device_id = device["id"].as_str().expect("device id");
    let script_action = ctx
        .call(
            Method::PUT,
            &format!("/api/v1/devices/{device_id}/actions/power_off"),
            Some(&admin),
            Some(json!({
                "enabled": true,
                "confirm_required": true,
                "timeout_ms": 5000,
                "steps": [{
                    "driver_type": "custom_script",
                    "config": {"program": "/bin/true", "args": [], "timeout_ms": 1000}
                }]
            })),
        )
        .await;
    assert_eq!(
        script_action.status,
        StatusCode::OK,
        "{}",
        script_action.body
    );

    let disabled = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({"values": {"security.scripts_enabled": "false"}})),
        )
        .await;
    assert_eq!(disabled.status, StatusCode::OK, "{}", disabled.body);
    assert!(!ctx.state.service.settings().scripts_enabled);

    let rejected_after_reload = ctx
        .call(
            Method::PUT,
            &format!("/api/v1/devices/{device_id}/actions/power_off"),
            Some(&admin),
            Some(json!({
                "enabled": true,
                "confirm_required": true,
                "timeout_ms": 5000,
                "steps": [{
                    "driver_type": "custom_script",
                    "config": {"program": "/bin/true", "args": [], "timeout_ms": 1000}
                }]
            })),
        )
        .await;
    assert_eq!(
        rejected_after_reload.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn api_unknown_route_returns_json_not_web_fallback() {
    let ctx = setup().await;
    let response = ctx
        .call(Method::GET, "/api/v1/does-not-exist", None, None)
        .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.body["error"]["code"], "not_found");
    assert!(response
        .header("content-type")
        .unwrap_or_default()
        .starts_with("application/json"));
}

#[allow(clippy::too_many_arguments)]
fn signed_header_pairs(
    token: &str,
    node_id: Option<&str>,
    extra: &[(&str, &str)],
    method: &str,
    path: &str,
    body: &[u8],
    timestamp: i64,
    nonce: &str,
) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("x-timestamp".to_string(), timestamp.to_string()),
        ("x-nonce".to_string(), nonce.to_string()),
        (
            "x-signature".to_string(),
            power_core::node_protocol::sign_node_request(
                token, method, path, timestamp, nonce, body,
            ),
        ),
    ];
    if let Some(node_id) = node_id {
        pairs.push(("x-node-id".to_string(), node_id.to_string()));
    }
    for (name, value) in extra {
        pairs.push(((*name).to_string(), (*value).to_string()));
    }
    pairs
}

fn borrow_headers(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
    pairs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

fn enroll_payload(mac: &str, name: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "mac": mac,
        "name": name,
        "ip": "192.168.1.50",
        "firmware": "2.0.0",
        "rssi": -48,
        "base_url": "http://192.168.1.50",
        "channels": [{
            "channel": 0,
            "gpio": 4,
            "name": "POWER SW",
            "idle_level": 1,
            "active_level": 0,
            "level": 1,
            "busy": false,
            "pulses": 0,
            "last_pulse_ms": 0,
            "fault": false
        }]
    }))
    .expect("enroll payload")
}

#[tokio::test]
async fn enrollment_is_idempotent_by_mac_and_announce_is_signed_and_replay_safe() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    let created = ctx
        .call(
            Method::POST,
            "/api/v1/nodes/enrollment-tokens",
            Some(&admin),
            Some(json!({
                "name": "lab batch",
                "max_uses": 2,
                "expires_in_secs": 3600
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let token_id = created.body["id"].as_str().expect("token id").to_string();
    let enrollment_token = created.body["token"]
        .as_str()
        .expect("enrollment token")
        .to_string();
    assert!(!created.body.to_string().contains("secret_id"));

    let mac = "aa:bb:cc:dd:ee:01";
    let body = enroll_payload(mac, "Desk node");
    let timestamp = power_core::node_protocol::now_ms();
    let nonce = power_core::node_protocol::generate_nonce();
    let pairs = signed_header_pairs(
        &enrollment_token,
        None,
        &[("x-enrollment-token-id", &token_id)],
        "POST",
        "/api/v1/nodes/enroll",
        &body,
        timestamp,
        &nonce,
    );
    let headers = borrow_headers(&pairs);
    let enrolled = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/enroll",
            None,
            body.clone(),
            &headers,
        )
        .await;
    assert_eq!(enrolled.status, StatusCode::OK, "{}", enrolled.body);
    assert_eq!(enrolled.body["ok"], true);
    let node_id = enrolled.body["node_id"]
        .as_str()
        .expect("node id")
        .to_string();
    let node_token = enrolled.body["token"]
        .as_str()
        .expect("node token")
        .to_string();
    let force_token = enrolled.body["force_token"]
        .as_str()
        .expect("force token")
        .to_string();
    assert_ne!(node_token, force_token);

    let token_list = ctx
        .call(
            Method::GET,
            "/api/v1/nodes/enrollment-tokens",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(token_list.body["items"][0]["use_count"], 1);

    let replay_pairs = signed_header_pairs(
        &enrollment_token,
        None,
        &[("x-enrollment-token-id", &token_id)],
        "POST",
        "/api/v1/nodes/enroll",
        &body,
        timestamp,
        &nonce,
    );
    let replay_headers = borrow_headers(&replay_pairs);
    let replayed = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/enroll",
            None,
            body.clone(),
            &replay_headers,
        )
        .await;
    assert_eq!(replayed.status, StatusCode::UNAUTHORIZED);

    let again_nonce = power_core::node_protocol::generate_nonce();
    let again_pairs = signed_header_pairs(
        &enrollment_token,
        None,
        &[("x-enrollment-token-id", &token_id)],
        "POST",
        "/api/v1/nodes/enroll",
        &body,
        power_core::node_protocol::now_ms(),
        &again_nonce,
    );
    let again_headers = borrow_headers(&again_pairs);
    let again = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/enroll",
            None,
            body,
            &again_headers,
        )
        .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.body["node_id"], node_id);
    assert_eq!(again.body["token"], node_token);
    let token_list = ctx
        .call(
            Method::GET,
            "/api/v1/nodes/enrollment-tokens",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(token_list.body["items"][0]["use_count"], 1);
    let nodes = ctx
        .call(Method::GET, "/api/v1/nodes", Some(&admin), None)
        .await;
    assert_eq!(nodes.body["total"], 1);

    let announce_body = serde_json::to_vec(&json!({
        "mac": "AA:BB:CC:DD:EE:01",
        "ip": "192.168.1.77",
        "firmware": "2.0.1",
        "rssi": -55,
        "uptime_ms": 9000,
        "channels": [{
            "channel": 0,
            "gpio": 4,
            "name": "POWER SW",
            "idle_level": 1,
            "active_level": 0,
            "level": 1,
            "busy": false,
            "pulses": 2,
            "last_pulse_ms": 150,
            "fault": false
        }],
        "ports": [
            {"port": 80, "transport": "tcp", "service": "local-web", "state": "listening"},
            {"port": 5353, "transport": "udp", "service": "mdns", "state": "listening"}
        ]
    }))
    .expect("announce body");
    let announce_ts = power_core::node_protocol::now_ms();
    let announce_nonce = power_core::node_protocol::generate_nonce();
    let announce_pairs = signed_header_pairs(
        &node_token,
        Some(&node_id),
        &[],
        "POST",
        "/api/v1/nodes/announce",
        &announce_body,
        announce_ts,
        &announce_nonce,
    );
    let announce_headers = borrow_headers(&announce_pairs);
    let announced = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/announce",
            None,
            announce_body.clone(),
            &announce_headers,
        )
        .await;
    assert_eq!(announced.status, StatusCode::OK, "{}", announced.body);
    assert!(announced.body["server_time_ms"].as_i64().is_some());

    let detail = ctx
        .call(
            Method::GET,
            &format!("/api/v1/nodes/{node_id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
    assert_eq!(detail.body["mac_address"], "aa:bb:cc:dd:ee:01");
    assert_eq!(detail.body["firmware_version"], "2.0.1");
    assert_eq!(detail.body["rssi"], -55);
    assert_eq!(detail.body["ip_address"], "192.168.1.77");
    assert_eq!(detail.body["base_url"], "http://192.168.1.77");
    assert_eq!(detail.body["ports"][1]["service"], "mdns");
    assert_eq!(detail.body["ip_source"], "heartbeat");

    let replay_announce_headers = borrow_headers(&announce_pairs);
    let replay_announced = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/announce",
            None,
            announce_body,
            &replay_announce_headers,
        )
        .await;
    assert_eq!(replay_announced.status, StatusCode::UNAUTHORIZED);

    let disabled = ctx
        .call(
            Method::PATCH,
            &format!("/api/v1/nodes/{node_id}"),
            Some(&admin),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(disabled.status, StatusCode::OK, "{}", disabled.body);
    let disabled_announce_nonce = power_core::node_protocol::generate_nonce();
    let disabled_body = serde_json::to_vec(&json!({"mac": mac, "ip": "192.168.1.77"})).unwrap();
    let disabled_pairs = signed_header_pairs(
        &node_token,
        Some(&node_id),
        &[],
        "POST",
        "/api/v1/nodes/announce",
        &disabled_body,
        power_core::node_protocol::now_ms(),
        &disabled_announce_nonce,
    );
    let disabled_headers = borrow_headers(&disabled_pairs);
    let denied_announce = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/announce",
            None,
            disabled_body,
            &disabled_headers,
        )
        .await;
    assert_eq!(denied_announce.status, StatusCode::FORBIDDEN);

    let disabled_enroll_body = enroll_payload(mac, "Desk node");
    let disabled_enroll_nonce = power_core::node_protocol::generate_nonce();
    let disabled_enroll_pairs = signed_header_pairs(
        &enrollment_token,
        None,
        &[("x-enrollment-token-id", &token_id)],
        "POST",
        "/api/v1/nodes/enroll",
        &disabled_enroll_body,
        power_core::node_protocol::now_ms(),
        &disabled_enroll_nonce,
    );
    let disabled_enroll_headers = borrow_headers(&disabled_enroll_pairs);
    let denied = ctx
        .call_raw(
            Method::POST,
            "/api/v1/nodes/enroll",
            None,
            disabled_enroll_body,
            &disabled_enroll_headers,
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn enrollment_token_limits_expiry_and_revocation_are_enforced() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    let limited = ctx
        .call(
            Method::POST,
            "/api/v1/nodes/enrollment-tokens",
            Some(&admin),
            Some(json!({"name": "one use", "max_uses": 1})),
        )
        .await;
    let limited_id = limited.body["id"].as_str().unwrap().to_string();
    let limited_secret = limited.body["token"].as_str().unwrap().to_string();

    let enroll_with = |secret: String, token_id: String, mac: &'static str| {
        let ctx = &ctx;
        async move {
            let body = enroll_payload(mac, "Node");
            let nonce = power_core::node_protocol::generate_nonce();
            let pairs = signed_header_pairs(
                &secret,
                None,
                &[("x-enrollment-token-id", &token_id)],
                "POST",
                "/api/v1/nodes/enroll",
                &body,
                power_core::node_protocol::now_ms(),
                &nonce,
            );
            let headers = borrow_headers(&pairs);
            ctx.call_raw(Method::POST, "/api/v1/nodes/enroll", None, body, &headers)
                .await
        }
    };

    let first = enroll_with(
        limited_secret.clone(),
        limited_id.clone(),
        "aa:bb:cc:dd:ee:11",
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let exhausted = enroll_with(limited_secret, limited_id, "aa:bb:cc:dd:ee:12").await;
    assert_eq!(exhausted.status, StatusCode::FORBIDDEN);

    let expiring = ctx
        .call(
            Method::POST,
            "/api/v1/nodes/enrollment-tokens",
            Some(&admin),
            Some(json!({"name": "expired", "max_uses": 5, "expires_in_secs": 60})),
        )
        .await;
    let expiring_id = expiring.body["id"].as_str().unwrap().to_string();
    let expiring_secret = expiring.body["token"].as_str().unwrap().to_string();
    ctx.state
        .service
        .store()
        .set_enrollment_token_expiry(&expiring_id, Some("2000-01-01T00:00:00.000Z"))
        .await
        .unwrap();
    let expired = enroll_with(expiring_secret, expiring_id.clone(), "aa:bb:cc:dd:ee:13").await;
    assert_eq!(expired.status, StatusCode::FORBIDDEN);

    let revoked = ctx
        .call(
            Method::DELETE,
            &format!("/api/v1/nodes/enrollment-tokens/{expiring_id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.body);
    assert!(revoked.body["revoked_at"].as_str().is_some());
}

fn multipart_firmware_body(boundary: &str, version: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"version\"\r\n\r\n{version}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"powernode.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn firmware_upload_ota_remote_wifi_and_download_capability_work() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    let node_id = "00000000-0000-4000-8000-0000000000aa";
    let token = "mock-node-token-0123456789abcdef";
    let force_token = "mock-force-token-different";
    let mock_node = MockNode::new(MockNodeConfig::single_channel(node_id, token)).expect("mock");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock node");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        axum::serve(listener, powerd_mock_node::router(mock_node))
            .await
            .expect("mock server");
    });

    let created_node = ctx
        .call(
            Method::POST,
            "/api/v1/nodes",
            Some(&admin),
            Some(json!({
                "id": node_id,
                "name": "OTA mock node",
                "base_url": format!("http://{address}"),
                "token": token,
                "force_token": force_token
            })),
        )
        .await;
    assert_eq!(
        created_node.status,
        StatusCode::CREATED,
        "{}",
        created_node.body
    );

    let unconfirmed = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/wifi"),
            Some(&admin),
            Some(json!({"ssid": "LabNet", "password": "password123"})),
        )
        .await;
    assert_eq!(unconfirmed.status, StatusCode::BAD_REQUEST);
    let wifi_changed = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/wifi"),
            Some(&admin),
            Some(json!({
                "ssid": "LabNet",
                "password": "password123",
                "confirm": true
            })),
        )
        .await;
    assert_eq!(wifi_changed.status, StatusCode::OK, "{}", wifi_changed.body);
    assert_eq!(wifi_changed.body["accepted"], true);
    let status_after_wifi = ctx
        .state
        .service
        .test_node_connection(node_id)
        .await
        .expect("node status");
    assert_eq!(status_after_wifi.wifi_ssid, "LabNet");

    let mut binary = vec![0u8; 4096];
    binary[0] = 0xE9;
    let boundary = "----powerdtestboundary";
    let body = multipart_firmware_body(boundary, "2.0.0", &binary);
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let uploaded = ctx
        .call_raw(
            Method::POST,
            "/api/v1/firmware",
            Some(&admin),
            body.clone(),
            &[("content-type", &content_type)],
        )
        .await;
    assert_eq!(uploaded.status, StatusCode::CREATED, "{}", uploaded.body);
    let firmware_id = uploaded.body["id"]
        .as_str()
        .expect("firmware id")
        .to_string();
    assert_eq!(uploaded.body["size_bytes"], 4096);
    assert_eq!(uploaded.body["sha256"].as_str().unwrap().len(), 64);

    let duplicate = ctx
        .call_raw(
            Method::POST,
            "/api/v1/firmware",
            Some(&admin),
            body,
            &[("content-type", &content_type)],
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);

    let mut invalid = vec![0u8; 2048];
    invalid[0] = 0x12;
    let invalid_body = multipart_firmware_body(boundary, "2.0.1", &invalid);
    let rejected = ctx
        .call_raw(
            Method::POST,
            "/api/v1/firmware",
            Some(&admin),
            invalid_body,
            &[("content-type", &content_type)],
        )
        .await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);

    let setting = ctx
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(&admin),
            Some(json!({"values": {"server.public_url": "http://127.0.0.1:18080"}})),
        )
        .await;
    assert_eq!(setting.status, StatusCode::OK, "{}", setting.body);

    let started = ctx
        .call(
            Method::POST,
            &format!("/api/v1/nodes/{node_id}/ota"),
            Some(&admin),
            Some(json!({"firmware_id": firmware_id})),
        )
        .await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    assert_eq!(started.body["job"]["state"], "downloading");

    let ota_status = ctx
        .call(
            Method::GET,
            &format!("/api/v1/nodes/{node_id}/ota/status"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(ota_status.status, StatusCode::OK, "{}", ota_status.body);
    assert_eq!(ota_status.body["supported"], true);
    assert_eq!(ota_status.body["node_status"]["state"], "downloading");
    assert_eq!(ota_status.body["job"]["firmware_id"], firmware_id);

    let missing_grant = ctx
        .call(
            Method::GET,
            "/api/v1/firmware/download/not-a-real-grant",
            None,
            None,
        )
        .await;
    assert_eq!(missing_grant.status, StatusCode::NOT_FOUND);

    ctx.state.ota_downloads.insert(
        "test-grant-token".into(),
        crate::runtime::OtaDownloadGrant {
            node_id: node_id.into(),
            firmware_id: firmware_id.clone(),
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
        },
    );
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/firmware/download/test-grant-token")
        .body(Body::empty())
        .expect("download request");
    let response = ctx
        .app
        .clone()
        .oneshot(request)
        .await
        .expect("download response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("x-firmware-sha256")
            .and_then(|v| v.to_str().ok()),
        uploaded.body["sha256"].as_str()
    );
    let downloaded = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("download bytes");
    assert_eq!(downloaded.as_ref(), binary.as_slice());

    server.abort();
}

#[tokio::test]
async fn topology_reports_pins_ports_unbound_channels_and_peer_resolution() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    let time = ctx.call(Method::GET, "/api/v1/time", None, None).await;
    assert_eq!(time.status, StatusCode::OK, "{}", time.body);
    assert!(time.body["server_time_ms"].as_i64().is_some());

    let created = ctx
        .call(
            Method::POST,
            "/api/v1/nodes",
            Some(&admin),
            Some(json!({
                "name": "Topology node",
                "base_url": "http://192.168.10.20",
                "token": "topology-token-0123456789abcdef",
                "force_token": "topology-force-token-0123456789",
                "channels": [{
                    "channel": 0,
                    "name": "POWER SW",
                    "gpio": 4,
                    "idle_level": 1,
                    "active_level": 0,
                    "pulse_ms": 150,
                    "max_pulse_ms": 1000
                }]
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let node_id = created.body["id"].as_str().expect("node id");

    let topology = ctx
        .call(Method::GET, "/api/v1/topology", Some(&admin), None)
        .await;
    assert_eq!(topology.status, StatusCode::OK, "{}", topology.body);
    assert!(topology.body["server"]["pins"].as_array().unwrap().len() >= 20);
    assert!(topology.body["server"]["ports"].is_array());
    assert_eq!(
        topology.body["ip_resolution"]["strategy"][0]["source"],
        "static_config"
    );

    let node_view = topology.body["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == node_id)
        .expect("node topology");
    let gpio4_pin = node_view["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["gpio"] == 4)
        .expect("gpio4 pin");
    assert_eq!(gpio4_pin["status"], "channel_only");
    assert_eq!(gpio4_pin["assignments"][0]["action"], "unassigned");
    assert_eq!(gpio4_pin["assignments"][0]["channel"], 0);
    assert_eq!(gpio4_pin["assignments"][0]["bound"], false);

    let bad_mac = ctx
        .call(
            Method::GET,
            "/api/v1/network/peers?mac=not-a-mac",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(bad_mac.status, StatusCode::UNPROCESSABLE_ENTITY);
    let peers = ctx
        .call(
            Method::GET,
            "/api/v1/network/peers?mac=AA-BB-CC-DD-EE-FF",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(peers.status, StatusCode::OK, "{}", peers.body);
    assert!(peers.body["peers"].is_array());
}

#[tokio::test]
async fn maintenance_endpoints_are_admin_only() {
    let ctx = setup().await;
    let (viewer, _) = ctx.login("viewer", VIEWER_PASSWORD).await;

    for (method, path) in [
        (Method::GET, "/api/v1/system/backups"),
        (Method::GET, "/api/v1/system/update"),
        (Method::POST, "/api/v1/system/update/check"),
        (Method::POST, "/api/v1/system/update/apply"),
        (Method::POST, "/api/v1/system/update/rollback"),
        (Method::POST, "/api/v1/system/restart"),
        (Method::POST, "/api/v1/system/backups"),
    ] {
        let anonymous = ctx.call(method.clone(), path, None, None).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{path}");
        let forbidden = ctx.call(method, path, Some(&viewer), None).await;
        assert_eq!(forbidden.status, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn backups_can_be_created_listed_restored_and_deleted() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    let empty = ctx
        .call(Method::GET, "/api/v1/system/backups", Some(&admin), None)
        .await;
    assert_eq!(empty.status, StatusCode::OK, "{}", empty.body);
    assert_eq!(empty.body["total"], 0);

    let created = ctx
        .call(
            Method::POST,
            "/api/v1/system/backups?include_firmware=false",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().expect("backup id").to_string();
    assert!(id.starts_with("powerd-backup-"), "{id}");
    assert!(id.ends_with(".tar.gz"), "{id}");
    assert!(created.body["size_bytes"].as_u64().unwrap() > 0);

    let listed = ctx
        .call(Method::GET, "/api/v1/system/backups", Some(&admin), None)
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["total"], 1);
    assert_eq!(listed.body["items"][0]["id"], id.as_str());

    let download = ctx
        .call_raw(
            Method::GET,
            &format!("/api/v1/system/backups/{id}/download"),
            Some(&admin),
            Vec::new(),
            &[],
        )
        .await;
    assert_eq!(download.status, StatusCode::OK);
    assert_eq!(download.header("content-type"), Some("application/gzip"));
    assert_eq!(
        download.header("cache-control"),
        Some("no-store"),
        "backups must not be cached by proxies"
    );
    assert!(download
        .header("content-disposition")
        .unwrap_or_default()
        .contains(&id));

    let traversal = ctx
        .call(
            Method::DELETE,
            "/api/v1/system/backups/..%2Fmaster.key",
            Some(&admin),
            None,
        )
        .await;
    assert!(
        matches!(
            traversal.status,
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "unexpected status {}",
        traversal.status
    );

    let status = ctx
        .call(Method::GET, "/api/v1/system/update", Some(&admin), None)
        .await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.body);
    assert_eq!(status.body["helper_fresh"], false);
    assert!(status.body["pending_restore"].is_null());

    let restore = ctx
        .call(
            Method::POST,
            &format!("/api/v1/system/backups/{id}/restore"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(restore.status, StatusCode::OK, "{}", restore.body);
    assert_eq!(restore.body["staged"]["backup_id"], id.as_str());
    assert!(restore.body["restart_error"].is_string());

    let pending = super::maintenance::pending_restore(&ctx.state.maintenance)
        .expect("pending restore")
        .expect("restore staged");
    assert_eq!(pending["backup_id"], id.as_str());

    let deleted = ctx
        .call(
            Method::DELETE,
            &format!("/api/v1/system/backups/{id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);

    let listed = ctx
        .call(Method::GET, "/api/v1/system/backups", Some(&admin), None)
        .await;
    assert_eq!(listed.body["total"], 0);
}

fn multipart_body(boundary: &str, file_name: &str, file: &[u8], confirm: Option<&str>) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/gzip\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file);
    body.extend_from_slice(b"\r\n");
    if let Some(value) = confirm {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"confirm\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn uploaded_restore_requires_confirmation_and_rejects_invalid_archives() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;
    let content_type = "multipart/form-data; boundary=test-boundary";
    let headers = [("content-type", content_type)];

    let missing_confirm = multipart_body("test-boundary", "backup.tar.gz", b"data", None);
    let response = ctx
        .call_raw(
            Method::POST,
            "/api/v1/system/restore",
            Some(&admin),
            missing_confirm,
            &headers,
        )
        .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.body
    );
    assert!(super::maintenance::pending_restore(&ctx.state.maintenance)
        .expect("pending")
        .is_none());

    let garbage = multipart_body(
        "test-boundary",
        "backup.tar.gz",
        b"not a tarball",
        Some("true"),
    );
    let response = ctx
        .call_raw(
            Method::POST,
            "/api/v1/system/restore",
            Some(&admin),
            garbage,
            &headers,
        )
        .await;
    assert!(
        matches!(
            response.status,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "unexpected status {}: {}",
        response.status,
        response.body
    );
    assert!(super::maintenance::pending_restore(&ctx.state.maintenance)
        .expect("pending")
        .is_none());

    let created = ctx
        .call(
            Method::POST,
            "/api/v1/system/backups?include_firmware=false",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().expect("backup id");
    let (_, archive) =
        super::maintenance::read_backup(&ctx.state.maintenance, id).expect("read backup");

    let upload = multipart_body("test-boundary", "backup.tar.gz", &archive, Some("true"));
    let response = ctx
        .call_raw(
            Method::POST,
            "/api/v1/system/restore",
            Some(&admin),
            upload,
            &headers,
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert!(response.body["staged"]["backup_id"].is_null());
    assert!(response.body["restart_error"].is_string());
    assert!(super::maintenance::pending_restore(&ctx.state.maintenance)
        .expect("pending")
        .is_some());
}

#[tokio::test]
async fn update_actions_report_updater_unavailable_without_a_fresh_helper() {
    let ctx = setup().await;
    let (admin, _) = ctx.login("admin", ADMIN_PASSWORD).await;

    for path in [
        "/api/v1/system/update/check",
        "/api/v1/system/update/apply",
        "/api/v1/system/update/rollback",
        "/api/v1/system/restart",
    ] {
        let response = ctx.call(Method::POST, path, Some(&admin), None).await;
        assert_eq!(
            response.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path}: {}",
            response.body
        );
        assert_eq!(
            response.body["error"]["code"], "updater_unavailable",
            "{path}"
        );
    }
}
