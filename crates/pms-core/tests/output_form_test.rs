//! Restes de B7 au consensus (0.40.0, `docs/SECURITY_B7.md` §5) : montants
//! bornés, adresses de sortie dépensables, gel des clés MultiSig et HashLock.
//!
//! Blocs signés par le Coordinator et passés au VRAI `persist_block` (le chemin
//! de `/submit/block` et du P2P), sur RocksDB temporaire ; la validation en clair
//! des handlers chiffrés (`validate_txutxo_full`) pour leur chemin.
//!
//! Run : `cargo test -p pms-core --test output_form_test -- --nocapture`

use pms_core::validations::conditions::multisig_address;
use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, rejected_for, sign_tx_condition};
use pms_types::{OutputId, PlainPayload, SpendCondition, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use sha2::{Digest, Sha256};

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).expect("wallet")
}

fn freeze(address: &str) -> PlainPayload {
    PlainPayload::Freeze {
        address: address.to_string(),
        reason: "0.40.0".into(),
    }
}

/// Mint d'outputs choisis (condition, montant) : `Inserted` attendu.
async fn mint(e: &mut ConsensusEngine, outputs: Vec<TxOutput>) -> anyhow::Result<String> {
    let (r, id) = e.persist(PlainPayload::Mint { outputs, claim: None }).await?;
    anyhow::ensure!(matches!(r, PutResult::Inserted), "mint: {r:?}");
    Ok(id)
}

/// Dépense de `input` vers `outputs`, 1 de frais (non signée).
fn spend_into(input: &OutputId, outputs: Vec<TxOutput>) -> Transaction {
    Transaction { inputs: vec![TxInput { out: input.clone() }], outputs, fee: "1".into(), unlocks: vec![] }
}

/// Dépense intégrale de `input` (valeur `value`) vers `to`, 1 de frais.
fn spend(input: &OutputId, value: u32, to: &str) -> Transaction {
    spend_into(input, vec![TxOutput::new(to, (value - 1).to_string(), None)])
}

#[tokio::test]
async fn amounts_above_the_bound_are_refused_at_consensus() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("amount-bound").await?;
    let alice = wallet(81);
    let bob = wallet(82).get_address("8e");
    let utxo = e.mint_outputs(&alice.get_address("8e"), &["100"]).await?;

    // An output of 10^18 + 1 — the HTTP routes refuse it, a block used to pass.
    let mut tx = e.transfer(&alice, &utxo[0], "100", &bob, "99");
    tx.outputs[0].amount = "1000000000000000001".into();
    let tx = pms_testkit::sign_tx_inputs(&alice, &tx, &e.meta.network_id);
    let (r, _) = e.persist(PlainPayload::TxUtxo(tx.clone())).await?;
    println!("output of 10^18+1 → {r:?}");
    assert!(rejected_for(&r, pms_core::net_adapter::AMOUNT_BOUND_REJECTION), "{r:?}");
    let verdict = e.adapter.validate_txutxo_full(&tx, pms_utils::ts_ms()).await;
    println!("same tx, encrypted path's plaintext validation → {verdict:?}");
    assert_eq!(verdict.expect_err("refused").kind, pms_interface::TxRejectKind::Unbalanced);

    // A fee of Decimal::MAX.
    let mut tx = e.transfer(&alice, &utxo[0], "100", &bob, "99");
    tx.fee = "79228162514264337593543950335".into();
    let (r, _) = e.persist(PlainPayload::TxUtxo(pms_testkit::sign_tx_inputs(&alice, &tx, &e.meta.network_id))).await?;
    println!("fee = Decimal::MAX → {r:?}");
    assert!(rejected_for(&r, "amount above the bound"), "{r:?}");

    // A Coordinator-signed mint is bounded too (no route in front of it).
    let (r, _) = e
        .persist(PlainPayload::Mint {
            outputs: vec![TxOutput::new(bob.clone(), "1000000000000000000.5", None)],
            claim: None,
        })
        .await?;
    println!("mint of 10^18 + 0.5 → {r:?}");
    assert!(rejected_for(&r, pms_core::net_adapter::AMOUNT_BOUND_REJECTION), "{r:?}");

    assert_eq!(e.balance(&bob).await.to_string(), "0", "nothing moved");
    assert_eq!(e.balance(&alice.get_address("8e")).await.to_string(), "100");
    // The honest transfer still goes through.
    let (r, _) = e.send(&alice, &utxo[0], "100", &bob, "99").await?;
    println!("honest transfer → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert_eq!(e.balance(&bob).await.to_string(), "99");
    Ok(())
}

