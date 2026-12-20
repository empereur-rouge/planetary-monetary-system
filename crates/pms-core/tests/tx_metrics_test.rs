//! `pms_tx_total` / `pms_balance_updates_total` (0.36.0 B1e).
//!
//! Comptés au point unique de `persist_block` (tous les chemins : HTTP, P2P,
//! API interne). Fichier de test dédié, à un seul test : les compteurs sont
//! globaux au processus, un autre test parallèle fausserait les écarts exacts.
//!
//! Run : `cargo test -p pms-core --test tx_metrics_test -- --nocapture`

use pms_config::ConfigUpdate;
use pms_core::metrics::{BALANCE_UPDATES_TOTAL, TX_TOTAL};
use pms_storage::PutResult;
use pms_testkit::ConsensusEngine as Engine;
use pms_types::PlainPayload;
use pms_wallet::Wallet;

fn counters() -> (u64, u64) {
    (
        TX_TOTAL.with_label_values(&["main"]).get(),
        BALANCE_UPDATES_TOTAL.with_label_values(&["main"]).get(),
    )
}

#[tokio::test]
async fn value_moving_blocks_count_once_and_balance_updates_count_each_leg() -> anyhow::Result<()> {
    let mut e = Engine::new("tx_metrics").await?;
    let alice = Wallet::generate();
    let bob = Wallet::generate();
    let alice_addr = alice.get_address("8e");

    // Mint de 3 outputs : 1 transaction, 3 mises à jour de solde.
    let (tx0, bu0) = counters();
    let outs = e.mint_outputs(&alice_addr, &["5", "2", "1"]).await?;
    let (tx1, bu1) = counters();
    println!("mint 3 outputs → pms_tx_total +{} ; pms_balance_updates_total +{}", tx1 - tx0, bu1 - bu0);
    assert_eq!(tx1 - tx0, 1);
    assert_eq!(bu1 - bu0, 3);

    // Transfert : 1 input dépensé + chacun des outputs de la tx.
    let tx = e.transfer(&alice, &outs[0], "5", &bob.get_address("8e"), "3");
    let legs = (tx.inputs.len() + tx.outputs.len()) as u64;
    let (r, _) = e.persist(PlainPayload::TxUtxo(tx)).await?;
    assert!(matches!(r, PutResult::Inserted), "transfer: {r:?}");
    let (tx2, bu2) = counters();
    println!(
        "transfer ({legs} legs: inputs + outputs) → pms_tx_total +{} ; pms_balance_updates_total +{}",
        tx2 - tx1,
        bu2 - bu1
    );
    assert_eq!(tx2 - tx1, 1);
    assert_eq!(bu2 - bu1, legs);

    // Bloc sans mouvement de valeur (config) : rien.
    let r = e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?;
    assert!(matches!(r, PutResult::Inserted), "config: {r:?}");
    let (tx3, bu3) = counters();
    println!("ConfigUpdate → pms_tx_total +{} ; pms_balance_updates_total +{}", tx3 - tx2, bu3 - bu2);
    assert_eq!((tx3 - tx2, bu3 - bu2), (0, 0));

    // Bloc refusé (même mint rejoué = déjà connu ou refusé) : rien non plus.
    let (r, _) = e
        .persist(PlainPayload::Mint {
            outputs: vec![pms_types::TxOutput::new(alice_addr.clone(), "1".to_string(), None)],
            claim: None,
        })
        .await?;
    let (tx4, bu4) = counters();
    println!("mint while mint_enabled=false → {r:?} ; pms_tx_total +{}", tx4 - tx3);
    assert!(!matches!(r, PutResult::Inserted), "the kill-switch refuses it");
    assert_eq!((tx4 - tx3, bu4 - bu3), (0, 0));
    Ok(())
}
