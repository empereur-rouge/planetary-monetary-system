//! Gardes de type du profil `closed_loop` (0.35.0 phase A4).
//!
//! - Aucune charge utile ne fait sortir de valeur du moteur
//!   (`PlainPayload::value_reach`) : seul le bridge atteint un AUTRE ledger
//!   interne, tout le reste reste dans le ledger.
//! - La demurrage (rémunération négative de la détention) reste opt-in par
//!   actif : un token ou une classe SFT enregistrés sans la déclarer n'en ont
//!   pas.
//!
//! Run : `cargo test -p pms-types-payload --test closed_loop_guards -- --nocapture`

use pms_types_payload::{PlainPayload, SftClass, TokenMetadata, ValueReach};
use pms_types_transaction::{Transaction, TxOutput};

#[test]
fn only_the_bridge_reaches_another_ledger_and_nothing_leaves_the_engine() {
    let tx = Transaction {
        inputs: vec![],
        outputs: vec![],
        fee: "0".into(),
        unlocks: vec![],
    };
    let samples: Vec<(&str, PlainPayload, ValueReach)> = vec![
        ("Genesis", PlainPayload::Genesis, ValueReach::WithinLedger),
        (
            "Mint",
            PlainPayload::Mint {
                outputs: vec![TxOutput::new("a".to_string(), "1".to_string(), None)],
                claim: None,
            },
            ValueReach::WithinLedger,
        ),
        ("TxUtxo", PlainPayload::TxUtxo(tx.clone()), ValueReach::WithinLedger),
        (
            "BridgeLock",
            PlainPayload::BridgeLock {
                inputs: vec![],
                amount: "1".into(),
                asset_id: None,
                dest_ledger_id: "eden".into(),
                dest_address: "a".into(),
                change: vec![],
            },
            ValueReach::OtherInternalLedger,
        ),
        (
            "BridgeMint",
            PlainPayload::BridgeMint {
                outputs: vec![],
                lock_block_id: "x".into(),
                source_ledger_id: "eden".into(),
                authorization: None,
            },
            ValueReach::OtherInternalLedger,
        ),
    ];
    for (name, payload, expected) in &samples {
        println!("{name:<12} → {:?}", payload.value_reach());
        assert_eq!(payload.value_reach(), *expected, "{name}");
    }
}

#[test]
fn demurrage_is_opt_in_per_asset() {
    let token: TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": "edenite", "symbol": "EDN", "name": "Edenite", "decimals": 8,
        "creator": "c", "mint_authority": "m"
    }))
    .expect("minimal token metadata");
    let class: SftClass = serde_json::from_value(serde_json::json!({
        "asset_id": "swords:iron", "collection_id": "swords", "class_id": "iron",
        "name": "Iron sword", "decimals": 0, "creator": "c", "mint_authority": "m"
    }))
    .expect("minimal SFT class");
    println!(
        "token demurrage = {:?} ; class demurrage = {:?}",
        token.demurrage_bps_per_day, class.demurrage_bps_per_day
    );
    assert_eq!(token.demurrage_bps_per_day, None);
    assert_eq!(class.demurrage_bps_per_day, None);
}
