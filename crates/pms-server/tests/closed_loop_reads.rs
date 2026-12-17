//! Lectures sous le profil `closed_loop` (0.35.0 phase A5).
//!
//! Tout passe par le VRAI code : `enforce_launch_profile` fait entrer le moteur
//! en boucle fermée par la voie de gouvernance, `build_api_router` sert les
//! requêtes, les clés API sont créées dans le vrai `ApiKeyStore`, et les preuves
//! de propriétaire sont signées par un vrai `Wallet` sur le message canonique
//! exporté par la prod (`owner_read_signing_message`).
//!
//! Run : `cargo test -p pms-server --test closed_loop_reads -- --nocapture`

use axum::body::Body;
use axum::http::{Request, StatusCode};
use pms_config::{LaunchProfile, NetworkMode, Settings};
use pms_server::api::AppState;
use pms_server::api::launch_guard::enforce_launch_profile;
use pms_server::api::read_gate::owner_read_signing_message;
use pms_wallet::{SignerBackend, Wallet};
use serde_json::{Value, json};
use tower::ServiceExt;

const ADMIN_TOKEN: &str = "closed-loop-reads-admin";

struct Keys {
    /// Clé par défaut (`"*"`) : une application cliente.
    app: String,
    /// Clé d'opérateur (`"*"` + `ledger_read`).
    operator: String,
}

/// Un moteur en mode « déployé » (store de clés fail-closed), dans le profil
/// `profile`, avec deux clés API.
async fn engine(profile: LaunchProfile) -> anyhow::Result<(axum::Router, AppState, Keys)> {
    let (mut state, _store, _meta) = pms_testkit::make_test_state().await?;
    state.admin_token = Some(ADMIN_TOKEN.to_string());
    let mut settings: Settings = (*state.settings).clone();
    settings.network.mode = NetworkMode::Testnet;
    settings.launch.profile = Some(profile);
    state.settings = std::sync::Arc::new(settings.clone());
    enforce_launch_profile(&state, &settings).await?;
    let keys = {
        let mut ks = state.api_key_store.write().await;
        Keys {
            app: ks.create_key("app".into(), vec!["*".into()]).unwrap().key,
            operator: ks
                .create_key("operator".into(), vec!["*".into(), "ledger_read".into()])
                .unwrap()
                .key,
        }
    };
    println!(
        "engine: profile={} mode=testnet launch_profile()={}",
        profile.as_str(),
        state.launch_profile().as_str()
    );
    Ok((pms_server::api::build_api_router(state.clone(), &settings), state, keys))
}

/// Une preuve de propriétaire : (pubkey, ts, signature).
struct Proof {
    pubkey: String,
    ts: i64,
    sig: String,
}

fn prove(state: &AppState, w: &Wallet, method: &str, path: &str, body: &[u8], ts: i64) -> Proof {
    let msg = owner_read_signing_message(
        &state.settings.network.network_id,
        method,
        path,
        body,
        &w.public_key_hex,
        ts,
    );
    Proof {
        pubkey: w.public_key_hex.clone(),
        ts,
        sig: w.sign(&msg).expect("sign"),
    }
}

fn now() -> i64 {
    pms_utils::ts_ms() as i64
}

/// Envoie une requête au routeur et rend (statut, corps JSON).
async fn send(
    app: &axum::Router,
    method: &str,
    path: &str,
    api_key: Option<&str>,
    bearer: Option<&str>,
    proof: Option<&Proof>,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [203, 0, 113, 7],
            1234,
        ))));
    if let Some(k) = api_key {
        b = b.header("X-API-Key", k);
    }
    if let Some(t) = bearer {
        b = b.header("Authorization", format!("Bearer {t}"));
    }
    if let Some(p) = proof {
        b = b
            .header("X-PMS-Owner-Pubkey", &p.pubkey)
            .header("X-PMS-Owner-Ts", p.ts.to_string())
            .header("X-PMS-Owner-Sig", &p.sig);
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or(json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

/// En profil `open`, rien ne change : les routes publiques répondent sans clé,
/// les blocs bruts aussi, et une route par adresse se contente d'une clé.
#[tokio::test]
async fn open_profile_keeps_reads_as_before() -> anyhow::Result<()> {
    let (app, _state, keys) = engine(LaunchProfile::Open).await?;
    let addr = Wallet::from_seed(&[7u8; 32], None).expect("wallet").get_address("8e");

    let (st, body) = send(&app, "GET", "/v1/supply", None, None, None, None).await;
    println!("open  GET /v1/supply (anonymous) → {st} {body}");
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["circulating_supply"], json!("0"), "the supply handler answered");

    let (st, body) = send(&app, "GET", "/v1/blocks/range?limit=1", None, None, None, None).await;
    println!("open  GET /v1/blocks/range (anonymous) → {st}");
    assert_eq!(st, StatusCode::OK, "{body}");

    let path = format!("/v1/wallet/{addr}/utxos");
    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, None, None).await;
    println!("open  GET {path} (app key, no proof) → {st} {body}");
    assert_eq!(st, StatusCode::OK);
    Ok(())
}

