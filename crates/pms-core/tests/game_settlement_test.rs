//! Règlement des gains de jeu au consensus (0.36.0 B1) — `GameSettle`.
//!
//! Blocs forgés par le Coordinator de test et passés au VRAI `persist_block`
//! (le chemin de `/submit/block` et du P2P), sur RocksDB temporaire. Chaque
//! refus est vérifié par sa raison ET par les soldes inchangés. Politique des
//! tests : budget 100 EDN/jour, ≤ 30 par paiement, ≤ 5 paiements par lot,
//! ≤ 40 par identité et par jour.
//!
//! Run : `cargo test -p pms-core --test game_settlement_test -- --nocapture --test-threads=2`

use std::str::FromStr;
use std::sync::Arc;

use pms_config::{ConfigUpdate, Feature, GamePolicy, GovernanceTier};
use pms_core::net_adapter::{GAME_BATCH_REPLAY, GAME_BUDGET_EXHAUSTED, GAME_WALLET_CAP_REACHED};
use pms_core::{ConcurrentDag, CoreAdapter};
use pms_storage::{GameSettlementStorage, PutResult, TransferLimitStorage};
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::{Block, PayloadEnvelope, PlainPayload, TxOutput};
use pms_utils::compute_block_id;
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;

const ASSET: &str = "edenite";

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn today() -> u64 {
    pms_config::utc_day(pms_utils::ts_ms())
}

fn addr(seed: u8) -> String {
    Wallet::from_seed(&[seed; 32], None).unwrap().get_address("8e")
}

fn service(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

fn pay(to: &str, amount: &str) -> TxOutput {
    TxOutput::new(to.to_string(), amount.to_string(), Some(ASSET.to_string()))
}

fn policy(keys: &[&Wallet]) -> GamePolicy {
    GamePolicy {
        service_keys: keys.iter().map(|w| w.public_key_hex.clone()).collect(),
        daily_budget: "100".into(),
        max_per_output: "30".into(),
        max_outputs_per_batch: 5,
        max_per_wallet_per_day: "40".into(),
    }
}

/// Lot signé par `signer` sur `signed` ; `outputs` peut différer (falsification).
fn batch(
    e: &ConsensusEngine,
    signer: &Wallet,
    batch_id: &str,
    day: u64,
    signed: &[TxOutput],
    outputs: Vec<TxOutput>,
) -> PlainPayload {
    let msg = pms_types::game_settle_signing_message(&e.meta.network_id, "main", ASSET, batch_id, day, signed);
    PlainPayload::GameSettle {
        asset_id: ASSET.into(),
        batch_id: batch_id.into(),
        day,
        outputs,
        service_pubkey_hex: signer.public_key_hex.clone(),
        service_signature_b64: signer.sign(&msg).unwrap(),
    }
}

/// Lot signé honnêtement.
fn honest(e: &ConsensusEngine, signer: &Wallet, batch_id: &str, day: u64, outputs: Vec<TxOutput>) -> PlainPayload {
    batch(e, signer, batch_id, day, &outputs.clone(), outputs)
}

async fn edn(e: &ConsensusEngine, a: &str) -> Decimal {
    e.adapter.balance_by_address_and_asset(a, Some(ASSET)).await
}

/// Moteur avec l'actif `edenite` enregistré (comme le fait `/admin/tokens/create`).
async fn engine(tag: &str) -> anyhow::Result<ConsensusEngine> {
    engine_with(tag, "1000000", None).await
}

/// Idem, avec `max_supply` et, si donnée, une autorité de mint custodiale.
async fn engine_with(tag: &str, max_supply: &str, authority: Option<&str>) -> anyhow::Result<ConsensusEngine> {
    let e = ConsensusEngine::with_declared_coordinator(tag).await?;
    let authority = authority.map(str::to_string).unwrap_or_else(|| e.coord.wallet.public_key_hex.clone());
    let meta: pms_types::TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": ASSET, "symbol": "EDN", "name": "Edenite", "decimals": 8,
        "max_supply": max_supply, "creator": e.coord.wallet.public_key_hex,
        "mint_authority": authority,
    }))?;
    e.store.put_token(&meta)?;
    Ok(e)
}

