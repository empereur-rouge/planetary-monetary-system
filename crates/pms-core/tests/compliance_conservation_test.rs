//! Saisie et inversion au consensus sous `closed_loop` : déplacer, jamais
//! créer (0.35.0 A8).
//!
//! Blocs `Seize` / `Reverse` signés par le Coordinator et passés au VRAI
//! `persist_block` (le chemin de `/submit/block` et du P2P), sur RocksDB
//! temporaire. Avant la règle, un `Seize` de 1 000 qui versait 2 000 était
//! accepté : un mint de PMS natif hors de tout budget. Chaque refus est vérifié
//! par sa raison ET par la supply inchangée. Les fonds sont mintés en profil
//! `open` (mint sans voie), puis le ledger entre en `closed_loop`.
//!
//! Run : `cargo test -p pms-core --test compliance_conservation_test -- --nocapture`

use std::str::FromStr;

use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::{OutputId, PlainPayload, SpendCondition, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn addr(seed: u8) -> String {
    Wallet::from_seed(&[seed; 32], None).unwrap().get_address("8e")
}

fn out(to: &str, amount: &str, asset: Option<&str>) -> TxOutput {
    TxOutput::new(to.to_string(), amount.to_string(), asset.map(String::from))
}

fn seize(from: &str, inputs: &[&OutputId], outputs: Vec<TxOutput>) -> PlainPayload {
    PlainPayload::Seize {
        from_address: from.to_string(),
        inputs: inputs.iter().map(|o| TxInput { out: (*o).clone() }).collect(),
        outputs,
        reason: "test".into(),
        authorization: None,
    }
}

fn reverse(original: &str, inputs: &[&OutputId], outputs: Vec<TxOutput>) -> PlainPayload {
    PlainPayload::Reverse {
        original_block_id: original.to_string(),
        inputs: inputs.iter().map(|o| TxInput { out: (*o).clone() }).collect(),
        outputs,
        reason: "test".into(),
        authorization: None,
    }
}

/// Une saisie qui verse plus qu'elle ne prend, ou moins (destruction), est
/// refusée ; la saisie exacte passe et déplace les fonds à la trésorerie.
#[tokio::test]
async fn a_seizure_conserves_value_per_asset() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("seize").await?;
    let (victim, treasury) = (addr(1), addr(2));
    let utxo = e.mint_outputs(&victim, &["1000"]).await?;
    e.enter_closed_loop().await?;
    let supply = e.supply().await;
    let log_before = e.store.list_compliance_log()?.len();

    let (more, _) = e.persist(seize(&victim, &[&utxo[0]], vec![out(&treasury, "2000", None)])).await?;
    let (less, _) = e.persist(seize(&victim, &[&utxo[0]], vec![out(&treasury, "999", None)])).await?;
    let (other_asset, _) =
        e.persist(seize(&victim, &[&utxo[0]], vec![out(&treasury, "1000", Some("gold"))])).await?;
    println!("seize 1000 → pay 2000          → {more:?}");
    println!("seize 1000 → pay 999           → {less:?}");
    println!("seize 1000 PMS → pay 1000 gold → {other_asset:?}");
    println!("supply {supply} → {} ; victim={} treasury={}", e.supply().await, e.balance(&victim).await, e.balance(&treasury).await);
    assert!(rejected_for(&more, "Seize: outputs must conserve the inputs per asset — asset balance mismatch: asset=None, inputs=1000, outputs=2000"));
    assert!(rejected_for(&less, "Seize: outputs must conserve the inputs per asset — asset balance mismatch: asset=None, inputs=1000, outputs=999"));
    assert!(rejected_for(&other_asset, "Seize: outputs must conserve the inputs per asset"));
    assert_eq!(e.supply().await, supply, "no refused seizure moved supply");
    assert_eq!(e.balance(&victim).await, d("1000"));
    let log_after_refusals = e.store.list_compliance_log()?.len();
    println!("compliance log entries: {log_before} → {log_after_refusals} after 3 refusals");
    assert_eq!(log_after_refusals, log_before, "a refused seizure leaves no audit entry");

    let (exact, _) = e.persist(seize(&victim, &[&utxo[0]], vec![out(&treasury, "1000", None)])).await?;
    println!("seize 1000 → pay 1000          → {exact:?} ; victim={} treasury={}", e.balance(&victim).await, e.balance(&treasury).await);
    assert!(matches!(exact, PutResult::Inserted), "{exact:?}");
    assert_eq!(e.balance(&victim).await, Decimal::ZERO);
    assert_eq!(e.balance(&treasury).await, d("1000"));
    assert_eq!(e.supply().await, supply);
    assert_eq!(e.store.list_compliance_log()?.len(), log_before + 1, "the accepted seizure is logged once");
    Ok(())
}