/// Sous `closed_loop` : la liste publique reste publique ; tout le reste exige
/// une clé ; le registre brut exige `ledger_read`, que le joker `"*"` n'accorde pas.
#[tokio::test]
async fn closed_loop_gates_public_and_raw_reads() -> anyhow::Result<()> {
    let (app, _state, keys) = engine(LaunchProfile::ClosedLoop).await?;

    for path in ["/livez", "/v1/governance/pending", "/v1/governance/history", "/v1/acceptors"] {
        let (st, _) = send(&app, "GET", path, None, None, None, None).await;
        println!("closed GET {path} (anonymous) → {st}");
        assert_eq!(st, StatusCode::OK, "{path} stays public");
    }

    for path in ["/v1/supply", "/v1/version", "/v1/config", "/v1/tokens", "/v1/ledgers", "/v1/nodes"] {
        let (st, body) = send(&app, "GET", path, None, None, None, None).await;
        println!("closed GET {path} (anonymous) → {st} code={}", body["code"]);
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(body["code"], json!(1001), "{path}: missing auth");
        let (st, _) = send(&app, "GET", path, Some(&keys.app), None, None, None).await;
        println!("closed GET {path} (app key) → {st}");
        assert_eq!(st, StatusCode::OK, "{path} with an API key");
    }

    let (st, body) = send(&app, "GET", "/v1/supply", Some("pk_forged"), None, None, None).await;
    println!("closed GET /v1/supply (unknown key) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1002));

    for path in ["/v1/blocks/range?limit=1", "/blocks/stream", "/v1/history/plain"] {
        let (st, body) = send(&app, "GET", path, Some(&keys.app), None, None, None).await;
        println!("closed GET {path} (app key '*') → {st} {body}");
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(body["code"], json!(1040), "{path}: ledger_read scope required");
        let (st, _) = send(&app, "GET", path, Some(&keys.operator), None, None, None).await;
        println!("closed GET {path} (operator key) → {st}");
        assert_eq!(st, StatusCode::OK, "{path} for the operator");
        let (st, _) = send(&app, "GET", path, None, Some(ADMIN_TOKEN), None, None).await;
        println!("closed GET {path} (admin token) → {st}");
        assert_eq!(st, StatusCode::OK, "{path} for the admin token");
    }
    Ok(())
}

/// Les données d'une adresse : clé seule refusée (`1060`) ; preuve du
/// propriétaire acceptée UNE fois ; rejeu, preuve périmée, signature d'un autre
/// chemin, clé étrangère : refusés avec leur raison. L'opérateur passe sans preuve.
#[tokio::test]
async fn closed_loop_per_address_reads_need_the_owner() -> anyhow::Result<()> {
    let (app, state, keys) = engine(LaunchProfile::ClosedLoop).await?;
    let owner = Wallet::from_seed(&[7u8; 32], None).expect("wallet");
    let stranger = Wallet::from_seed(&[8u8; 32], None).expect("wallet");
    let addr = owner.get_address("8e");
    let path = format!("/v1/wallet/{addr}/utxos");

    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, None, None).await;
    println!("GET utxos (app key, no proof) → {st} {body}");
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], json!(1060));

    let (st, body) = send(&app, "GET", &path, None, None, None, None).await;
    println!("GET utxos (anonymous) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1001), "an API key is still required");

    let good = prove(&state, &owner, "GET", &path, b"", now());
    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, Some(&good), None).await;
    println!("GET utxos (owner proof) → {st} {body}");
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, json!({ "utxos": [] }), "the utxos handler answered");

    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, Some(&good), None).await;
    println!("GET utxos (same proof again) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(4002), "a proof is used once");

    let stale = prove(&state, &owner, "GET", &path, b"", now() - 3_600_000);
    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, Some(&stale), None).await;
    println!("GET utxos (1 h old proof) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(4002), "outside the freshness window");

    let other_addr = stranger.get_address("8e");
    let elsewhere = prove(&state, &owner, "GET", &format!("/v1/wallet/{other_addr}/utxos"), b"", now());
    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, Some(&elsewhere), None).await;
    println!("GET utxos (proof signed for another path) → {st} code={}", body["code"]);
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], json!(4001), "the signature binds the path");

    let foreign = prove(&state, &stranger, "GET", &path, b"", now());
    let (st, body) = send(&app, "GET", &path, Some(&keys.app), None, Some(&foreign), None).await;
    println!("GET owner's utxos (stranger's valid proof) → {st} code={}", body["code"]);
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(1050), "the key does not control the address");

    let (st, _) = send(&app, "GET", &path, Some(&keys.operator), None, None, None).await;
    println!("GET utxos (operator key, no proof) → {st}");
    assert_eq!(st, StatusCode::OK);

    // Corps JSON : chaque adresse désignée doit appartenir à la clé.
    let body_ok = json!({ "address": addr, "public_key_hex": owner.public_key_hex });
    let raw = body_ok.to_string();
    let p = prove(&state, &owner, "POST", "/v1/balance", raw.as_bytes(), now());
    let (st, body) = send(&app, "POST", "/v1/balance", Some(&keys.app), None, Some(&p), Some(&body_ok)).await;
    println!("POST /v1/balance (owner proof) → {st} {body}");
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["balance"], json!("0"), "a fresh address holds nothing");

    let body_mixed = json!({ "address": addr, "public_key_hex": stranger.public_key_hex });
    let raw = body_mixed.to_string();
    let p = prove(&state, &owner, "POST", "/v1/balance", raw.as_bytes(), now());
    let (st, body) = send(&app, "POST", "/v1/balance", Some(&keys.app), None, Some(&p), Some(&body_mixed)).await;
    println!("POST /v1/balance (second subject is a stranger's key) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1050));

    // Query multi-adresses : une seule adresse étrangère suffit à refuser.
    let multi = format!("/v1/activity/stream?addresses={addr},{other_addr}");
    let p = prove(&state, &owner, "GET", &multi, b"", now());
    let (st, body) = send(&app, "GET", &multi, Some(&keys.app), None, Some(&p), None).await;
    println!("GET multi-address stream (one foreign address) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1050));

    // Le brouillon de tx renvoie les UTXOs de l'expéditeur : gardé pareil.
    let draft = json!({ "from": other_addr, "to": addr, "amount": "1" });
    let raw = draft.to_string();
    let p = prove(&state, &owner, "POST", "/v1/tx/prepare", raw.as_bytes(), now());
    let (st, body) = send(&app, "POST", "/v1/tx/prepare", Some(&keys.app), None, Some(&p), Some(&draft)).await;
    println!("POST /v1/tx/prepare from a stranger's address → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1050));
    Ok(())
}

/// Le store de clés vide du mode Dev laisse tout passer en `open` ; sous
/// `closed_loop`, il n'ouvre aucune lecture gardée.
#[tokio::test]
async fn dev_empty_key_store_opens_nothing_under_closed_loop() -> anyhow::Result<()> {
    let (mut state, _store, _meta) = pms_testkit::make_test_state().await?;
    let mut settings: Settings = (*state.settings).clone();
    settings.network.mode = NetworkMode::Dev;
    settings.launch.profile = Some(LaunchProfile::ClosedLoop);
    state.settings = std::sync::Arc::new(settings.clone());
    enforce_launch_profile(&state, &settings).await?;
    assert!(state.api_key_store.read().await.is_empty());
    let app = pms_server::api::build_api_router(state.clone(), &settings);
    let addr = Wallet::from_seed(&[7u8; 32], None).expect("wallet").get_address("8e");

    for (method, path, body) in [
        ("GET", "/v1/supply".to_string(), None),
        ("GET", format!("/v1/wallet/{addr}/utxos"), None),
        ("POST", "/v1/balance".to_string(), Some(json!({ "address": addr }))),
        ("GET", "/blocks/stream".to_string(), None),
    ] {
        let (st, resp) = send(&app, method, &path, None, None, None, body.as_ref()).await;
        println!("dev+closed_loop {method} {path} (empty key store) → {st} code={}", resp["code"]);
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(resp["code"], json!(1001), "{path}");
    }
    Ok(())
}

/// Un TOML qui attend `closed_loop` garde les lectures AVANT que le DAG l'ait
/// adopté (suiveur pas encore synchronisé, DAG sans config écrite).
#[tokio::test]
async fn toml_expectation_closes_reads_before_the_dag_adopts() -> anyhow::Result<()> {
    let (mut state, store, _meta) = pms_testkit::make_test_state().await?;
    let mut settings: Settings = (*state.settings).clone();
    settings.network.mode = NetworkMode::Testnet;
    settings.launch.profile = Some(LaunchProfile::ClosedLoop);
    state.settings = std::sync::Arc::new(settings.clone());
    // PAS d'enforce_launch_profile : le DAG reste `open`.
    use pms_storage::ConfigStorage;
    let dag_profile = store.get_runtime_config()?.launch_profile;
    let app = pms_server::api::build_api_router(state.clone(), &settings);
    let (st, body) = send(&app, "GET", "/v1/supply", None, None, None, None).await;
    println!("DAG={} TOML=closed_loop → GET /v1/supply (anonymous) → {st} code={}", dag_profile.as_str(), body["code"]);
    assert_eq!(dag_profile, LaunchProfile::Open);
    assert_eq!(body["code"], json!(1001));
    Ok(())
}

/// `nft/transfer/prepare` re-chiffre les métadonnées vers la clé de
/// l'appelant : seul le propriétaire actuel du token peut le demander. Sous
/// `closed_loop`, la preuve doit couvrir `from_address` ; et le handler refuse
/// un `from_address` qui n'est pas le propriétaire, preuve valide ou non.
/// `/v1/nft/{id}` (propriétaire d'un token) devient une lecture d'opérateur.
#[tokio::test]
async fn nft_reads_need_the_owner_or_the_operator() -> anyhow::Result<()> {
    use pms_storage::NftStorage;
    let (app, state, keys) = engine(LaunchProfile::ClosedLoop).await?;
    let owner = Wallet::from_seed(&[7u8; 32], None).expect("wallet");
    let thief = Wallet::from_seed(&[9u8; 32], None).expect("wallet");
    let token = "ab".repeat(32);
    state.store.set_owner(&token, &owner.get_address("8e"))?; // état NFT de test

    let (st, body) = send(&app, "GET", &format!("/v1/nft/{token}"), Some(&keys.app), None, None, None).await;
    println!("GET /v1/nft/{{id}} (app key) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1040));
    let (st, body) = send(&app, "GET", &format!("/v1/nft/{token}"), Some(&keys.operator), None, None, None).await;
    println!("GET /v1/nft/{{id}} (operator) → {st} owner={}", body["owner"]);
    assert_eq!(body["owner"], json!(owner.get_address("8e")));

    // Le voleur prouve SA propre adresse, mais elle n'est pas propriétaire.
    let req = json!({
        "token_id": token,
        "from_address": thief.get_address("8e"),
        "to_address": thief.get_address("8e"),
        "new_owner_x25519_pubkey": "00".repeat(32),
    });
    let raw = req.to_string();
    let p = prove(&state, &thief, "POST", "/v1/nft/transfer/prepare", raw.as_bytes(), now());
    let (st, body) = send(&app, "POST", "/v1/nft/transfer/prepare", Some(&keys.app), None, Some(&p), Some(&req)).await;
    println!("POST nft/transfer/prepare (thief's own proof, not the owner) → {st} code={}", body["code"]);
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(1050), "refused by the handler's owner check");

    // Sans preuve : refusé par la garde.
    let (st, body) = send(&app, "POST", "/v1/nft/transfer/prepare", Some(&keys.app), None, None, Some(&req)).await;
    println!("POST nft/transfer/prepare (no proof) → {st} code={}", body["code"]);
    assert_eq!(body["code"], json!(1060));
    Ok(())
}
