use crate::health_checker::ServicesSnapshot;
use crate::GatewayState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use http::StatusCode;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct HealthResp {
    status: String,
    block_count: usize,
}

pub async fn healthz(State(state): State<GatewayState>) -> impl IntoResponse {
    match state
        .engine_client
        .get::<HealthResp>("/internal/health")
        .await
    {
        Ok(resp) => (StatusCode::OK, Json(resp)),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(HealthResp {
                status: "engine_unreachable".into(),
                block_count: 0,
            }),
        ),
    }
}

/// Returns the cached snapshot of all monitored infrastructure services.
/// The snapshot is updated by the background health checker every ~20s.
pub async fn services_status(State(state): State<GatewayState>) -> Json<ServicesSnapshot> {
    let snapshot = state.services_cache.read().await;
    Json(snapshot.clone())
}

/// Chemin que le gateway refuse de proxifier (0.35.0 A5c) : l'API interne de
/// l'engine (`/internal/*`, sans auth, jamais destinée au public) et tout
/// chemin à segment `.`/`..` ou encodé (`%2e`, `%2f`), qu'un client HTTP
/// normaliserait vers `/internal/…` après notre contrôle.
pub(crate) fn forbidden_upstream_path(path_and_query: &str) -> bool {
    let path = path_and_query.split('?').next().unwrap_or("");
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains('\\') {
        return true;
    }
    if lower.split('/').any(|seg| seg == "." || seg == "..") {
        return true;
    }
    let first = lower.trim_start_matches('/').split('/').next().unwrap_or("");
    first == "internal"
}

fn not_found() -> axum::response::Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

/// Catch-all fallback: proxies any unmatched request to Engine.
/// Supports all HTTP methods (GET, POST, PUT, PATCH, DELETE).
/// The Engine's response (status, headers, body) is forwarded as-is.
pub async fn proxy_fallback(
    State(state): State<GatewayState>,
    method: http::Method,
    axum::extract::OriginalUri(original_uri): axum::extract::OriginalUri,
    headers: http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let path = original_uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(original_uri.path());
    if forbidden_upstream_path(path) {
        return not_found();
    }

    match state
        .engine_client
        .proxy_request(method.clone(), path, headers, body)
        .await
    {
        Ok((status, resp_body, content_type)) => {
            let ct = content_type.unwrap_or_else(|| "application/json".to_string());
            (status, [(http::header::CONTENT_TYPE, ct)], resp_body).into_response()
        }
        Err(e) => {
            // Use {:?} (Debug) to show the full error chain — reqwest's Display
            // only shows the top-level "error sending request for url" without
            // the underlying cause (TLS failure, DNS error, connection refused…).
            tracing::warn!("Proxy {method} {path} failed: {e:?}");
            (
                StatusCode::BAD_GATEWAY,
                [(http::header::CONTENT_TYPE, "text/plain".to_string())],
                format!("Gateway error: {e}"),
            )
                .into_response()
        }
    }
}

/// Proxy handler for streaming GET requests - forwards to Engine
pub async fn proxy_stream(
    State(state): State<GatewayState>,
    axum::extract::OriginalUri(original_uri): axum::extract::OriginalUri,
    headers: http::HeaderMap,
) -> axum::response::Response {
    let path = original_uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(original_uri.path());

    if forbidden_upstream_path(path) {
        return not_found();
    }
    match state.engine_client.proxy_stream(path, headers).await {
        Ok((status, body, content_type)) => {
            let ct = content_type.unwrap_or_else(|| "text/event-stream".to_string());
            (status, [(http::header::CONTENT_TYPE, ct)], body).into_response()
        }
        Err(e) => {
            tracing::warn!("Proxy STREAM {} failed: {:?}", path, e);
            let body = axum::body::Body::from(format!("Gateway error: {}", e));
            (
                StatusCode::BAD_GATEWAY,
                [(http::header::CONTENT_TYPE, "text/plain".to_string())],
                body,
            )
                .into_response()
        }
    }
}