#[tokio::test]
async fn outputs_to_an_address_no_key_can_spend_are_refused() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("output-address").await?;
    let alice = wallet(83);
    let bob = wallet(84);
    let utxo = e.mint_outputs(&alice.get_address("8e"), &["100", "100"]).await?;
    let doubled = format!("0x0x{}", bob.public_key_hex);
    let bare_msig = multisig_address(1, &[bob.public_key_hex.clone()]);

    for to in ["alice", "8e1zzzznot-an-address", doubled.as_str(), bare_msig.as_str(), ""] {
        let (r, _) = e.send(&alice, &utxo[0], "100", to, "99").await?;
        println!("pay {to:.24} → {r:?}");
        assert!(rejected_for(&r, pms_core::net_adapter::OUTPUT_ADDRESS_REJECTION), "{to}: {r:?}");
    }
    let tx = e.transfer(&alice, &utxo[0], "100", &doubled, "99");
    let verdict = e.adapter.validate_txutxo_full(&tx, pms_utils::ts_ms()).await;
    println!("0x0x<pk> on the encrypted path's validation → {verdict:?}");
    assert_eq!(verdict.expect_err("refused").kind, pms_interface::TxRejectKind::InvalidAddress);
    let (r, _) = e
        .persist(PlainPayload::Mint { outputs: vec![TxOutput::new("treasury", "5", None)], claim: None })
        .await?;
    println!("mint to 'treasury' → {r:?}");
    assert!(rejected_for(&r, pms_core::net_adapter::OUTPUT_ADDRESS_REJECTION), "{r:?}");
    assert_eq!(e.balance(&alice.get_address("8e")).await.to_string(), "200", "nothing left alice");

    // Every form a key does spend is still accepted: upper-case hex pubkey…
    let upper = bob.public_key_hex.to_uppercase();
    let (r, paid) = e.send(&alice, &utxo[0], "100", &upper, "99").await?;
    println!("pay the upper-case hex pubkey → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let back = OutputId { txid: paid, index: 0 };
    let tx = pms_testkit::sign_tx_inputs(&bob, &spend(&back, 99, &alice.get_address("8e")), &e.meta.network_id);
    let (r, _) = e.persist(PlainPayload::TxUtxo(tx)).await?;
    println!("bob spends it with his key → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    // …and a MultiSig output at the address of its set.
    let ms = TxOutput {
        spend_condition: Some(SpendCondition::MultiSig { m: 1, pubkeys: vec![bob.public_key_hex.clone()] }),
        ..TxOutput::new(bare_msig.clone(), "99", None)
    };
    let tx = pms_testkit::sign_tx_inputs(
        &alice,
        &spend_into(&utxo[1], vec![ms]),
        &e.meta.network_id,
    );
    let (r, _) = e.persist(PlainPayload::TxUtxo(tx)).await?;
    println!("pay msig1… under its MultiSig condition → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    Ok(())
}

#[tokio::test]
async fn a_frozen_key_neither_receives_nor_spends_under_multisig() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("freeze-multisig").await?;
    let (carol, dave) = (wallet(85), wallet(86));
    let alice = wallet(87);
    let keys = vec![carol.public_key_hex.clone(), dave.public_key_hex.clone()];
    let ms_out = |amount: &str| TxOutput {
        spend_condition: Some(SpendCondition::MultiSig { m: 1, pubkeys: keys.clone() }),
        ..TxOutput::new(multisig_address(1, &keys), amount, None)
    };
    // A 1-of-2 output held before the freeze, and plain funds of alice.
    let held = mint(&mut e, vec![ms_out("50")]).await?;
    let held = OutputId { txid: held, index: 0 };
    let funds = e.mint_outputs(&alice.get_address("8e"), &["100"]).await?;

    let (r, _) = e.persist(freeze(&carol.get_address("8e"))).await?;
    println!("freeze(carol) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // Receiving: alice pays a MultiSig set that holds carol's key.
    let pay = pms_testkit::sign_tx_inputs(
        &alice,
        &spend_into(&funds[0], vec![ms_out("99")]),
        &e.meta.network_id,
    );
    let (r, _) = e.persist(PlainPayload::TxUtxo(pay)).await?;
    println!("pay a set holding frozen carol → {r:?}");
    assert!(rejected_for(&r, "recipient address is frozen"), "{r:?}");

    // Spending: dave alone would satisfy 1-of-2, but the set holds a frozen key.
    let by_dave = sign_tx_condition(&spend(&held, 50, &dave.get_address("8e")), &e.meta.network_id, &[&dave], None);
    let (r, _) = e.persist(PlainPayload::TxUtxo(by_dave.clone())).await?;
    println!("dave spends the 1-of-2 output → {r:?}");
    assert!(rejected_for(&r, "sender address is frozen"), "{r:?}");
    let verdict = e.adapter.validate_txutxo_full(&by_dave, pms_utils::ts_ms()).await;
    println!("same spend, encrypted path's validation → {verdict:?}");
    assert_eq!(verdict.expect_err("refused").kind, pms_interface::TxRejectKind::Frozen);
    assert_eq!(e.balance(&dave.get_address("8e")).await.to_string(), "0", "nothing moved");
    assert!(e.adapter.get_utxo(&held).await.is_some(), "the output is not spent");
    Ok(())
}

#[tokio::test]
async fn a_frozen_key_cannot_spend_a_hashlock_it_knows_the_secret_of() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("freeze-hashlock").await?;
    let (erin, frank) = (wallet(88), wallet(89));
    let preimage = b"0.40.0 secret";
    let lock = |address: String| TxOutput {
        spend_condition: Some(SpendCondition::HashLock { hash_hex: hex::encode(Sha256::digest(preimage)) }),
        ..TxOutput::new(address, "40", None)
    };
    let minted = mint(&mut e, vec![lock(frank.get_address("8e")), lock(frank.get_address("8e"))]).await?;
    let (first, second) = (
        OutputId { txid: minted.clone(), index: 0 },
        OutputId { txid: minted, index: 1 },
    );
    let (r, _) = e.persist(freeze(&erin.public_key_hex)).await?;
    println!("freeze(erin, hex form) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // Erin knows the secret: any key may sign a HashLock spend — not a frozen one.
    let by_erin = sign_tx_condition(
        &spend(&first, 40, &frank.get_address("8e")),
        &e.meta.network_id,
        &[&erin],
        Some(hex::encode(preimage)),
    );
    let (r, _) = e.persist(PlainPayload::TxUtxo(by_erin)).await?;
    println!("frozen erin spends the hashlock → {r:?}");
    assert!(rejected_for(&r, "signing key is frozen"), "{r:?}");
    assert!(e.adapter.get_utxo(&first).await.is_some(), "the output is not spent");

    // Control: the same spend signed by a key that is not frozen goes through.
    let by_frank = sign_tx_condition(
        &spend(&second, 40, &frank.get_address("8e")),
        &e.meta.network_id,
        &[&frank],
        Some(hex::encode(preimage)),
    );
    let (r, _) = e.persist(PlainPayload::TxUtxo(by_frank)).await?;
    println!("frank spends the other hashlock → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    // 39 received + the first hashlock (40), still unspent at frank's address.
    assert_eq!(e.balance(&frank.get_address("8e")).await.to_string(), "79");
    Ok(())
}
