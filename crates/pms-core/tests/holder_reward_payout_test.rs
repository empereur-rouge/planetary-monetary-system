//! Clôture des périodes et versement des récompenses au consensus (0.40.0 B3d).
//!
//! Blocs forgés par le Coordinator de test et passés au VRAI `persist_block`,
//! sur RocksDB temporaire. Chaque refus est vérifié par sa raison ET par les
//! dus et soldes inchangés.
//!
//! Décor : actif `gold`, 10 000 libres + trois blocages d'un an créés au jour
//! `D = aujourd'hui − 30` : A 600, B 400, C 5 (sous le plus petit blocage, 10).
//! Couloir : taux ≤ 100 bps, budget ≤ 50 bps de la supply (≈ 55 gold),
//! périodes 1–30 j. Politique hebdomadaire de 100 bps, budget 5 par période,
//! en vigueur à D+1 : dû = 1 % × 1 000 = 10 > 5 ⇒ prorata ½ : A 3, B 2.
//!
//! Run : `cargo test -p pms-core --test holder_reward_payout_test -- --nocapture --test-threads=2`

use pms_config::{ConfigUpdate, Feature, GovernanceTier, HolderRewardCorridor, HolderRewardDue, HolderRewardPolicy};
use pms_core::net_adapter::{
    HOLDER_REWARD_MINT_DISABLED, HOLDER_REWARD_SWITCH_OFF,
};
use pms_storage::{HolderRewardStorage, PutResult};
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::{HolderRewardPayoutLine, PlainPayload, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;

const ASSET: &str = "gold";

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

fn creator() -> Wallet {
    wallet(5)
}

fn addr(seed: u8) -> String {
    wallet(seed).get_address("8e")
}

fn today() -> u64 {
    pms_config::utc_day(pms_utils::ts_ms())
}

fn d(s: &str) -> Decimal {
    Decimal::from_str_exact(s).unwrap()
}

fn weekly(rate: u32, budget: &str) -> HolderRewardPolicy {
    HolderRewardPolicy {
        rate_bps: rate,
        period_days: 7,
        period_budget: budget.into(),
        min_lock_amount: "10".into(),
    }
}

fn corridor(max_rate: u32) -> HolderRewardCorridor {
    HolderRewardCorridor {
        max_rate_bps: max_rate,
        max_budget_supply_bps: 50,
        min_period_days: 1,
        max_period_days: 30,
    }
}

fn locked(to: &str, amount: &str, asset: Option<&str>) -> TxOutput {
    let mut o = TxOutput::new(to.to_string(), amount.to_string(), asset.map(str::to_string));
    o.locked_until = Some(pms_utils::ts_ms() + 365 * pms_config::DAY_MS);
    o
}

fn dag_day(e: &ConsensusEngine) -> u64 {
    e.adapter.chain_day().unwrap_or(0)
}

/// Politique de `gold` signée par le `creator` à la version courante.
fn set_policy(e: &ConsensusEngine, p: Option<HolderRewardPolicy>) -> PlainPayload {
    let version = e.adapter.holder_reward_schedule(Some(ASSET)).unwrap().unwrap_or_default().version;
    let (day, until) = (dag_day(e), dag_day(e) + 7);
    let msg = pms_types::holder_reward_policy_signing_message(&e.meta.network_id, "main", ASSET, p.as_ref(), until, version);
    PlainPayload::HolderRewardPolicySet {
        asset_id: ASSET.into(),
        day,
        valid_until_day: until,
        policy: p,
        auth_pubkey_hex: creator().public_key_hex.clone(),
        auth_signature_b64: creator().sign(&msg).unwrap(),
    }
}

fn dues(e: &ConsensusEngine, asset: Option<&str>) -> Vec<HolderRewardDue> {
    let mut v: Vec<HolderRewardDue> = e
        .store
        .holder_reward_dues()
        .unwrap()
        .into_iter()
        .filter(|x| x.asset_id.as_deref() == asset)
        .collect();
    v.sort_by_key(|x| (x.start_day, x.index));
    v
}

async fn gold(e: &ConsensusEngine, a: &str) -> Decimal {
    e.adapter.balance_by_address_and_asset(a, Some(ASSET)).await
}

fn line(txid: &str, index: u32, to: &str, amount: &str, asset: Option<&str>) -> HolderRewardPayoutLine {
    HolderRewardPayoutLine {
        txid: txid.into(),
        index,
        output: TxOutput::new(to.to_string(), amount.to_string(), asset.map(str::to_string)),
    }
}

fn payout(start_day: u64, asset: Option<&str>, lines: Vec<HolderRewardPayoutLine>) -> PlainPayload {
    PlainPayload::HolderRewardPayout { asset_id: asset.map(str::to_string), start_day, lines }
}

async fn advance(e: &mut ConsensusEngine, to: u64) -> anyhow::Result<()> {
    let r = e.chain_day(to).await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "chain day {to}: {r:?}");
    Ok(())
}

