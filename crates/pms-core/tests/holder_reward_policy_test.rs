//! Politiques de récompense aux détenteurs au consensus (0.40.0 B3b).
//!
//! Blocs forgés par le Coordinator de test et passés au VRAI `persist_block`
//! (le chemin de `/submit/block` et du P2P), sur RocksDB temporaire. Chaque
//! refus est vérifié par sa raison ET par le calendrier inchangé.
//!
//! Décor : actif `gold` (creator = wallet de graine 5), 1 000 000 unités en
//! circulation, interrupteur `holder_rewards` allumé et couloir posé par la
//! gouvernance (palier Constitution, annonce il y a 46 jours), jour du DAG
//! `D = aujourd'hui − 30` (les jours suivants restent admissibles).
//! Couloir : taux ≤ 100 bps, budget ≤ 50 bps de la supply (5 000 gold),
//! périodes de 1 à 30 jours.
//!
//! Run : `cargo test -p pms-core --test holder_reward_policy_test -- --nocapture --test-threads=2`

use pms_config::{
    ConfigUpdate, Feature, GovernanceTier, HolderRewardCorridor, HolderRewardPolicy, HolderRewardSchedule,
};
use pms_core::net_adapter::{
    HOLDER_REWARD_BAD_SIGNATURE, HOLDER_REWARD_FORBIDDEN, HOLDER_REWARD_NOT_CREATOR,
    HOLDER_REWARD_OUTSIDE_CORRIDOR, HOLDER_REWARD_SWITCH_OFF,
};
use pms_storage::{ConfigStorage, HolderRewardStorage, PutResult};
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::{PlainPayload, TxOutput};
use pms_wallet::{SignerBackend, Wallet};

const ASSET: &str = "gold";

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

fn creator() -> Wallet {
    wallet(5)
}

fn today() -> u64 {
    pms_config::utc_day(pms_utils::ts_ms())
}

fn policy(rate: u32, days: u32, budget: &str) -> HolderRewardPolicy {
    HolderRewardPolicy {
        rate_bps: rate,
        period_days: days,
        period_budget: budget.into(),
        min_lock_amount: "10".into(),
    }
}

fn corridor() -> HolderRewardCorridor {
    HolderRewardCorridor {
        max_rate_bps: 100,
        max_budget_supply_bps: 50,
        min_period_days: 1,
        max_period_days: 30,
    }
}

/// `HolderRewardPolicySet` signé par `signer` sur `(ledger, signed, version)`,
/// portant `carried` (différent de `signed` pour une falsification).
fn signed_set(
    e: &ConsensusEngine,
    signer: &Wallet,
    ledger: &str,
    signed: Option<&HolderRewardPolicy>,
    carried: Option<HolderRewardPolicy>,
    version: u64,
) -> PlainPayload {
    let until = dag_day(e) + 7;
    let msg = pms_types::holder_reward_policy_signing_message(&e.meta.network_id, ledger, ASSET, signed, until, version);
    PlainPayload::HolderRewardPolicySet {
        asset_id: ASSET.into(),
        day: dag_day(e),
        valid_until_day: until,
        policy: carried,
        auth_pubkey_hex: signer.public_key_hex.clone(),
        auth_signature_b64: signer.sign(&msg).unwrap(),
    }
}

/// Changement honnête du `creator` à la version courante, sur le ledger main.
fn honest(e: &ConsensusEngine, p: Option<HolderRewardPolicy>) -> PlainPayload {
    let version = schedule(e).version;
    signed_set(e, &creator(), "main", p.as_ref(), p.clone(), version)
}

/// Autorisation honnête du `creator`, mais signée valable jusqu'à hier.
fn expired(e: &ConsensusEngine, p: &HolderRewardPolicy) -> PlainPayload {
    let until = dag_day(e) - 1;
    let msg = pms_types::holder_reward_policy_signing_message(&e.meta.network_id, "main", ASSET, Some(p), until, schedule(e).version);
    PlainPayload::HolderRewardPolicySet {
        asset_id: ASSET.into(),
        day: dag_day(e),
        valid_until_day: until,
        policy: Some(p.clone()),
        auth_pubkey_hex: creator().public_key_hex.clone(),
        auth_signature_b64: creator().sign(&msg).unwrap(),
    }
}