/// Interrupteur allumé et politique posée, par la gouvernance (annonce il y a
/// 16 jours : le préavis Policy de 15 jours est écoulé), puis jour du DAG.
async fn armed(tag: &str, keys: &[&Wallet]) -> anyhow::Result<ConsensusEngine> {
    arm(engine(tag).await?, keys).await
}

async fn arm(mut e: ConsensusEngine, keys: &[&Wallet]) -> anyhow::Result<ConsensusEngine> {
    e.govern(
        "game-switch",
        ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true },
        GovernanceTier::Policy,
        16,
    )
    .await?;
    e.govern(
        "game-policy",
        ConfigUpdate::SetGamePolicy { asset_id: ASSET.into(), policy: Some(policy(keys)) },
        GovernanceTier::Policy,
        16,
    )
    .await?;
    let r = e.chain_day(today()).await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "chain day: {r:?}");
    Ok(e)
}

/// L'interrupteur, la politique, la clé, la signature, le jour et l'unicité du
/// lot sont tous vérifiés ; un lot valide crée exactement ses paiements, une
/// seule fois.
#[tokio::test]
async fn a_signed_batch_creates_within_the_bounds_and_only_once() -> anyhow::Result<()> {
    let game = service(7);
    let (alice, bob) = (addr(1), addr(2));
    let mut e = engine("gs-gates").await?;
    e.chain_day(today()).await?;

    let (off, _) = e.persist(honest(&e, &game, "b0", today(), vec![pay(&alice, "10")])).await?;
    println!("switch off            → {off:?}");
    assert!(rejected_for(&off, "game settle: the game_settlement switch is off"));
    e.govern(
        "game-switch",
        ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true },
        GovernanceTier::Policy,
        16,
    )
    .await?;
    let (no_policy, _) = e.persist(honest(&e, &game, "b0", today(), vec![pay(&alice, "10")])).await?;
    println!("no policy             → {no_policy:?}");
    assert!(rejected_for(&no_policy, "game settle: no game policy for asset edenite"));
    e.govern(
        "game-policy",
        ConfigUpdate::SetGamePolicy { asset_id: ASSET.into(), policy: Some(policy(&[&game])) },
        GovernanceTier::Policy,
        16,
    )
    .await?;

    let outputs = vec![pay(&alice, "10"), pay(&bob, "20")];
    let (ok, block) = e.persist(honest(&e, &game, "b1", today(), outputs.clone())).await?;
    println!("valid batch           → {ok:?} ; alice={} bob={}", edn(&e, &alice).await, edn(&e, &bob).await);
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    assert_eq!((edn(&e, &alice).await, edn(&e, &bob).await), (d("10"), d("20")));

    let (replay, _) = e.persist(honest(&e, &game, "b1", today(), outputs.clone())).await?;
    let intruder = service(8);
    let (stranger, _) = e.persist(honest(&e, &intruder, "b2", today(), outputs.clone())).await?;
    let (forged, _) = e
        .persist(batch(&e, &game, "b3", today(), &outputs, vec![pay(&alice, "30"), pay(&bob, "20")]))
        .await?;
    let (yesterday, _) = e.persist(honest(&e, &game, "b4", today() - 1, outputs.clone())).await?;
    println!("same batch again      → {replay:?}");
    println!("unregistered key      → {stranger:?}");
    println!("outputs changed after → {forged:?}");
    println!("another day           → {yesterday:?}");
    assert!(rejected_for(&replay, GAME_BATCH_REPLAY));
    assert!(rejected_for(&stranger, "game settle: service key not registered for this asset"));
    assert!(rejected_for(&forged, "game settle: invalid service signature"));
    assert!(rejected_for(&yesterday, "is not the current DAG day"));
    assert_eq!((edn(&e, &alice).await, edn(&e, &bob).await), (d("10"), d("20")), "no refusal moved EDN");

    e.wait_store("batch b1 recorded", |s| {
        s.settled_batch(&game.public_key_hex, "b1").ok().flatten().as_deref() == Some(block.as_str())
    })
    .await;
    Ok(())
}

