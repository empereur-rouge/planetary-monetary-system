// pms-server/src/api/middleware — Authentication, authorization, and observability middleware.

use super::read_gate::ReadPrincipal;
use super::state::AppState;
use crate::api_error::ApiError;
use crate::api_keys;
use axum::extract::{ConnectInfo, MatchedPath, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::IntoResponse;
use std::net::SocketAddr;

/// Middleware to check if request is allowed for admin routes.
///
/// Logic, in order:
///   1. Allow localhost (loopback) without token — dev convenience.
///      SECURITY NOTE: the server MUST NOT bind directly on `0.0.0.0`;
///      production should always sit behind a trusted reverse proxy
///      (Caddy / nginx) on localhost. This is documented in the trust
///      model (see `documentation/trust-model.md`).
///   2. If `allowed_networks` is non-empty, the remote IP must be in it.
///   3. Admin token must be supplied via either `Authorization: Bearer <t>`
///      or `X-Admin-Token: <t>`. Comparison is constant-time (delegated
///      to `helper::is_admin_authorized` which uses `subtle::ConstantTimeEq`),
///      closing audit finding H-auth-A (timing leak).
pub(super) async fn require_local_or_admin(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    let client_ip = addr.ip();

    // 1. Always allow localhost
    if client_ip.is_loopback() {
        return next.run(request).await;
    }

    // 2. Check IP allowlist (if configured)
    if !state.allowed_networks.is_empty() {
        let ip_allowed = state
            .allowed_networks
            .iter()
            .any(|net| net.contains(client_ip));
        if !ip_allowed {
            crate::metrics::ADMIN_AUTH_FAILURES
                .with_label_values(&["ip_not_allowed"])
                .inc();
            return ApiError::IpNotAllowed {
                ip: client_ip.to_string(),
            }
            .into_response();
        }
    }

    // 3. Require valid Admin Token — constant-time compare via helper.
    if crate::helper::is_admin_authorized(&state, &headers) {
        return next.run(request).await;
    }

    // Differentiate "no token supplied" from "wrong token" so alerts can
    // distinguish brute force from a misconfigured client. The legacy
    // `pms_admin_auth_failures_total{reason}` counter stays for
    // dashboards; the new `pms_api_errors_total{code}` is incremented
    // by the `ApiError::IntoResponse` impl with code 1001 vs 1002.
    let has_token = headers.get(axum::http::header::AUTHORIZATION).is_some()
        || headers.get("X-Admin-Token").is_some();
    let (reason_label, err) = if has_token {
        ("wrong_token", ApiError::InvalidAuth)
    } else {
        ("missing_token", ApiError::MissingAuth)
    };
    crate::metrics::ADMIN_AUTH_FAILURES
        .with_label_values(&[reason_label])
        .inc();
    err.into_response()
}

/// Admin-token-only middleware for per-ledger admin routes where `ConnectInfo`
/// is not available (nested oneshot router). Delegates to
/// `helper::is_admin_authorized` — same constant-time path as
/// `require_local_or_admin`.
pub(super) async fn require_admin_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    if crate::helper::is_admin_authorized(&state, &headers) {
        return next.run(request).await;
    }
    let has_token = headers.get(axum::http::header::AUTHORIZATION).is_some()
        || headers.get("X-Admin-Token").is_some();
    let (reason_label, err) = if has_token {
        ("wrong_token", ApiError::InvalidAuth)
    } else {
        ("missing_token", ApiError::MissingAuth)
    };
    crate::metrics::ADMIN_AUTH_FAILURES
        .with_label_values(&[reason_label])
        .inc();
    err.into_response()
}

/// Decide whether an EMPTY API-key store should fail OPEN (local dev only) or
/// CLOSED (testnet + mainnet).
///
/// An empty store on a NETWORKED deployment (testnet ou mainnet) est une
/// misconfiguration qui laisserait silencieusement TOUTES les routes
/// API-key-gated (send-simple, nft/mint, submit/block, market/settle) grandes
/// ouvertes — un fail-open exploitable (revue sécu DoS v0.30.2 : combiné à un
/// rate limiting spoofable, le testnet n'avait aucun plafond sur l'abus
/// anonyme). Seul le mode **Dev** (sandbox local, jamais exposé) reste
/// permissif pour ne pas exiger de clés provisionnées en développement.
///
/// Le store testnet EST provisionné en pratique (prouvé par les 401 de
/// l'attaque `no_auth` de l'adversarial simulator), donc ce durcissement ne
/// change rien au fonctionnement nominal — il ferme juste le fail-open.
pub(super) fn empty_key_store_allows(mode: &pms_config::NetworkMode) -> bool {
    matches!(mode, pms_config::NetworkMode::Dev)
}

