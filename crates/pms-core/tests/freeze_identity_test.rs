//! Gel par identité et mode restreint fail-closed, au consensus (0.38.0 B7c,
//! `docs/SECURITY_B7.md` F1, F3).
//!
//! Blocs signés par le Coordinator et passés au VRAI `persist_block` (le chemin
//! de `/submit/block`, du P2P et — par `validate_plain_txutxo` — des payloads
//! chiffrés), sur RocksDB temporaire.
//!
//! - **F1** : une adresse a deux formes qui possèdent les mêmes UTXO, bech32m et
//!   pubkey hex (même `address_identity`). Le gel comparait la forme brute : une
//!   identité gelée sous sa forme bech32m recevait et dépensait sous sa forme
//!   hex. Le gel porte maintenant sur l'identité.
//! - **F3** : le mode restreint global se lisait `unwrap_or(false)` : une config
//!   illisible ouvrait la boucle dans la validation en clair des handlers
//!   chiffrés (`validate_txutxo_full`). Elle refuse maintenant le transfert.
//!
//! Run : `cargo test -p pms-core --test freeze_identity_test -- --nocapture`

use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::PlainPayload;
use pms_wallet::{SignerBackend, Wallet};

fn freeze(address: &str) -> PlainPayload {
    PlainPayload::Freeze {
        address: address.to_string(),
        reason: "B7c".into(),
    }
}

#[tokio::test]
async fn a_freeze_covers_every_form_of_the_address() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("freeze-identity").await?;
    let alice = Wallet::from_seed(&[71u8; 32], None).unwrap();
    let bob = Wallet::from_seed(&[72u8; 32], None).unwrap();
    let alice_bech = alice.get_address("8e");
    let alice_hex = alice.public_key_hex.clone();
    let bob_addr = bob.get_address("8e");
    let at_hex = e.mint_outputs(&alice_hex, &["100"]).await?;
    let from_bob = e.mint_outputs(&bob_addr, &["100"]).await?;
    println!("alice bech32m = {alice_bech}\nalice hex     = {}…", &alice_hex[..20]);

    let (r, freeze_block) = e.persist(freeze(&alice_bech)).await?;
    println!("freeze(alice bech32m) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // Alice spends what she holds under her hex form — the whole UTXO (99 + 1
    // of fee): no change back to her frozen bech32m form, which the recipient
    // check would refuse on its own.
    let (r, _) = e.send(&alice, &at_hex[0], "100", &bob_addr, "99").await?;
    println!("alice spends her hex-form UTXO → {r:?}");
    assert!(rejected_for(&r, "sender address is frozen"), "{r:?}");
    // Bob pays Alice's hex form.
    let (r, _) = e.send(&bob, &from_bob[0], "100", &alice_hex, "50").await?;
    println!("bob pays alice's hex form → {r:?}");
    assert!(rejected_for(&r, "recipient address is frozen"), "{r:?}");
    // The identity is frozen: freezing the other form again is refused.
    let (r, _) = e.persist(freeze(&alice_hex)).await?;
    println!("freeze(alice hex) again → {r:?}");
    assert!(rejected_for(&r, "already frozen"), "{r:?}");
    assert_eq!(e.balance(&alice_hex).await.to_string(), "100", "nothing moved");

    // Unfreezing any form unfreezes the identity.
    let (r, _) = e
        .persist(PlainPayload::Unfreeze {
            address: alice_hex.clone(),
            reason: "B7c".into(),
            freeze_block_id: freeze_block,
        })
        .await?;
    println!("unfreeze(alice hex) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert!(!e.store.is_frozen(&alice_bech)?, "bech32m form unfrozen too");
    let (r, _) = e.send(&alice, &at_hex[0], "100", &bob_addr, "99").await?;
    println!("alice spends after the unfreeze → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    Ok(())
}

#[tokio::test]
async fn restricted_mode_fails_closed_on_an_unreadable_config() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::new("restricted-fail-closed").await?;
    let alice = Wallet::from_seed(&[73u8; 32], None).unwrap();
    let bob_addr = Wallet::from_seed(&[74u8; 32], None).unwrap().get_address("8e");
    let utxo = e.mint_outputs(&alice.get_address("8e"), &["100"]).await?;

    // The governed config can no longer be read.
    e.store
        .db
        .put_cf(&e.store.cf("runtime_config"), b"current", b"{ not json")?;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await; // past the 500 ms cache
    println!("runtime config readable? {:?}", pms_storage::ConfigStorage::get_runtime_config(&*e.store).is_ok());

    // The plaintext validation the encrypted handlers call
    // (`validate_txutxo_full`): `persist_block` would also refuse later (its
    // transfer-limit accounting fails closed), but the restricted-mode rule
    // must not be the one that opens.
    let tx = e.transfer(&alice, &utxo[0], "100", &bob_addr, "50");
    let verdict = e.adapter.validate_txutxo_full(&tx, pms_utils::ts_ms()).await;
    println!("plaintext validation with an unreadable config → {verdict:?}");
    let err = verdict.expect_err("an unreadable config must refuse the transfer");
    assert!(err.detail.contains("runtime config unreadable"), "{err:?}");
    assert_eq!(err.kind, pms_interface::TxRejectKind::Other, "not an acceptor refusal");
    let (r, _) = e.send(&alice, &utxo[0], "100", &bob_addr, "50").await?;
    println!("the same transfer at persist → {r:?}");
    assert!(matches!(r, PutResult::Rejected(_)), "{r:?}");
    assert_eq!(e.balance(&bob_addr).await.to_string(), "0", "nothing moved");
    Ok(())
}
