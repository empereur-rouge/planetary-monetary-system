//! Refus des signatures « high-S » (0.38.0 B7f, F8 de `docs/SECURITY_B7.md`).
//!
//! Une signature ECDSA `(r, s)` a une jumelle `(r, n − s)` qui vérifie le même
//! message pour la même clé (malléabilité). Le système n'accepte que la forme
//! basse ; ce refus vient de `k256` 0.13 (`verify_prehashed` rejette
//! `s.is_high()`), et aucun test ne l'épinglait : une mise à jour de la
//! bibliothèque qui le perdrait passait inaperçue.
//!
//! Chaque test signe avec un vrai wallet, fabrique la jumelle haute
//! (`pms_testkit::high_s_twin_b64`), vérifie que c'est bien LA MÊME signature
//! retournée (la remettre en forme basse rend l'originale, acceptée), puis que
//! le vérificateur la refuse :
//! - signature détachée (`HelloAuth` P2P, co-signature de royalty, approbations) ;
//! - signatures d'une transaction (un input, et quatre inputs : branche
//!   parallèle `rayon`) — à l'unité puis au VRAI `persist_block` ;
//! - signature d'un bloc, au vrai `persist_block` ;
//! - liste signée des trésoreries (`load_treasury_wallets`).
//!
//! Run : `cargo test -p pms-core --test high_s_signatures_test -- --nocapture`

use pms_core::validations::signature::{verify_detached_signature, verify_tx_signatures};
use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, high_s_hex, high_s_twin_b64, is_high_s, rejected_for, sign_tx_inputs};
use pms_types::{OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

/// Transaction qui dépense `inputs` (chacun de 100) vers `to`, frais brûlé.
fn spend(owner: &Wallet, inputs: &[OutputId], to: &str, network_id: &str) -> Transaction {
    let total = 100 * inputs.len() as u64;
    let tx = Transaction {
        inputs: inputs.iter().map(|o| TxInput { out: o.clone() }).collect(),
        outputs: vec![TxOutput::new(to.to_string(), (total - 1).to_string(), None)],
        fee: "1".into(),
        unlocks: vec![],
    };
    sign_tx_inputs(owner, &tx, network_id)
}

#[test]
fn a_high_s_detached_signature_is_refused() {
    let w = wallet(0x51);
    let msg = "PMS_P2P_AUTH_v1|demo";
    let low = w.sign(msg).unwrap();
    let high = high_s_twin_b64(&low);
    let ok = verify_detached_signature(msg.as_bytes(), &w.public_key_hex, &low);
    let refused = verify_detached_signature(msg.as_bytes(), &w.public_key_hex, &high);
    println!("detached: low-S → {ok:?} · high-S twin → {refused:?}");
    assert!(ok.is_ok(), "the low-S signature verifies");
    assert!(
        matches!(&refused, Err(pms_errors::ValidationError::InvalidSignature(m)) if m.contains("signature mismatch")),
        "the high-S twin is refused by the ECDSA check itself, not by parsing: {refused:?}"
    );
}

#[tokio::test]
async fn a_high_s_transaction_signature_is_refused_at_consensus() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("high-s-tx").await?;
    let alice = wallet(0x52);
    let bob = wallet(0x53).get_address("8e");
    let utxos = e.mint_outputs(&alice.get_address("8e"), &["100", "100", "100", "100", "100"]).await?;
    let net = e.meta.network_id.clone();

    // Un input (chemin rapide), puis quatre (vérification parallèle).
    for (label, inputs) in [("1 input", &utxos[..1]), ("4 inputs", &utxos[1..5])] {
        let tx = spend(&alice, inputs, &bob, &net);
        let mut forged = tx.clone();
        let last = forged.unlocks.len() - 1;
        forged.unlocks[last].signature_b64 = high_s_twin_b64(&tx.unlocks[last].signature_b64);

        let unit = verify_tx_signatures(&forged, &net);
        let (verdict, _) = e.persist(PlainPayload::TxUtxo(forged)).await?;
        println!("{label}: high-S unlock → verify_tx_signatures {unit:?} · persist_block {verdict:?}");
        assert!(
            matches!(&unit, Err(pms_errors::ValidationError::InvalidSignature(m)) if m.contains("signature mismatch")),
            "{label}: refused by the ECDSA check: {unit:?}"
        );
        assert!(rejected_for(&verdict, "signature mismatch"), "{label}: refused at consensus: {verdict:?}");
        for o in inputs {
            assert!(e.adapter.get_utxo(o).await.is_some(), "{label}: the inputs stay unspent");
        }

        assert!(verify_tx_signatures(&tx, &net).is_ok());
        let (honest, _) = e.persist(PlainPayload::TxUtxo(tx)).await?;
        println!("{label}: same tx, low-S unlocks → {honest:?}");
        assert!(matches!(honest, PutResult::Inserted), "{label}: the low-S original is accepted");
    }
    Ok(())
}

#[tokio::test]
async fn a_high_s_block_signature_is_refused_at_consensus() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("high-s-block").await?;
    let wb = e.wire(PayloadEnvelope::Plain(PlainPayload::ChainDay { day: 1 }));
    let mut forged = wb.clone();
    forged.signature_hex = high_s_twin_b64(&wb.signature_hex);

    let refused = e.adapter.persist_block(&forged).await?;
    println!("block {}…: high-S signature → {refused:?}", &wb.id[..12]);
    assert!(rejected_for(&refused, "invalid signature"), "a high-S block signature is refused: {refused:?}");
    assert!(!e.adapter.have_block(&wb.id).await, "the block was not stored");

    let accepted = e.adapter.persist_block(&wb).await?;
    println!("same block, low-S signature → {accepted:?}");
    assert!(matches!(accepted, PutResult::Inserted), "the low-S original is accepted");
    Ok(())
}

#[test]
fn a_high_s_treasury_list_signature_is_refused() -> anyhow::Result<()> {
    use k256::ecdsa::SigningKey;
    let secret = [0x5Au8; 32];
    let sk = SigningKey::from_slice(&secret)?;
    let coordinator_pk = hex::encode(sk.verifying_key().to_encoded_point(false).as_bytes());
    let wallets = vec![wallet(0x54).get_address("8e"), wallet(0x55).get_address("8e")];
    let low = pms_config::sign_treasury_wallets(&wallets, &hex::encode(secret)).map_err(anyhow::Error::msg)?;
    let high = high_s_hex(&low);
    assert!(is_high_s(&hex::decode(&high)?) && !is_high_s(&hex::decode(&low)?));
    assert_eq!(high_s_hex(&high), low, "same signature, s flipped");

    let dir = tempfile::tempdir()?;
    let load = |sig: &str, name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, serde_json::json!({ "wallets": wallets, "signature": sig }).to_string()).unwrap();
        pms_config::load_treasury_wallets(&path.to_string_lossy(), &coordinator_pk).map(|t| t.list.len())
    };
    let ok = load(&low, "low.json");
    let refused = load(&high, "high.json");
    println!("treasury list: low-S → {ok:?} · high-S twin → {refused:?}");
    assert_eq!(ok, Ok(2), "the low-S signed list loads");
    assert!(
        matches!(&refused, Err(m) if m.contains("does not match coordinator key")),
        "the high-S twin is refused by the ECDSA check: {refused:?}"
    );
    Ok(())
}