/// Authentifie l'appelant d'une route API-key-gated et dit QUI il est.
///
/// Source unique pour `require_api_key` et pour la garde des lectures
/// `closed_loop` (`read_gate`), qui l'appelle sur les routes publiques en
/// profil `open`. `path` est le chemin vu par le routeur (préfixe `/l/{id}`
/// retiré), celui dont dépend le scope.
///
/// - token admin valide → [`ReadPrincipal::Admin`] ;
/// - store vide → [`ReadPrincipal::Anonymous`] en mode Dev, `1001` sinon ;
/// - `X-API-Key` absent → `1001` ; non-ASCII → `2030` ; inconnue/révoquée →
///   `1002` ; scope insuffisant → `1040` ;
/// - sinon [`ReadPrincipal::Key`] (avec `ledger_read` si la clé porte ce scope).
pub(super) async fn authenticate_api_key(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
) -> Result<ReadPrincipal, ApiError> {
    // Admin bypass : un admin token valide donne accès à toutes les routes
    if crate::helper::is_admin_authorized(state, headers) {
        return Ok(ReadPrincipal::Admin);
    }

    // Lire le store (read lock — non-bloquant pour les autres lecteurs)
    let store = state.api_key_store.read().await;

    // Store vide : permissif en DEV LOCAL uniquement (sandbox), FAIL-CLOSED en
    // testnet ET mainnet. Sans ce garde, un déploiement networké sans
    // `api_keys.json` provisionné laisserait TOUTES les routes API-key-gated
    // (send-simple, nft/mint, submit/block, market/settle) grandes ouvertes —
    // un fail-open silencieux. Cf. revue sécurité v0.30.1 + DoS v0.30.2.
    if store.is_empty() {
        return if empty_key_store_allows(&state.settings.network.mode) {
            Ok(ReadPrincipal::Anonymous)
        } else {
            Err(ApiError::MissingAuth)
        };
    }

    let api_key = match headers.get("X-API-Key") {
        Some(value) => value.to_str().map_err(|_| ApiError::InvalidField {
            field: "X-API-Key",
            reason: "header contains non-ASCII bytes".into(),
        })?,
        None => return Err(ApiError::MissingAuth),
    };

    // Vérifier la clé (constant-time comparison du hash)
    let entry = store.verify_key(api_key).ok_or(ApiError::InvalidAuth)?;

    // Vérifier les permissions (scope vs path)
    if !api_keys::has_permission(entry, path) {
        return Err(ApiError::InsufficientScope {
            required: api_keys::resolve_scope(path).to_string(),
            granted: entry.scopes.clone(),
        });
    }
    Ok(ReadPrincipal::Key {
        key_id: entry.id.clone(),
        ledger_read: api_keys::has_ledger_read(entry),
        scopes: entry.scopes.clone(),
    })
}

/// Middleware de clé API (header `X-API-Key`) : [`authenticate_api_key`], puis
/// pose le [`ReadPrincipal`] en extension pour les couches internes (la garde
/// des lectures `closed_loop` le relit au lieu de ré-authentifier).
pub(super) async fn require_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    let path = request.uri().path().to_string();
    match authenticate_api_key(&state, &headers, &path).await {
        Ok(principal) => {
            request.extensions_mut().insert(principal);
            next.run(request).await
        }
        Err(e) => e.into_response(),
    }
}