/// Plafond par paiement, par lot, par identité et par jour, budget du jour —
/// au montant près ; et la forme des paiements.
#[tokio::test]
async fn every_bound_holds_to_the_last_unit() -> anyhow::Result<()> {
    let game = service(7);
    let mut e = armed("gs-bounds", &[&game]).await?;
    let w: Vec<String> = (10..20).map(addr).collect();

    let (big, _) = e.persist(honest(&e, &game, "p1", today(), vec![pay(&w[0], "30.00000001")])).await?;
    let six: Vec<TxOutput> = (0..6).map(|i| pay(&w[i], "1")).collect();
    let (wide, _) = e.persist(honest(&e, &game, "p2", today(), six)).await?;
    let mut locked = pay(&w[0], "1");
    locked.locked_until = Some(u64::MAX);
    let (lock, _) = e.persist(honest(&e, &game, "p3", today(), vec![locked])).await?;
    let native = TxOutput::new(w[0].clone(), "1".to_string(), None);
    let (pms, _) = e.persist(honest(&e, &game, "p4", today(), vec![native])).await?;
    println!("payout 30.00000001    → {big:?}");
    println!("6 payouts             → {wide:?}");
    println!("time-locked payout    → {lock:?}");
    println!("native PMS payout     → {pms:?}");
    assert!(rejected_for(&big, "game settle: payout 30.00000001 above the per-payout cap 30"));
    assert!(rejected_for(&wide, "game settle: 6 payouts, the batch cap is 1..=5"));
    assert!(rejected_for(&lock, "game settle: payouts must be plain, unlocked outputs"));
    assert!(rejected_for(&pms, "game settle: every payout must be in the batch asset"));

    // Identité : 30 puis 10 = 40 (le plafond) ; 0.00000001 de plus est refusé,
    // y compris réparti sur deux paiements d'un même lot.
    let (a1, _) = e.persist(honest(&e, &game, "w1", today(), vec![pay(&w[0], "30")])).await?;
    let (a2, _) = e.persist(honest(&e, &game, "w2", today(), vec![pay(&w[0], "10")])).await?;
    let (a3, _) = e.persist(honest(&e, &game, "w3", today(), vec![pay(&w[0], "0.00000001")])).await?;
    let (split, _) = e
        .persist(honest(&e, &game, "w4", today(), vec![pay(&w[1], "25"), pay(&w[1], "15.00000001")]))
        .await?;
    println!("wallet 30 → {a1:?} ; +10 → {a2:?} ; +0.00000001 → {a3:?} ; 25+15.00000001 in one batch → {split:?}");
    assert!(matches!(a1, PutResult::Inserted) && matches!(a2, PutResult::Inserted));
    assert!(rejected_for(&a3, GAME_WALLET_CAP_REACHED));
    assert!(rejected_for(&split, GAME_WALLET_CAP_REACHED));
    assert_eq!(edn(&e, &w[0]).await, d("40"));
    assert_eq!(edn(&e, &w[1]).await, Decimal::ZERO);

    // Budget : 40 déjà créés ; 30 + 30 = 100 pile ; 0.00000001 de plus refusé.
    let (b1, _) = e.persist(honest(&e, &game, "d1", today(), vec![pay(&w[2], "30"), pay(&w[3], "30")])).await?;
    let (b2, _) = e.persist(honest(&e, &game, "d2", today(), vec![pay(&w[4], "0.00000001")])).await?;
    let emitted = e.adapter.circulating_supply_by_asset(Some(ASSET)).await.0;
    println!("budget: +60 → {b1:?} ; +0.00000001 → {b2:?} ; edenite supply = {emitted}");
    assert!(matches!(b1, PutResult::Inserted), "{b1:?}");
    assert!(rejected_for(&b2, GAME_BUDGET_EXHAUSTED));
    assert!(rejected_for(&b2, "remaining=0"));
    assert_eq!(emitted, d("100"));
    Ok(())
}

