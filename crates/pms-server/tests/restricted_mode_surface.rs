//! Mode restreint (protocole 2.10) — verrou de la **surface HTTP custodiale**.
//!
//! Ce fichier prouve trois choses, sur le MÊME routeur avant et après bascule
//! de `restricted_mode` (donc c'est bien la config qui décide, pas deux
//! constructions différentes) :
//!
//! 1. **Mode ouvert** : aucune route custodiale ne renvoie 3072. La bascule ne
//!    « marche » pas parce que tout serait cassé par ailleurs.
//! 2. **Mode restreint** : les 10 routes qui exigent une clé privée dans le
//!    corps renvoient **403 + `{"code": 3072}`**, et le bridge aussi.
//! 3. **La voie non-custodiale reste ouverte** : `/v1/tx/prepare` et
//!    `/wallet/tx/send` ne sont JAMAIS refusés par le mode restreint. C'est la
//!    condition qui rend la fermeture acceptable — sinon on n'aurait pas
//!    restreint le réseau, on l'aurait éteint.
//!
//! Pourquoi tester par le routeur et pas par les handlers : le refus vient d'un
//! `route_layer`, donc un handler appelé directement ne le verrait pas. Un test
//! de handler passerait au vert avec le layer retiré — exactement le faux test
//! que le CLAUDE.md interdit.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use pms_config::ConfigUpdate;
use pms_storage::ConfigStorage;
use std::net::SocketAddr;
use tower::ServiceExt; // `oneshot`

/// Code d'erreur stable du refus « mode restreint » (cf. `api_error.rs`).
const RESTRICTED_CODE: u64 = 3072;

/// Les routes qui exigent une clé privée dans le corps (« famille 1 » du
/// [[trust-model]]). Le champ est un `String`, pas un `Option<String>` : il
/// n'existe aucune voie alternative sur ces endpoints.
///
/// Cette liste est le contrat du test. Une route custodiale ajoutée au moteur
/// et non listée ici passe inaperçue (faux négatif) — la bonne réponse est de
/// l'ajouter dans la même PR, comme pour `admin_routes()` dans
/// `admin_auth_enforcement.rs`.
fn custodial_routes() -> Vec<&'static str> {
    vec![
        "/v1/wallet/create",
        "/v1/wallet/canonical-address",
        "/v1/wallet/send-simple",
        "/v1/wallet/token/burn",
        "/v1/market/settle",
        "/v1/sponsor/deposit",
        "/v1/sft/classes",
        "/v1/tokens/create",
        "/v1/nft/burn-simple",
        "/v1/nft/burn-batch-simple",
        // Font circuler un secret long terme dans les DEUX sens.
        "/admin/wallet/restore/mnemonic",
        "/admin/wallet/restore/private-key",
    ]
}

/// Routes qui doivent RESTER ouvertes : elles ne voient jamais de clé privée.
fn non_custodial_routes() -> Vec<&'static str> {
    vec!["/v1/tx/prepare", "/wallet/tx/send", "/v1/wallet/tx/send"]
}

/// POST avec un corps JSON vide `{}`. On ne cherche pas à réussir l'opération :
/// on veut distinguer « refusé par le mode restreint » (3072) de « refusé pour
/// une autre raison » (validation, auth…). Un corps vide suffit, et garantit
/// même que le refus 3072 intervient AVANT toute validation de champ.
/// `ConnectInfo` en loopback : indispensable, et pour deux raisons distinctes.
/// Sans lui le rate limiter (`SmartIpKeyExtractor`) n'a pas d'adresse source et
/// la requête part en 500 — c'est pourquoi `admin_auth_enforcement.rs` fait de
/// même. Le loopback en particulier fait passer `require_local_or_admin`, ce qui
/// permet au test du bridge d'ATTEINDRE le handler au lieu de s'arrêter sur un
/// 401 : on veut prouver que le refus tient face à un appelant autorisé.
async fn post_empty(app: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
    post_json(app, path, &serde_json::json!({})).await
}