/// `p` déclarant la veille du jour du DAG.
fn yesterday(mut p: PlainPayload) -> PlainPayload {
    if let PlainPayload::HolderRewardPolicySet { day, .. } = &mut p {
        *day -= 1;
    }
    p
}

/// Jour courant du DAG du moteur (celui que le Coordinator pose dans le bloc).
fn dag_day(e: &ConsensusEngine) -> u64 {
    e.adapter.chain_day().unwrap_or(0)
}

/// Calendrier de `gold` dans l'état RAM du moteur (celui que lit le consensus).
fn schedule(e: &ConsensusEngine) -> HolderRewardSchedule {
    e.adapter.holder_reward_schedule(Some(ASSET)).unwrap().unwrap_or_default()
}

fn native_schedule(e: &ConsensusEngine) -> HolderRewardSchedule {
    e.adapter.holder_reward_schedule(None).unwrap().unwrap_or_default()
}

/// Moteur avec l'actif `gold` (creator = graine 5, émis par le Coordinator)
/// et 1 000 000 gold en circulation.
async fn engine(tag: &str) -> anyhow::Result<ConsensusEngine> {
    let mut e = ConsensusEngine::with_declared_coordinator(tag).await?;
    let meta: pms_types::TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": ASSET, "symbol": "GLD", "name": "Gold", "decimals": 8,
        "creator": creator().get_address("8e"),
        "mint_authority": e.coord.wallet.public_key_hex,
    }))?;
    e.store.put_token(&meta)?;
    let holder = wallet(9).get_address("8e");
    let (r, _) = e
        .persist(PlainPayload::Mint {
            outputs: vec![TxOutput::new(holder, "1000000", Some(ASSET.to_string()))],
            claim: None,
        })
        .await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "gold mint: {r:?}");
    Ok(e)
}

/// Interrupteur et couloir par la gouvernance, puis jour du DAG `day`.
async fn arm(e: &mut ConsensusEngine, day: u64) -> anyhow::Result<()> {
    e.govern(
        "hr-switch",
        ConfigUpdate::SetFeature { feature: Feature::HolderRewards, enabled: true },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    e.govern(
        "hr-corridor",
        ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor()) },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    let r = e.chain_day(day).await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "chain day: {r:?}");
    Ok(())
}