/// Moteur armé : `gold` (10 000 libres + A 600, B 400, C 5 bloqués), jour `D`,
/// interrupteur et couloir gouvernés. Renvoie le bloc des blocages.
async fn armed(tag: &str, max_rate: u32) -> anyhow::Result<(ConsensusEngine, String)> {
    let mut e = ConsensusEngine::with_declared_coordinator(tag).await?;
    let meta: pms_types::TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": ASSET, "symbol": "GLD", "name": "Gold", "decimals": 8,
        "creator": creator().get_address("8e"), "mint_authority": e.coord.wallet.public_key_hex,
    }))?;
    e.store.put_token(&meta)?;
    advance(&mut e, today() - 30).await?;
    let (r, locks) = e
        .persist(PlainPayload::Mint {
            outputs: vec![
                locked(&addr(1), "600", Some(ASSET)),
                locked(&addr(2), "400", Some(ASSET)),
                locked(&addr(3), "5", Some(ASSET)),
                TxOutput::new(addr(9), "10000", Some(ASSET.to_string())),
            ],
            claim: None,
        })
        .await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "gold mint: {r:?}");
    e.govern("hr-switch", ConfigUpdate::SetFeature { feature: Feature::HolderRewards, enabled: true }, GovernanceTier::Constitution, 46).await?;
    e.govern("hr-corridor", ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor(max_rate)) }, GovernanceTier::Constitution, 46).await?;
    Ok((e, locks))
}

