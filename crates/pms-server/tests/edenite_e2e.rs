//! E2E du service de jeu `edenite-pms` (0.36.0 B1d) contre un VRAI moteur.
//!
//! Le moteur est la sandbox `closed_loop` in-process ; le service est le VRAI
//! binaire `edenite-pms` (processus séparé, Postgres réel), sans aucun code
//! partagé avec dag-pms. Le test joue le parcours d'un joueur :
//!
//! 1. `edenite-pms bootstrap` (token admin) : ledger `eden` créé avec la clé du
//!    service comme propriétaire, token `edenite` avec `max_supply`, clé API du
//!    service écrite en 0600, deux propositions de gouvernance en attente.
//! 2. La politique est appliquée par des propositions antidatées (raccourci de
//!    test du préavis de 15 jours, comme `closed_loop_profile`), + `ChainDay`.
//! 3. `edenite-pms serve` ; le client de jeu fait émettre des cubes (le moteur
//!    vérifie la signature d'émetteur du service), le joueur les brûle sur le
//!    moteur avec SA clé, le client déclare le bloc ; le worker règle le lot.
//! 4. Le solde EDN du joueur sur le moteur vaut EXACTEMENT le gain annoncé ;
//!    une seconde déclaration est refusée (3003). Budget du jour resserré sous
//!    le prochain gain : le service n'envoie AUCUN lot qui le dépasserait ; le
//!    budget relevé, les gains en attente sont réglés au centime près. La clé
//!    API du service n'ouvre rien hors de ses scopes.
//!
//! Prérequis (sinon le test échoue en le disant) :
//! - `EDENITE_PMS_BIN` : chemin du binaire `edenite-pms` construit ;
//! - `EDENITE_E2E_DATABASE_URL` : URL d'une base Postgres **vide**, propre à
//!   cette exécution.
//!
//! Une commande fait tout (build, Postgres Docker, base neuve, ce test) :
//! `../edenite-pms/scripts/e2e.sh` (depuis `dag-pms`).

mod sandbox;
use sandbox::*;

use anyhow::{Context, Result};
use pms_config::{ConfigUpdate, Feature};
use pms_types::PlainPayload;
use pms_wallet::Wallet;
use reqwest::StatusCode;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use std::time::Duration;
use tokio::time::sleep;

/// Fichier de config de ce binaire (git-ignoré).
const CONFIG_FILE: &str = "etc/config/config.edenite-e2e-sandbox.toml";

const LAUNCH_TOML: &str = r#"[launch]
profile = "closed_loop"
genesis_supply = "1000000"

[launch.limits]
max_native_per_transfer = "10000"
max_transfers_per_day = 100
"#;

/// Clé de service fixe (test seulement).
const SERVICE_KEY_HEX: &str = "6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a6a";
const GAME_TOKEN: &str = "e2e-game-token-0123456789-0123456789-xyz";
const SERVICE_ADMIN_TOKEN: &str = "e2e-admin-token-0123456789-0123456789-xyz";

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap_or_else(|_| panic!("decimal: {s:?}"))
}

fn env_or_fail(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("{name} is not set — this e2e needs the real edenite-pms binary and a Postgres (see the module doc)")
    })
}


fn policy(service_pk: &str, daily_budget: &str) -> ConfigUpdate {
    ConfigUpdate::SetGamePolicy {
        asset_id: "edenite".into(),
        policy: Some(pms_config::GamePolicy {
            service_keys: [service_pk.to_string()].into_iter().collect(),
            daily_budget: daily_budget.into(),
            max_per_output: "1".into(),
            max_outputs_per_batch: 10,
            max_per_wallet_per_day: "1".into(),
        }),
    }
}

/// Un resserrage (budget plus bas) s'applique tout de suite : `ConfigUpdate`
/// brut sur le DAG d'`eden`.
async fn tighten_on_eden(sb: &Sandbox, update: ConfigUpdate) -> Result<()> {
    let (st, r) = submit_raw_plain_on(sb, Some("eden"), PlainPayload::ConfigUpdate(update)).await?;
    anyhow::ensure!(st.is_success(), "tightening: {st} {r}");
    Ok(())
}

