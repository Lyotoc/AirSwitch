use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::aap::transport::AapTransportError;
use crate::model::ListeningMode;
use crate::service::{AppService, APP_VERSION};

#[derive(Debug, Deserialize)]
pub struct ModeRequest {
    pub mode: String,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    ok: bool,
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    supported_by_model: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_control_on_host: Option<bool>,
}

fn json_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            ok: false,
            code: code.to_string(),
            message: message.into(),
            supported_by_model: None,
            can_control_on_host: None,
        }),
    )
        .into_response()
}

/// Validate Bearer header (`Authorization: Bearer <token>`) or query parameter (`?token=<token>`).
fn verify_token(
    expected_token: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> bool {
    if expected_token.is_empty() {
        return false;
    }

    if let Some(auth_val) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(auth_str) = auth_val.to_str() {
            if let Some(bearer) = auth_str
                .strip_prefix("Bearer ")
                .or_else(|| auth_str.strip_prefix("bearer "))
            {
                if constant_time_eq(bearer.trim().as_bytes(), expected_token.as_bytes()) {
                    return true;
                }
            }
        }
    }

    if let Some(q_token) = query.get("token") {
        if constant_time_eq(q_token.trim().as_bytes(), expected_token.as_bytes()) {
            return true;
        }
    }

    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn check_auth(
    svc: &AppService,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<(), Response> {
    let expected = svc.config().api_token;
    if verify_token(&expected, headers, query) {
        Ok(())
    } else {
        let lang = svc.lang();
        Err(json_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            lang.pick(
                "Token verification failed: provide a valid Authorization: Bearer <token> header or ?token=<token> query parameter",
                "Token 校验失败：请提供有效的 Authorization: Bearer <token> 请求头或 ?token=<token> 查询参数",
            ),
        ))
    }
}

async fn handle_status(
    State(svc): State<Arc<AppService>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = check_auth(&svc, &headers, &query) {
        return resp;
    }

    let svc_clone = svc.clone();
    let snap = tokio::task::spawn_blocking(move || {
        svc_clone.refresh_bluetooth_state();
        svc_clone.snapshot()
    })
    .await
    .unwrap_or_else(|_| svc.snapshot());

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "version": APP_VERSION,
            "device_name": snap.device_name,
            "target_address": snap.target_address,
            "connected": snap.connected,
            "is_default_audio_output": snap.is_default_audio_output,
            "model": snap.model,
            "model_display_name": snap.model_display_name,
            "capabilities": snap.capabilities,
            "left": snap.left,
            "right": snap.right,
            "case": snap.case,
            "listening_mode": snap.listening_mode,
            "aap": snap.aap,
            "rssi": snap.rssi,
            "last_ble_seen": snap.last_ble_seen,
        })),
    )
        .into_response()
}

async fn handle_release(
    State(svc): State<Arc<AppService>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = check_auth(&svc, &headers, &query) {
        return resp;
    }

    let svc_clone = svc.clone();
    let lang = svc.lang();
    let result = tokio::task::spawn_blocking(move || svc_clone.release())
        .await
        .unwrap_or_else(|e| crate::bluetooth::controller::SwitchResult {
            ok: false,
            connected: true,
            audio_switched: false,
            elapsed_ms: 0,
            method: "panic".to_string(),
            message: lang.pick(
                format!("Internal execution error: {}", e),
                format!("内部执行异常: {}", e),
            ),
        });

    let status = if result.ok {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };

    (
        status,
        Json(serde_json::json!({
            "ok": result.ok,
            "action": "release",
            "connected": result.connected,
            "elapsed_ms": result.elapsed_ms,
            "method": result.method,
            "message": result.message,
        })),
    )
        .into_response()
}

async fn handle_connect(
    State(svc): State<Arc<AppService>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = check_auth(&svc, &headers, &query) {
        return resp;
    }

    let svc_clone = svc.clone();
    let lang = svc.lang();
    let result = tokio::task::spawn_blocking(move || svc_clone.connect())
        .await
        .unwrap_or_else(|e| crate::bluetooth::controller::SwitchResult {
            ok: false,
            connected: false,
            audio_switched: false,
            elapsed_ms: 0,
            method: "panic".to_string(),
            message: lang.pick(
                format!("Internal execution error: {}", e),
                format!("内部执行异常: {}", e),
            ),
        });

    let status = if result.ok {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };

    (
        status,
        Json(serde_json::json!({
            "ok": result.ok,
            "action": "connect",
            "connected": result.connected,
            "audio_switched": result.audio_switched,
            "elapsed_ms": result.elapsed_ms,
            "method": result.method,
            "message": result.message,
        })),
    )
        .into_response()
}