/// Le kill-switch d'émission, le gel d'un destinataire et la suppression de
/// la politique coupent le règlement, instantanément.
#[tokio::test]
async fn kill_switch_freeze_and_policy_removal_stop_payouts() -> anyhow::Result<()> {
    let game = service(7);
    let mut e = armed("gs-stops", &[&game]).await?;
    let (alice, bob) = (addr(1), addr(2));

    let r = e.persist(PlainPayload::Freeze { address: bob.clone(), reason: "test".into() }).await?.0;
    assert!(matches!(r, PutResult::Inserted), "freeze: {r:?}");
    let (frozen, _) = e.persist(honest(&e, &game, "f1", today(), vec![pay(&alice, "1"), pay(&bob, "1")])).await?;
    println!("frozen recipient      → {frozen:?}");
    assert!(rejected_for(&frozen, "game settle: recipient address is frozen"));

    let removed = e.raw_config(ConfigUpdate::SetGamePolicy { asset_id: ASSET.into(), policy: None }).await?;
    println!("raw policy removal    → {removed:?}");
    assert!(matches!(removed, PutResult::Inserted), "removing is a tightening");
    let (gone, _) = e.persist(honest(&e, &game, "f2", today(), vec![pay(&alice, "1")])).await?;
    println!("after removal         → {gone:?}");
    assert!(rejected_for(&gone, "game settle: no game policy"));

    let mut e = armed("gs-kill", &[&game]).await?;
    let off = e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?;
    assert!(matches!(off, PutResult::Inserted), "{off:?}");
    let (killed, _) = e.persist(honest(&e, &game, "k1", today(), vec![pay(&alice, "1")])).await?;
    println!("kill-switch           → {killed:?}");
    assert!(rejected_for(&killed, "game settle: mint_enabled=false (kill-switch)"));
    assert_eq!(edn(&e, &alice).await, Decimal::ZERO);

    // Créer une politique est un desserrage : jamais par un bloc brut.
    let mut e = engine("gs-raw").await?;
    let raw = e
        .raw_config(ConfigUpdate::SetGamePolicy { asset_id: ASSET.into(), policy: Some(policy(&[&game])) })
        .await?;
    println!("raw policy creation   → {raw:?}");
    assert!(rejected_for(&raw, "raw ConfigUpdate must tighten"));
    Ok(())
}

/// Un nouveau jour du DAG rouvre le budget ; les totaux du jour survivent à un
/// redémarrage (RocksDB fait foi quand la RAM est vide).
#[tokio::test]
async fn the_day_reopens_the_budget_and_totals_survive_a_restart() -> anyhow::Result<()> {
    let game = service(7);
    let mut e = engine("gs-days").await?;
    e.govern(
        "game-switch",
        ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true },
        GovernanceTier::Policy,
        16,
    )
    .await?;
    e.govern(
        "game-policy",
        ConfigUpdate::SetGamePolicy { asset_id: ASSET.into(), policy: Some(policy(&[&game])) },
        GovernanceTier::Policy,
        16,
    )
    .await?;
    let w: Vec<String> = (30..40).map(addr).collect();
    let yesterday = today() - 1;
    e.chain_day(yesterday).await?;
    let spend: Vec<TxOutput> = (0..4).map(|i| pay(&w[i], "25")).collect();
    let (full, _) = e.persist(honest(&e, &game, "y1", yesterday, spend)).await?;
    let (over, _) = e.persist(honest(&e, &game, "y2", yesterday, vec![pay(&w[4], "1")])).await?;
    println!("yesterday: 100 → {full:?} ; +1 → {over:?}");
    assert!(matches!(full, PutResult::Inserted), "{full:?}");
    assert!(rejected_for(&over, GAME_BUDGET_EXHAUSTED));

    e.chain_day(today()).await?;
    let (fresh, _) = e.persist(honest(&e, &game, "t1", today(), vec![pay(&w[4], "30"), pay(&w[5], "30")])).await?;
    let (late, _) = e.persist(honest(&e, &game, "y3", yesterday, vec![pay(&w[6], "1")])).await?;
    println!("today: 60 → {fresh:?} ; a batch for yesterday → {late:?}");
    assert!(matches!(fresh, PutResult::Inserted), "{fresh:?}");
    assert!(rejected_for(&late, "is not the current DAG day"));

    // Redémarrage : un adapter neuf sur le même RocksDB (RAM vide).
    e.wait_store("today's total persisted", |s| s.emitted_on(today(), ASSET).ok() == Some(d("60")))
        .await;
    e.wait_store("chain day persisted", |s| s.chain_day().ok() == Some(today())).await;
    let purged = e.store.emitted_on(yesterday, ASSET)?;
    println!("store after the day change: yesterday={purged} today={}", e.store.emitted_on(today(), ASSET)?);
    assert_eq!(purged, Decimal::ZERO, "past days are purged");
    e.adapter = CoreAdapter::new_with_policy(
        Arc::new(ConcurrentDag::new_with_genesis(Block::genesis(compute_block_id))),
        e.store.clone(),
        {
            let mut p = pms_core::ValidatePolicy::from_global_config();
            p.coordinator_public_key = Some(e.coord.wallet.encoded_public_key());
            p
        },
        0,
        None,
    );
    let (after_over, _) = e.persist(honest(&e, &game, "t2", today(), vec![pay(&w[6], "30"), pay(&w[7], "10.00000001")])).await?;
    let (after_ok, _) = e.persist(honest(&e, &game, "t3", today(), vec![pay(&w[6], "30"), pay(&w[7], "10")])).await?;
    let (after_replay, _) = e.persist(honest(&e, &game, "t1", today(), vec![pay(&w[4], "30"), pay(&w[5], "30")])).await?;
    println!("restart: 40.00000001 → {after_over:?} ; 40 → {after_ok:?} ; replay of t1 → {after_replay:?}");
    assert!(rejected_for(&after_over, GAME_BUDGET_EXHAUSTED));
    assert!(matches!(after_ok, PutResult::Inserted), "{after_ok:?}");
    assert!(rejected_for(&after_replay, GAME_BATCH_REPLAY));
    Ok(())
}