/// Middleware that rejects write requests with `503 Service Unavailable`
/// when the engine is in read-only mode (v0.7.23).
///
/// Returns `ApiError::ReadOnly { reason }` which renders to:
///
/// ```json
/// {
///   "code": 1020,
///   "message": "Service temporarily unavailable (manual): retry in 30s",
///   "error": "read_only",
///   "reason": "manual",
///   "retry_after_seconds": 30
/// }
/// ```
///
/// The `error` / `reason` / `retry_after_seconds` fields are preserved
/// for backward compatibility with v0.7.23 SDK clients; new code should
/// branch on the numeric `code` field (1020). A `Retry-After: 30` header
/// is also set so well-behaved HTTP clients back off automatically.
///
/// Apply this to the routes that produce blocks or otherwise generate
/// disk pressure (tx submit, mint, burn, faucet, fee distribution,
/// compliance freeze/seize/reverse, contract registration, gas-pool
/// deposit/withdraw, ledger create / transfer, bridge transfer).
/// **Do NOT apply** to read endpoints, recovery endpoints (compact,
/// rebuild-tips, reindex, purge, consolidate-utxos, config GET/POST,
/// api-keys CRUD) — those are how the operator gets out of read-only
/// in the first place, so blocking them defeats the purpose.
pub(super) async fn require_writable(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    if state.read_only.is_armed() {
        let reason = state.read_only.reason();
        crate::metrics::READ_ONLY_REJECTIONS
            .with_label_values(&[reason.as_str()])
            .inc();
        return ApiError::ReadOnly {
            reason: reason.as_str(),
        }
        .into_response();
    }
    next.run(request).await
}

/// Refuse la **surface custodiale** quand le mode restreint est actif
/// (protocole 2.10, [`pms_config::RuntimeConfig::restricted_mode`]).
///
/// Posé en `layer` sur le groupe de routes custodial, jamais endpoint par
/// endpoint : une route ajoutée au groupe hérite du refus, alors qu'un test
/// recopié dans chaque handler s'oublie à la première route suivante. C'est le
/// même raisonnement que `require_writable` pour le read-only mode.
///
/// **Ce middleware ne protège que le HTTP.** Le mode restreint interdit aussi
/// les transferts vers un non-accepteur ; cette règle-là vit au chokepoint de
/// validation (phase 3), parce que `/submit/block` et l'ingestion P2P ne
/// traversent aucun middleware Axum.
///
/// La lecture passe par [`AppState::is_restricted`] — source unique, y compris
/// pour son coût (cache TTL 500 ms) et sa politique de repli sur config
/// illisible. La recopier ici rouvrirait l'écart que ce helper existe pour
/// fermer.
pub(super) async fn reject_when_restricted(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    if state.is_restricted() {
        return ApiError::RestrictedMode {
            surface: "custodial",
        }
        .into_response();
    }
    next.run(request).await
}

/// Middleware to record API request latency as a Prometheus histogram.
///
/// Uses `MatchedPath` to get the route template (e.g. `/v1/wallet/{addr}/balance`)
/// instead of the actual path, preventing label cardinality explosion from dynamic segments.
pub(super) async fn track_latency(
    matched_path: Option<MatchedPath>,
    request: axum::extract::Request,
    next: Next,
) -> axum::response::Response {
    let method = request.method().as_str().to_owned();
    let route = matched_path
        .map(|mp| mp.as_str().to_owned())
        .unwrap_or_else(|| "unknown".to_owned());
    let start = std::time::Instant::now();
    let response = next.run(request).await;
    let elapsed = start.elapsed().as_secs_f64();
    crate::metrics::API_LATENCY
        .with_label_values(&[&method, &route])
        .observe(elapsed);
    response
}

#[cfg(test)]
mod tests {
    use super::empty_key_store_allows;
    use pms_config::NetworkMode;

    #[test]
    fn empty_api_key_store_fails_open_only_in_dev() {
        // Dev local: an empty store stays permissive (sandbox convenience).
        assert!(
            empty_key_store_allows(&NetworkMode::Dev),
            "Dev must allow an empty key store (fail-open for local sandboxes)"
        );
        // Testnet: NETWORKÉ → un store vide est une misconfiguration → fail CLOSED
        // (durcissement DoS v0.30.2 ; auparavant fail-open).
        assert!(
            !empty_key_store_allows(&NetworkMode::Testnet),
            "Testnet must REJECT an empty key store (fail-closed depuis v0.30.2)"
        );
        // Mainnet: idem, fail CLOSED.
        assert!(
            !empty_key_store_allows(&NetworkMode::Mainnet),
            "Mainnet must REJECT an empty key store (no silent fail-open in prod)"
        );
    }
}