/// La politique du `creator` s'inscrit au jour `D` et s'applique à `D+1` ; un
/// changement en cours de période attend la suivante ; un retrait court
/// jusqu'à la fin de la période ; une autorisation déjà utilisée est morte.
#[tokio::test]
async fn a_creator_policy_takes_effect_at_the_next_period_only() -> anyhow::Result<()> {
    let mut e = engine("hr-schedule").await?;
    let d = today() - 30;

    let (off, _) = e.persist(honest(&e, Some(policy(50, 7, "1000")))).await?;
    println!("switch off            → {off:?}");
    assert!(rejected_for(&off, HOLDER_REWARD_SWITCH_OFF), "{off:?}");
    assert_eq!(schedule(&e), HolderRewardSchedule::default());

    arm(&mut e, d).await?;
    let weekly = policy(50, 7, "1000");
    let first = honest(&e, Some(weekly.clone()));
    let (r, block) = e.persist(first.clone()).await?;
    let s1 = schedule(&e);
    println!("weekly set on day D   → {r:?}\n  schedule = {s1:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!(s1.version, 1);
    let pending = s1.pending.as_ref().expect("pending change");
    assert_eq!((pending.effective_day, pending.block_id.as_str()), (d + 1, block.as_str()));
    assert_eq!(s1.effective_on(d), None, "not on the day it is set");
    assert_eq!(s1.effective_on(d + 1).map(|a| a.policy), Some(weekly.clone()));

    // La même autorisation rejouée : signée à la version 0, le calendrier est en 1.
    let (replay, _) = e.persist(first).await?;
    println!("replayed authorization → {replay:?}");
    assert!(rejected_for(&replay, HOLDER_REWARD_BAD_SIGNATURE), "{replay:?}");
    assert_eq!(schedule(&e), s1);

    // Jour D+3 (période 0 = D+1..=D+7) : un taux plus bas attend D+8.
    for day in d + 1..=d + 3 {
        assert!(matches!(e.chain_day(day).await?, PutResult::Inserted));
    }
    let lower = policy(20, 7, "1000");
    let (r, _) = e.persist(honest(&e, Some(lower.clone()))).await?;
    let s2 = schedule(&e);
    println!("lower rate on D+3     → {r:?}\n  pending = {:?}", s2.pending);
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!((s2.version, s2.pending.as_ref().map(|p| p.effective_day)), (2, Some(d + 8)));
    assert_eq!(s2.active.as_ref().map(|a| (a.start_day, a.policy.rate_bps)), Some((d + 1, 50)));
    assert_eq!(s2.effective_on(d + 7).map(|a| a.policy.rate_bps), Some(50), "the started period keeps its rate");
    assert_eq!(s2.effective_on(d + 8).map(|a| a.policy.rate_bps), Some(20));

    // Retrait le jour D+9 : la politique à 20 bps (période D+8..=D+14) court
    // jusqu'à D+14.
    for day in d + 4..=d + 9 {
        assert!(matches!(e.chain_day(day).await?, PutResult::Inserted));
    }
    let (r, _) = e.persist(honest(&e, None)).await?;
    let s3 = schedule(&e);
    println!("removal on D+9        → {r:?}\n  schedule = {s3:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!(s3.version, 3);
    assert_eq!(s3.active.as_ref().map(|a| (a.start_day, a.policy.rate_bps)), Some((d + 8, 20)));
    assert_eq!(s3.pending.as_ref().map(|p| (p.effective_day, p.policy.is_none())), Some((d + 15, true)));
    assert!(s3.effective_on(d + 14).is_some());
    assert_eq!(s3.effective_on(d + 15), None);

    // Retirer encore : rien à changer.
    let (again, _) = e.persist(honest(&e, None)).await?;
    println!("removal again         → {again:?}");
    assert!(rejected_for(&again, "nothing to change"), "{again:?}");
    assert_eq!(schedule(&e), s3);

    // Le calendrier est écrit par le batch des blocs et rechargé au démarrage.
    e.restart().await?;
    println!("after restart         → {:?}", schedule(&e));
    assert_eq!(schedule(&e), s3, "reloaded from RocksDB");
    Ok(())
}

/// Seul le `creator` inscrit, seulement ce qu'il a signé, seulement pour ce
/// ledger, seulement dans le couloir ; chaque refus laisse le calendrier tel
/// quel.
#[tokio::test]
async fn only_the_creator_within_the_corridor_sets_a_policy() -> anyhow::Result<()> {
    let mut e = engine("hr-gates").await?;
    arm(&mut e, today() - 30).await?;
    let good = policy(50, 7, "1000");
    let intruder = wallet(6);

    let cases: Vec<(&str, PlainPayload, &str)> = vec![
        (
            "signed by another key",
            signed_set(&e, &intruder, "main", Some(&good), Some(good.clone()), 0),
            HOLDER_REWARD_NOT_CREATOR,
        ),
        (
            "rate raised after signing",
            signed_set(&e, &creator(), "main", Some(&good), Some(policy(100, 7, "1000")), 0),
            HOLDER_REWARD_BAD_SIGNATURE,
        ),
        (
            "signed for another ledger",
            signed_set(&e, &creator(), "eden", Some(&good), Some(good.clone()), 0),
            HOLDER_REWARD_BAD_SIGNATURE,
        ),
        (
            "signed at a future version",
            signed_set(&e, &creator(), "main", Some(&good), Some(good.clone()), 1),
            HOLDER_REWARD_BAD_SIGNATURE,
        ),
        ("rate above the corridor", honest(&e, Some(policy(101, 7, "1000"))), HOLDER_REWARD_OUTSIDE_CORRIDOR),
        ("period above the corridor", honest(&e, Some(policy(50, 31, "1000"))), HOLDER_REWARD_OUTSIDE_CORRIDOR),
        (
            "budget above 50 bps of the supply",
            honest(&e, Some(policy(50, 7, "5000.00000001"))),
            "period_budget 5000.00000001 above the corridor maximum 5000",
        ),
        ("budget not canonical", honest(&e, Some(policy(50, 7, "1000.0"))), "canonical form"),
        ("rate of 0", honest(&e, Some(policy(0, 7, "1000"))), "rate_bps must be in 1..=10000"),
        ("nothing to remove", honest(&e, None), "nothing to change"),
        ("declares yesterday", yesterday(honest(&e, Some(good.clone()))), "is not the current DAG day"),
        ("authorization expired", expired(&e, &good), "authorization expired"),
    ];
    for (label, payload, needle) in cases {
        let (r, _) = e.persist(payload).await?;
        println!("{label:34} → {r:?}");
        assert!(rejected_for(&r, needle), "{label}: {r:?}");
        assert_eq!(schedule(&e), HolderRewardSchedule::default(), "{label}: schedule untouched");
    }

    // Un actif inconnu.
    let msg = pms_types::holder_reward_policy_signing_message(&e.meta.network_id, "main", "nope", Some(&good), dag_day(&e), 0);
    let (unknown, _) = e
        .persist(PlainPayload::HolderRewardPolicySet {
            asset_id: "nope".into(),
            day: dag_day(&e),
            valid_until_day: dag_day(&e),
            policy: Some(good.clone()),
            auth_pubkey_hex: creator().public_key_hex.clone(),
            auth_signature_b64: creator().sign(&msg).unwrap(),
        })
        .await?;
    println!("unknown asset                      → {unknown:?}");
    assert!(rejected_for(&unknown, "asset not found: nope"), "{unknown:?}");

    // La bonne politique passe ; puis le couloir est retiré (resserrage brut,
    // instantané) : plus aucune politique ne s'inscrit.
    let (ok, _) = e.persist(honest(&e, Some(good.clone()))).await?;
    println!("creator, inside the corridor       → {ok:?}");
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    let r = e.raw_config(ConfigUpdate::SetHolderRewardCorridor { corridor: None }).await?;
    assert!(matches!(r, PutResult::Inserted), "corridor removal is a tightening: {r:?}");
    let before = schedule(&e);
    let (none, _) = e.persist(honest(&e, Some(policy(40, 7, "1000")))).await?;
    println!("no corridor                        → {none:?}");
    assert!(rejected_for(&none, "no corridor governed"), "{none:?}");
    assert_eq!(schedule(&e), before);
    // Un retrait ne dépend pas du couloir.
    let (removal, _) = e.persist(honest(&e, None)).await?;
    println!("removal without corridor           → {removal:?}");
    assert!(matches!(removal, PutResult::Inserted), "{removal:?}");
    Ok(())
}

/// Sous `closed_loop`, aucune politique ne s'inscrit (même avec un couloir) ;
/// l'interrupteur ne peut pas y être allumé.
#[tokio::test]
async fn closed_loop_refuses_every_holder_reward_policy() -> anyhow::Result<()> {
    let mut e = engine("hr-closed").await?;
    let r = e.raw_config(ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor()) }).await?;
    println!("raw corridor (a loosening)         → {r:?}");
    assert!(rejected_for(&r, "raw ConfigUpdate must tighten"), "{r:?}");
    e.govern(
        "hr-corridor",
        ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor()) },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    e.enter_closed_loop().await?;
    assert!(matches!(e.chain_day(today() - 30).await?, PutResult::Inserted));

    let (r, _) = e.persist(honest(&e, Some(policy(50, 7, "1000")))).await?;
    println!("creator policy under closed_loop   → {r:?}");
    assert!(rejected_for(&r, HOLDER_REWARD_FORBIDDEN), "{r:?}");
    assert_eq!(schedule(&e), HolderRewardSchedule::default());

    let switch = e
        .govern(
            "hr-switch",
            ConfigUpdate::SetFeature { feature: Feature::HolderRewards, enabled: true },
            GovernanceTier::Constitution,
            46,
        )
        .await;
    println!("switch on under closed_loop        → {switch:?}");
    assert!(matches!(&switch, Err(err) if err.to_string().contains("forbidden by the closed_loop launch profile")));
    Ok(())
}

