//! Index des blocages des récompenses aux détenteurs (0.40.0 B3c).
//!
//! Blocs forgés par le Coordinator de test et passés au VRAI `persist_block`,
//! sur RocksDB temporaire. On vérifie l'état RAM autoritaire (lu par
//! l'adapter), sa persistance dans le `WriteBatch` des blocs, et son
//! rechargement par un vrai redémarrage.
//!
//! Décor : jour du DAG `D = aujourd'hui − 30`. Les blocages sont des outputs
//! de transferts signés avec `locked_until` :
//! - `short` : débloqué il y a une heure (dépensable maintenant) ;
//! - `long` : bloqué un an ;
//! - `msig` : bloqué, mais sous condition MultiSig (non indexé).
//!
//! Run : `cargo test -p pms-core --test holder_reward_index_test -- --nocapture --test-threads=2`

use pms_config::HolderRewardLock;
use pms_core::validations::conditions::multisig_address;
use pms_storage::{HolderRewardStorage, PutResult};
use pms_testkit::ConsensusEngine;
use pms_types::{OutputId, PlainPayload, SpendCondition, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

fn today() -> u64 {
    pms_config::utc_day(pms_utils::ts_ms())
}

fn locks(e: &ConsensusEngine) -> Vec<HolderRewardLock> {
    let mut v = e.adapter.holder_reward_locks(None).unwrap();
    v.sort_by_key(|l| (l.txid.clone(), l.index));
    v
}

/// `from` dépense `input` (valeur `input_amount`) vers les `outputs` donnés,
/// 1 de frais brûlé, sans rendu (la somme des outputs = input − 1).
fn spend(e: &ConsensusEngine, from: &Wallet, input: &OutputId, outputs: Vec<TxOutput>) -> PlainPayload {
    let tx = Transaction {
        inputs: vec![TxInput { out: input.clone() }],
        outputs,
        fee: "1".into(),
        unlocks: vec![],
    };
    PlainPayload::TxUtxo(pms_testkit::sign_tx_inputs(from, &tx, &e.meta.network_id))
}

fn locked(to: &str, amount: &str, until_ms: u64) -> TxOutput {
    let mut o = TxOutput::new(to.to_string(), amount.to_string(), None);
    o.locked_until = Some(until_ms);
    o
}

/// Un blocage créé est indexé avec son jour de création ; un MultiSig ne l'est
/// pas ; un blocage dépensé est marqué, puis retiré au `ChainDay` suivant avec
/// celui qui ne bloque plus ; le reste passe un redémarrage.
#[tokio::test]
async fn locks_are_indexed_marked_spent_purged_and_reloaded() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("hr-index").await?;
    let d = today() - 30;
    assert!(matches!(e.chain_day(d).await?, PutResult::Inserted));
    let (alice, bob) = (wallet(1), wallet(2));
    let funds = e.mint_outputs(&alice.get_address("8e"), &["1000"]).await?;

    let now = pms_utils::ts_ms();
    let hour = 3_600_000;
    let year = 365 * pms_config::DAY_MS;
    let keys = vec![bob.public_key_hex.clone()];
    let mut msig = locked(&multisig_address(1, &keys), "100", now + year);
    msig.spend_condition = Some(SpendCondition::MultiSig { m: 1, pubkeys: keys });
    let outputs = vec![
        locked(&bob.get_address("8e"), "300", now - hour), // short
        locked(&bob.get_address("8e"), "500", now + year), // long
        msig,
        TxOutput::new(alice.get_address("8e"), "49", None), // libre
        // Une réserve de sponsorisation n'est pas un détenteur.
        locked(&pms_types::sponsor_pool_address("gold"), "50", now + year),
    ];
    let (r, lock_tx) = e.persist(spend(&e, &alice, &funds[0], outputs)).await?;
    println!("transfer with locks → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let indexed = locks(&e);
    println!("indexed = {indexed:#?}");
    assert_eq!(indexed.len(), 2, "short + long; not the MultiSig, the free output nor the sponsor pool");
    for (l, (index, amount)) in indexed.iter().zip([(0u32, "300"), (1, "500")]) {
        assert_eq!((l.txid.as_str(), l.index, l.amount.as_str()), (lock_tx.as_str(), index, amount));
        assert_eq!((l.created_day, l.spent_day, l.asset_id.clone()), (d, None, None));
        assert_eq!(l.address, bob.get_address("8e"));
    }

    // `short` est dépensable (débloqué il y a une heure) : il reste indexé,
    // marqué dépensé.
    let short = OutputId { txid: lock_tx.clone(), index: 0 };
    let (r, _) = e.persist(spend(&e, &bob, &short, vec![TxOutput::new(bob.get_address("8e"), "299", None)])).await?;
    println!("spend the short lock → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let after_spend = locks(&e);
    assert_eq!(
        after_spend.iter().map(|l| (l.index, l.spent_day)).collect::<Vec<_>>(),
        vec![(0, Some(d)), (1, None)],
        "spent on DAG day D"
    );

    // Le `ChainDay` suivant retire le blocage dépensé.
    assert!(matches!(e.chain_day(d + 1).await?, PutResult::Inserted));
    let after_day = locks(&e);
    println!("after ChainDay(D+1) = {after_day:?}");
    assert_eq!(after_day.iter().map(|l| l.index).collect::<Vec<_>>(), vec![1], "only the long lock is left");

    // RocksDB porte le même état (écrit par le batch du bloc), et un vrai
    // redémarrage le recharge.
    e.wait_store("index persisted", |st| st.holder_reward_locks().is_ok_and(|v| v.len() == 1)).await;
    e.restart().await?;
    let reloaded = locks(&e);
    println!("after restart = {reloaded:?}");
    assert_eq!(reloaded, after_day);

    // Base d'avant 0.40.0 (index et marqueur absents) : au démarrage, l'index
    // est rempli depuis le set UTXO — le blocage long revient (jour de
    // création 0 : il existait avant toute période), pas la réserve.
    e.store.reset_holder_reward_index()?;
    e.restart().await?;
    let backfilled = locks(&e);
    println!("after backfill = {backfilled:?}");
    assert_eq!(backfilled.iter().map(|l| (l.index, l.created_day, l.amount.as_str())).collect::<Vec<_>>(), vec![(1, 0, "500")]);
    assert_eq!(e.store.ensure_holder_reward_index()?, None, "the marker is set: no second backfill");
    Ok(())
}

/// Un blocage d'un actif custom est indexé sous cet actif ; un blocage dont la
/// fin précède le jour du `ChainDay` en sort sans avoir été dépensé.
#[tokio::test]
async fn custom_asset_locks_and_expired_locks() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("hr-index-asset").await?;
    let d = today() - 30;
    assert!(matches!(e.chain_day(d).await?, PutResult::Inserted));
    let meta: pms_types::TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": "gold", "symbol": "GLD", "name": "Gold", "decimals": 8,
        "creator": e.coord.wallet.public_key_hex, "mint_authority": e.coord.wallet.public_key_hex,
    }))?;
    e.store.put_token(&meta)?;
    let holder = wallet(3).get_address("8e");
    let mut gold = TxOutput::new(holder.clone(), "250", Some("gold".to_string()));
    // Débloqué au milieu du jour D+2 : compte encore au début de D+2, plus à D+3.
    gold.locked_until = Some((d + 2) * pms_config::DAY_MS + pms_config::DAY_MS / 2);
    let (r, _) = e.persist(PlainPayload::Mint { outputs: vec![gold], claim: None }).await?;
    println!("locked gold mint → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let gold_locks = e.adapter.holder_reward_locks(Some("gold"))?;
    println!("gold locks = {gold_locks:?} ; native locks = {:?}", e.adapter.holder_reward_locks(None)?);
    assert_eq!(gold_locks.len(), 1);
    assert_eq!((gold_locks[0].asset_id.as_deref(), gold_locks[0].amount.as_str()), (Some("gold"), "250"));
    assert!(e.adapter.holder_reward_locks(None)?.is_empty());

    assert!(matches!(e.chain_day(d + 2).await?, PutResult::Inserted));
    assert_eq!(e.adapter.holder_reward_locks(Some("gold"))?.len(), 1, "still locked at the start of D+2");
    assert!(matches!(e.chain_day(d + 3).await?, PutResult::Inserted));
    let left = e.adapter.holder_reward_locks(Some("gold"))?;
    println!("after ChainDay(D+3) = {left:?}");
    assert!(left.is_empty(), "unlocked before D+3: no open period can count it");
    Ok(())
}
