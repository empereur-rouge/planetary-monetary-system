//! Matrice de bout en bout du profil `closed_loop` (0.35.0 phase A8).
//!
//! Chaque test démarre un moteur complet (sandbox partagée, `tests/sandbox`)
//! avec le TOML d'un réseau qui se lance fermé :
//!
//! ```toml
//! [launch]
//! profile = "closed_loop"
//! genesis_supply = "1000000"
//! [launch.limits]
//! max_native_per_transfer = "10000"
//! max_transfers_per_day = 100
//! ```
//!
//! La vraie garde de démarrage (`enforce_launch_profile`, comme `serve_api`)
//! écrit l'entrée en boucle, la genèse et les limites au DAG ; aucun test ne
//! passe par le faucet ni par un profil `open`. Les tests suivent le tableau de
//! `docs/CLOSED_LOOP.md` :
//!
//! | Test | Ce qu'il prouve |
//! |---|---|
//! | `boot_writes_the_profile_once_and_a_file_cannot_undo_it` | profil, genèse, limites au DAG ; un TOML divergent fait refuser le démarrage ; un redémarrage ne réécrit rien |
//! | `every_forbidden_path_is_refused_and_moves_nothing` | items 1–8 : on-ramp, faucet, mints hors budget, interrupteurs interdits, sortie du profil, marché fongible, bridge externe — code exact ET état inchangé |
//! | `reads_and_peers_are_gated` | item 9 : lectures publiques / clé / `ledger_read` / preuve du propriétaire, P2P par liste d'autorisation |
//! | `transfer_limits_hold_end_to_end` | item 10 : plafond, compte du jour, délai d'adresse neuve, relèvement temporisé |
//! | `the_network_keeps_working_under_closed_loop` | ce qui reste allumé : transferts, frais brûlés et recyclés, budget, tokens, SFT, marché à royalty, NFT, gel / saisie / inversion, ledger custom né fermé, gouvernance, cession de ledger |
//! | `the_internal_bridge_moves_value_without_loss` | bridge main → eden : `amount + fee` exactement, rendu de monnaie validé au consensus, mint en attente livré une fois par `/admin/bridge/retry` |
//! | `a_game_service_settles_its_gains_within_the_budget` | règlement de jeu (B1) par le chemin HTTP réel : clé `/v1/game`, prepare → signature → settle, rejeu `3050`, plafond `5042`, budget `5041`, scope de la clé |
//! | `a_custom_ledger_is_governed_on_its_own_dag` | gouvernance d'un ledger custom (B1d) : `/l/eden/admin/governance/*` forge sur le DAG d'`eden`, préavis exigé (`3071`), application automatique par la tâche, config de `main` intacte |
//! | `closed_loop_survives_a_coordinator_key_rotation` | rotation de la clé Coordinator : l'autorité passe, le profil reste |
//!
//! Run : `cargo test --release -p pms-server --test closed_loop_profile -- --ignored --test-threads=2 --nocapture`

mod sandbox;
use sandbox::*;

use anyhow::{Context, Result};
use pms_config::{ConfigUpdate, DAY_MS, Feature, GovernanceTier, LaunchProfile};
use pms_network::messages::NetMsg;
use pms_storage::{ClosedLoopSupplyStorage, ConfigStorage};
use pms_testkit::{RawPeer, peer_hello, sign_tx_inputs, signed_transfer};
use pms_types::{
    MintClaim, OutputId, PlainPayload, Transaction, TxInput, TxOutput,
};
use pms_wallet::{SignerBackend, Wallet};
use reqwest::StatusCode;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use std::time::Duration;
use tokio::time::sleep;

// ═══════════════════════════════════════════════════════════════════════════
// Démarrage `closed_loop`
// ═══════════════════════════════════════════════════════════════════════════

/// Fichier de config de ce binaire (git-ignoré). Tous les tests du binaire
/// écrivent le même contenu : `PMS_CONFIG` est une variable de processus.
const CONFIG_FILE: &str = "etc/config/config.closed-loop-sandbox.toml";
const GENESIS: &str = "1000000";

const LAUNCH_TOML: &str = r#"[launch]
profile = "closed_loop"
genesis_supply = "1000000"

[launch.limits]
max_native_per_transfer = "10000"
max_transfers_per_day = 100
"#;

/// Démarre un réseau neuf déclaré `closed_loop`. La trésorerie (qui reçoit la
/// genèse) est le wallet de l'opérateur de la sandbox. `p2p` : démarre aussi le
/// P2P avec ces clés de nœud autorisées.
async fn boot_closed_loop(p2p: Option<Vec<String>>) -> Result<Sandbox> {
    boot_sandbox_with(SandboxOptions {
        launch_toml: Some(LAUNCH_TOML.to_string()),
        config_file: Some(CONFIG_FILE),
        p2p_allowed_node_keys: p2p,
        treasury_is_admin: true,
        ..Default::default()
    })
    .await
}

// ═══════════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════════

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap_or_else(|_| panic!("decimal: {s:?}"))
}

fn code(body: &Value) -> i64 {
    body["code"].as_i64().unwrap_or(-1)
}

/// Période d'émission courante (couloir par défaut : 1 jour).
fn epoch_today() -> u64 {
    pms_utils::ts_ms() / DAY_MS
}

/// Corps JSON d'un `ConfigUpdate`, sérialisé depuis le VRAI enum (pas de
/// forme recopiée à la main).
fn update_json(update: &ConfigUpdate) -> Value {
    serde_json::to_value(update).expect("ConfigUpdate serializes")
}

/// `GET /v1/config` au token opérateur (clé requise sous `closed_loop`).
async fn config(sb: &Sandbox) -> Value {
    sb.admin_get("/v1/config").await.1
}

async fn launch_profile(sb: &Sandbox) -> String {
    config(sb).await["launch_profile"].as_str().unwrap_or("?").to_string()
}

/// Interrupteurs allumés (doit rester vide pour les interrupteurs interdits).
async fn forbidden_switches_on(sb: &Sandbox) -> Vec<&'static str> {
    let cfg = config(sb).await;
    Feature::ALL
        .into_iter()
        .filter(|f| f.forbidden_by_closed_loop())
        .filter(|f| cfg["features"][f.as_str()] != json!(false))
        .map(Feature::as_str)
        .collect()
}

/// Wallet neuf crédité de `amount` PMS par l'opérateur (trésorerie, exemptée
/// des limites), par `send-simple`.
async fn funded_wallet(sb: &Sandbox, amount: &str) -> Result<Wallet> {
    let w = Wallet::generate();
    sb.send_simple(None, &sb.admin_wallet.private_key_b64, &w.get_address("8e"), amount)
        .await
        .with_context(|| format!("fund a wallet with {amount}"))?;
    Ok(w)
}

/// Premier UTXO de PMS natif de `addr` qui satisfait `pred`.
async fn native_utxo(
    sb: &Sandbox,
    addr: &str,
    pred: impl Fn(&OutputId) -> bool,
) -> Result<(OutputId, Decimal)> {
    sb.get_utxo_refs("main", addr)
        .await?
        .into_iter()
        .find(|(o, a, _)| a.is_none() && pred(o))
        .map(|(o, _, v)| (o, v))
        .with_context(|| format!("a native UTXO of {addr}"))
}

/// Préavis d'une proposition (`enact_after_ms − announced_at_ms`).
fn notice_ms(body: &Value) -> u64 {
    let field = |k: &str| body[k].as_u64().unwrap_or_else(|| panic!("{k} in {body}"));
    field("enact_after_ms")
        .checked_sub(field("announced_at_ms"))
        .unwrap_or_else(|| panic!("enact_after before announced_at: {body}"))
}

/// `send-simple` brut : `(statut, corps)` sans exiger le succès.
async fn try_send(
    sb: &Sandbox,
    ledger: Option<&str>,
    from: &Wallet,
    to: &str,
    amount: &str,
    asset_id: Option<&str>,
) -> (StatusCode, Value) {
    let mut body = json!({ "private_key_b64": from.private_key_b64, "to": to, "amount": amount });
    if let Some(a) = asset_id {
        body["asset_id"] = json!(a);
    }
    sb.post(ledger, "/v1/wallet/send-simple", body).await
}

/// Crée une clé API avec `scopes` ; renvoie la clé.
async fn api_key(sb: &Sandbox, label: &str, scopes: &[&str]) -> Result<String> {
    sb.create_api_key(label, scopes).await
}

/// GET avec une clé API (et, en option, une preuve du propriétaire).
async fn key_get(
    sb: &Sandbox,
    path: &str,
    key: Option<&str>,
    proof: Option<&OwnerProof>,
) -> (StatusCode, Value) {
    let mut rb = sb.client.get(format!("{}{}", sb.base_url, path));
    if let Some(k) = key {
        rb = rb.header("X-API-Key", k);
    }
    if let Some(p) = proof {
        rb = p.apply(rb);
    }
    let resp = rb.send().await.expect("GET");
    let st = resp.status();
    (st, resp.json().await.unwrap_or(json!({})))
}

fn mint_payload(to: &str, amount: &str, claim: Option<MintClaim>) -> PlainPayload {
    PlainPayload::Mint {
        outputs: vec![TxOutput::new(to.to_string(), amount.to_string(), None)],
        claim,
    }
}

/// État `closed_loop` du consensus du main : `(issued_cap, genesis_done)`.
fn closed_loop_state(sb: &Sandbox) -> Result<(Option<Decimal>, bool)> {
    let st = sb.state.store.closed_loop_supply()?;
    Ok((st.issued_cap, st.genesis_done))
}

/// Invariant de `docs/CLOSED_LOOP.md` (« Supply has a ceiling ») :
/// supply native ≤ plafond du consensus.
async fn assert_supply_under_cap(sb: &Sandbox, label: &str) -> Result<Decimal> {
    let supply = native_supply(sb).await?;
    let (cap, _) = closed_loop_state(sb)?;
    let cap = cap.context("issued_cap initialised at genesis")?;
    println!("[{label}] native supply = {supply} ≤ issued_cap = {cap}");
    assert!(supply <= cap, "{label}: supply {supply} above the cap {cap}");
    Ok(supply)
}