/// POST avec un corps JSON arbitraire (cf. [`post_empty`] pour le raisonnement
/// sur `ConnectInfo`).
async fn post_json(
    app: &axum::Router,
    path: &str,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let addr: SocketAddr = "127.0.0.1:9999".parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.clone().oneshot(req).await.expect("router responds");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Token opérateur du harnais — `is_admin_authorized` exige un header, le
/// loopback seul ne suffit pas sur les handlers `/admin/*` qui le re-vérifient.
const ADMIN_TOKEN: &str = "restricted-mode-test-admin-token";

/// POST authentifié opérateur (`Authorization: Bearer`).
async fn post_admin(
    app: &axum::Router,
    path: &str,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {ADMIN_TOKEN}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let addr: SocketAddr = "127.0.0.1:9999".parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.clone().oneshot(req).await.expect("router responds");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Extrait `body["code"]` s'il existe (les erreurs `ApiError` le portent).
fn code_of(json: &serde_json::Value) -> Option<u64> {
    json.get("code").and_then(|c| c.as_u64())
}

#[tokio::test]
async fn restricted_mode_closes_the_custodial_surface_and_keeps_the_rest() {
    let (app, store) = pms_testkit::make_test_app_with_store(None)
        .await
        .expect("test app");

    // ── 1. MODE OUVERT (défaut) ────────────────────────────────────────────
    println!("\n=== mode OUVERT (restricted_mode = false) ===");
    assert!(
        !store.get_runtime_config().unwrap().restricted_mode,
        "le défaut doit être ouvert"
    );
    for path in custodial_routes() {
        let (status, json) = post_empty(&app, path).await;
        println!("  {path:38} → {status} code={:?}", code_of(&json));
        assert_ne!(
            code_of(&json),
            Some(RESTRICTED_CODE),
            "{path} ne doit PAS être refusé en mode ouvert"
        );
    }

    // ── 2. BASCULE ─────────────────────────────────────────────────────────
    // Write-through : la config est visible immédiatement, pas de TTL à attendre.
    store
        .apply_config_update(
            &ConfigUpdate::SetRestrictedMode { enabled: true },
            "block-restricted-on",
            1_700_000_000_000,
        )
        .expect("apply restricted mode");
    assert!(store.get_runtime_config().unwrap().restricted_mode);

    // ── 3. MODE RESTREINT ──────────────────────────────────────────────────
    println!("\n=== mode RESTREINT (restricted_mode = true) ===");
    for path in custodial_routes() {
        let (status, json) = post_empty(&app, path).await;
        println!("  {path:38} → {status} body={json}");
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{path} doit renvoyer 403 en mode restreint"
        );
        assert_eq!(
            code_of(&json),
            Some(RESTRICTED_CODE),
            "{path} doit porter le code stable {RESTRICTED_CODE}"
        );
        // Le message doit être actionnable : il nomme la voie de remplacement.
        let msg = json.get("message").and_then(|m| m.as_str()).unwrap_or("");
        assert!(
            msg.contains("/v1/tx/prepare"),
            "{path}: le message doit indiquer la voie non-custodiale, obtenu: {msg}"
        );
    }

    // ── 4. LA VOIE NON-CUSTODIALE RESTE OUVERTE ────────────────────────────
    println!("\n=== voie non-custodiale, toujours en mode restreint ===");
    for path in non_custodial_routes() {
        let (status, json) = post_empty(&app, path).await;
        println!("  {path:38} → {status} code={:?}", code_of(&json));
        assert_ne!(
            code_of(&json),
            Some(RESTRICTED_CODE),
            "{path} ne doit JAMAIS être refusé par le mode restreint : c'est le \
             chemin de remplacement, le fermer éteindrait le réseau au lieu de le restreindre"
        );
    }

    // ── 5. RETOUR EN ARRIÈRE ───────────────────────────────────────────────
    // Prouve que c'est bien la config qui pilote, sur le MÊME routeur.
    store
        .apply_config_update(
            &ConfigUpdate::SetRestrictedMode { enabled: false },
            "block-restricted-off",
            1_700_000_001_000,
        )
        .expect("lift restricted mode");
    let (_, json) = post_empty(&app, "/v1/wallet/send-simple").await;
    println!(
        "\n=== après levée → /v1/wallet/send-simple code={:?}",
        code_of(&json)
    );
    assert_ne!(
        code_of(&json),
        Some(RESTRICTED_CODE),
        "la levée doit rouvrir la surface sur le même routeur"
    );
}

/// Le bridge est fermé en mode restreint, **y compris à un appelant autorisé**.
///
/// C'est le point du test : sortir un actif vers un autre ledger le fait quitter
/// la boucle, et l'autoriser « parce que c'est l'admin » viderait l'engagement de
/// son sens — c'est justement l'opérateur qu'il contraint.
///
/// Le corps doit être **valide** : `Json<BridgeTransferRequest>` est extrait
/// avant le corps du handler, donc un `{}` partirait en 422 sans jamais
/// atteindre le contrôle. Un test qui se contenterait du 422 vérifierait la
/// désérialisation, pas la restriction.
#[tokio::test]
async fn restricted_mode_closes_the_bridge_even_for_authorized_callers() {
    let (app, store) = pms_testkit::make_test_app_with_store(Some(ADMIN_TOKEN.to_string()))
        .await
        .expect("test app");

    let body = serde_json::json!({
        "from_ledger": "main",
        "to_ledger": "eden",
        "from_address": "pms1qtestfromaddress0000000000000000000000000000",
        "to_address": "pms1qtesttoaddress00000000000000000000000000000",
        "amount": "1.0"
    });

    // ── Mode ouvert : la requête n'est PAS refusée pour cause de restriction.
    let (open_status, open_json) = post_admin(&app, "/admin/bridge/transfer", &body).await;
    println!(
        "bridge, mode OUVERT     → {open_status} code={:?}",
        code_of(&open_json)
    );
    assert_ne!(
        code_of(&open_json),
        Some(RESTRICTED_CODE),
        "en mode ouvert le refus ne doit pas venir du mode restreint"
    );

    // ── Bascule puis re-tir de la MÊME requête.
    store
        .apply_config_update(
            &ConfigUpdate::SetRestrictedMode { enabled: true },
            "block-restricted-on",
            1_700_000_000_000,
        )
        .expect("apply restricted mode");

    let (status, json) = post_admin(&app, "/admin/bridge/transfer", &body).await;
    println!("bridge, mode RESTREINT  → {status} body={json}");
    assert_eq!(status, StatusCode::FORBIDDEN, "le bridge doit renvoyer 403");
    assert_eq!(
        code_of(&json),
        Some(RESTRICTED_CODE),
        "le bridge doit porter le code stable {RESTRICTED_CODE}"
    );
    let msg = json.get("message").and_then(|m| m.as_str()).unwrap_or("");
    assert!(
        msg.starts_with("bridge"),
        "le message doit nommer la surface refusée, obtenu: {msg}"
    );
}
