//! Profil de lancement `closed_loop` — garde de démarrage et refus HTTP
//! (0.35.0 phase A2).
//!
//! Tout passe par le VRAI code : `enforce_launch_profile` (celui que `serve_api`
//! appelle avant de servir), le vrai routeur (`build_api_router`), le vrai
//! `persist_block` derrière `do_propose` / `do_enact`, et un RocksDB temporaire.
//! Le binaire réel est couvert par `scripts/e2e-launch-profile.sh`.
//!
//! Run : `cargo test -p pms-server --test launch_profile_guard -- --nocapture`

use std::sync::Arc;

use axum::http::StatusCode;
use pms_config::{ConfigUpdate, Feature, GovernanceStatus, LaunchProfile, NetworkMode, Settings};
use pms_server::api::AppState;
use pms_server::api::launch_guard::enforce_launch_profile;
use pms_storage::rocks_store::store::RocksStore;
use pms_storage::{ConfigStorage, GovernanceStorage};
use pms_testkit::post_json_admin;
use serde_json::json;

const ADMIN_TOKEN: &str = "launch-guard-test-admin";

/// Settings du test, avec le profil attendu et un mode « déployé ».
fn expecting(base: &Settings, profile: Option<LaunchProfile>) -> Settings {
    let mut s = base.clone();
    s.network.mode = NetworkMode::Testnet;
    s.launch.profile = profile;
    s
}

/// Un moteur de test dont le premier démarrage a adopté `closed_loop`.
async fn closed_loop_state() -> anyhow::Result<(AppState, Arc<RocksStore>, Settings)> {
    let (mut state, store, _meta) = pms_testkit::make_test_state().await?;
    state.admin_token = Some(ADMIN_TOKEN.to_string());
    let settings = expecting(&state.settings, Some(LaunchProfile::ClosedLoop));
    enforce_launch_profile(&state, &settings).await?;
    Ok((state, store, settings))
}

/// Le refus de démarrer, en texte (avec la chaîne des causes).
async fn boot_error(state: &AppState, settings: &Settings) -> String {
    let err = enforce_launch_profile(state, settings)
        .await
        .expect_err("the engine must refuse to start");
    format!("{err:#}")
}

/// Le TOML attend `closed_loop`, le DAG est ouvert : le démarrage écrit l'entrée
/// en boucle fermée au DAG par la VOIE DE GOUVERNANCE (proposition annoncée +
/// enact), éteint les interrupteurs interdits, puis un second démarrage est
/// conforme sans rien réécrire.
#[tokio::test]
async fn boot_adopts_closed_loop_through_governance() -> anyhow::Result<()> {
    let (state, store, _meta) = pms_testkit::make_test_state().await?;
    let settings = expecting(&state.settings, Some(LaunchProfile::ClosedLoop));

    let before = store.get_runtime_config()?;
    println!(
        "before: profile={} fiat_onramp={} fungible_market={}",
        before.launch_profile.as_str(),
        before.features.fiat_onramp,
        before.features.fungible_market
    );
    assert_eq!(before.launch_profile, LaunchProfile::Open);
    assert!(before.features.fiat_onramp, "the on-ramp exists and is on in open mode");

    enforce_launch_profile(&state, &settings).await?;
    let after = store.get_runtime_config()?;
    let proposals = store.list_governance_proposals()?;
    println!(
        "first boot → profile={} fiat_onramp={} fungible_market={} ; proposals={}",
        after.launch_profile.as_str(),
        after.features.fiat_onramp,
        after.features.fungible_market,
        proposals.len()
    );
    assert_eq!(after.launch_profile, LaunchProfile::ClosedLoop);
    assert!(!after.features.fiat_onramp, "on-ramp forced off");
    assert!(!after.features.fungible_market, "fungible market forced off");
    assert_eq!(proposals.len(), 1, "exactly one governance proposal");
    let p = &proposals[0];
    println!(
        "   proposal {} : {} tier={} status={} announced={} enact_after={}",
        p.proposal_id,
        p.update.description(),
        p.tier.as_str(),
        p.status.as_str(),
        p.announced_at_ms,
        p.enact_after_ms
    );
    assert_eq!(
        p.update,
        ConfigUpdate::SetLaunchProfile {
            profile: LaunchProfile::ClosedLoop,
            genesis_supply: None,
        }
    );
    assert_eq!(p.status, GovernanceStatus::Enacted);
    assert_eq!(p.enact_after_ms, p.announced_at_ms, "a tightening: zero notice");

    enforce_launch_profile(&state, &settings).await?;
    let n = store.list_governance_proposals()?.len();
    println!("second boot → proposals={n}");
    assert_eq!(n, 1, "a conforming restart rewrites nothing");
    Ok(())
}

