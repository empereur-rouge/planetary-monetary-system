//! Émission de PMS natif sous `closed_loop` — chemins RÉELS du serveur
//! (0.35.0 phase A3).
//!
//! - l'émission de base passe par le vrai `perform_daily_inflation_mint`
//!   (gate du serveur → bloc `Mint{claim: Baseline}` → `persist_block`) et le
//!   consensus en tient le compte ;
//! - l'on-ramp et le faucet sont refusés avec leurs codes stables, par le vrai
//!   routeur.
//!
//! Run : `cargo test -p pms-server --test closed_loop_emission_http -- --nocapture`

use std::str::FromStr;
use std::sync::Arc;

use axum::http::StatusCode;
use pms_config::{LaunchProfile, NetworkMode, Settings};
use pms_server::api::AppState;
use pms_server::api::launch_guard::enforce_launch_profile;
use pms_storage::{ClosedLoopSupplyStorage, ConfigStorage, PutResult};
use pms_testkit::{forge_signed_wire_block_for_test, post_json_admin};
use pms_types::{PayloadEnvelope, PlainPayload, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;
use serde_json::json;

const ADMIN_TOKEN: &str = "closed-loop-emission-test-admin";

/// État de test : le wallet du nœud est déclaré admin de mint (override dev
/// documenté de `validate_mint_policy`) et 1 000 000 PMS existent avant
/// l'entrée en boucle fermée.
async fn state_with_supply() -> anyhow::Result<AppState> {
    let (mut state, _store, meta) = pms_testkit::make_test_state().await?;
    state.admin_token = Some(ADMIN_TOKEN.to_string());
    // SAFETY: tous les tests du fichier écrivent la même clé (wallet de nœud du testkit).
    unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", state.node_wallet.encoded_public_key()) };
    let holder = Wallet::from_seed(&[11u8; 32], None).unwrap().get_address("8e");
    let adapter = state.srv.adapter_arc();
    let parents = adapter.top_tips(1).await?;
    let wb = forge_signed_wire_block_for_test(
        parents,
        &meta,
        &state.node_wallet,
        1,
        Some(PayloadEnvelope::Plain(PlainPayload::Mint {
            outputs: vec![TxOutput::new(holder, "1000000".to_string(), None)],
            claim: None,
        })),
    );
    let r = adapter.persist_block(&wb).await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "initial supply: {r:?}");
    Ok(state)
}

fn closed_loop_settings(state: &AppState) -> Settings {
    let mut s = (*state.settings).clone();
    s.network.mode = NetworkMode::Testnet;
    s.launch.profile = Some(LaunchProfile::ClosedLoop);
    s
}

async fn supply(state: &AppState) -> Decimal {
    state.srv.adapter_arc().circulating_supply().await.0
}

/// L'émission de base réelle passe le consensus sous `closed_loop`, est
/// comptée dans l'état de consensus, et ne peut pas émettre deux fois le budget
/// d'une même période.
#[tokio::test]
async fn baseline_inflation_is_counted_by_consensus() -> anyhow::Result<()> {
    let state = state_with_supply().await?;
    enforce_launch_profile(&state, &closed_loop_settings(&state)).await?;
    let entry = supply(&state).await;
    let at_entry = state.store.closed_loop_supply()?;
    println!("entry: supply={entry} cap={:?}", at_entry.issued_cap);
    assert_eq!(at_entry.issued_cap, Some(entry), "cap frozen at entry");

    let first = pms_server::fee_distribution::perform_daily_inflation_mint(&state).await?;
    let minted = Decimal::from_str(&first.total_distributed)?;
    let after = state.store.closed_loop_supply()?;
    println!(
        "inflation #1 → success={} minted={minted} block={:?}",
        first.success, first.reward_block_id
    );
    println!(
        "consensus: budget={} emitted={} cap={:?} supply={}",
        after.epoch.budget,
        after.epoch.emitted,
        after.issued_cap,
        supply(&state).await
    );
    assert!(first.success && minted > Decimal::ZERO, "baseline minted under closed_loop");
    assert_eq!(after.epoch.emitted, minted, "consensus counted exactly what was minted");
    assert_eq!(after.issued_cap, Some(entry + minted), "cap raised by the emission");
    assert_eq!(supply(&state).await, entry + minted);

    let second = pms_server::fee_distribution::perform_daily_inflation_mint(&state).await?;
    println!("inflation #2 (same period) → minted={}", second.total_distributed);
    assert_eq!(Decimal::from_str(&second.total_distributed)?, Decimal::ZERO);
    assert_eq!(supply(&state).await, entry + minted, "no second emission this period");
    Ok(())
}