/// La politique du PMS natif passe par la gouvernance du main (Constitution),
/// tient dans le couloir sur la supply native, et suit le même calendrier ;
/// un enact hors couloir est refusé sans rien changer.
#[tokio::test]
async fn the_native_policy_is_governed_and_scheduled_like_any_policy() -> anyhow::Result<()> {
    let mut e = engine("hr-native").await?;
    let d = today() - 30;
    // Plafond de mint par bloc : 1 000 000 ⇒ deux blocs.
    e.mint_outputs(&wallet(9).get_address("8e"), &["1000000"]).await?;
    e.mint_outputs(&wallet(9).get_address("8e"), &["1000000"]).await?;
    arm(&mut e, d).await?;

    // Hors couloir (budget > 50 bps de 2 000 000 = 10 000) : l'enact est refusé.
    let too_big = ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(policy(50, 7, "10001")) };
    let refused = e.govern("native-too-big", too_big, GovernanceTier::Constitution, 46).await;
    println!("native policy above the corridor   → {refused:?}");
    assert!(matches!(&refused, Err(err) if err.to_string().contains(HOLDER_REWARD_OUTSIDE_CORRIDOR)));
    assert_eq!(e.store.get_runtime_config()?.native_holder_rewards, None, "config unchanged");
    assert_eq!(native_schedule(&e), HolderRewardSchedule::default(), "schedule unchanged");

    let monthly = policy(80, 30, "10000");
    e.govern(
        "native-monthly",
        ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(monthly.clone()) },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    let s = native_schedule(&e);
    println!("native monthly enacted on day D    → {s:?}");
    assert_eq!(e.store.get_runtime_config()?.native_holder_rewards.as_ref(), Some(&monthly));
    assert_eq!(s.pending.as_ref().map(|p| (p.effective_day, p.policy.clone())), Some((d + 1, Some(monthly.clone()))));
    assert_eq!(schedule(&e), HolderRewardSchedule::default(), "the custom asset is not touched");

    // Retrait brut (resserrage, instantané) au jour D+2 : la période D+1..=D+30
    // va à son terme.
    assert!(matches!(e.chain_day(d + 2).await?, PutResult::Inserted));
    let r = e.raw_config(ConfigUpdate::SetNativeHolderRewardPolicy { policy: None }).await?;
    let s = native_schedule(&e);
    println!("native removed (raw) on D+2        → {r:?}\n  schedule = {s:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!(e.store.get_runtime_config()?.native_holder_rewards, None);
    assert_eq!(s.active.as_ref().map(|a| a.start_day), Some(d + 1));
    assert_eq!(s.pending.as_ref().map(|p| (p.effective_day, p.policy.is_none())), Some((d + 31, true)));

    // Entrer en closed_loop arrête le calendrier natif SUR-LE-CHAMP, période
    // en cours comprise (le retrait attendait D+31).
    let before = native_schedule(&e);
    e.enter_closed_loop().await?;
    let halted = native_schedule(&e);
    println!("after entering closed_loop         → {halted:?}");
    assert_eq!((halted.version, halted.active.is_none(), halted.pending.is_none()), (before.version + 1, true, true));
    assert_eq!(halted.effective_on(d + 2), None);
    Ok(())
}

