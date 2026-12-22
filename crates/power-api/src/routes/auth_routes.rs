use axum::extract::State;
use axum::http::header::{SET_COOKIE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use power_store::models::User;
use power_store::password::{hash_password, verify_password};
use serde_json::json;

use crate::auth::{client_ip_from_headers, extract_refresh_cookie, AuthUser};
use crate::dto::{ChangePasswordRequest, LoginRequest};
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::AppState;

pub fn auth_router() -> Router<AppState> {
    Router::new()
        .route("/login", post(login))
        .route("/refresh", post(refresh))
        .route("/logout", post(logout))
        .route("/me", axum::routing::get(me))
        .route("/change-password", post(change_password))
        .route("/ws-ticket", post(ws_ticket))
}

fn user_json(user: &User) -> serde_json::Value {
    json!({
        "id": user.id,
        "username": user.username,
        "role": user.role,
        "disabled": user.disabled,
        "created_at": user.created_at,
        "updated_at": user.updated_at,
        "last_login_at": user.last_login_at,
    })
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(payload): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    let username = payload.username.trim();
    if username.is_empty() || payload.password.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }
    state.auth.check_login_allowed(username)?;
    let user = state.auth.store.find_user_by_username(username).await?;
    let Some(user) = user else {
        state.auth.record_login_failure(username);
        return Err(ApiError::unauthorized("invalid username or password"));
    };
    if user.disabled || !verify_password(&payload.password, &user.password_hash) {
        state.auth.record_login_failure(username);
        return Err(ApiError::unauthorized("invalid username or password"));
    }
    state.auth.clear_login_failures(username);
    let auth_time = Utc::now();
    let (access_token, expires_in) = state.auth.issue_access(&user, auth_time)?;
    let ip = client_ip_from_headers(&headers);
    let agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let refresh_token = state
        .auth
        .create_refresh(user.id, auth_time.timestamp(), agent, ip.as_deref())
        .await?;
    state.auth.store.update_last_login(user.id).await?;
    let refreshed_user = state.auth.store.get_user(user.id).await?.unwrap_or(user);
    let cookie = state.auth.refresh_cookie(&refresh_token);
    let mut response = Json(json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "user": user_json(&refreshed_user),
    }))
    .into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "could not set session cookie",
            )
        })?,
    );
    Ok(response)
}

async fn refresh(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let refresh_token = extract_refresh_cookie(&headers)
        .ok_or_else(|| ApiError::unauthorized("missing refresh cookie"))?;
    let ip = client_ip_from_headers(&headers);
    let agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let (user, new_refresh, auth_time) = state
        .auth
        .rotate_refresh(&refresh_token, agent, ip.as_deref())
        .await?;
    let auth_time = chrono::DateTime::<Utc>::from_timestamp(auth_time, 0).unwrap_or_else(Utc::now);
    let (access_token, expires_in) = state.auth.issue_access(&user, auth_time)?;
    let cookie = state.auth.refresh_cookie(&new_refresh);
    let mut response = Json(json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "user": user_json(&user),
    }))
    .into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "could not set session cookie",
            )
        })?,
    );
    Ok(response)
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(token) = extract_refresh_cookie(&headers) {
        let _ = state.auth.revoke_refresh(&token).await;
    }
    let cookie = state.auth.clear_refresh_cookie();
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "could not clear session cookie",
            )
        })?,
    );
    Ok(response)
}

async fn me(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<serde_json::Value>> {
    let user = state
        .auth
        .store
        .get_user(user.id)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    Ok(Json(json!({ "user": user_json(&user) })))
}

async fn change_password(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    ApiJson(payload): ApiJson<ChangePasswordRequest>,
) -> ApiResult<Response> {
    let existing = state
        .auth
        .store
        .get_user(user.id)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    if !verify_password(&payload.current_password, &existing.password_hash) {
        return Err(ApiError::unauthorized("current password is incorrect"));
    }
    let new_hash = hash_password(&payload.new_password)
        .map_err(|err| ApiError::unprocessable(err.to_string()))?;
    state
        .auth
        .store
        .update_password_hash(user.id, &new_hash)
        .await?;
    state.auth.store.revoke_all_refresh_tokens(user.id).await?;
    let ip = client_ip_from_headers(&headers);
    let agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let refresh_token = state
        .auth
        .create_refresh(user.id, Utc::now().timestamp(), agent, ip.as_deref())
        .await?;
    let cookie = state.auth.refresh_cookie(&refresh_token);
    let mut response = Json(json!({"changed": true})).into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "could not set session cookie",
            )
        })?,
    );
    Ok(response)
}

async fn ws_ticket(State(state): State<AppState>, user: AuthUser) -> Json<serde_json::Value> {
    let ticket = state.auth.issue_ws_ticket(&user);
    Json(json!({
        "ticket": ticket,
        "expires_in": 60,
    }))
}