/// Sous `closed_loop` : on-ramp `3073`, faucet `3075`. Hors `closed_loop`,
/// l'on-ramp éteint par gouvernance renvoie `3074`, et le faucet est refusé en
/// mode mainnet (`3075`). Aucun refus ne crée de supply.
#[tokio::test]
async fn onramp_and_faucet_are_refused_with_stable_codes() -> anyhow::Result<()> {
    let state = state_with_supply().await?;
    let app = pms_server::api::build_api_router(state.clone(), &state.settings);
    let start = supply(&state).await;
    let to = Wallet::from_seed(&[12u8; 32], None).unwrap().get_address("8e");

    // Profil open, interrupteur éteint par gouvernance (resserrage instantané).
    let (st, body) = post_json_admin(
        &app,
        "/admin/config",
        ADMIN_TOKEN,
        json!({ "SetFeature": { "feature": "fiat_onramp", "enabled": false } }),
    )
    .await;
    assert!(st.is_success(), "switching the on-ramp off: {st} {body}");
    let (st, body) = post_json_admin(
        &app,
        "/admin/onramp",
        ADMIN_TOKEN,
        json!({ "to": to, "amount": "5", "payment_ref": "stripe:ch_test" }),
    )
    .await;
    println!("open, fiat_onramp off: POST /admin/onramp → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3074));

    // Faucet en mode mainnet (permis en dev et testnet tant que le profil est ouvert).
    let mut mainnet_state = state.clone();
    let mut cfg = (*state._cfg).clone();
    cfg.network.mode = NetworkMode::Mainnet;
    mainnet_state._cfg = Arc::new(cfg);
    let mainnet_app = pms_server::api::build_api_router(mainnet_state, &state.settings);
    let (st, body) = post_json_admin(
        &mainnet_app,
        "/admin/faucet",
        ADMIN_TOKEN,
        json!({ "to": to, "amount": "5" }),
    )
    .await;
    println!("mainnet mode: POST /admin/faucet → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3075));

    // Boucle fermée.
    enforce_launch_profile(&state, &closed_loop_settings(&state)).await?;
    let (st, body) = post_json_admin(
        &app,
        "/admin/onramp",
        ADMIN_TOKEN,
        json!({ "to": to, "amount": "5", "payment_ref": "stripe:ch_test" }),
    )
    .await;
    println!("closed_loop: POST /admin/onramp → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3073));
    let (st, body) = post_json_admin(
        &app,
        "/admin/faucet",
        ADMIN_TOKEN,
        json!({ "to": to, "amount": "5" }),
    )
    .await;
    println!("closed_loop (dev mode): POST /admin/faucet → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3075));

    assert_eq!(supply(&state).await, start, "no refused path created supply");
    assert!(
        !state.store.get_runtime_config()?.features.fiat_onramp,
        "on-ramp stays off"
    );
    Ok(())
}

/// Allocation initiale : un réseau neuf qui entre en `closed_loop` avec
/// `[launch] genesis_supply` enregistre ce montant dans le DAG (avec l'entrée),
/// puis le Coordinator en minte EXACTEMENT ce montant en trésorerie, une fois.
/// Un redémarrage ne re-minte rien ; un TOML qui déclare un autre montant fait
/// refuser le démarrage.
#[tokio::test]
async fn genesis_allocation_is_minted_once_at_boot() -> anyhow::Result<()> {
    let (state, store, _meta) = pms_testkit::make_test_state().await?;
    // SAFETY: même clé que les autres tests du fichier (wallet de nœud du testkit).
    unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", state.node_wallet.encoded_public_key()) };
    let mut settings = closed_loop_settings(&state);
    settings.launch.genesis_supply = Some("2500000".to_string());
    assert_eq!(supply(&state).await, Decimal::ZERO, "fresh network");

    enforce_launch_profile(&state, &settings).await?;
    let cfg = store.get_runtime_config()?;
    let st = state.store.closed_loop_supply()?;
    let treasury = state.treasury_address();
    let treasury_balance = state.srv.adapter_arc().balance_by_address(&treasury).await;
    println!(
        "first boot → DAG genesis_supply={:?} supply={} treasury={treasury_balance} genesis_done={} cap={:?}",
        cfg.genesis_supply,
        supply(&state).await,
        st.genesis_done,
        st.issued_cap
    );
    assert_eq!(cfg.genesis_supply.as_deref(), Some("2500000"), "recorded in the DAG");
    assert_eq!(supply(&state).await, Decimal::from(2_500_000));
    assert_eq!(treasury_balance, Decimal::from(2_500_000));
    assert!(st.genesis_done);
    assert_eq!(st.issued_cap, Some(Decimal::from(2_500_000)));

    enforce_launch_profile(&state, &settings).await?;
    println!("second boot → supply={}", supply(&state).await);
    assert_eq!(supply(&state).await, Decimal::from(2_500_000), "no second genesis");

    settings.launch.genesis_supply = Some("9999999".to_string());
    let err = enforce_launch_profile(&state, &settings)
        .await
        .expect_err("a different declared genesis must refuse the start");
    println!("toml genesis 9999999 vs DAG 2500000 → {err:#}");
    assert!(format!("{err:#}").contains("genesis_supply = 9999999 but the DAG recorded 2500000"));
    Ok(())
}