async fn handle_mode(
    State(svc): State<Arc<AppService>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(payload): Json<ModeRequest>,
) -> Response {
    if let Err(resp) = check_auth(&svc, &headers, &query) {
        return resp;
    }

    let lang = svc.lang();
    let Some(mode) = ListeningMode::from_api_str(&payload.mode) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "INVALID_MODE",
            lang.pick(
                format!(
                    "Unsupported mode '{}'. Valid values: off | anc | transparency | adaptive",
                    payload.mode
                ),
                format!(
                    "不支持的模式 '{}'，合法值为: off | anc | transparency | adaptive",
                    payload.mode
                ),
            ),
        );
    };

    let svc_clone = svc.clone();
    let res = tokio::task::spawn_blocking(move || svc_clone.set_listening_mode(mode)).await;

    match res {
        Ok(Ok(applied)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "mode": applied.as_api_str(),
                "listening_mode": applied,
                "message": lang.pick(
                    format!("Switched to {}", applied.display_name(lang)),
                    format!("已切换为{}", applied.display_name(lang)),
                ),
            })),
        )
            .into_response(),
        Ok(Err(err)) => {
            let (status, supported_by_model, can_control_on_host) = match &err {
                AapTransportError::ModelUnsupported { .. } => {
                    (StatusCode::UNPROCESSABLE_ENTITY, Some(false), Some(false))
                }
                AapTransportError::DeviceDisconnected => (StatusCode::CONFLICT, None, Some(false)),
                AapTransportError::HostL2capUnavailable { .. } => {
                    (StatusCode::NOT_IMPLEMENTED, Some(true), Some(false))
                }
                AapTransportError::Io(_) => (StatusCode::BAD_GATEWAY, None, Some(false)),
            };
            (
                status,
                Json(ErrorBody {
                    ok: false,
                    code: err.error_code().to_string(),
                    message: err.localized_message(lang),
                    supported_by_model,
                    can_control_on_host,
                }),
            )
                .into_response()
        }
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            lang.pick(
                format!("Failed to switch mode: {}", e),
                format!("执行模式切换失败: {}", e),
            ),
        ),
    }
}

/// Build the Axum router (exposed publicly for both production server and unit tests).
pub fn build_router(service: Arc<AppService>) -> Router {
    Router::new()
        .route("/api/status", get(handle_status))
        .route("/api/release", post(handle_release).get(handle_release))
        .route("/api/connect", post(handle_connect).get(handle_connect))
        .route("/api/mode", post(handle_mode))
        .with_state(service)
}

pub struct HttpServerHandle {
    shutdown_tx: Option<oneshot::Sender<()>>,
    pub bound_addr: SocketAddr,
}

impl HttpServerHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for HttpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub async fn start_http_server(
    service: Arc<AppService>,
    bind_host: &str,
    port: u16,
) -> anyhow::Result<HttpServerHandle> {
    let addr: SocketAddr = format!("{}:{}", bind_host, port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound_addr = listener.local_addr()?;

    let (tx, rx) = oneshot::channel::<()>();
    let router = build_router(service.clone());
    service.set_http_running(true);
    let lang = service.lang();
    service.push_log(
        "INFO",
        lang.pick(
            format!("LAN HTTP server listening on {}", bound_addr),
            format!("局域网 HTTP 服务已监听 {}", bound_addr),
        ),
    );

    let svc_for_shutdown = service.clone();
    tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = rx.await;
        });
        if let Err(e) = server.await {
            let lang = svc_for_shutdown.lang();
            svc_for_shutdown.push_log(
                "ERROR",
                lang.pick(
                    format!("HTTP server exited unexpectedly: {}", e),
                    format!("HTTP 服务异常退出: {}", e),
                ),
            );
        }
        svc_for_shutdown.set_http_running(false);
    });

    Ok(HttpServerHandle {
        shutdown_tx: Some(tx),
        bound_addr,
    })
}
