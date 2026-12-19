//! Limites de transfert — chemins RÉELS du serveur (0.35.0 phase A6).
//!
//! - la garde de démarrage `enforce_launch_profile` amorce `[launch.limits]`
//!   au DAG par la voie de gouvernance, avec les adresses du Coordinator en
//!   exemption, puis refuse un TOML qui desserrerait ;
//! - la vraie tâche du jour du DAG (`chain_day_tick`) forge le `ChainDay` ;
//! - `/admin/config` pose une limite, et `/submit/block` renvoie le code stable
//!   `5040` quand le consensus refuse le transfert.
//!
//! Run : `cargo test -p pms-server --test transfer_limits_http -- --nocapture`

use std::str::FromStr;

use axum::http::StatusCode;
use pms_config::{ConfigUpdate, GovernanceStatus, GovernanceTier, LaunchLimits, LaunchProfile, NetworkMode, Settings};
use pms_server::api::AppState;
use pms_server::api::launch_guard::{coordinator_owned_addresses, enforce_launch_profile};
use pms_storage::{ConfigStorage, GovernanceStorage, PutResult};
use pms_testkit::{forge_signed_wire_block_for_test, post_json_admin, sign_tx_inputs};
use pms_types::{OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;
use serde_json::json;

const ADMIN_TOKEN: &str = "transfer-limits-test-admin";

fn expecting(state: &AppState, limits: Option<LaunchLimits>) -> Settings {
    let mut s = (*state.settings).clone();
    s.network.mode = NetworkMode::Testnet;
    s.launch.profile = Some(LaunchProfile::Open);
    s.launch.limits = limits;
    s
}

fn launch_limits(per_day: u32) -> LaunchLimits {
    LaunchLimits {
        max_native_per_transfer: Some("100".into()),
        max_transfers_per_day: Some(per_day),
        new_address_cooldown_days: Some(1),
        exempt: vec!["8e1exemptedgamepool".into()],
        ..LaunchLimits::default()
    }
}

/// Premier démarrage : `[launch.limits]` est écrit au DAG par UNE proposition
/// `Policy` au timelock nul, enactée ; les adresses du Coordinator s'ajoutent
/// aux exemptions. Redémarrage conforme : rien de réécrit. TOML plus lâche OU
/// plus strict que le DAG : refus de démarrer, rien d'écrit — le fichier
/// amorce, il ne gouverne pas.
#[tokio::test]
async fn boot_seeds_limits_then_requires_equality() -> anyhow::Result<()> {
    let (state, store, _meta) = pms_testkit::make_test_state().await?;
    assert!(!store.get_runtime_config()?.transfer_limits.is_active());

    enforce_launch_profile(&state, &expecting(&state, Some(launch_limits(10)))).await?;
    let cfg = store.get_runtime_config()?;
    let proposals = store.list_governance_proposals()?;
    let own = coordinator_owned_addresses(&state);
    println!("first boot → limits: {}", cfg.transfer_limits.summary());
    println!("coordinator-owned addresses exempted: {own:?}");
    assert_eq!(cfg.transfer_limits.max_transfers_per_day, Some(10));
    assert_eq!(cfg.transfer_limits.max_native_per_transfer.as_deref(), Some("100"));
    assert!(cfg.transfer_limits.exempt.contains("8e1exemptedgamepool"));
    assert!(!own.is_empty());
    for a in &own {
        assert!(cfg.transfer_limits.exempt.contains(a), "coordinator address {a} exempted");
    }
    assert_eq!(proposals.len(), 1);
    let p = &proposals[0];
    println!("   proposal: {} tier={} status={}", p.update.description(), p.tier.as_str(), p.status.as_str());
    assert!(matches!(p.update, ConfigUpdate::SetTransferLimits { .. }));
    assert_eq!(p.tier, GovernanceTier::Policy);
    assert_eq!(p.status, GovernanceStatus::Enacted);
    assert_eq!(p.enact_after_ms, p.announced_at_ms, "a tightening: zero notice");

    enforce_launch_profile(&state, &expecting(&state, Some(launch_limits(10)))).await?;
    assert_eq!(store.list_governance_proposals()?.len(), 1, "conforming restart writes nothing");

    let err = enforce_launch_profile(&state, &expecting(&state, Some(launch_limits(20))))
        .await
        .expect_err("a looser TOML must refuse to start");
    let err = format!("{err:#}");
    println!("TOML 20/day vs DAG 10/day → {err}");
    assert!(err.contains("would loosen") && err.contains("Policy proposal, 15 days"));
    assert_eq!(store.get_runtime_config()?.transfer_limits.max_transfers_per_day, Some(10));
    assert_eq!(store.list_governance_proposals()?.len(), 1, "no block written");

    let err = enforce_launch_profile(&state, &expecting(&state, Some(launch_limits(3))))
        .await
        .expect_err("a stricter TOML must not override the DAG either");
    let err = format!("{err:#}");
    println!("TOML 3/day vs DAG 10/day → {err}");
    assert!(err.contains("is stricter than") && err.contains("POST /admin/config"));
    assert_eq!(store.get_runtime_config()?.transfer_limits.max_transfers_per_day, Some(10));
    assert_eq!(store.list_governance_proposals()?.len(), 1, "no block written");
    Ok(())
}

/// La vraie tâche du jour du DAG : rien tant qu'aucune limite ne dépend du
/// jour ; ensuite un `ChainDay` du jour UTC, une seule fois.
#[tokio::test]
async fn chain_day_task_writes_the_day_once_when_needed() -> anyhow::Result<()> {
    let (mut state, store, _meta) = pms_testkit::make_test_state().await?;
    state.admin_token = Some(ADMIN_TOKEN.to_string());
    let now = pms_utils::ts_ms();
    let today = pms_config::utc_day(now);
    let adapter = state.srv.adapter_arc();

    let idle = pms_server::api::chain_day_tick(&state, now).await;
    println!("no limits → tick wrote {idle:?}, chain_day={:?}", adapter.chain_day());
    assert!(idle.is_empty());
    assert_eq!(adapter.chain_day(), Some(0));

    let app = pms_server::api::build_api_router(state.clone(), &state.settings);
    let (st, body) = post_json_admin(
        &app,
        "/admin/config",
        ADMIN_TOKEN,
        json!({ "SetTransferLimits": { "limits": { "max_transfers_per_day": 5 } } }),
    )
    .await;
    println!("POST /admin/config SetTransferLimits(5/day) → {st} {body}");
    assert!(st.is_success(), "{st} {body}");
    assert_eq!(store.get_runtime_config()?.transfer_limits.max_transfers_per_day, Some(5));

    let wrote = pms_server::api::chain_day_tick(&state, now).await;
    let again = pms_server::api::chain_day_tick(&state, now).await;
    println!("limits on → tick wrote {wrote:?}, second tick {again:?}, chain_day={:?}", adapter.chain_day());
    assert_eq!(wrote, vec![(state.ledger_id.clone(), today)]);
    assert!(again.is_empty(), "the day is written once");
    assert_eq!(adapter.chain_day(), Some(today));
    Ok(())
}

/// `/submit/block` d'un transfert au-dessus du plafond : `429` + code `5040`,
/// message public vague, aucun mouvement ; sous le plafond : `202`.
#[tokio::test]
async fn submit_block_over_the_cap_returns_5040() -> anyhow::Result<()> {
    let (mut state, _store, meta) = pms_testkit::make_test_state().await?;
    state.admin_token = Some(ADMIN_TOKEN.to_string());
    // SAFETY: tous les tests du fichier écrivent la même clé (wallet de nœud du testkit).
    unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", state.node_wallet.encoded_public_key()) };
    let app = pms_server::api::build_api_router(state.clone(), &state.settings);
    let adapter = state.srv.adapter_arc();
    let alice = Wallet::from_seed(&[31u8; 32], None).unwrap();
    let alice_a = alice.get_address("8e");
    let bob_a = Wallet::from_seed(&[32u8; 32], None).unwrap().get_address("8e");

    let mut nonce = 0;
    let mut block = |payload: PlainPayload, parents: Vec<String>| {
        nonce += 1;
        forge_signed_wire_block_for_test(parents, &meta, &state.node_wallet, nonce, Some(PayloadEnvelope::Plain(payload)))
    };
    let mint = block(
        PlainPayload::Mint {
            outputs: vec![TxOutput::new(alice_a.clone(), "1000".to_string(), None)],
            claim: None,
        },
        adapter.top_tips(1).await?,
    );
    assert!(matches!(adapter.persist_block(&mint).await?, PutResult::Inserted));

    let (st, body) = post_json_admin(
        &app,
        "/admin/config",
        ADMIN_TOKEN,
        json!({ "SetTransferLimits": { "limits": { "max_native_per_transfer": "100" } } }),
    )
    .await;
    assert!(st.is_success(), "{st} {body}");

    let input = OutputId { txid: mint.id.clone(), index: 0 };
    let tx = |amount: &str| {
        let change = Decimal::from(1000) - Decimal::from_str(amount).unwrap() - Decimal::ONE;
        sign_tx_inputs(
            &alice,
            &Transaction {
                inputs: vec![TxInput { out: input.clone() }],
                outputs: vec![
                    TxOutput::new(bob_a.clone(), amount.to_string(), None),
                    TxOutput::new(alice_a.clone(), change.to_string(), None),
                ],
                fee: "1".into(),
                unlocks: vec![],
            },
            &meta.network_id,
        )
    };
    let over = block(PlainPayload::TxUtxo(tx("150")), adapter.top_tips(1).await?);
    let (st, body) = post_json_admin(&app, "/submit/block", ADMIN_TOKEN, serde_json::to_value(&over)?).await;
    println!("POST /submit/block alice → bob 150 (cap 100) → {st} {body}");
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], json!(5040));
    assert_eq!(body["message"], json!("Transfer limit reached"));
    assert_eq!(adapter.balance_by_address(&bob_a).await, Decimal::ZERO);

    let ok = block(PlainPayload::TxUtxo(tx("100")), adapter.top_tips(1).await?);
    let (st, body) = post_json_admin(&app, "/submit/block", ADMIN_TOKEN, serde_json::to_value(&ok)?).await;
    println!("POST /submit/block alice → bob 100 → {st} {body}");
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(adapter.balance_by_address(&bob_a).await, Decimal::from(100));
    Ok(())
}