/// Gouvernance : nombre d'entrées de l'historique public.
async fn governance_history(sb: &Sandbox) -> Vec<Value> {
    sb.public_get("/v1/governance/history").await.1["history"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. Démarrage : le profil vit dans le DAG, un fichier ne le défait pas
// ═══════════════════════════════════════════════════════════════════════════

/// Un réseau neuf déclaré `closed_loop` :
/// - entre en boucle par un bloc de gouvernance public, avec sa genèse ;
/// - minte la genèse UNE fois, à la trésorerie ;
/// - écrit `[launch.limits]` au DAG, adresses de l'opérateur exemptées ;
/// - aucun interrupteur interdit n'est allumé.
///
/// Puis, au « redémarrage » (même vérification que `bin/main.rs` et
/// `serve_api`) : un TOML `open`, un interrupteur interdit attendu allumé, une
/// autre genèse ou des limites plus lâches font REFUSER le démarrage ; le TOML
/// conforme ne forge rien de plus.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn boot_writes_the_profile_once_and_a_file_cannot_undo_it() -> Result<()> {
    use pms_config::check_launch_expectations;
    let sb = boot_closed_loop(None).await?;

    let cfg = config(&sb).await;
    println!(
        "[config] launch_profile={} features={} transfer_limits={}",
        cfg["launch_profile"], cfg["features"], cfg["transfer_limits"]
    );
    assert_eq!(cfg["launch_profile"], json!("closed_loop"));
    assert!(forbidden_switches_on(&sb).await.is_empty(), "no forbidden switch is on");
    assert_eq!(cfg["transfer_limits"]["max_native_per_transfer"], json!("10000"));
    assert_eq!(cfg["transfer_limits"]["max_transfers_per_day"], json!(100));
    let exempt = cfg["transfer_limits"]["exempt"].as_array().cloned().unwrap_or_default();
    assert!(
        exempt.contains(&json!(sb.admin_addr)),
        "the operator's own address is exempt: {exempt:?}"
    );

    // ── historique public : entrée en boucle (avec genèse) + limites ──
    let history = governance_history(&sb).await;
    for h in &history {
        println!("[history] {} {} {}", h["status"], h["tier"], h["update"]);
    }
    let entered = history.iter().find(|h| h["update"]["SetLaunchProfile"].is_object());
    let entered = entered.context("SetLaunchProfile in the public history")?;
    assert_eq!(entered["update"]["SetLaunchProfile"]["profile"], json!("closed_loop"));
    assert_eq!(entered["update"]["SetLaunchProfile"]["genesis_supply"], json!(GENESIS));
    assert_eq!(entered["status"], json!("enacted"));
    assert_eq!(entered["tier"], json!("constitution"));
    let limits = history.iter().find(|h| h["update"]["SetTransferLimits"].is_object());
    assert_eq!(limits.context("SetTransferLimits in the history")?["status"], json!("enacted"));

    // ── genèse : une fois, exactement, à la trésorerie ──
    let supply = native_supply(&sb).await?;
    let treasury = sb.get_balance("main", &sb.admin_addr).await?;
    let (cap, genesis_done) = closed_loop_state(&sb)?;
    println!("[genesis] supply={supply} treasury={treasury} cap={cap:?} genesis_done={genesis_done}");
    assert_eq!(supply, d(GENESIS));
    assert_eq!(treasury, d(GENESIS));
    assert_eq!(cap, Some(d(GENESIS)));
    assert!(genesis_done);

    // ── redémarrage : le TOML ne peut pas défaire le DAG ──
    let dag = sb.state.store.get_runtime_config()?;
    let conforming = (*sb.state.settings).clone();
    println!("[restart] same TOML → {:?}", check_launch_expectations(&conforming, &dag));
    assert_eq!(
        check_launch_expectations(&conforming, &dag),
        Ok(pms_config::LaunchBootAction::Conforming)
    );

    let mut open = conforming.clone();
    open.launch.profile = Some(LaunchProfile::Open);
    let r = check_launch_expectations(&open, &dag);
    println!("[restart] TOML profile=open → {r:?}");
    assert!(r.as_ref().is_err_and(|e| e.contains("closed_loop")), "{r:?}");

    let mut onramp = conforming.clone();
    onramp.features.insert(Feature::FiatOnramp, true);
    let r = check_launch_expectations(&onramp, &dag);
    println!("[restart] TOML [features] fiat_onramp=true → {r:?}");
    assert!(r.as_ref().is_err_and(|e| e.contains("fiat_onramp")), "{r:?}");

    let mut genesis = conforming.clone();
    genesis.launch.genesis_supply = Some("2000000".into());
    let r = check_launch_expectations(&genesis, &dag);
    println!("[restart] TOML genesis_supply=2000000 → {r:?}");
    assert!(r.is_err(), "another genesis is refused");

    let mut looser = conforming.clone();
    if let Some(l) = looser.launch.limits.as_mut() {
        l.max_native_per_transfer = Some("20000".into());
    }
    let r = check_launch_expectations(&looser, &dag);
    println!("[restart] TOML max_native_per_transfer=20000 → {r:?}");
    assert!(r.is_err(), "looser limits in the file are refused");

    // Le vrai garde, rejoué avec le TOML conforme : rien de neuf n'est forgé.
    pms_server::api::launch_guard::enforce_launch_profile(&sb.state, &conforming).await?;
    sleep(Duration::from_millis(300)).await;
    let again = governance_history(&sb).await;
    let supply_again = native_supply(&sb).await?;
    println!("[restart] guard replayed → history {} → {} entries, supply {supply_again}", history.len(), again.len());
    assert_eq!(again.len(), history.len(), "no second adoption");
    assert_eq!(supply_again, d(GENESIS), "no second genesis");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Items 1–8 : chaque chemin interdit est refusé et ne bouge rien
// ═══════════════════════════════════════════════════════════════════════════

/// Chaque ligne « What the engine refuses » de `docs/CLOSED_LOOP.md`, par la
/// route HTTP ET par le bloc brut signé Coordinator (`/submit/block`, le chemin
/// du P2P), avec le code exact et l'état inchangé.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn every_forbidden_path_is_refused_and_moves_nothing() -> Result<()> {
    let sb = boot_closed_loop(None).await?;
    let seller = funded_wallet(&sb, "1000").await?;
    let buyer = funded_wallet(&sb, "1000").await?;
    let (seller_addr, buyer_addr) = (seller.get_address("8e"), buyer.get_address("8e"));
    let (st, b) = sb
        .admin_post(
            "/admin/tokens/create",
            json!({ "asset_id": "gold", "symbol": "GOLD", "name": "Gold", "decimals": 8, "max_supply": "1000000" }),
        )
        .await;
    anyhow::ensure!(st.is_success(), "token create: {st} {b}");
    let (st, b) = sb
        .admin_post("/admin/tokens/mint", json!({ "asset_id": "gold", "to": seller_addr, "amount": "100" }))
        .await;
    anyhow::ensure!(st.is_success(), "token mint: {st} {b}");
    sleep(Duration::from_millis(300)).await;
    let supply_before = assert_supply_under_cap(&sb, "setup").await?;
    let buyer_before = sb.get_balance("main", &buyer_addr).await?;

    // ── 1. on-ramp : route 3073, voie OnRamp refusée au consensus ──
    let (st, body) = sb
        .admin_post("/admin/onramp", json!({ "to": buyer_addr, "amount": "500", "payment_ref": "stripe_pi_123" }))
        .await;
    println!("[1 on-ramp] POST /admin/onramp → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(code(&body), 3073);
    let (st, reason) =
        submit_raw_plain(&sb, mint_payload(&buyer_addr, "500", Some(MintClaim::OnRamp { epoch: epoch_today() })))
            .await?;
    println!("[1 on-ramp] raw Mint(OnRamp) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("fiat on-ramp mints are forbidden"), "{reason}");

    // ── 3. faucet : 3075, voie Faucet refusée ──
    let (st, body) = sb.admin_post("/admin/faucet", json!({ "to": buyer_addr, "amount": "5" })).await;
    println!("[3 faucet] POST /admin/faucet → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(code(&body), 3075);
    let (st, reason) = submit_raw_plain(&sb, mint_payload(&buyer_addr, "5", Some(MintClaim::Faucet))).await?;
    println!("[3 faucet] raw Mint(Faucet) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("faucet mints are not allowed"), "{reason}");

    // ── 4. mints hors budget, même signés Coordinator ──
    let (st, reason) = submit_raw_plain(&sb, mint_payload(&buyer_addr, "5", None)).await?;
    println!("[4 mint] raw Mint (no claim) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("must declare its emission claim"), "{reason}");

    let (st, reason) = submit_raw_plain(&sb, mint_payload(&sb.admin_addr, GENESIS, Some(MintClaim::Genesis))).await?;
    println!("[4 mint] raw second Genesis → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("the genesis allocation already happened"), "{reason}");

    let (st, reason) = submit_raw_plain(
        &sb,
        mint_payload(&buyer_addr, "1000000", Some(MintClaim::Baseline { epoch: epoch_today() })),
    )
    .await?;
    println!("[4 mint] raw Mint(Baseline, 1 000 000) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("emission budget exhausted at consensus"), "{reason}");

    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::Reward {
            fee_outputs: vec![],
            reward_outputs: vec![TxOutput::new(buyer_addr.clone(), "5".to_string(), None)],
            burned: "0".into(),
            tx_block_id: "none".into(),
        },
    )
    .await?;
    println!("[4 mint] raw Reward → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("outside the emission budget"), "{reason}");

    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::Milestone { approved: vec![], distribute_node_rewards: true },
    )
    .await?;
    println!("[4 mint] raw Milestone(distribute_node_rewards) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("outside the emission budget"), "{reason}");

    // 0.36.0 B1c : AccumulateRefund est retirée — refusée en PMS natif comme
    // en asset custom (l'EDN du jeu passe par GameSettle).
    for asset in [json!(null), json!("edenite")] {
        let (st, body) = sb
            .admin_post(
                "/admin/contracts",
                json!({
                    "name": "cube-refund",
                    "scope": "Global",
                    "trigger": { "OnNftBurn": { "nft_type": "cube" } },
                    "actions": [{ "AccumulateRefund": { "asset_id": asset,
                        "formula": { "FixedRate": { "rate_numerator": 1, "rate_denominator": 10 } } } }]
                }),
            )
            .await;
        println!("[4 mint] AccumulateRefund({asset}) contract → {st} {body}");
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["error"],
            format!("action[0]: {}", pms_types_contract::ACCUMULATE_REFUND_RETIRED),
            "{body}"
        );
    }

    // ── 7, 8 (+ market_pools, fiat_onramp, fungible_market) : interrupteurs ──
    for feature in Feature::ALL.into_iter().filter(|f| f.forbidden_by_closed_loop()) {
        let on = ConfigUpdate::SetFeature { feature, enabled: true };
        let (st, body) = sb.admin_post("/admin/config", update_json(&on)).await;
        println!("[switch {}] POST /admin/config ON → {st} code={}", feature.as_str(), code(&body));
        assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 3073), "{body}");

        let (st, body) = sb
            .admin_post(
                "/admin/governance/propose",
                json!({ "update": update_json(&on), "tier": "constitution", "reason": "A8" }),
            )
            .await;
        println!("[switch {}] propose ON → {st} code={}", feature.as_str(), code(&body));
        assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 3073), "{body}");

        let (st, reason) = submit_raw_config_update(&sb, on.clone()).await?;
        println!("[switch {}] raw ConfigUpdate ON → {st} {reason:?}", feature.as_str());
        assert!(!st.is_success(), "raw ConfigUpdate ON refused");

        let announced = pms_utils::ts_ms() - 46 * DAY_MS;
        let (st, reason) = submit_raw_plain(
            &sb,
            PlainPayload::GovernanceProposal {
                proposal_id: format!("raw-{}", feature.as_str()),
                update: on.clone(),
                tier: GovernanceTier::Constitution,
                reason: "A8".into(),
                announced_at_ms: announced,
                enact_after_ms: announced + 45 * DAY_MS,
                authorization: None,
            },
        )
        .await?;
        println!("[switch {}] raw GovernanceProposal ON → {st} {reason:?}", feature.as_str());
        assert!(!st.is_success());
        assert!(reason.contains("forbidden by the closed_loop launch profile"), "{reason}");

        let hidden = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: false },
            on,
        ]);
        let (st, body) = sb.admin_post("/admin/config", update_json(&hidden)).await;
        println!("[switch {}] hidden in a BatchUpdate → {st} code={}", feature.as_str(), code(&body));
        assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 3073), "{body}");
    }
    assert!(forbidden_switches_on(&sb).await.is_empty(), "every forbidden switch is still off");

    // game_settlement n'est pas interdit : il attend son préavis (15 j).
    let game = ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true };
    let (st, body) = sb.admin_post("/admin/config", update_json(&game)).await;
    let notice = notice_ms(&body);
    println!("[switch game_settlement] POST /admin/config ON → {st} status={} notice={notice} ms", body["status"]);
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(body["status"], json!("proposed"));
    assert_eq!(notice, 15 * DAY_MS);
    assert_eq!(config(&sb).await["features"]["game_settlement"], json!(false), "not before the notice");

    // ── sortir du profil : 45 j de préavis, pas de raccourci ──
    let leave = ConfigUpdate::SetLaunchProfile { profile: LaunchProfile::Open, genesis_supply: None };
    let (st, body) = sb.admin_post("/admin/config", update_json(&leave)).await;
    let notice = notice_ms(&body);
    println!("[leave] POST /admin/config SetLaunchProfile(open) → {st} status={} notice={notice} ms", body["status"]);
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(notice, 45 * DAY_MS);
    let proposal_id = body["proposal_id"].as_str().context("proposal_id")?.to_string();
    let (_, pending) = sb.public_get("/v1/governance/pending").await;
    let listed = pending["pending"]
        .as_array()
        .is_some_and(|a| a.iter().any(|p| p["proposal_id"] == json!(proposal_id)));
    println!("[leave] listed in the PUBLIC /v1/governance/pending → {listed}");
    assert!(listed);
    let (st, body) = sb
        .admin_post(&format!("/admin/governance/enact/{proposal_id}"), json!({ "reason": "now" }))
        .await;
    println!("[leave] enact before the notice → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::CONFLICT, 3071));
    let (st, reason) = submit_raw_config_update(&sb, leave).await?;
    println!("[leave] raw SetLaunchProfile(open) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("raw ConfigUpdate must tighten"), "{reason}");
    assert_eq!(launch_profile(&sb).await, "closed_loop");

    // ── 6. marché : un token fongible ne se vend pas ──
    let gold_before = sb.get_asset_balance("main", &seller_addr, Some("gold")).await?;
    let (st, body) = sb
        .post(
            None,
            "/v1/market/settle",
            json!({ "seller_private_key_b64": seller.private_key_b64, "buyer_private_key_b64": buyer.private_key_b64,
                    "asset_sold": "gold", "quantity": "10", "price": "50" }),
        )
        .await;
    println!("[6 market] settle 10 gold for 50 PMS → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 3073));
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::MarketSettle {
            tx: Transaction { inputs: vec![], outputs: vec![], fee: "0".into(), unlocks: vec![] },
            asset_sold: "gold".into(),
            quantity: "10".into(),
            price_asset: None,
            price: "50".into(),
            seller: seller_addr.clone(),
            buyer: buyer_addr.clone(),
        },
    )
    .await?;
    println!("[6 market] raw MarketSettle(gold) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("may only sell items"), "{reason}");

    // ── 5. pas d'autre chaîne : le bridge ne sort pas de l'engine ──
    let (oid, _) = native_utxo(&sb, &buyer_addr, |_| true).await?;
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::BridgeLock {
            inputs: vec![TxInput { out: oid }],
            amount: "1".into(),
            asset_id: None,
            dest_ledger_id: "ethereum".into(),
            // A spendable address (0.40.0): the internal-bridge rule is what refuses.
            dest_address: pms_testkit::test_addr("outside"),
            change: vec![],
        },
    )
    .await?;
    println!("[5 bridge] raw BridgeLock → ethereum → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("not another registered internal ledger"), "{reason}");
    let (st, body) = sb
        .admin_post(
            "/admin/bridge/transfer",
            json!({ "from_ledger": "main", "to_ledger": "ethereum", "from_address": buyer_addr,
                    "to_address": "0xdeadbeef", "amount": "1" }),
        )
        .await;
    println!("[5 bridge] POST /admin/bridge/transfer → ethereum → {st} {body}");
    assert!(!st.is_success(), "no bridge to an unknown ledger");

    // ── 4 (suite). Saisie et inversion ne créent pas de PMS ──
    // Les payloads de conformité déplacent des UTXOs existants : sortie ≤
    // entrée, par actif. Signés Coordinator et soumis bruts, ils ne doivent pas
    // devenir une voie de mint hors budget.
    let (oid, amount) = native_utxo(&sb, &buyer_addr, |_| true).await?;
    let inflated = (amount + d("1000")).to_string();
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::Seize {
            from_address: buyer_addr.clone(),
            inputs: vec![TxInput { out: oid.clone() }],
            outputs: vec![TxOutput::new(sb.admin_addr.clone(), inflated.clone(), None)],
            reason: "A8 probe".into(),
            authorization: None,
        },
    )
    .await?;
    println!("[4 seize] raw Seize of {amount} paying out {inflated} → {st} {reason:?}");
    assert!(!st.is_success(), "a seizure cannot pay out more than it takes");
    assert!(reason.contains("Seize") && reason.contains("conserve"), "{reason}");
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::Reverse {
            original_block_id: oid.txid.clone(),
            inputs: vec![TxInput { out: oid.clone() }],
            outputs: vec![TxOutput::new(buyer_addr.clone(), inflated.clone(), None)],
            reason: "A8 probe".into(),
            authorization: None,
        },
    )
    .await?;
    println!("[4 reverse] raw Reverse of {amount} paying out {inflated} → {st} {reason:?}");
    assert!(!st.is_success(), "a reversal cannot pay out more than it takes back");
    assert!(reason.contains("Reverse") && reason.contains("conserve"), "{reason}");
    let ghost = OutputId { txid: "00".repeat(32), index: 0 };
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::Seize {
            from_address: buyer_addr.clone(),
            inputs: vec![TxInput { out: ghost }],
            outputs: vec![TxOutput::new(sb.admin_addr.clone(), "1000".to_string(), None)],
            reason: "A8 probe".into(),
            authorization: None,
        },
    )
    .await?;
    println!("[4 seize] raw Seize of a UTXO that does not exist → {st} {reason:?}");
    assert!(!st.is_success(), "a seizure spends only existing UTXOs");
    assert!(reason.contains("Seize: input missing in block"), "{reason}");

    // ── 2 + état : rien n'a bougé ──
    sleep(Duration::from_millis(300)).await;
    let supply_after = assert_supply_under_cap(&sb, "after refusals").await?;
    let buyer_after = sb.get_balance("main", &buyer_addr).await?;
    let gold_after = sb.get_asset_balance("main", &seller_addr, Some("gold")).await?;
    println!("[state] supply {supply_before} → {supply_after}; buyer {buyer_before} → {buyer_after}; seller gold {gold_before} → {gold_after}");
    assert!(supply_after <= supply_before, "no refused path created PMS");
    assert_eq!(buyer_after, buyer_before, "the buyer was credited by nothing");
    assert_eq!(gold_after, gold_before, "no gold moved");
    assert_eq!(launch_profile(&sb).await, "closed_loop");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. Item 9 : qui lit quoi, et quels pairs