struct Child(tokio::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

struct Edenite {
    url: String,
    http: reqwest::Client,
    _child: Child,
}

impl Edenite {
    async fn call(&self, method: reqwest::Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut rb = self.http.request(method, format!("{}{}", self.url, path)).bearer_auth(token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.expect("edenite-pms request");
        let st = r.status();
        (st, r.json().await.unwrap_or(Value::Null))
    }
}

/// Crée une clé API par la vraie route admin et rend la clé en clair.
async fn create_api_key(sb: &Sandbox, body: Value) -> Result<String> {
    let (st, resp) = sb.admin_post("/admin/api-keys", body).await;
    anyhow::ensure!(st == StatusCode::CREATED, "api key: {st} {resp}");
    Ok(resp["key"].as_str().context("key")?.to_string())
}

async fn asset_balance(sb: &Sandbox, addr: &str) -> Result<Decimal> {
    sb.get_asset_balance("eden", addr, Some("edenite")).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn the_game_service_pays_burned_cubes_through_the_real_engine() -> Result<()> {
    let bin = env_or_fail("EDENITE_PMS_BIN");
    let db_url = env_or_fail("EDENITE_E2E_DATABASE_URL");
    let mut sb = boot_sandbox_with(SandboxOptions {
        launch_toml: Some(LAUNCH_TOML.to_string()),
        config_file: Some(CONFIG_FILE),
        p2p_allowed_node_keys: None,
        treasury_is_admin: true,
        ..Default::default()
    })
    .await?;
    let tmp = tempfile::tempdir()?;
    let key_file = tmp.path().join("service.key");
    std::fs::write(&key_file, SERVICE_KEY_HEX)?;
    let service = Wallet::from_hex(SERVICE_KEY_HEX).map_err(anyhow::Error::msg).context("service wallet")?;
    let service_pk = service.public_key_hex.clone();

    // ── 1. Amorçage par le vrai binaire ──────────────────────────────────
    let boot_toml = tmp.path().join("bootstrap.toml");
    std::fs::write(
        &boot_toml,
        format!(
            r#"engine_base_url = "{}"
ledger_network_id = "eden-net"
ledger_prefix = "eden"
[token]
max_supply = "1000000"
[policy]
daily_budget = "100"
max_per_output = "30"
max_outputs_per_batch = 50
max_per_wallet_per_day = "40"
"#,
            sb.base_url
        ),
    )?;
    let api_key_file = tmp.path().join("engine-api-key");
    let bootstrap = |out: std::path::PathBuf| {
        tokio::process::Command::new(&bin)
            .args(["bootstrap", "--file"])
            .arg(&boot_toml)
            .arg("--api-key-out")
            .arg(out)
            .env("EDENITE_SERVICE_KEY_FILE", &key_file)
            .env("EDENITE_ENGINE_ADMIN_TOKEN", &sb.admin_token)
            .output()
    };
    let out = bootstrap(api_key_file.clone()).await?;
    println!("[bootstrap] status={} stdout={}", out.status, String::from_utf8_lossy(&out.stdout));
    anyhow::ensure!(out.status.success(), "bootstrap failed: {}", String::from_utf8_lossy(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["service_pubkey"], service_pk);
    assert_eq!(report["service_address"], service.get_address("8e"), "same address derivation as pms-wallet");
    assert_eq!(report["ledger"], "created");
    assert_eq!(report["token"], "created");
    assert_eq!(report["proposals"].as_array().map(Vec::len), Some(2));
    let (_, ledgers) = sb.admin_get("/admin/ledgers").await;
    let eden = ledgers["ledgers"].as_array().unwrap().iter().find(|l| l["id"] == "eden").cloned().unwrap();
    println!("[bootstrap] eden = {eden}");
    assert_eq!(eden["owner_pubkey"], service_pk);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&api_key_file)?.permissions().mode() & 0o777, 0o600);
    }
    // Rejouer l'amorçage ne prend rien à personne et ne recrée rien.
    let again = bootstrap(tmp.path().join("engine-api-key-2")).await?;
    let again: Value = serde_json::from_slice(&again.stdout)?;
    println!("[bootstrap again] ledger={} token={}", again["ledger"], again["token"]);
    assert_eq!((again["ledger"].as_str(), again["token"].as_str()), (Some("already_owned"), Some("exists")));

    // ── 2. Politique appliquée (préavis antidaté) + jour du DAG ──────────
    // Des clés API existent désormais : les blocs bruts portent une clé d'opérateur.
    let operator_key = create_api_key(&sb, json!({ "label": "e2e-operator", "scopes": ["*"] })).await?;
    sb.use_api_key(&operator_key)?;
    govern_on(&sb, "eden", "e2e-switch", ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true }).await?;
    govern_on(&sb, "eden", "e2e-policy-1", policy(&service_pk, "100")).await?;
    let today = pms_config::utc_day(pms_utils::ts_ms());
    let (st, r) = submit_raw_plain_on(&sb, Some("eden"), PlainPayload::ChainDay { day: today }).await?;
    anyhow::ensure!(st.is_success(), "chain day: {st} {r}");

    // ── 3. Le service ─────────────────────────────────────────────────────
    let cfg = tmp.path().join("edenite.toml");
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    std::fs::write(
        &cfg,
        format!(
            r#"[server]
bind_addr = "127.0.0.1:{port}"
[engine]
base_url = "{}"
network_id = "{}"
[settlement]
interval_secs = 3600
"#,
            sb.base_url, sb.network_id
        ),
    )?;
    let child = tokio::process::Command::new(&bin)
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("EDENITE_SERVICE_KEY_FILE", &key_file)
        .env("EDENITE_ENGINE_API_KEY_FILE", &api_key_file)
        .env("EDENITE_GAME_TOKEN", GAME_TOKEN)
        .env("EDENITE_ADMIN_TOKEN", SERVICE_ADMIN_TOKEN)
        .env("EDENITE_DATABASE_URL", &db_url)
        .env("RUST_LOG", "edenite_pms=info,settlement=info")
        .kill_on_drop(true)
        .spawn()?;
    let edn = Edenite { url: format!("http://127.0.0.1:{port}"), http: reqwest::Client::new(), _child: Child(child) };
    let mut ready = false;
    for _ in 0..100 {
        if let Ok(r) = edn.http.get(format!("{}/healthz", edn.url)).send().await {
            if r.status().is_success() {
                ready = true;
                break;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    anyhow::ensure!(ready, "edenite-pms did not become healthy");

    // ── 4. Le parcours du joueur ─────────────────────────────────────────
    let alice = Wallet::generate();
    let addr = alice.get_address("8e");
    let (st, minted) = edn
        .call(reqwest::Method::POST, &format!("/v1/players/{addr}/cubes"), GAME_TOKEN, Some(json!({ "count": 3 })))
        .await;
    println!("[mint] {st} {minted}");
    assert_eq!(st, StatusCode::CREATED, "{minted}");
    assert_eq!(minted["failed"], 0, "the engine accepted every issuer signature");
    let cubes: Vec<String> = minted["minted"].as_array().unwrap().iter().map(|c| c["token_id"].as_str().unwrap().to_string()).collect();
    let owed: Decimal = minted["minted"].as_array().unwrap().iter().map(|c| d(c["reward"].as_str().unwrap())).sum();
    for t in &cubes {
        let (st, nft) = sb.admin_get(&format!("/l/eden/v1/nft/{t}")).await;
        println!("[engine] nft {}… → {st} owner={}", &t[..12], nft["owner"]);
        assert_eq!(nft["owner"], addr, "the cube belongs to the player on the engine");
    }

    // Le joueur brûle avec SA clé, sur le moteur (clé API du client de jeu).
    let client_key = create_api_key(&sb, json!({ "label": "game-client", "scopes": ["nft"] })).await?;
    let burn_on_engine = |key: String, ids: Vec<String>| {
        sb.client
            .post(format!("{}/l/eden/v1/nft/burn-batch-simple", sb.base_url))
            .header("X-API-Key", key)
            .json(&json!({ "private_key_b64": alice.private_key_b64, "token_ids": ids }))
            .send()
    };
    let burn = burn_on_engine(client_key.clone(), cubes.clone()).await?;
    let burn_st = burn.status();
    let burn: Value = burn.json().await?;
    println!("[burn] {burn_st} {burn}");
    assert!(burn_st.is_success(), "{burn}");
    let burn_block = burn["block_id"].as_str().unwrap().to_string();

    let (st, claim) = edn
        .call(reqwest::Method::POST, &format!("/v1/players/{addr}/burns"), GAME_TOKEN, Some(json!({ "block_id": burn_block })))
        .await;
    println!("[claim] {st} {claim}");
    assert_eq!(st, StatusCode::CREATED, "{claim}");
    assert_eq!(d(claim["credited"].as_str().unwrap()), owed);
    let (st, again) = edn
        .call(reqwest::Method::POST, &format!("/v1/players/{addr}/burns"), GAME_TOKEN, Some(json!({ "block_id": burn_block })))
        .await;
    println!("[claim again] {st} {again}");
    assert_eq!((st, again["code"].as_i64()), (StatusCode::CONFLICT, Some(3003)));

    let before = asset_balance(&sb, &addr).await?;
    let (st, tick) = edn.call(reqwest::Method::POST, "/admin/settle", SERVICE_ADMIN_TOKEN, Some(json!({}))).await;
    println!("[settle] {st} {tick}");
    assert!(tick["outcome"].as_str().unwrap_or("").starts_with("Settled"), "{tick}");
    sleep(Duration::from_millis(300)).await;
    let after = asset_balance(&sb, &addr).await?;
    println!("[engine] alice EDN {before} → {after} (owed {owed})");
    assert_eq!(after - before, owed, "the player receives exactly the announced gain");
    let items = sb.activity_items_on("eden", &addr).await?;
    let rewards: Vec<(String, String, Decimal)> = items
        .iter()
        .filter(|i| i["activity_type"] == "game_reward")
        .map(|i| (i["direction"].as_str().unwrap_or("").into(), i["asset_id"].as_str().unwrap_or("").into(), d(i["amount"].as_str().unwrap_or("0"))))
        .collect();
    println!("[engine] alice game rewards = {rewards:?}");
    assert_eq!(rewards, vec![("in".to_string(), "edenite".to_string(), owed)]);

    // ── 5. Au-delà du budget du jour : le vrai 5041 ─────────────────────
    let (_, budget) = sb.admin_get(&format!("/l/eden/v1/game/budget?asset_id=edenite")).await;
    let emitted = d(budget["emitted"].as_str().unwrap());
    println!("[budget] {budget}");
    assert_eq!(emitted, owed);
    // Budget du jour = déjà émis + 1 unité : le lot suivant ne passe pas.
    tighten_on_eden(&sb, policy(&service_pk, &(emitted + d("0.00000001")).to_string())).await?;
    let (_, minted) = edn
        .call(reqwest::Method::POST, &format!("/v1/players/{addr}/cubes"), GAME_TOKEN, Some(json!({ "count": 2 })))
        .await;
    let cubes2: Vec<String> = minted["minted"].as_array().unwrap().iter().map(|c| c["token_id"].as_str().unwrap().to_string()).collect();
    let burn2: Value = burn_on_engine(client_key.clone(), cubes2).await?.json().await?;
    let (st, _) = edn
        .call(reqwest::Method::POST, &format!("/v1/players/{addr}/burns"), GAME_TOKEN, Some(json!({ "block_id": burn2["block_id"] })))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    // Le service relit le reste du budget avant de composer : il n'envoie
    // aucun lot qui le dépasserait (pas de 5041 provoqué), les gains attendent.
    let (_, tick) = edn.call(reqwest::Method::POST, "/admin/settle", SERVICE_ADMIN_TOKEN, Some(json!({}))).await;
    println!("[settle over budget] {tick}");
    assert_eq!(tick["outcome"], "Idle(\"nothing to settle\")", "{tick}");
    assert_eq!(asset_balance(&sb, &addr).await?, after, "nothing more was paid");
    let (_, player) = edn.call(reqwest::Method::GET, &format!("/v1/players/{addr}"), GAME_TOKEN, None).await;
    println!("[player] {player}");
    assert_eq!(d(player["settled"].as_str().unwrap()), owed);
    let waiting = d(player["pending"].as_str().unwrap());
    assert!(waiting > Decimal::ZERO);
    let (_, batches) = edn.call(reqwest::Method::GET, "/admin/batches", SERVICE_ADMIN_TOKEN, None).await;
    let states: Vec<&str> = batches["batches"].as_array().unwrap().iter().filter_map(|b| b["state"].as_str()).collect();
    println!("[batches] {states:?}");
    assert_eq!(states, vec!["settled"], "no batch was sent beyond the budget");

    // Budget relevé (desserrage, préavis antidaté) : les gains en attente
    // sont réglés au centime près.
    govern_on(&sb, "eden", "e2e-policy-3", policy(&service_pk, "100")).await?;
    let (_, tick) = edn.call(reqwest::Method::POST, "/admin/settle", SERVICE_ADMIN_TOKEN, Some(json!({}))).await;
    println!("[settle after raise] {tick}");
    assert!(tick["outcome"].as_str().unwrap_or("").starts_with("Settled"), "{tick}");
    sleep(Duration::from_millis(300)).await;
    let last = asset_balance(&sb, &addr).await?;
    println!("[engine] alice EDN {after} → {last} (waiting {waiting})");
    assert_eq!(last - after, waiting);

    // La clé API du service n'ouvre rien d'autre que ses scopes.
    let svc_key = std::fs::read_to_string(&api_key_file)?;
    let r = burn_on_engine(svc_key.trim().to_string(), vec!["00".into()]).await?;
    println!("[scope] service key on burn-batch-simple → {}", r.status());
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // ── 6. Le VRAI simulateur joue par le service (0.36.0 B1e) ───────────
    // Ses agents font émettre leurs cubes par le service, les brûlent sur le
    // moteur avec leur clé et déclarent les blocs ; le service règle.
    // Preuve : ce que le moteur a émis pour le jeu augmente EXACTEMENT de la
    // somme des gains que le simulateur a vu créditer.
    let sim_bin = env_or_fail("PMS_SIMULATOR_BIN");
    let sim_key = create_api_key(&sb, json!({ "label": "simulator" })).await?;
    use base64::Engine as _;
    let funder_hex = hex::encode(
        base64::engine::general_purpose::STANDARD.decode(&sb.admin_wallet.private_key_b64)?,
    );
    let sim_cfg = tmp.path().join("simulator.toml");
    std::fs::write(
        &sim_cfg,
        format!(
            r#"[server]
url = "{url}"
admin_token = "{admin}"
api_key = "{key}"
[simulation]
duration_secs = 25
base_tick_ms = 1000
faucet_amount = "2"
[simulation.game]
ledger_id = "eden"
service_url = "{svc}"
service_token = "env:EDENITE_GAME_TOKEN"
[coordinator]
private_key_hex = "{funder}"
address = "{funder_addr}"
[tui]
enabled = false
refresh_ms = 250
[web]
enabled = false
port = 0
[[agents]]
count = 2
interval_ms = 1000
name_prefix = "player"
[agents.behavior]
type = "random"
min_amount = 0.01
max_amount = 0.01
send_probability = 0.0
[agents.game]
enabled = true
cubes_per_agent = 3
cubes_remint_min = 2
cubes_remint_max = 2
burn_cooldown_ticks = 2
"#,
            url = sb.base_url,
            admin = sb.admin_token,
            key = sim_key,
            svc = edn.url,
            funder = funder_hex,
            funder_addr = sb.admin_addr,
        ),
    )?;
    let (_, b0) = sb.admin_get("/l/eden/v1/game/budget?asset_id=edenite").await;
    let emitted_before = d(b0["emitted"].as_str().unwrap());
    let out = tokio::process::Command::new(&sim_bin)
        .args(["--config"])
        .arg(&sim_cfg)
        .env("EDENITE_GAME_TOKEN", GAME_TOKEN)
        .env("RUST_LOG", "pms_simulator=info")
        .kill_on_drop(true)
        .output()
        .await?;
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let declared: Vec<Decimal> = log
        .lines()
        .filter(|l| l.contains("declared:") && l.contains("credited"))
        .filter_map(|l| {
            let after = l.split("credited ").nth(1)?;
            let amount = after.split_whitespace().next()?.trim_matches('"');
            Decimal::from_str(amount).ok()
        })
        .collect();
    let burns = log.lines().filter(|l| l.contains("Batch burned")).count();
    println!(
        "[simulator] exit={:?} burns={burns} declared={} credited={:?}",
        out.status.code(),
        declared.len(),
        declared
    );
    for l in log
        .lines()
        .filter(|l| l.contains("ame service") || l.contains("declar") || l.contains("Batch burned") || l.contains("WARN"))
        .take(16)
    {
        println!("   | {l}");
    }
    assert!(out.status.success(), "the simulator exits cleanly:\n{log}");
    assert!(burns >= 2, "each player burned its cubes at least once");
    assert!(!declared.is_empty(), "the simulator declared its burns to the service");
    let credited: Decimal = declared.iter().copied().sum();

    let (st, tick) = edn.call(reqwest::Method::POST, "/admin/settle", SERVICE_ADMIN_TOKEN, Some(json!({}))).await;
    println!("[settle simulator gains] {st} {tick}");
    assert!(tick["outcome"].as_str().unwrap_or("").starts_with("Settled"), "{tick}");
    sleep(Duration::from_millis(300)).await;
    let (_, b1) = sb.admin_get("/l/eden/v1/game/budget?asset_id=edenite").await;
    let emitted_after = d(b1["emitted"].as_str().unwrap());
    println!("[engine] game emission {emitted_before} → {emitted_after} (simulator saw {credited} credited)");
    assert_eq!(emitted_after - emitted_before, credited, "the engine paid exactly what the simulator was credited");
    Ok(())
}