/// La période se clôt au `ChainDay` qui la termine, au prorata ; le versement
/// doit être exactement les dus, une seule fois, par le Coordinator seul.
#[tokio::test]
async fn a_closed_period_pays_exactly_its_dues_once() -> anyhow::Result<()> {
    let (mut e, locks) = armed("hrp-pay", 100).await?;
    let dd = today() - 30;
    let (r, _) = e.persist(set_policy(&e, Some(weekly(100, "5")))).await?;
    assert!(matches!(r, PutResult::Inserted), "policy: {r:?}");

    // Pendant la période : un blocage pris le jour D+3 (il compte à partir de
    // la suivante), et un blocage du jour D qui se débloque avant la fin.
    let mut short = TxOutput::new(addr(8), "700", Some(ASSET.to_string()));
    short.locked_until = Some((dd + 5) * pms_config::DAY_MS);
    let (r, _) = e.persist(PlainPayload::Mint { outputs: vec![short], claim: None }).await?;
    assert!(matches!(r, PutResult::Inserted), "short lock: {r:?}");
    for day in dd + 1..=dd + 3 {
        advance(&mut e, day).await?;
    }
    let (r, _) = e
        .persist(PlainPayload::Mint { outputs: vec![locked(&addr(4), "800", Some(ASSET))], claim: None })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "mid-period lock: {r:?}");
    assert!(dues(&e, Some(ASSET)).is_empty(), "period D+1..D+7 not over yet");
    // Les jours D+4..D+7 n'ont pas de `ChainDay` (tâche arrêtée) : la purge du
    // blocage débloqué à D+5 n'a pas eu lieu, seule la règle d'éligibilité
    // l'écarte de la clôture.
    advance(&mut e, dd + 8).await?;
    e.wait_store("closure persisted", |st| st.holder_reward_closures().is_ok_and(|c| !c.is_empty())).await;
    let closures = e.store.holder_reward_closures()?;
    println!("closure = {closures:#?}");
    assert_eq!(closures.len(), 1);
    let c = &closures[0];
    assert_eq!((c.start_day, c.end_day, c.rate_bps, c.void_reason.clone()), (dd + 1, dd + 8, 100, None));
    assert_eq!((c.budget.as_str(), c.total_locked.as_str(), c.total_due.as_str(), c.dues), ("5", "1000", "5", 2));
    let owed = dues(&e, Some(ASSET));
    println!("dues = {owed:#?}");
    assert_eq!(
        owed.iter().map(|x| (x.index, x.address.clone(), x.amount.clone())).collect::<Vec<_>>(),
        vec![(0, addr(1), "3".to_string()), (1, addr(2), "2".to_string())],
        "prorata ½ ; not C (5 < 10), not the lock taken on D+3, not the one unlocked on D+5"
    );

    let start = dd + 1;
    let good = || vec![line(&locks, 0, &addr(1), "3", Some(ASSET)), line(&locks, 1, &addr(2), "2", Some(ASSET))];
    let cases: Vec<(&str, PlainPayload, &str)> = vec![
        ("amount above the due", payout(start, Some(ASSET), vec![line(&locks, 0, &addr(1), "3.5", Some(ASSET))]), "does not match its due"),
        ("another address", payout(start, Some(ASSET), vec![line(&locks, 0, &addr(7), "3", Some(ASSET))]), "does not match its due"),
        ("not a due (C)", payout(start, Some(ASSET), vec![line(&locks, 2, &addr(3), "0.05", Some(ASSET))]), "no unpaid due"),
        ("wrong period", payout(start + 7, Some(ASSET), good()), "no unpaid due"),
        ("other asset", payout(start, None, vec![line(&locks, 0, &addr(1), "3", None)]), "no unpaid due"),
        ("duplicated line", payout(start, Some(ASSET), vec![line(&locks, 0, &addr(1), "3", Some(ASSET)), line(&locks, 0, &addr(1), "3", Some(ASSET))]), "duplicate line"),
        ("no line", payout(start, Some(ASSET), vec![]), "1..=250"),
    ];
    for (label, p, needle) in cases {
        let (r, _) = e.persist(p).await?;
        println!("{label:22} → {r:?}");
        assert!(rejected_for(&r, needle), "{label}: {r:?}");
    }
    let (intruder, _) = e.persist_signed_by(&wallet(6), payout(start, Some(ASSET), good())).await?;
    println!("signed by another key  → {intruder:?}");
    assert!(matches!(intruder, PutResult::Rejected(_)), "{intruder:?}");
    assert_eq!((gold(&e, &addr(1)).await, gold(&e, &addr(2)).await), (d("600"), d("400")), "nothing paid yet");

    // Un destinataire gelé bloque le versement ; dégelé, il passe.
    let (r, freeze) = e.persist(PlainPayload::Freeze { address: addr(1), reason: "test".into() }).await?;
    assert!(matches!(r, PutResult::Inserted), "freeze: {r:?}");
    let (frozen, _) = e.persist(payout(start, Some(ASSET), good())).await?;
    println!("frozen recipient       → {frozen:?}");
    assert!(rejected_for(&frozen, "recipient address is frozen"), "{frozen:?}");
    let (r, _) = e
        .persist(PlainPayload::Unfreeze { address: addr(1), reason: "test".into(), freeze_block_id: freeze })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "unfreeze: {r:?}");

    let (paid, _) = e.persist(payout(start, Some(ASSET), good())).await?;
    println!("exact dues             → {paid:?}");
    assert!(matches!(paid, PutResult::Inserted), "{paid:?}");
    println!("balances A={} B={}", gold(&e, &addr(1)).await, gold(&e, &addr(2)).await);
    assert_eq!((gold(&e, &addr(1)).await, gold(&e, &addr(2)).await), (d("603"), d("402")));
    let (again, _) = e.persist(payout(start, Some(ASSET), good())).await?;
    println!("paid again             → {again:?}");
    assert!(rejected_for(&again, "no unpaid due"), "{again:?}");
    e.wait_store("dues settled", |st| st.holder_reward_dues().is_ok_and(|v| v.is_empty())).await;
    assert_eq!((gold(&e, &addr(1)).await, gold(&e, &addr(2)).await), (d("603"), d("402")), "paid once");
    Ok(())
}