/// Une saisie ne prend que des UTXOs existants, de l'adresse qu'elle nomme,
/// chacun une fois.
#[tokio::test]
async fn a_seizure_spends_only_the_named_addresses_existing_utxos() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("seize-inputs").await?;
    let (victim, bystander, treasury) = (addr(3), addr(4), addr(5));
    let v = e.mint_outputs(&victim, &["100"]).await?;
    let b = e.mint_outputs(&bystander, &["100"]).await?;
    e.enter_closed_loop().await?;
    let ghost = OutputId { txid: "ab".repeat(32), index: 0 };

    let (missing, _) = e.persist(seize(&victim, &[&ghost], vec![out(&treasury, "100", None)])).await?;
    let (foreign, _) = e.persist(seize(&victim, &[&b[0]], vec![out(&treasury, "100", None)])).await?;
    let (twice, _) = e
        .persist(seize(&victim, &[&v[0], &v[0]], vec![out(&treasury, "200", None)]))
        .await?;
    println!("seize a UTXO that does not exist     → {missing:?}");
    println!("seize the bystander's UTXO as victim → {foreign:?}");
    println!("seize the same UTXO twice            → {twice:?}");
    assert!(rejected_for(&missing, "Seize: input missing in block"));
    assert!(rejected_for(&foreign, "does not belong to the seized address"));
    assert!(rejected_for(&twice, "Seize: double dépense"));
    assert_eq!(e.balance(&bystander).await, d("100"));
    assert_eq!(e.balance(&victim).await, d("100"));
    assert_eq!(e.balance(&treasury).await, Decimal::ZERO);
    Ok(())
}

/// Une inversion ne reprend que les outputs du bloc qu'elle inverse, et ne
/// rend pas plus qu'elle ne reprend : les frais brûlés par la transaction
/// d'origine ne reviennent pas.
#[tokio::test]
async fn a_reversal_takes_back_only_the_reversed_outputs_and_creates_nothing() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("reverse").await?;
    let alice = Wallet::from_seed(&[6u8; 32], None).unwrap();
    let (alice_a, bob_a) = (alice.get_address("8e"), addr(7));
    let utxo = e.mint_outputs(&alice_a, &["100", "50"]).await?;
    e.enter_closed_loop().await?;
    // alice → bob 30, 1 de frais brûlé, 69 rendu.
    let (r, paid) = e.send(&alice, &utxo[0], "100", &bob_a, "30").await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let to_bob = OutputId { txid: paid.clone(), index: 0 };
    let change = OutputId { txid: paid.clone(), index: 1 };
    let supply = e.supply().await;

    let (with_fee, _) = e
        .persist(reverse(&paid, &[&to_bob, &change], vec![out(&alice_a, "100", None)]))
        .await?;
    let (unrelated, _) = e
        .persist(reverse(&paid, &[&to_bob, &utxo[1]], vec![out(&alice_a, "80", None)]))
        .await?;
    println!("reverse (30 + 69) → refund 100 (fee included) → {with_fee:?}");
    println!("reverse with an input from another block      → {unrelated:?}");
    assert!(rejected_for(&with_fee, "Reverse: outputs must conserve the inputs per asset — asset balance mismatch: asset=None, inputs=99, outputs=100"));
    assert!(rejected_for(&unrelated, "is not an output of the reversed block"));
    assert_eq!(e.supply().await, supply);

    let (exact, _) = e
        .persist(reverse(&paid, &[&to_bob, &change], vec![out(&alice_a, "99", None)]))
        .await?;
    println!(
        "reverse (30 + 69) → refund 99                  → {exact:?} ; alice={} bob={}",
        e.balance(&alice_a).await,
        e.balance(&bob_a).await
    );
    assert!(matches!(exact, PutResult::Inserted), "{exact:?}");
    assert_eq!(e.balance(&bob_a).await, Decimal::ZERO);
    assert_eq!(e.balance(&alice_a).await, d("149"), "99 refunded + the untouched 50");
    assert_eq!(e.supply().await, supply, "a reversal neither mints nor burns");
    Ok(())
}