/// Config et calendrier désaccordés — la config s'écrit directement, le
/// calendrier par le batch du bloc : un arrêt entre les deux laisse la config
/// en avance. Après redémarrage, le retrait de la politique native et l'entrée
/// en `closed_loop` passent quand même : un resserrage n'est jamais bloqué par
/// « rien à changer ».
#[tokio::test]
async fn a_lost_schedule_write_never_blocks_a_tightening() -> anyhow::Result<()> {
    let mut e = engine("hr-desync").await?;
    e.mint_outputs(&wallet(9).get_address("8e"), &["1000000"]).await?;
    arm(&mut e, today() - 30).await?;
    e.govern(
        "native",
        ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(policy(10, 7, "100")) },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    // Le calendrier écrit par l'enact est « perdu » (arrêt avant le batch) :
    // on remet l'état vide dans RocksDB, puis on redémarre.
    e.wait_store("native schedule persisted", |st| {
        st.holder_reward_schedule(None).ok().flatten().is_some_and(|s| s.version == 1)
    })
    .await;
    e.store.put_holder_reward_schedule(None, &HolderRewardSchedule::default())?;
    e.restart().await?;
    assert_eq!(native_schedule(&e), HolderRewardSchedule::default(), "reloaded without the schedule");
    let r = e.raw_config(ConfigUpdate::SetNativeHolderRewardPolicy { policy: None }).await?;
    println!("removal with a lost schedule write → {r:?} ; schedule = {:?}", native_schedule(&e));
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!(e.store.get_runtime_config()?.native_holder_rewards, None);
    assert_eq!(native_schedule(&e), HolderRewardSchedule::default(), "nothing was in force");
    e.enter_closed_loop().await?;
    println!("closed_loop entry with an empty schedule → ok");
    Ok(())
}