/// Huit lots concurrents de 20 pour un budget de 100 : exactement cinq passent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_batches_cannot_overspend_the_budget() -> anyhow::Result<()> {
    let game = service(7);
    let mut e = armed("gs-race", &[&game]).await?;
    let blocks: Vec<_> = (0..8u8)
        .map(|i| {
            let p = honest(&e, &game, &format!("r{i}"), today(), vec![pay(&addr(50 + i), "20")]);
            e.wire(PayloadEnvelope::Plain(p))
        })
        .collect();
    let handles: Vec<_> = blocks
        .into_iter()
        .map(|wb| {
            let adapter = e.adapter.clone();
            tokio::spawn(async move { adapter.persist_block(&wb).await })
        })
        .collect();
    let mut inserted = 0;
    let mut budget_refusals = 0;
    for h in handles {
        match h.await?? {
            PutResult::Inserted => inserted += 1,
            r if rejected_for(&r, GAME_BUDGET_EXHAUSTED) => budget_refusals += 1,
            other => anyhow::bail!("unexpected: {other:?}"),
        }
    }
    let supply = e.adapter.circulating_supply_by_asset(Some(ASSET)).await.0;
    println!("8 concurrent batches of 20 (budget 100) → inserted={inserted} budget_refusals={budget_refusals} supply={supply}");
    assert_eq!((inserted, budget_refusals), (5, 3));
    assert_eq!(supply, d("100"));
    Ok(())
}