/// Un `ChainDay` en retard clôt toutes les périodes finies ; le couloir en
/// vigueur à la clôture borne le taux, y compris d'une période commencée ;
/// interrupteur éteint, la clôture est vide et rien ne se verse.
#[tokio::test]
async fn late_days_close_every_period_capped_by_the_corridor_in_force() -> anyhow::Result<()> {
    let (mut e, locks) = armed("hrp-late", 100).await?;
    let dd = today() - 30;
    let (r, _) = e.persist(set_policy(&e, Some(weekly(100, "50")))).await?;
    assert!(matches!(r, PutResult::Inserted), "policy: {r:?}");
    advance(&mut e, dd + 3).await?;
    // B est gelé avant les clôtures : il n'est éligible à aucune.
    let (r, _) = e.persist(PlainPayload::Freeze { address: addr(2), reason: "test".into() }).await?;
    assert!(matches!(r, PutResult::Inserted), "freeze: {r:?}");
    // Resserrage brut (instantané) pendant la première période : 50 bps max.
    let r = e.raw_config(ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor(50)) }).await?;
    assert!(matches!(r, PutResult::Inserted), "corridor tightening: {r:?}");

    // Le jour saute à D+15 : deux périodes (D+1..D+7, D+8..D+14) d'un coup.
    advance(&mut e, dd + 15).await?;
    e.wait_store("two closures", |st| st.holder_reward_closures().is_ok_and(|c| c.len() == 2)).await;
    let mut closures = e.store.holder_reward_closures()?;
    closures.sort_by_key(|c| c.start_day);
    for c in &closures {
        println!("closure {}..{} rate={} due={} dues={}", c.start_day, c.end_day, c.rate_bps, c.total_due, c.dues);
    }
    assert_eq!(closures.iter().map(|c| (c.start_day, c.end_day, c.rate_bps)).collect::<Vec<_>>(), vec![(dd + 1, dd + 8, 50), (dd + 8, dd + 15, 50)]);
    // 0,5 % de 600 (budget 50 large), deux fois ; B, gelé, n'a rien.
    let owed = dues(&e, Some(ASSET));
    assert_eq!(
        owed.iter().map(|x| (x.start_day, x.address.clone(), x.amount.clone())).collect::<Vec<_>>(),
        vec![(dd + 1, addr(1), "3".into()), (dd + 8, addr(1), "3".into())]
    );
    assert_eq!(closures.iter().map(|c| c.total_locked.clone()).collect::<Vec<_>>(), vec!["600", "600"]);

    // Interrupteur éteint (resserrage brut) : plus de versement, clôtures vides.
    let r = e.raw_config(ConfigUpdate::SetFeature { feature: Feature::HolderRewards, enabled: false }).await?;
    assert!(matches!(r, PutResult::Inserted), "switch off: {r:?}");
    let (off, _) = e.persist(payout(dd + 1, Some(ASSET), vec![line(&locks, 0, &addr(1), "3", Some(ASSET))])).await?;
    println!("payout, switch off     → {off:?}");
    assert!(rejected_for(&off, HOLDER_REWARD_SWITCH_OFF), "{off:?}");
    advance(&mut e, dd + 22).await?;
    e.wait_store("void closure", |st| st.holder_reward_closures().is_ok_and(|c| c.len() == 3)).await;
    let void = e.store.holder_reward_closures()?.into_iter().find(|c| c.start_day == dd + 15).unwrap();
    println!("void closure = {void:?}");
    assert_eq!((void.dues, void.void_reason.as_deref()), (0, Some("holder_rewards switch off")));
    assert_eq!(dues(&e, Some(ASSET)).len(), 2, "earlier dues stay owed");
    Ok(())
}