// ═══════════════════════════════════════════════════════════════════════════

/// Sous `closed_loop`, par HTTP sur le vrai serveur et par P2P :
/// - santé, gouvernance et accepteurs restent publics ;
/// - le reste exige une clé (`1001` sans, `1002` inconnue) ;
/// - les blocs bruts exigent `ledger_read` (`1040` sinon) ;
/// - les UTXOs d'une adresse exigent la preuve de son propriétaire (`1060`
///   sans, `4002` rejouée, `1050` signée par un autre) ;
/// - un pair hors liste est refusé, un pair listé qui prouve sa clé est servi.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn reads_and_peers_are_gated() -> Result<()> {
    let peer = Wallet::from_seed(&[0x5A; 32], None).unwrap();
    let sb = boot_closed_loop(Some(vec![peer.public_key_hex.clone()])).await?;
    let alice = funded_wallet(&sb, "25").await?;
    let alice_addr = alice.get_address("8e");
    sleep(Duration::from_millis(300)).await;

    // ── public ──
    for path in ["/livez", "/v1/governance/pending", "/v1/governance/history", "/v1/acceptors"] {
        let (st, _) = key_get(&sb, path, None, None).await;
        println!("[public] GET {path} (no auth) → {st}");
        assert_eq!(st, StatusCode::OK, "{path} stays public");
    }

    // ── clé API ──
    let app = api_key(&sb, "game-app", &["*"]).await?;
    let auditor = api_key(&sb, "auditor", &["*", "ledger_read"]).await?;
    let (st, body) = key_get(&sb, "/v1/supply", None, None).await;
    println!("[key] GET /v1/supply (no key) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 1001));
    let (st, body) = key_get(&sb, "/v1/supply", Some("not-a-key"), None).await;
    println!("[key] GET /v1/supply (unknown key) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 1002));
    let (st, body) = key_get(&sb, "/v1/supply", Some(&app), None).await;
    println!("[key] GET /v1/supply (app key) → {st} circulating={}", body["circulating_supply"]);
    assert_eq!(st, StatusCode::OK);

    // ── registre brut : ledger_read ──
    for path in ["/v1/blocks/range?limit=5", "/blocks/stream"] {
        let (st, body) = key_get(&sb, path, Some(&app), None).await;
        println!("[raw] GET {path} (app key) → {st} code={}", code(&body));
        assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 1040), "{path}");
    }
    let (st, body) = key_get(&sb, "/v1/blocks/range?limit=5", Some(&auditor), None).await;
    println!("[raw] GET /v1/blocks/range (ledger_read) → {st} {} blocks", body["blocks"].as_array().map_or(0, |a| a.len()));
    assert_eq!(st, StatusCode::OK);

    // ── données d'une adresse : preuve du propriétaire ──
    let path = format!("/v1/wallet/{alice_addr}/utxos");
    let (st, body) = key_get(&sb, &path, Some(&app), None).await;
    println!("[owner] GET utxos (app key, no proof) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 1060));
    let proof = OwnerProof::sign(&sb, &alice, "GET", &path, b"");
    let (st, body) = key_get(&sb, &path, Some(&app), Some(&proof)).await;
    let total: Decimal = body["utxos"]
        .as_array()
        .map(|a| a.iter().filter_map(|u| u["amount"].as_str().map(d)).sum())
        .unwrap_or_default();
    println!("[owner] GET utxos (app key + alice's proof) → {st} total={total}");
    assert_eq!(st, StatusCode::OK);
    assert_eq!(total, d("25"));
    let (st, body) = key_get(&sb, &path, Some(&app), Some(&proof)).await;
    println!("[owner] same proof replayed → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 4002));
    let mallory = Wallet::generate();
    let (st, body) = key_get(&sb, &path, Some(&app), Some(&OwnerProof::sign(&sb, &mallory, "GET", &path, b""))).await;
    println!("[owner] mallory's proof for alice's utxos → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 1050));

    // ── preuve de passif (0.39.0 B5) : racine publique, preuve au propriétaire ──
    let (st, snap) = sb.admin_post("/admin/reserves/snapshot", json!({})).await;
    println!("[liabilities] snapshot under closed_loop → {st} block={}", snap["block_id"]);
    assert_eq!(st, StatusCode::OK, "{snap}");
    let (st, latest) = key_get(&sb, "/v1/liabilities/latest", None, None).await;
    println!("[liabilities] GET /v1/liabilities/latest (no auth) → {st} {latest}");
    assert_eq!(st, StatusCode::OK, "the published fingerprint stays public");
    assert_eq!(latest["block_id"], snap["block_id"]);
    // Rien du ledger n'est public : ni totaux, ni nombre de détenteurs, ni actifs.
    let keys: Vec<&str> = latest.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
    assert_eq!(keys, vec!["block_id", "commitment_id", "computed_at_ms", "version"], "{latest}");
    let snap_commitment: pms_liabilities::LiabilityCommitment = serde_json::from_value(snap["liabilities"].clone())?;
    assert_eq!(latest["commitment_id"], json!(snap_commitment.id()));
    for secret in [snap_commitment.assets[0].total.as_str(), snap_commitment.assets[0].root.as_str()] {
        assert!(!latest.to_string().contains(secret), "public answer leaks {secret}");
    }
    // La route des réserves (clé API) ne sert que l'empreinte, elle aussi.
    let (st, reserves) = key_get(&sb, "/v1/reserves/latest", Some(&app), None).await;
    println!("[liabilities] GET /v1/reserves/latest (app key) → {st} liabilities={}", reserves["liabilities"]);
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reserves["liabilities"], json!({ "commitment_id": snap_commitment.id() }));
    for secret in [snap_commitment.assets[0].root.as_str(), "leaf_count"] {
        assert!(!reserves.to_string().contains(secret), "reserves pointer leaks {secret}");
    }
    let path = format!("/v1/wallet/{alice_addr}/liabilities/proof");
    let (st, body) = key_get(&sb, &path, None, None).await;
    println!("[liabilities] proof (no auth) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 1001));
    let (st, body) = key_get(&sb, &path, Some(&app), None).await;
    println!("[liabilities] proof (app key, no owner proof) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::UNAUTHORIZED, 1060));
    let (st, body) = key_get(&sb, &path, Some(&app), Some(&OwnerProof::sign(&sb, &mallory, "GET", &path, b""))).await;
    println!("[liabilities] proof (mallory's owner proof) → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 1050));
    let (st, body) = key_get(&sb, &path, Some(&app), Some(&OwnerProof::sign(&sb, &alice, "GET", &path, b""))).await;
    println!("[liabilities] proof (alice's owner proof) → {st}");
    assert_eq!(st, StatusCode::OK, "{body}");
    let bundle: pms_liabilities::ProofBundle = serde_json::from_value(body)?;
    let verified = bundle
        .verify(&pms_liabilities::VerifyExpectations {
            coordinator_pk: sb.state.node_wallet.public_key_hex(),
            network_id: Some(&sb.state.settings.network.network_id),
            address: Some(&alice_addr),
            published: Some((
                latest["block_id"].as_str().context("latest block_id")?,
                latest["commitment_id"].as_str().context("commitment_id")?,
            )),
        })
        .map_err(|e| anyhow::anyhow!("verify: {e}"))?;
    println!("[liabilities] alice verifies her proof against the public root → {verified:?}");
    assert_eq!(verified.len(), 1);
    assert_eq!(verified[0].amount, d("25"));

    // ── P2P : liste d'autorisation + preuve de clé ──
    let p2p = sb.p2p_addr.clone().context("P2P listener")?;
    let stranger = Wallet::generate();
    let mut c = RawPeer::connect(&p2p).await?;
    c.send(&peer_hello(&stranger.public_key_hex, 7)).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(2_500).await;
    println!("[p2p] stranger's Hello → {msgs:?} closed={closed}");
    assert!(closed);
    assert!(msgs.iter().any(|m| matches!(m,
        NetMsg::HelloAck { ok: false, reason: Some(r) } if r == "node key not allowed")));
    assert!(!msgs.iter().any(|m| matches!(m, NetMsg::Tips { .. } | NetMsg::Blocks { .. })));

    let mut c = RawPeer::connect(&p2p).await?;
    c.send(&peer_hello(&peer.public_key_hex, 0x5eed)).await;
    let proof = c.proof(&peer, &sb.state.settings.network.network_id);
    c.send(&NetMsg::HelloAuth { sig: proof }).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(2_000).await;
    let tips = msgs.iter().find_map(|m| match m {
        NetMsg::Tips { ids } => Some(ids.len()),
        _ => None,
    });
    println!("[p2p] listed peer proves its key → closed={closed} ack_ok={} tips={tips:?}",
        msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })));
    assert!(!closed);
    assert!(msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })));
    assert!(tips.is_some_and(|n| n >= 1), "tips are served to the proven peer");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. Item 10 : limites de transfert