/// Un service qui renvoie un lot (issue du premier envoi inconnue) pendant que
/// le premier est encore en cours : chaque copie doit être refusée comme
/// **rejeu** (`3050`), jamais pour budget épuisé (`5041`). Sinon le service,
/// qui relâche un lot sur `5041`, repaierait des gains déjà réglés sous un
/// nouvel id. Huit copies identiques (blocs distincts) d'un lot de 60 pour un
/// budget de 100 : 1 insérée, 7 rejeux, supply 60.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resent_batch_racing_its_first_send_is_refused_as_replay() -> anyhow::Result<()> {
    let game = service(7);
    let mut e = armed("gs-resend", &[&game]).await?;
    let p = honest(&e, &game, "same-batch", today(), vec![pay(&addr(90), "30"), pay(&addr(91), "30")]);
    let blocks: Vec<_> = (0..8).map(|_| e.wire(PayloadEnvelope::Plain(p.clone()))).collect();
    let ids: std::collections::BTreeSet<_> = blocks.iter().map(|b| b.id.clone()).collect();
    assert_eq!(ids.len(), 8, "eight distinct blocks carrying the same batch");
    let handles: Vec<_> = blocks
        .into_iter()
        .map(|wb| {
            let adapter = e.adapter.clone();
            tokio::spawn(async move { adapter.persist_block(&wb).await })
        })
        .collect();
    let (mut inserted, mut replays, mut others) = (0, 0, vec![]);
    for h in handles {
        match h.await?? {
            PutResult::Inserted => inserted += 1,
            r if rejected_for(&r, GAME_BATCH_REPLAY) => replays += 1,
            other => others.push(other),
        }
    }
    let supply = e.adapter.circulating_supply_by_asset(Some(ASSET)).await.0;
    println!("8 copies of one batch of 60 (budget 100) → inserted={inserted} replays={replays} others={others:?} supply={supply}");
    assert_eq!((inserted, replays), (1, 7), "every losing copy must be a replay, got {others:?}");
    assert_eq!(supply, d("60"));
    Ok(())
}

/// Le jeu et le mint custodial du MÊME actif partagent un seul verrou
/// d'émission : quatre lots de jeu et quatre mints custodiaux de 20, lancés
/// ensemble sur un actif plafonné à 30, ne laissent passer qu'UNE création.
/// (Avec deux verrous distincts, un lot ET un mint lisent la même supply :
/// deux passent, supply 40 > 30 — vu rouge 2 fois sur 3 par manche, d'où cinq
/// manches sur des moteurs neufs.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn game_and_custodial_mints_share_the_supply_cap() -> anyhow::Result<()> {
    for round in 0..5 {
        one_capped_race(round).await?;
    }
    Ok(())
}

async fn one_capped_race(round: u8) -> anyhow::Result<()> {
    let game = service(7);
    let minter = service(8);
    let minter_addr = minter.get_address("8e");
    let mut e = arm(engine_with(&format!("gs-cap-{round}"), "30", Some(&minter_addr)).await?, &[&game]).await?;
    let mut blocks = Vec::new();
    for i in 0..4u8 {
        let p = honest(&e, &game, &format!("cap{i}"), today(), vec![pay(&addr(60 + i), "20")]);
        blocks.push(("game", e.wire(PayloadEnvelope::Plain(p))));
        let outputs = vec![pay(&addr(70 + i), "20")];
        let nonce = format!("custodial-{i}");
        let msg = pms_types::custodial_mint_signing_message(&e.meta.network_id, ASSET, &outputs, &nonce);
        let p = PlainPayload::CustodialMint {
            asset_id: ASSET.into(),
            outputs,
            auth_pubkey_hex: minter.public_key_hex.clone(),
            auth_signature_b64: minter.sign(&msg).unwrap(),
            mint_nonce: nonce,
        };
        blocks.push(("custodial", e.wire(PayloadEnvelope::Plain(p))));
    }
    let handles: Vec<_> = blocks
        .into_iter()
        .map(|(kind, wb)| {
            let adapter = e.adapter.clone();
            tokio::spawn(async move { (kind, adapter.persist_block(&wb).await) })
        })
        .collect();
    let mut inserted = Vec::new();
    let mut cap_refusals = 0;
    for h in handles {
        let (kind, r) = h.await?;
        match r? {
            PutResult::Inserted => inserted.push(kind),
            r if rejected_for(&r, "max supply exceeded") => cap_refusals += 1,
            other => anyhow::bail!("unexpected for {kind}: {other:?}"),
        }
    }
    let supply = e.adapter.circulating_supply_by_asset(Some(ASSET)).await.0;
    println!("[round {round}] 4 game + 4 custodial creations of 20 (max_supply 30) → inserted={inserted:?} cap_refusals={cap_refusals} supply={supply}");
    assert_eq!((inserted.len(), cap_refusals), (1, 7), "round {round}");
    assert_eq!(supply, d("20"), "round {round}");
    Ok(())
}
