//! Plafonds de taille d'une transaction (0.38.0 B7d, `docs/SECURITY_B7.md` F4).
//!
//! `max_inputs` / `max_outputs` / `max_tx_bytes` n'étaient appliqués que par
//! le validateur hérité, retiré du chemin chaud : seuls les 64 Kio du payload
//! bornaient une transaction, et sur le chemin chiffré la vérification ECDSA de
//! chaque input tournait avant tout plafond, sur un corps jusqu'à 1 Mio.
//!
//! - au consensus (VRAI `persist_block`) : 65 inputs, 65 outputs → refusés ;
//! - à l'entrée des handlers chiffrés (`validate_txutxo_full`) : une
//!   transaction trop grosse, aux signatures fausses et aux UTXO inexistants,
//!   est refusée pour sa TAILLE — donc avant toute signature ou lecture d'UTXO.
//!
//! Run : `cargo test -p pms-core --test tx_size_caps_test -- --nocapture`

use pms_interface::TxRejectKind;
use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, rejected_for, sign_tx_inputs};
use pms_types::{OutputId, PlainPayload, Transaction, TxInput, TxOutput, Unlock};
use pms_wallet::{SignerBackend, Wallet};

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

#[tokio::test]
async fn sixty_five_inputs_or_outputs_are_refused_at_consensus() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("tx-size-caps").await?;
    let alice = wallet(81);
    let alice_addr = alice.get_address("8e");
    let bob_addr = wallet(82).get_address("8e");
    let ones: Vec<&str> = vec!["1"; 40];
    let mut utxos = e.mint_outputs(&alice_addr, &ones).await?;
    utxos.extend(e.mint_outputs(&alice_addr, &ones[..25]).await?);
    let big = e.mint_outputs(&alice_addr, &["100"]).await?;

    // 65 inputs of 1 → Bob 64, 1 burned.
    let tx = Transaction {
        inputs: utxos.iter().map(|o| TxInput { out: o.clone() }).collect(),
        outputs: vec![TxOutput::new(bob_addr.clone(), "64", None)],
        fee: "1".into(),
        unlocks: vec![],
    };
    let (r, _) = e.persist(PlainPayload::TxUtxo(sign_tx_inputs(&alice, &tx, &e.meta.network_id))).await?;
    println!("65 inputs → {r:?}");
    assert!(rejected_for(&r, "too many inputs"), "{r:?}");

    // 1 input of 100 → 65 outputs of 1, 35 burned.
    let tx = Transaction {
        inputs: vec![TxInput { out: big[0].clone() }],
        outputs: (0..65).map(|_| TxOutput::new(bob_addr.clone(), "1", None)).collect(),
        fee: "35".into(),
        unlocks: vec![],
    };
    let (r, _) = e.persist(PlainPayload::TxUtxo(sign_tx_inputs(&alice, &tx, &e.meta.network_id))).await?;
    println!("65 outputs → {r:?}");
    assert!(rejected_for(&r, "too many outputs"), "{r:?}");
    assert_eq!(e.balance(&bob_addr).await.to_string(), "0", "nothing moved");

    // At the cap (64 inputs) the transfer goes through.
    let tx = Transaction {
        inputs: utxos[..64].iter().map(|o| TxInput { out: o.clone() }).collect(),
        outputs: vec![TxOutput::new(bob_addr.clone(), "63", None)],
        fee: "1".into(),
        unlocks: vec![],
    };
    let (r, _) = e.persist(PlainPayload::TxUtxo(sign_tx_inputs(&alice, &tx, &e.meta.network_id))).await?;
    println!("64 inputs → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    Ok(())
}

/// A transaction the encrypted handlers would receive: oversized, with forged
/// signatures and inputs that do not exist. It must be refused for its size —
/// a refusal for the signature or the missing inputs would mean the cap runs
/// after the ECDSA work and the UTXO reads.
#[tokio::test]
async fn the_encrypted_entry_refuses_an_oversized_tx_before_any_signature() -> anyhow::Result<()> {
    let e = ConsensusEngine::new("tx-size-caps-encrypted").await?;
    let bob_addr = wallet(83).get_address("8e");
    let forged = || Unlock::new("04".to_string() + &"ab".repeat(64), "not-a-signature");

    let too_many = Transaction {
        inputs: (0..65)
            .map(|i| TxInput { out: OutputId { txid: format!("{i:064x}"), index: 0 } })
            .collect(),
        outputs: vec![TxOutput::new(bob_addr.clone(), "1", None)],
        fee: "0".into(),
        unlocks: (0..65).map(|_| forged()).collect(),
    };
    let r = e.adapter.validate_txutxo_full(&too_many, pms_utils::ts_ms()).await;
    println!("65 forged inputs → {r:?}");
    let err = r.expect_err("must refuse");
    assert_eq!(err.kind, TxRejectKind::TooLarge, "{err:?}");
    assert!(err.detail.contains("too many inputs"), "{err:?}");

    // 64 inputs (at the count cap) whose ids make the body > 64 KiB.
    let too_big = Transaction {
        inputs: (0..64)
            .map(|i| TxInput { out: OutputId { txid: format!("{i:01100x}"), index: 0 } })
            .collect(),
        outputs: vec![TxOutput::new(bob_addr, "1", None)],
        fee: "0".into(),
        unlocks: (0..64).map(|_| forged()).collect(),
    };
    println!("oversized body = {} bytes", serde_json::to_vec(&too_big)?.len());
    let r = e.adapter.validate_txutxo_full(&too_big, pms_utils::ts_ms()).await;
    println!("64 inputs, > 64 KiB → {r:?}");
    let err = r.expect_err("must refuse");
    assert_eq!(err.kind, TxRejectKind::TooLarge, "{err:?}");
    assert!(err.detail.contains("tx too large"), "{err:?}");
    Ok(())
}