// ═══════════════════════════════════════════════════════════════════════════

/// Limites de `[launch.limits]`, puis resserrées par `/admin/config` :
/// - 10 001 PMS en un transfert : `429/5040`, rien ne bouge ; 10 000 passe ;
/// - compte du jour abaissé à 2 : le 3e transfert est refusé ;
/// - délai d'adresse neuve activé : un porteur existant envoie encore, une
///   adresse créditée ensuite ne peut rien envoyer aujourd'hui ;
/// - relever une limite attend 15 jours.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn transfer_limits_hold_end_to_end() -> Result<()> {
    let sb = boot_closed_loop(None).await?;
    let alice = funded_wallet(&sb, "20100").await?;
    let bob = Wallet::generate();
    let (alice_addr, bob_addr) = (alice.get_address("8e"), bob.get_address("8e"));

    let (st, body) = try_send(&sb, None, &alice, &bob_addr, "10001", None).await;
    sleep(Duration::from_millis(200)).await;
    let (a, b) = (sb.get_balance("main", &alice_addr).await?, sb.get_balance("main", &bob_addr).await?);
    println!("[cap] alice → bob 10001 → {st} {body} ; alice={a} bob={b}");
    assert_eq!((st, code(&body)), (StatusCode::TOO_MANY_REQUESTS, 5040));
    assert_eq!(body["message"], json!("Transfer limit reached"), "vague public message");
    assert_eq!(a, d("20100"));
    assert_eq!(b, Decimal::ZERO);
    let (st, body) = try_send(&sb, None, &alice, &bob_addr, "10000", None).await;
    sleep(Duration::from_millis(200)).await;
    let b = sb.get_balance("main", &bob_addr).await?;
    println!("[cap] alice → bob 10000 → {st} ; bob={b}");
    assert!(st.is_success(), "{body}");
    assert_eq!(b, d("10000"));

    // ── resserrer : 2 transferts par jour (instantané) ──
    let mut limits: pms_config::TransferLimits =
        serde_json::from_value(config(&sb).await["transfer_limits"].clone())?;
    limits.max_transfers_per_day = Some(2);
    let (st, body) = sb
        .admin_post("/admin/config", update_json(&ConfigUpdate::SetTransferLimits { limits: limits.clone() }))
        .await;
    println!("[day] lower to 2/day → {st} status={}", body["status"]);
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], json!("applied"));
    let (st, _) = try_send(&sb, None, &alice, &bob_addr, "1", None).await;
    println!("[day] alice's 2nd transfer today → {st}");
    assert!(st.is_success());
    let (st, body) = try_send(&sb, None, &alice, &bob_addr, "1", None).await;
    println!("[day] alice's 3rd transfer today → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::TOO_MANY_REQUESTS, 5040));

    // ── délai d'adresse neuve (instantané, instantané d'activation) ──
    limits.new_address_cooldown_days = Some(1);
    let (st, body) = sb
        .admin_post("/admin/config", update_json(&ConfigUpdate::SetTransferLimits { limits: limits.clone() }))
        .await;
    println!("[cooldown] enable 1-day cooldown → {st} status={}", body["status"]);
    assert_eq!(body["status"], json!("applied"));
    let (st, body) = try_send(&sb, None, &bob, &alice_addr, "5", None).await;
    println!("[cooldown] bob (holder before activation) → alice 5 → {st} {body}");
    assert!(st.is_success(), "an existing holder keeps sending");
    let carol = funded_wallet(&sb, "50").await?;
    let (st, body) = try_send(&sb, None, &carol, &bob_addr, "1", None).await;
    sleep(Duration::from_millis(200)).await;
    let c = sb.get_balance("main", &carol.get_address("8e")).await?;
    println!("[cooldown] carol (credited after activation) → bob 1 → {st} code={} ; carol={c}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::TOO_MANY_REQUESTS, 5040));
    assert_eq!(c, d("50"));

    // ── relever : 15 jours de préavis ──
    let mut raised = limits.clone();
    raised.max_transfers_per_day = Some(100);
    let (st, body) = sb
        .admin_post("/admin/config", update_json(&ConfigUpdate::SetTransferLimits { limits: raised }))
        .await;
    let notice = notice_ms(&body);
    let now = config(&sb).await["transfer_limits"]["max_transfers_per_day"].clone();
    println!("[raise] back to 100/day → {st} status={} notice={notice} ms ; in force: {now}", body["status"]);
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(notice, 15 * DAY_MS);
    assert_eq!(now, json!(2), "the raise waits for its notice");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. Ce qui reste allumé
// ═══════════════════════════════════════════════════════════════════════════

/// Sous `closed_loop`, le réseau sert toujours :
/// émission de base budgétée, transferts (custodial et signé), frais brûlés puis
/// recyclés, tokens, SFT et marché à royalty, NFT, gel / dégel / saisie /
/// inversion, ledger custom né fermé, gouvernance temporisée, cession d'un
/// ledger. À la fin, la supply reste sous le plafond du consensus. Le bridge
/// interne a son propre test (`the_internal_bridge_moves_value_without_loss`).
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn the_network_keeps_working_under_closed_loop() -> Result<()> {
    let mut sb = boot_closed_loop(None).await?;
    // Une application déployée envoie sa clé API sur chaque requête.
    let app = api_key(&sb, "wallet-app", &["*"]).await?;
    sb.use_api_key(&app)?;
    let sb = sb;

    // ── budget : l'émission de base passe, une fois par période ──
    // Golden indépendant : 1 000 000 × 3 % / 365 = 82.19178082.
    let first = pms_server::fee_distribution::perform_daily_inflation_mint(&sb.state).await?;
    sleep(Duration::from_millis(300)).await;
    let second = pms_server::fee_distribution::perform_daily_inflation_mint(&sb.state).await?;
    sleep(Duration::from_millis(300)).await;
    let supply = native_supply(&sb).await?;
    println!("[budget] baseline #1 → {first:?}");
    println!("[budget] baseline #2 same period → {second:?} ; supply = {supply}");
    assert!(first.success);
    assert_eq!(d(&first.total_distributed), d("82.19178082"));
    assert_eq!(d(&second.total_distributed), Decimal::ZERO, "the period's budget is spent");
    assert_eq!(supply, d("1000082.19178082"));
    let cap_after_budget = closed_loop_state(&sb)?.0.context("cap")?;
    assert_eq!(cap_after_budget, d("1000082.19178082"));

    // ── inversion d'un TxUtxo clair (avant tout envoi : l'UTXO de base
    //    de l'opérateur n'est pas encore dépensé par une sélection de coins) ──
    // L'inversion lit l'émetteur d'origine dans le bloc qui a créé chaque
    // input : elle ne marche que si ce bloc est clair. Ici l'input est un
    // output de l'émission de base (bloc `Mint` clair) détenu par l'opérateur.
    let erin = Wallet::generate();
    let erin_addr = erin.get_address("8e");
    let baseline_block = first.reward_block_id.clone().context("baseline block")?;
    let (oid, input_amount) = native_utxo(&sb, &sb.admin_addr, |o| o.txid == baseline_block).await?;
    // dépense signée par son propriétaire, bloc signé par le Coordinator.
    let net = sb.state.settings.network.network_id.clone();
    let plain_transfer = |from: &Wallet, oid: &OutputId, input: Decimal| {
        PlainPayload::TxUtxo(signed_transfer(from, oid, &input.to_string(), &erin_addr, "10", &net))
    };
    let (st, text, reversed) = submit_plain_signed_by(
        &sb,
        None,
        &sb.admin_wallet,
        plain_transfer(&sb.admin_wallet, &oid, input_amount),
    )
    .await?;
    sleep(Duration::from_millis(300)).await;
    let e = sb.get_balance("main", &erin_addr).await?;
    println!("[reverse] plain TxUtxo operator ({input_amount}) → erin 10, fee 1 → {st} {text:?} ; erin={e}");
    assert!(st.is_success(), "{text}");
    assert_eq!(e, d("10"));
    let (st, body) = sb
        .admin_post("/admin/compliance/reverse", json!({ "block_id": reversed, "reason": "A8 matrix" }))
        .await;
    sleep(Duration::from_millis(300)).await;
    let e = sb.get_balance("main", &erin_addr).await?;
    let reverse_block = body["block_id"].as_str().unwrap_or_default().to_string();
    let refund: Vec<Decimal> = sb
        .get_utxo_refs("main", &sb.admin_addr)
        .await?
        .into_iter()
        .filter(|(o, _, _)| o.txid == reverse_block)
        .map(|(_, _, v)| v)
        .collect();
    println!("[reverse] reverse {reversed} → {st} {body} ; erin={e} ; refund to the operator = {refund:?}");
    assert!(st.is_success(), "{body}");
    assert_eq!(e, Decimal::ZERO, "the payee's credit is undone");
    assert_eq!(refund, vec![input_amount - Decimal::ONE], "refunded net of the burned fee");

    // ── transferts entre wallets, frais brûlés ──
    let alice = funded_wallet(&sb, "5000").await?;
    let bob = Wallet::generate();
    let (alice_addr, bob_addr) = (alice.get_address("8e"), bob.get_address("8e"));
    sleep(Duration::from_millis(300)).await;
    let alice_before = sb.get_balance("main", &alice_addr).await?;
    let r = sb.send_simple(None, &alice.private_key_b64, &bob_addr, "100").await?;
    let fee = d(r["fee"].as_str().context("fee")?);
    sleep(Duration::from_millis(300)).await;
    let alice_after = sb.get_balance("main", &alice_addr).await?;
    let bob_now = sb.get_balance("main", &bob_addr).await?;
    println!("[transfer] send-simple alice → bob 100 → fee={fee} ; alice {alice_before} → {alice_after} ; bob={bob_now}");
    assert_eq!(bob_now, d("100"), "the payee gets the amount, not the fee");
    assert_eq!(alice_after, alice_before - d("100") - fee, "the sender pays amount + fee");
    assert!(fee > Decimal::ZERO, "a fee is charged");
    assert_supply_under_cap(&sb, "after a transfer").await?;

    // Transfert signé côté client : prepare (preuve du propriétaire, corps
    // signé) → signature locale → /wallet/tx/send.
    let prepare = json!({ "from": alice_addr, "to": bob_addr, "amount": "7" });
    let body_bytes = serde_json::to_vec(&prepare)?;
    let proof = OwnerProof::sign(&sb, &alice, "POST", "/v1/tx/prepare", &body_bytes);
    let resp = proof
        .apply(sb.client.post(format!("{}/v1/tx/prepare", sb.base_url)))
        .header("X-API-Key", &app)
        .header("content-type", "application/json")
        .body(body_bytes)
        .send()
        .await?;
    let st = resp.status();
    let prepared: Value = resp.json().await?;
    println!("[signed] /v1/tx/prepare (alice's proof) → {st} fee={}", prepared["fee"]);
    anyhow::ensure!(st.is_success(), "prepare: {st} {prepared}");
    let unsigned: Transaction = serde_json::from_value(prepared["unsigned_tx"].clone())?;
    let signed = sign_tx_inputs(&alice, &unsigned, &sb.state.settings.network.network_id);
    let resp = sb
        .client
        .post(format!("{}/wallet/tx/send", sb.base_url))
        .header("X-API-Key", &app)
        .json(&json!({ "tx": signed, "recipients_xpk": [alice.x25519_pub_hex(), bob.x25519_pub_hex()] }))
        .send()
        .await?;
    let st = resp.status();
    let body: Value = resp.json().await.unwrap_or(json!({}));
    sleep(Duration::from_millis(300)).await;
    let bob_now = sb.get_balance("main", &bob_addr).await?;
    println!("[signed] /wallet/tx/send alice → bob 7 → {st} {body} ; bob={bob_now}");
    assert!(st.is_success(), "{body}");
    assert_eq!(bob_now, d("107"));

    // Recyclage des frais : jamais au-dessus du plafond.
    let dist = sb.distribute_fees().await?;
    sleep(Duration::from_millis(300)).await;
    println!("[fees] distribute → {dist}");
    assert_eq!(dist["success"], json!(true));
    assert_supply_under_cap(&sb, "after fee recycling").await?;
    assert_eq!(closed_loop_state(&sb)?.0, Some(cap_after_budget), "recycling raises no cap");

    // ── tokens ──
    let (st, b) = sb
        .admin_post(
            "/admin/tokens/create",
            json!({ "asset_id": "gold", "symbol": "GOLD", "name": "Gold", "decimals": 8, "max_supply": "1000000" }),
        )
        .await;
    anyhow::ensure!(st.is_success(), "token create: {st} {b}");
    let (st, b) = sb
        .admin_post("/admin/tokens/mint", json!({ "asset_id": "gold", "to": alice_addr, "amount": "100" }))
        .await;
    anyhow::ensure!(st.is_success(), "token mint: {st} {b}");
    sleep(Duration::from_millis(300)).await;
    sb.send_asset("main", &alice.private_key_b64, &bob_addr, "40", "gold").await?;
    sleep(Duration::from_millis(300)).await;
    let (ag, bg) = (
        sb.get_asset_balance("main", &alice_addr, Some("gold")).await?,
        sb.get_asset_balance("main", &bob_addr, Some("gold")).await?,
    );
    println!("[token] alice → bob 40 gold ; alice={ag} bob={bg}");
    assert_eq!((ag, bg), (d("60"), d("40")));

    // ── SFT et marché à royalty ──
    let creator = Wallet::generate();
    let creator_addr = creator.get_address("8e");
    let (st, b) = sb
        .admin_post(
            "/admin/sft/classes",
            json!({ "collection_id": "studio", "class_id": "ticket", "name": "Ticket", "decimals": 0,
                    "max_supply": "10", "royalty_bps": 2000, "royalty_beneficiary": creator_addr }),
        )
        .await;
    anyhow::ensure!(st.is_success(), "sft class: {st} {b}");
    let (st, b) = sb
        .admin_post("/admin/sft/mint", json!({ "asset_id": "studio:ticket", "to": alice_addr, "amount": "2" }))
        .await;
    anyhow::ensure!(st.is_success(), "sft mint: {st} {b}");
    sleep(Duration::from_millis(300)).await;
    sb.send_asset("main", &alice.private_key_b64, &bob_addr, "1", "studio:ticket").await?;
    let (st, body) = sb
        .post(
            None,
            "/v1/market/settle",
            json!({ "seller_private_key_b64": alice.private_key_b64, "buyer_private_key_b64": bob.private_key_b64,
                    "asset_sold": "studio:ticket", "quantity": "1", "price": "100" }),
        )
        .await;
    sleep(Duration::from_millis(300)).await;
    let tickets = sb.get_asset_balance("main", &bob_addr, Some("studio:ticket")).await?;
    let royalty = sb.get_balance("main", &creator_addr).await?;
    println!("[market] alice sells 1 ticket to bob for 100 → {st} {body} ; bob tickets={tickets} creator={royalty}");
    assert!(st.is_success(), "{body}");
    assert_eq!(body["royalty"], json!("20"));
    assert_eq!(body["net_to_seller"], json!("80"));
    assert_eq!(tickets, d("2"), "one transferred, one bought");
    assert_eq!(royalty, d("20"), "the creator's royalty is paid at consensus");

    // ── NFT : mint, cession par le propriétaire, burn ──
    let token_id = format!("{:064x}", 0xA8_u64);
    sb.mint_nft("main", &token_id, &alice_addr, alice.x25519_pub_hex(), json!({ "name": "cube", "nft_type": "cube" }))
        .await?;
    sleep(Duration::from_millis(300)).await;
    let cede = PlainPayload::Nft(pms_types_nft::NftAction::Transfer {
        token_id: token_id.clone(),
        from: alice_addr.clone(),
        to: bob_addr.clone(),
        new_owner_x25519_pubkey: None,
        encrypted_metadata: None,
    });
    let (st, text, _) = submit_plain_signed_by(&sb, None, &alice, cede).await?;
    println!("[nft] alice cedes {token_id:.12}… to bob → {st} {text:?}");
    assert!(st.is_success(), "{text}");
    sleep(Duration::from_millis(300)).await;
    let (st, body) = sb
        .post(None, "/v1/nft/burn-simple", json!({ "private_key_b64": alice.private_key_b64, "token_id": token_id }))
        .await;
    println!("[nft] alice (former owner) burns → {st} {body}");
    assert!(!st.is_success(), "the former owner cannot burn it");
    let (st, body) = sb
        .post(None, "/v1/nft/burn-simple", json!({ "private_key_b64": bob.private_key_b64, "token_id": token_id }))
        .await;
    println!("[nft] bob (owner) burns → {st} {body}");
    assert!(st.is_success(), "{body}");

    // ── gel / dégel / saisie ──
    let carol = funded_wallet(&sb, "100").await?;
    let carol_addr = carol.get_address("8e");
    sleep(Duration::from_millis(300)).await;
    let (st, frozen) = sb
        .admin_post("/admin/compliance/freeze", json!({ "address": carol_addr, "reason": "A8 matrix" }))
        .await;
    println!("[compliance] freeze carol → {st} {frozen}");
    assert!(st.is_success());
    let (st, body) = try_send(&sb, None, &carol, &bob_addr, "10", None).await;
    sleep(Duration::from_millis(200)).await;
    let c = sb.get_balance("main", &carol_addr).await?;
    println!("[compliance] frozen carol sends → {st} {body} ; carol={c}");
    assert!(!st.is_success());
    // 0.38.0 B7b: a stable code; the public message stays vague.
    assert_eq!(body["code"], json!(3060), "{body}");
    assert_eq!(body["message"], json!("Operation forbidden"), "{body}");
    assert_eq!(c, d("100"));
    // La cause : carol est dans la liste des gels (la même requête passe
    // après le dégel, plus bas).
    let (_, list) = sb.admin_get("/admin/compliance/frozen").await;
    println!("[compliance] frozen list → {list}");
    assert!(list.to_string().contains(&carol_addr), "carol is frozen: {list}");
    let (st, body) = sb
        .admin_post(
            "/admin/compliance/unfreeze",
            json!({ "address": carol_addr, "reason": "A8 matrix", "freeze_block_id": frozen["block_id"] }),
        )
        .await;
    println!("[compliance] unfreeze carol → {st} {body}");
    assert!(st.is_success());
    let (st, body) = try_send(&sb, None, &carol, &bob_addr, "10", None).await;
    println!("[compliance] unfrozen carol sends 10 → {st}");
    assert!(st.is_success(), "{body}");
    sleep(Duration::from_millis(300)).await;
    let carol_left = sb.get_balance("main", &carol_addr).await?;
    let (st, body) = sb
        .admin_post("/admin/compliance/seize", json!({ "address": carol_addr, "reason": "A8 matrix" }))
        .await;
    sleep(Duration::from_millis(300)).await;
    let c = sb.get_balance("main", &carol_addr).await?;
    println!("[compliance] seize carol ({carol_left}) → {st} {body} ; carol={c}");
    assert!(st.is_success());
    assert_eq!(body["treasury_address"], json!(sb.admin_addr));
    assert_eq!(c, Decimal::ZERO);

    // ── inversion, limite connue (à INVERSER quand l'inversion saura
    //    rembourser un crédit chiffré : cf. [[compliance]]) ──
    // Un input crédité par un payload CHIFFRÉ (tout crédit
    // d'utilisateur sous `closed_loop`, faute de faucet) n'a pas d'émetteur
    // lisible ; l'inversion est refusée, rien ne bouge.
    let dave = funded_wallet(&sb, "50").await?;
    let dave_addr = dave.get_address("8e");
    sleep(Duration::from_millis(300)).await;
    let (oid, amount) = native_utxo(&sb, &dave_addr, |_| true).await?;
    let (st, text, reversed) =
        submit_plain_signed_by(&sb, None, &sb.admin_wallet, plain_transfer(&dave, &oid, amount)).await?;
    sleep(Duration::from_millis(300)).await;
    assert!(st.is_success(), "{text}");
    let (st, body) = sb
        .admin_post("/admin/compliance/reverse", json!({ "block_id": reversed, "reason": "A8 matrix" }))
        .await;
    let e = sb.get_balance("main", &erin_addr).await?;
    println!("[reverse] dave's plain TxUtxo, input credited by send-simple → {st} {body} ; erin={e}");
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["error"].as_str().is_some_and(|m| m.starts_with("cannot resolve original output")), "{body}");
    assert_eq!(e, d("10"), "nothing reversed");

    // ── ledger custom né fermé (le bridge a son propre test) ──
    let created = sb.create_ledger("eden", "eden-net", "eden", "EDN").await?;
    println!("[eden] created → launch_profile={}", created["ledger"]["launch_profile"]);
    assert_eq!(created["ledger"]["launch_profile"], json!("closed_loop"));
    let (st, reason) = submit_raw_plain_on(&sb, Some("eden"), mint_payload(&bob_addr, "5", None)).await?;
    println!("[eden] raw Mint (no claim) on eden → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("must declare its emission claim"), "{reason}");

    // ── cession d'un ledger (rotation du propriétaire) ──
    let owner = Wallet::generate();
    let (st, body) = sb
        .admin_post(
            "/admin/ledgers/eden/transfer-ownership",
            json!({ "new_owner_pubkey": owner.public_key_hex, "new_owner_x25519_pubkey": owner.x25519_pub_hex(),
                    "reason": "A8 matrix" }),
        )
        .await;
    println!("[ownership] eden → new owner → {st} {body}");
    assert!(st.is_success(), "{body}");
    assert_eq!(body["new_owner"], json!(owner.public_key_hex));
    let (st, body) = sb
        .admin_post(
            "/admin/ledgers/eden/transfer-ownership",
            json!({ "new_owner_pubkey": null, "new_owner_x25519_pubkey": null, "reason": "back to admin" }),
        )
        .await;
    println!("[ownership] eden → back to the operator → {st} {body}");
    assert!(st.is_success(), "{body}");

    // ── gouvernance : un desserrage attend, un resserrage est instantané ──
    let (st, body) = sb.admin_post("/admin/config", update_json(&ConfigUpdate::SetFeeRate { bps: 777 })).await;
    let notice = notice_ms(&body);
    println!("[governance] raise fee rate to 777 bps → {st} status={} notice={notice} ms", body["status"]);
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(notice, 7 * DAY_MS);
    let id = body["proposal_id"].as_str().context("proposal_id")?.to_string();
    let (st, body) = sb.admin_post(&format!("/admin/governance/enact/{id}"), json!({ "reason": "now" })).await;
    println!("[governance] enact now → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::CONFLICT, 3071));
    let fee_rate = config(&sb).await["fee_rate_bps"].clone();
    assert_eq!(fee_rate, json!(300), "the raise waits");
    let (st, body) = sb.admin_post(&format!("/admin/governance/cancel/{id}"), json!({ "reason": "A8" })).await;
    println!("[governance] cancel → {st} {body}");
    assert!(st.is_success());
    // Un changement de frais n'a jamais de passe-droit (toujours un
    // desserrage) ; baisser le plafond de mint par bloc est un resserrage.
    let max_mint = config(&sb).await["max_mint_per_block"].as_u64().context("max_mint_per_block")?;
    let lower = max_mint / 2;
    let (st, body) = sb
        .admin_post("/admin/config", update_json(&ConfigUpdate::SetMaxMint { amount: lower }))
        .await;
    let in_force = config(&sb).await["max_mint_per_block"].clone();
    println!("[governance] lower max_mint_per_block {max_mint} → {lower} → {st} status={} ; in force: {in_force}", body["status"]);
    assert_eq!(body["status"], json!("applied"), "a tightening is instant");
    assert_eq!(in_force, json!(lower));

    // ── à la fin : toujours fermé, toujours sous le plafond ──
    assert_eq!(launch_profile(&sb).await, "closed_loop");
    assert!(forbidden_switches_on(&sb).await.is_empty());
    assert_supply_under_cap(&sb, "end").await?;
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 5b. Bridge interne
// ═══════════════════════════════════════════════════════════════════════════

/// Le bridge interne relie deux ledgers de l'engine sous `closed_loop`, sans
/// rien perdre ni créer (0.35.0 A8 — avant, le `BridgeMint` vers un ledger au
/// `network_id` propre était refusé, et le `BridgeLock` détruisait tout l'UTXO
/// sélectionné : 50 demandés, solde 500 → 0) :
/// - transfert main → eden : l'émetteur paie exactement `amount + fee`, eden
///   reçoit `amount`, le reste revient en rendu de monnaie ; l'eden reçu se
///   dépense sur eden ;
/// - un `BridgeLock` dont le rendu va à un tiers, est dans un autre actif ou
///   dépasse les inputs est refusé au consensus ;
/// - un UTXO verrouillé dans le temps n'est ni sélectionné par le bridge, ni
///   accepté en input d'un lock brut ; un rendu verrouillé est refusé ;
/// - un lock persisté dont le mint n'a jamais eu lieu (bloc brut, comme un
///   mint refusé) est livré par `/admin/bridge/retry`, une fois (`409/3050`
///   ensuite).
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn the_internal_bridge_moves_value_without_loss() -> Result<()> {
    let sb = boot_closed_loop(None).await?;
    let alice = funded_wallet(&sb, "500").await?;
    let alice_addr = alice.get_address("8e");
    let bob_addr = Wallet::generate().get_address("8e");
    sb.create_ledger("eden", "eden-net", "eden", "EDN").await?;
    let (st, b) = sb.admin_post("/admin/bridge/enable", json!({ "ledger_a": "main", "ledger_b": "eden" })).await;
    println!("[bridge] enable main ↔ eden → {st} {b}");
    assert!(st.is_success());
    sleep(Duration::from_millis(300)).await;

    // ── transfert : montant exact, frais brûlé, rendu de monnaie ──
    let main_before = sb.get_balance("main", &alice_addr).await?;
    let (st, b) = sb
        .admin_post(
            "/admin/bridge/transfer",
            json!({ "from_ledger": "main", "to_ledger": "eden", "from_address": alice_addr,
                    "to_address": alice_addr, "amount": "50" }),
        )
        .await;
    sleep(Duration::from_millis(500)).await;
    let fee = d(b["fee"].as_str().unwrap_or("-1"));
    let main_after = sb.get_balance("main", &alice_addr).await?;
    let on_eden = sb.get_balance("eden", &alice_addr).await?;
    println!("[bridge] main → eden 50 → {st} {b} ; alice main {main_before} → {main_after} ; alice eden = {on_eden}");
    assert_eq!(st, StatusCode::CREATED, "{b}");
    // Golden de la config sandbox : frais d'un transfert de 50 (300 bps + base
    // 0.0000001) × multiplicateur cross-ledger 2.
    assert_eq!(fee, d("3.0000002"), "fee reported: {b}");
    assert_eq!(main_after, main_before - d("50") - fee, "the sender pays exactly amount + fee");
    assert_eq!(on_eden, d("50"));
    let (st, body) = try_send(&sb, Some("eden"), &alice, &bob_addr, "10", None).await;
    sleep(Duration::from_millis(300)).await;
    let bob_eden = sb.get_balance("eden", &bob_addr).await?;
    println!("[eden] alice → bob 10 on eden → {st} ; bob on eden={bob_eden}");
    assert!(st.is_success(), "{body}");
    assert_eq!(bob_eden, d("10"));

    // ── le rendu de monnaie au consensus ──
    let (oid, input) = native_utxo(&sb, &alice_addr, |_| true).await?;
    let lock = |change: Vec<TxOutput>| PlainPayload::BridgeLock {
        inputs: vec![TxInput { out: oid.clone() }],
        amount: "20".into(),
        asset_id: None,
        dest_ledger_id: "eden".into(),
        dest_address: alice_addr.clone(),
        change,
    };
    let rest = (input - d("20")).to_string();
    let mallory = Wallet::generate().get_address("8e");
    let mut locked_change = TxOutput::new(alice_addr.clone(), rest.clone(), None);
    locked_change.locked_until = Some(pms_utils::ts_ms() + DAY_MS);
    for (label, change, needle) in [
        ("change to a third party", vec![TxOutput::new(mallory.clone(), rest.clone(), None)],
            "change must return to the owner of the inputs"),
        ("time-locked change", vec![locked_change],
            "change must be a plain, unlocked output"),
        ("change in another asset", vec![TxOutput::new(alice_addr.clone(), rest.clone(), Some("gold".into()))],
            "asset balance mismatch"),
        ("change above the inputs", vec![TxOutput::new(alice_addr.clone(), input.to_string(), None)],
            "asset balance mismatch: asset=none, inputs="),
    ] {
        let (st, reason) = submit_raw_plain(&sb, lock(change)).await?;
        println!("[change] raw BridgeLock, {label} → {st} {reason:?}");
        assert!(!st.is_success(), "{label}");
        assert!(reason.to_lowercase().contains(needle), "{label}: {reason}");
    }
    assert_eq!(sb.get_balance("main", &alice_addr).await?, main_after, "refused locks moved nothing");

    // ── un UTXO verrouillé ne passe pas par le bridge ──
    // alice se verse 30 bloqués un jour (TxUtxo clair signé par elle) : le
    // bridge ne doit ni le sélectionner, ni l'accepter en input d'un lock brut.
    let (free_oid, free_amount) = native_utxo(&sb, &alice_addr, |_| true).await?;
    let net = sb.state.settings.network.network_id.clone();
    let mut vesting = TxOutput::new(alice_addr.clone(), "30".to_string(), None);
    vesting.locked_until = Some(pms_utils::ts_ms() + DAY_MS);
    let rest_free = free_amount - d("31");
    let vest_tx = sign_tx_inputs(
        &alice,
        &Transaction {
            inputs: vec![TxInput { out: free_oid }],
            outputs: vec![vesting, TxOutput::new(alice_addr.clone(), rest_free.to_string(), None)],
            fee: "1".into(),
            unlocks: vec![],
        },
        &net,
    );
    let (st, text, vest_block) =
        submit_plain_signed_by(&sb, None, &sb.admin_wallet, PlainPayload::TxUtxo(vest_tx)).await?;
    sleep(Duration::from_millis(300)).await;
    println!("[vesting] alice locks 30 for a day → {st} {text:?}");
    assert!(st.is_success(), "{text}");
    let vest = OutputId { txid: vest_block.clone(), index: 0 };
    let (st, reason) = submit_raw_plain(
        &sb,
        PlainPayload::BridgeLock {
            inputs: vec![TxInput { out: vest }],
            amount: "30".into(),
            asset_id: None,
            dest_ledger_id: "eden".into(),
            dest_address: alice_addr.clone(),
            change: vec![],
        },
    )
    .await?;
    println!("[vesting] raw BridgeLock of the time-locked 30 → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("is time-locked until"), "{reason}");
    let (st, b) = sb
        .admin_post(
            "/admin/bridge/transfer",
            json!({ "from_ledger": "main", "to_ledger": "eden", "from_address": alice_addr,
                    "to_address": alice_addr, "amount": (rest_free + d("1")).to_string() }),
        )
        .await;
    println!("[vesting] bridge free balance + 1 (only the locked 30 could cover it) → {st} {b}");
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(b["error"].as_str().is_some_and(|e| e.contains("insufficient balance")), "{b}");
    let main_after = sb.get_balance("main", &alice_addr).await?;

    // ── lock persisté sans mint, livré par la relance, une fois ──
    let (oid, input) = native_utxo(&sb, &alice_addr, |o| o.txid != vest_block || o.index != 0).await?;
    let rest = (input - d("20")).to_string();
    let lock = |change: Vec<TxOutput>| PlainPayload::BridgeLock {
        inputs: vec![TxInput { out: oid.clone() }],
        amount: "20".into(),
        asset_id: None,
        dest_ledger_id: "eden".into(),
        dest_address: alice_addr.clone(),
        change,
    };
    let (st, reason, lock_id) =
        submit_plain_signed_by(&sb, None, &sb.admin_wallet, lock(vec![TxOutput::new(alice_addr.clone(), rest.clone(), None)]))
            .await?;
    sleep(Duration::from_millis(300)).await;
    let main_locked = sb.get_balance("main", &alice_addr).await?;
    let eden_before_retry = sb.get_balance("eden", &alice_addr).await?;
    println!("[pending] raw BridgeLock 20 (+ change {rest}) without a mint → {st} {reason:?} ; alice main = {main_locked} ; eden = {eden_before_retry}");
    assert!(st.is_success(), "{reason}");
    assert_eq!(main_locked, main_after - d("20"), "only the locked amount left main");
    let retry = json!({ "from_ledger": "main", "lock_block_id": lock_id });
    let (st, b) = sb.admin_post("/admin/bridge/retry", retry.clone()).await;
    sleep(Duration::from_millis(300)).await;
    let eden_after = sb.get_balance("eden", &alice_addr).await?;
    println!("[pending] POST /admin/bridge/retry → {st} {b} ; alice eden = {eden_after}");
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(eden_after, eden_before_retry + d("20"));
    let (st, b) = sb.admin_post("/admin/bridge/retry", retry).await;
    sleep(Duration::from_millis(300)).await;
    let eden_again = sb.get_balance("eden", &alice_addr).await?;
    println!("[pending] second retry → {st} {b} ; alice eden = {eden_again}");
    assert_eq!((st, code(&b)), (StatusCode::CONFLICT, 3050), "already minted: {b}");
    assert_eq!(eden_again, eden_after, "a lock is minted once");
    assert_supply_under_cap(&sb, "after bridge").await?;
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 5c. Règlement des gains de jeu (0.36.0 B1)
// ═══════════════════════════════════════════════════════════════════════════


/// 0.36.0 B1d — l'interrupteur et la politique du jeu vivent dans la config
/// d'`eden` : l'opérateur la gouverne par `/l/eden/admin/governance/*`. La
/// proposition est sur le DAG d'`eden` (pas sur `main`), un `enact` avant le
/// préavis est refusé (`3071`), et la tâche d'application la traite une fois
/// le préavis écoulé — sans toucher la config de `main`.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn a_custom_ledger_is_governed_on_its_own_dag() -> Result<()> {
    use pms_storage::GovernanceStorage;
    let sb = boot_closed_loop(None).await?;
    sb.create_ledger("eden", "eden-net", "eden", "EDN").await?;
    assert_eq!(wait_ledger_closed(&sb, "eden").await, "closed_loop");
    let eden = sb.state.ledger_mgr.as_ref().unwrap().get("eden").unwrap();
    let main_store = &sb.state.store;
    let switch_on = |store: &dyn ConfigStorage| {
        store.get_runtime_config().map(|c| c.features.get(Feature::GameSettlement)).unwrap_or(false)
    };

    let on = ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true };
    let (st, body) = sb
        .admin_post_ledger(
            "eden",
            "/admin/governance/propose",
            json!({ "update": update_json(&on), "tier": "policy", "reason": "B1d" }),
        )
        .await;
    println!("[eden] propose game switch ON → {st} {body}");
    assert_eq!(st, StatusCode::OK, "{body}");
    let id = body["proposal_id"].as_str().context("proposal_id")?.to_string();
    let notice = body["enact_after_ms"].as_u64().unwrap() - body["announced_at_ms"].as_u64().unwrap();
    assert_eq!(notice, 15 * DAY_MS, "a loosening waits the full Policy notice");
    let on_eden = eden.store.list_governance_proposals()?.iter().any(|p| p.proposal_id == id);
    let on_main = main_store.list_governance_proposals()?.iter().any(|p| p.proposal_id == id);
    println!("[eden] proposal on eden's DAG = {on_eden}, on main's = {on_main}");
    assert!(on_eden && !on_main);

    let (st, body) = sb
        .admin_post_ledger("eden", &format!("/admin/governance/enact/{id}"), json!({ "reason": "too early" }))
        .await;
    println!("[eden] enact before the notice → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::CONFLICT, 3071));
    assert!(!switch_on(eden.store.as_ref()));

    // Préavis écoulé (proposition antidatée), appliquée par la VRAIE tâche.
    propose_due_on(&sb, "eden", "b1d-due", on.clone()).await?;
    pms_server::api::governance_enact_tick(&sb.state).await;
    let status = eden
        .store
        .list_governance_proposals()?
        .into_iter()
        .find(|p| p.proposal_id == "b1d-due")
        .map(|p| p.status);
    println!(
        "[eden] after the tick: b1d-due = {status:?}, eden switch = {}, main switch = {}",
        switch_on(eden.store.as_ref()),
        switch_on(main_store.as_ref())
    );
    assert_eq!(status, Some(pms_config::GovernanceStatus::Enacted));
    assert!(switch_on(eden.store.as_ref()), "eden's config changed");
    assert!(!switch_on(main_store.as_ref()), "main's config untouched");
    Ok(())
}

/// Le chemin réel d'un service de jeu sous `closed_loop`, sur `eden` :
/// clé API restreinte à `/v1/game`, `prepare` → signature de la clé de service
/// → `settle`. Les joueurs reçoivent exactement leurs gains ; un lot rejoué,
/// un dépassement du budget du jour ou du plafond d'un joueur reçoivent leur
/// code stable ; la clé du jeu n'ouvre rien d'autre.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn a_game_service_settles_its_gains_within_the_budget() -> Result<()> {
    let sb = boot_closed_loop(None).await?;
    sb.create_ledger("eden", "eden-net", "eden", "EDN").await?;
    assert_eq!(wait_ledger_closed(&sb, "eden").await, "closed_loop");
    let (st, b) = sb
        .admin_post_ledger(
            "eden",
            "/admin/tokens/create",
            json!({ "asset_id": "edenite", "symbol": "EDN", "name": "Edenite", "decimals": 8, "max_supply": "1000000" }),
        )
        .await;
    anyhow::ensure!(st.is_success(), "token create: {st} {b}");

    let service = Wallet::from_seed(&[0x6A; 32], None).unwrap();
    govern_on(&sb, "eden", "game-switch", ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true }).await?;
    govern_on(
        &sb,
        "eden",
        "game-policy",
        ConfigUpdate::SetGamePolicy {
            asset_id: "edenite".into(),
            policy: Some(pms_config::GamePolicy {
                service_keys: [service.public_key_hex.clone()].into_iter().collect(),
                daily_budget: "100".into(),
                max_per_output: "30".into(),
                max_outputs_per_batch: 5,
                max_per_wallet_per_day: "40".into(),
            }),
        },
    )
    .await?;
    let today = pms_config::utc_day(pms_utils::ts_ms());
    let (st, r) = submit_raw_plain_on(&sb, Some("eden"), PlainPayload::ChainDay { day: today }).await?;
    anyhow::ensure!(st.is_success(), "chain day: {st} {r}");
    sleep(Duration::from_millis(300)).await;

    let game_key = api_key(&sb, "edenite-pms", &["/v1/game"]).await?;
    let call = |path: &str, body: Value| {
        sb.client
            .post(format!("{}/l/eden{path}", sb.base_url))
            .header("X-API-Key", &game_key)
            .json(&body)
            .send()
    };
    let settle = |batch: &str, payouts: Value| {
        let (batch, payouts) = (batch.to_string(), payouts);
        let service = service.clone();
        async move {
            let r = call("/v1/game/settle/prepare", json!({ "asset_id": "edenite", "batch_id": batch, "payouts": payouts }))
                .await?;
            let st = r.status();
            let prep: Value = r.json().await?;
            anyhow::ensure!(st.is_success(), "prepare: {st} {prep}");
            let sig = service.sign(prep["message_hex"].as_str().unwrap_or_default()).unwrap();
            let r = call(
                "/v1/game/settle",
                json!({ "asset_id": "edenite", "batch_id": batch, "day": prep["day"], "payouts": payouts,
                        "service_pubkey_hex": service.public_key_hex, "service_signature_b64": sig }),
            )
            .await?;
            let st = r.status();
            let body: Value = r.json().await.unwrap_or(json!({}));
            Ok::<_, anyhow::Error>((st, body))
        }
    };
    let players: Vec<String> = (0..6).map(|_| Wallet::generate().get_address("8e")).collect();

    let first = json!([{ "address": players[0], "amount": "10" }, { "address": players[1], "amount": "20.5" }]);
    let (st, body) = settle("lot-1", first.clone()).await?;
    sleep(Duration::from_millis(300)).await;
    let (p0, p1) = (sb.get_asset_balance("eden", &players[0], Some("edenite")).await?, sb.get_asset_balance("eden", &players[1], Some("edenite")).await?);
    println!("[settle] lot-1 (10 + 20.5) → {st} {body} ; players = {p0}, {p1}");
    assert_eq!(st, StatusCode::CREATED, "{body}");
    assert_eq!((p0, p1), (d("10"), d("20.5")));
    // Le gain apparaît dans le fil du joueur, comme une récompense entrante.
    let feed = sb.activity_items_on("eden", &players[1]).await?;
    let rewards: Vec<_> = feed.iter().filter(|i| i["activity_type"] == "game_reward").collect();
    println!("[settle] activity of player 1 = {:?}", feed.iter().map(|i| (&i["activity_type"], &i["direction"], &i["amount"], &i["asset_id"])).collect::<Vec<_>>());
    assert_eq!(rewards.len(), 1, "{feed:?}");
    assert_eq!((rewards[0]["direction"].as_str(), rewards[0]["amount"].as_str(), rewards[0]["asset_id"].as_str()), (Some("in"), Some("20.5"), Some("edenite")));

    let (st, body) = settle("lot-1", first).await?;
    println!("[settle] lot-1 again → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::CONFLICT, 3050));

    let (st, body) = settle("lot-2", json!([{ "address": players[0], "amount": "30.00000001" }])).await?;
    println!("[settle] 30.00000001 to one player (cap 30/payout) → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::UNPROCESSABLE_ENTITY, 3077));
    let (st, body) = settle("lot-3", json!([{ "address": players[1], "amount": "20" }])).await?;
    println!("[settle] +20 to the player who has 20.5 (cap 40/day) → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::TOO_MANY_REQUESTS, 5042));
    assert_eq!(body["message"], json!("Game payout limit hit for a recipient"));

    let more = json!([
        { "address": players[2], "amount": "30" }, { "address": players[3], "amount": "30" },
        { "address": players[4], "amount": "9.5" }
    ]);
    let (st, body) = settle("lot-4", more).await?;
    println!("[settle] lot-4 (30 + 30 + 9.5 → 100 of 100) → {st} {body}");
    assert_eq!(st, StatusCode::CREATED, "{body}");
    sleep(Duration::from_millis(300)).await;
    let (st, body) = settle("lot-5", json!([{ "address": players[5], "amount": "0.00000001" }])).await?;
    println!("[settle] one more unit → {st} {body}");
    assert_eq!((st, code(&body)), (StatusCode::TOO_MANY_REQUESTS, 5041));
    assert_eq!(sb.get_asset_balance("eden", &players[5], Some("edenite")).await?, Decimal::ZERO);

    let r = sb
        .client
        .get(format!("{}/l/eden/v1/game/budget?asset_id=edenite", sb.base_url))
        .header("X-API-Key", &game_key)
        .send()
        .await?;
    let budget: Value = r.json().await?;
    println!("[budget] {budget}");
    assert_eq!(budget["daily_budget"], json!("100"));
    assert_eq!(budget["emitted"], json!("100"));
    assert_eq!(budget["remaining"], json!("0"));

    let (st, body) = key_get(&sb, "/v1/supply", Some(&game_key), None).await;
    println!("[scope] the game key on /v1/supply → {st} code={}", code(&body));
    assert_eq!((st, code(&body)), (StatusCode::FORBIDDEN, 1040));
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. Rotation de la clé Coordinator
// ═══════════════════════════════════════════════════════════════════════════

/// Une rotation de la clé Coordinator sous `closed_loop` :
/// - une rotation signée par une autre clé est refusée ;
/// - après la vraie rotation (fenêtre 0), l'ancienne clé n'a plus d'autorité,
///   la nouvelle en a ;
/// - la nouvelle clé reste soumise au profil : mint sans voie refusé, sortie
///   du profil par bloc brut refusée.
///
/// Dernier test du scénario : le serveur de la sandbox signe encore avec
/// l'ancienne clé, donc rien n'est forgé par HTTP après la rotation.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn closed_loop_survives_a_coordinator_key_rotation() -> Result<()> {
    let sb = boot_closed_loop(None).await?;
    let old = sb.admin_wallet.clone();
    let new = Wallet::generate();
    let rotate = |signer_pk: String| PlainPayload::CoordinatorKeyRotate {
        old_pk: signer_pk,
        new_pk: new.encoded_public_key(),
        grace_window_seconds: 0,
        authorization: None,
    };
    let tighten = || {
        PlainPayload::ConfigUpdate(ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: false })
    };

    let intruder = Wallet::generate();
    let (st, reason, _) = submit_plain_signed_by(&sb, None, &intruder, rotate(old.encoded_public_key())).await?;
    println!("[rotate] signed by an intruder → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("signed by unauthorized key") && reason.contains("Expected Coordinator"), "{reason}");

    let (st, reason, _) = submit_plain_signed_by(&sb, None, &old, rotate(old.encoded_public_key())).await?;
    println!("[rotate] old → new (grace 0) → {st} {reason:?}");
    assert!(st.is_success(), "{reason}");

    // Le serveur suit la clé EN VIGUEUR (0.37.0 B4b), pas la clé du TOML : son
    // propre wallet (l'ancienne clé) n'est plus le Coordinator, et il annonce la
    // nouvelle clé sans republier la clé X25519 périmée du TOML.
    let current = sb.state.coordinator_public_key();
    println!("[after] server sees coordinator = {:?}", current.as_deref().map(|k| &k[..20]));
    assert_eq!(current.as_deref(), Some(new.encoded_public_key().as_str()));
    assert!(!sb.state.is_coordinator(), "the node still holding the old key is no longer the Coordinator");
    let (st, info) = sb.admin_get("/v1/coordinator/info").await;
    println!("[after] /v1/coordinator/info → {st} is_coordinator={} x25519={:?}", info["is_coordinator"], info["x25519_pubkey"]);
    assert!(st.is_success());
    assert_eq!(info["is_coordinator"], json!(false));
    assert_eq!(info["secp256k1_pubkey"], json!(new.encoded_public_key()));
    assert_eq!(info["x25519_pubkey"], json!(""));

    let (st, reason, _) = submit_plain_signed_by(&sb, None, &old, tighten()).await?;
    println!("[after] old key, raw tighten → {st} {reason:?}");
    assert!(!st.is_success(), "the old key has no authority left");
    let (st, reason, _) = submit_plain_signed_by(&sb, None, &new, tighten()).await?;
    println!("[after] new key, raw tighten → {st} {reason:?}");
    assert!(st.is_success(), "the new key holds the authority: {reason}");

    let someone = Wallet::generate().get_address("8e");
    let (st, reason, _) = submit_plain_signed_by(&sb, None, &new, mint_payload(&someone, "5", None)).await?;
    println!("[after] new key, raw Mint (no claim) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("must declare its emission claim"), "{reason}");
    let leave = ConfigUpdate::SetLaunchProfile { profile: LaunchProfile::Open, genesis_supply: None };
    let (st, reason, _) = submit_plain_signed_by(&sb, None, &new, PlainPayload::ConfigUpdate(leave)).await?;
    println!("[after] new key, raw SetLaunchProfile(open) → {st} {reason:?}");
    assert!(!st.is_success());
    assert!(reason.contains("raw ConfigUpdate must tighten"), "{reason}");
    assert_eq!(launch_profile(&sb).await, "closed_loop");
    Ok(())
}