/// Sur un ledger custom, la politique native est refusée ; celle d'un actif
/// custom se signe pour CE ledger.
#[tokio::test]
async fn a_custom_ledger_has_no_native_policy_but_signs_for_itself() -> anyhow::Result<()> {
    let mut e = engine("hr-custom-ledger").await?;
    e.adapter.set_ledger_id("eden".into());
    let d = today() - 30;
    arm(&mut e, d).await?;

    let native = e
        .govern(
            "native-on-eden",
            ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(policy(50, 7, "1")) },
            GovernanceTier::Constitution,
            46,
        )
        .await;
    println!("native policy on ledger eden       → {native:?}");
    assert!(matches!(&native, Err(err) if err.to_string().contains("governed on the main ledger only")));

    let good = policy(50, 7, "1000");
    let (for_main, _) = e.persist(signed_set(&e, &creator(), "main", Some(&good), Some(good.clone()), 0)).await?;
    println!("signed for main, sent to eden      → {for_main:?}");
    assert!(rejected_for(&for_main, HOLDER_REWARD_BAD_SIGNATURE), "{for_main:?}");
    let (for_eden, _) = e.persist(signed_set(&e, &creator(), "eden", Some(&good), Some(good.clone()), 0)).await?;
    println!("signed for eden                    → {for_eden:?}");
    assert!(matches!(for_eden, PutResult::Inserted), "{for_eden:?}");
    assert_eq!(schedule(&e).pending.map(|p| p.effective_day), Some(d + 1));
    Ok(())
}

/// La borne des montants de la politique est celle du consensus.
#[test]
fn the_policy_amount_bound_is_the_consensus_bound() {
    println!(
        "MAX_HOLDER_REWARD_AMOUNT = {} ; output_form::MAX_AMOUNT = {}",
        pms_config::MAX_HOLDER_REWARD_AMOUNT,
        pms_core::validations::output_form::MAX_AMOUNT
    );
    assert_eq!(pms_config::MAX_HOLDER_REWARD_AMOUNT, pms_core::validations::output_form::MAX_AMOUNT);
}