/// Le PMS natif : politique gouvernée sur main, blocage natif, clôture,
/// versement en PMS ; le kill-switch `mint_enabled` arrête le versement ; dus
/// et clôtures passent un redémarrage.
#[tokio::test]
async fn native_rewards_close_pay_and_survive_a_restart() -> anyhow::Result<()> {
    let (mut e, _) = armed("hrp-native", 100).await?;
    let dd = today() - 30;
    let funds = e.mint_outputs(&addr(1), &["1000000"]).await?;
    // A bloque 100 000 PMS pour un an (frais 1, rendu libre).
    let tx = pms_types::Transaction {
        inputs: vec![pms_types::TxInput { out: funds[0].clone() }],
        outputs: vec![locked(&addr(1), "100000", None), TxOutput::new(addr(1), "899999", None)],
        fee: "1".into(),
        unlocks: vec![],
    };
    let (r, lock_tx) = e.persist(PlainPayload::TxUtxo(pms_testkit::sign_tx_inputs(&wallet(1), &tx, &e.meta.network_id))).await?;
    assert!(matches!(r, PutResult::Inserted), "native lock: {r:?}");
    e.govern(
        "native",
        ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(weekly(10, "1000")) },
        GovernanceTier::Constitution,
        46,
    )
    .await?;
    for day in [dd + 1, dd + 8] {
        advance(&mut e, day).await?;
    }
    e.wait_store("native dues persisted", |st| {
        st.holder_reward_dues().is_ok_and(|v| v.iter().any(|x| x.asset_id.is_none()))
    })
    .await;
    let owed = dues(&e, None);
    println!("native dues = {owed:?}");
    // 0,1 % de 100 000 = 100 (budget 1 000 large).
    assert_eq!(owed.iter().map(|x| (x.txid.clone(), x.index, x.amount.clone())).collect::<Vec<_>>(), vec![(lock_tx.clone(), 0, "100".to_string())]);

    // Redémarrage : dus et clôture rechargés.
    e.restart().await?;
    let line_a = || vec![line(&lock_tx, 0, &addr(1), "100", None)];
    let r = e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?;
    assert!(matches!(r, PutResult::Inserted), "kill-switch: {r:?}");
    let (killed, _) = e.persist(payout(dd + 1, None, line_a())).await?;
    println!("payout, mint disabled  → {killed:?}");
    assert!(rejected_for(&killed, HOLDER_REWARD_MINT_DISABLED), "{killed:?}");
    e.govern("mint-on", ConfigUpdate::SetMintEnabled { enabled: true }, GovernanceTier::Policy, 16).await?;
    let before = e.balance(&addr(1)).await;
    let (paid, _) = e.persist(payout(dd + 1, None, line_a())).await?;
    println!("native payout after restart → {paid:?} ; balance {before} → {}", e.balance(&addr(1)).await);
    assert!(matches!(paid, PutResult::Inserted), "{paid:?}");
    assert_eq!(e.balance(&addr(1)).await - before, d("100"));
    Ok(())
}