/// Le TOML ne peut pas faire quitter la boucle : `open` attendu contre un DAG en
/// `closed_loop` fait refuser le démarrage, sans rien écrire.
#[tokio::test]
async fn boot_refuses_a_toml_that_would_leave_closed_loop() -> anyhow::Result<()> {
    let (state, store, settings) = closed_loop_state().await?;
    let err = boot_error(&state, &expecting(&settings, Some(LaunchProfile::Open))).await;
    println!("toml open vs dag closed_loop → {err}");
    assert!(err.contains("45 days"), "names the governance path: {err}");
    assert_eq!(store.get_runtime_config()?.launch_profile, LaunchProfile::ClosedLoop);
    assert_eq!(store.list_governance_proposals()?.len(), 1, "no block written");
    Ok(())
}

/// Un interrupteur déclaré dans `[features]` qui ne correspond pas au DAG fait
/// refuser le démarrage, en nommant l'interrupteur.
#[tokio::test]
async fn boot_refuses_a_feature_mismatch_and_names_it() -> anyhow::Result<()> {
    let (state, _store, mut settings) = closed_loop_state().await?;
    settings.features.insert(Feature::FiatOnramp, true);
    let err = boot_error(&state, &settings).await;
    println!("[features] fiat_onramp=true vs dag → {err}");
    assert!(
        err.contains("[features] fiat_onramp = true but the DAG has false"),
        "got: {err}"
    );
    Ok(())
}

/// Hors mode dev, `[launch] profile` est obligatoire : un déploiement qui
/// l'oublie ne démarre pas.
#[tokio::test]
async fn deployed_mode_requires_the_launch_table() -> anyhow::Result<()> {
    let (state, store, _meta) = pms_testkit::make_test_state().await?;
    let err = boot_error(&state, &expecting(&state.settings, None)).await;
    println!("testnet without [launch] → {err}");
    assert!(err.contains("[launch] profile is required in Testnet mode"), "got: {err}");
    assert_eq!(store.list_governance_proposals()?.len(), 0, "no block written");
    Ok(())
}

/// Sous `closed_loop`, allumer un interrupteur interdit est refusé en `403` +
/// code `3073` — par la proposition de gouvernance ET par `POST /admin/config` —
/// sans rien annoncer au DAG. Un interrupteur permis (`game_settlement`) reste
/// gouverné normalement : proposition annoncée, préavis Policy de 15 jours.
#[tokio::test]
async fn closed_loop_refuses_forbidden_switches_over_http() -> anyhow::Result<()> {
    let (state, store, settings) = closed_loop_state().await?;
    let app = pms_server::api::build_api_router(state.clone(), &settings);
    let proposals_before = store.list_governance_proposals()?.len();
    let post = |path: &'static str, body| post_json_admin(&app, path, ADMIN_TOKEN, body);

    let (st, body) = post(
        "/admin/governance/propose",
        json!({
            "update": { "SetFeature": { "feature": "market_pools", "enabled": true } },
            "tier": "Constitution",
            "reason": "open pools"
        }),
    )
    .await;
    println!("propose SetFeature(market_pools=true) → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3073));
    assert_eq!(
        body["message"],
        json!("the market_pools feature is forbidden by the network's closed_loop launch profile")
    );

    let (st, body) = post(
        "/admin/config",
        json!({ "SetFeature": { "feature": "fiat_onramp", "enabled": true } }),
    )
    .await;
    println!("POST /admin/config SetFeature(fiat_onramp=true) → {st} {body}");
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], json!(3073));

    // Caché dans un batch avec un resserrage : même refus.
    let (st, body) = post(
        "/admin/config",
        json!({ "BatchUpdate": [
            { "SetMintEnabled": { "enabled": false } },
            { "SetFeature": { "feature": "weighted_votes", "enabled": true } }
        ]}),
    )
    .await;
    println!("POST /admin/config Batch[mint off, weighted_votes on] → {st} {body}");
    assert_eq!(body["code"], json!(3073));
    assert_eq!(
        store.list_governance_proposals()?.len(),
        proposals_before,
        "no refused proposal reached the DAG"
    );
    assert!(
        store.get_runtime_config()?.mint_enabled,
        "the tightening half of the refused batch did not apply"
    );

    let (st, body) = post(
        "/admin/governance/propose",
        json!({
            "update": { "SetFeature": { "feature": "game_settlement", "enabled": true } },
            "tier": "Policy",
            "reason": "game service ready"
        }),
    )
    .await;
    let notice = body["enact_after_ms"].as_u64().unwrap_or(0)
        - body["announced_at_ms"].as_u64().unwrap_or(0);
    println!("propose SetFeature(game_settlement=true) → {st} notice={notice}ms");
    assert_eq!(st, StatusCode::OK, "a permitted switch can be proposed: {body}");
    assert_eq!(notice, 15 * 86_400_000, "Policy notice: 15 days");
    assert!(
        !store.get_runtime_config()?.features.game_settlement,
        "not applied before the notice"
    );
    Ok(())
}