/// Une saisie ne prend pas une réserve de sponsorisation (son compteur de pool
/// ne suivrait pas), ne déborde pas, et ne crée pas d'output indépensable.
#[tokio::test]
async fn a_seizure_refuses_reserves_overflow_and_unspendable_outputs() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("seize-shape").await?;
    let reserve = pms_types::sponsor_pool_address("gold");
    let (victim, treasury) = (addr(8), addr(9));
    let r = e.mint_outputs(&reserve, &["100"]).await?;
    let v = e.mint_outputs(&victim, &["100"]).await?;
    e.enter_closed_loop().await?;

    let (from_reserve, _) = e.persist(seize(&reserve, &[&r[0]], vec![out(&treasury, "100", None)])).await?;
    let max = "79228162514264337593543950335";
    let (overflow, _) = e
        .persist(seize(&victim, &[&v[0]], vec![out(&treasury, max, None), out(&treasury, max, None)]))
        .await?;
    let mut locked = out(&treasury, "100", None);
    locked.spend_condition = Some(SpendCondition::MultiSig { m: 0, pubkeys: vec![] });
    let (unspendable, _) = e.persist(seize(&victim, &[&v[0]], vec![locked])).await?;
    println!("seize a sponsorship reserve      → {from_reserve:?}");
    println!("seize paying 2 × Decimal::MAX    → {overflow:?}");
    println!("seize into a MultiSig m=0 output → {unspendable:?}");
    assert!(rejected_for(&from_reserve, "is a sponsorship reserve"));
    // Since 0.40.0 the amount bound (10^18 per amount) refuses it before the
    // checked sum: with ≤ 64 outputs of ≤ 10^18, that sum can no longer overflow.
    assert!(rejected_for(&overflow, pms_core::net_adapter::AMOUNT_BOUND_REJECTION), "{overflow:?}");
    assert!(rejected_for(&unspendable, "MultiSig m must be >= 1"));
    assert_eq!(e.balance(&reserve).await, d("100"));
    assert_eq!(e.balance(&victim).await, d("100"));
    Ok(())
}

/// En profil `open`, la règle est inerte : un suiveur qui rejoue un historique
/// `open` (testnet) d'avant 0.35.0 A8, où `/admin/compliance/reverse` rendait
/// les frais brûlés, ne diverge pas. En `open`, le Coordinator peut de toute
/// façon minter.
#[tokio::test]
async fn the_rule_is_inert_under_the_open_profile() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("seize-open").await?;
    let (victim, treasury) = (addr(10), addr(11));
    let utxo = e.mint_outputs(&victim, &["100"]).await?;
    let (legacy, _) = e.persist(seize(&victim, &[&utxo[0]], vec![out(&treasury, "101", None)])).await?;
    println!("open profile: legacy seize 100 → 101 → {legacy:?} ; treasury={}", e.balance(&treasury).await);
    assert!(matches!(legacy, PutResult::Inserted), "{legacy:?}");
    assert_eq!(e.balance(&treasury).await, d("101"));
    Ok(())
}
