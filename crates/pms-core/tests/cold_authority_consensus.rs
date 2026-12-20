//! Cold authority at consensus (0.37.0 B4e, `docs/KEY_CUSTODY.md` §4–§6) —
//! blocks passed to the REAL `persist_block` (the path of `/submit/block` and
//! of P2P), on a temporary RocksDB. Every refusal is asserted by its reason,
//! every acceptance by the state it changed.
//!
//! Run : `cargo test -p pms-core --test cold_authority_consensus -- --nocapture`

use std::str::FromStr;

use pms_config::{AuthoritySet, ConfigUpdate, GovernanceTier};
use pms_storage::{AuthorityRequestStorage, ConfigStorage, PutResult};
use pms_testkit::{ConsensusEngine, rejected_for};
use pms_types::{
    AuthorityApproval, AuthorityAuthorization, OutputId, PlainPayload, TxInput, TxOutput,
    approval_message, new_request_id,
};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;

fn approvers(n: usize) -> Vec<Wallet> {
    (0..n).map(|_| Wallet::generate()).collect()
}

fn set_of(w: &[Wallet], threshold: u8) -> AuthoritySet {
    AuthoritySet {
        threshold,
        approvers: w
            .iter()
            .map(|w| w.public_key_hex.to_ascii_lowercase())
            .collect(),
    }
}

/// Attaches the approvals of `signers` over `payload`'s subject, for the
/// engine's network and the main ledger.
fn approve(
    e: &ConsensusEngine,
    mut payload: PlainPayload,
    signers: &[&Wallet],
    not_before_ms: u64,
) -> PlainPayload {
    let request_id = new_request_id();
    let (kind, subject) = payload.approval_subject().expect("privileged payload");
    let msg = approval_message(
        &e.meta.network_id,
        "main",
        kind,
        &subject,
        &request_id,
        not_before_ms,
    );
    let approvals = signers
        .iter()
        .map(|w| AuthorityApproval {
            pubkey_hex: w.public_key_hex.clone(),
            signature_b64: w.sign(&msg).unwrap(),
        })
        .collect();
    *payload.authorization_slot().unwrap() = Some(AuthorityAuthorization {
        request_id,
        not_before_ms,
        approvals,
    });
    payload
}

fn proposal(
    e: &ConsensusEngine,
    id: &str,
    update: ConfigUpdate,
    tier: GovernanceTier,
    announced_at_ms: u64,
) -> PlainPayload {
    let current = e.store.get_runtime_config().unwrap();
    let enact_after_ms =
        announced_at_ms + pms_config::required_timelock_ms(&update, &current, tier);
    PlainPayload::GovernanceProposal {
        proposal_id: id.into(),
        update,
        tier,
        reason: "cold authority test".into(),
        announced_at_ms,
        enact_after_ms,
        authorization: None,
    }
}

/// Installs `set` through a proposal approved by `pop` (proof of possession) + enact.
async fn install(e: &mut ConsensusEngine, set: &AuthoritySet, pop: &[&Wallet]) {
    let now = pms_utils::ts_ms();
    let p = proposal(
        e,
        "install-authority",
        ConfigUpdate::SetAuthority {
            authority: Some(set.clone()),
        },
        GovernanceTier::Constitution,
        now,
    );
    let (r, _) = e.persist(approve(e, p, pop, now)).await.unwrap();
    assert!(matches!(r, PutResult::Inserted), "install proposal: {r:?}");
    let (r, _) = e
        .persist(PlainPayload::GovernanceEnact {
            proposal_id: "install-authority".into(),
            reason: "install".into(),
        })
        .await
        .unwrap();
    assert!(matches!(r, PutResult::Inserted), "install enact: {r:?}");
    assert_eq!(
        e.store.get_runtime_config().unwrap().authority.as_deref(),
        Some(set)
    );
}

fn seize(from: &str, inputs: &[&OutputId], to: &str, amount: &str) -> PlainPayload {
    PlainPayload::Seize {
        from_address: from.to_string(),
        inputs: inputs
            .iter()
            .map(|o| TxInput { out: (*o).clone() })
            .collect(),
        outputs: vec![TxOutput::new(to.to_string(), amount.to_string(), None)],
        reason: "court order".into(),
        authorization: None,
    }
}

#[tokio::test]
async fn installing_the_set_needs_proof_of_possession_and_never_goes_raw() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("authority-install").await?;
    let w = approvers(3);
    let set = set_of(&w, 2);
    let raw = e
        .raw_config(ConfigUpdate::SetAuthority {
            authority: Some(set.clone()),
        })
        .await?;
    let now = pms_utils::ts_ms();
    let bare = proposal(
        &e,
        "p0",
        ConfigUpdate::SetAuthority {
            authority: Some(set.clone()),
        },
        GovernanceTier::Constitution,
        now,
    );
    let (no_pop, _) = e.persist(bare.clone()).await?;
    let (one, _) = e.persist(approve(&e, bare, &[&w[0]], now)).await?;
    println!("raw ConfigUpdate SetAuthority → {raw:?}");
    println!("proposal without proof of possession → {no_pop:?}");
    println!("proposal with 1/2 of the new set → {one:?}");
    assert!(rejected_for(&raw, "never by a raw ConfigUpdate"), "{raw:?}");
    assert!(
        rejected_for(&no_pop, "cold authority: approval required (2-of-3)"),
        "{no_pop:?}"
    );
    assert!(
        rejected_for(&one, "quorum not reached for the 2-of-3 set (1/2)"),
        "{one:?}"
    );
    assert!(e.store.get_runtime_config()?.authority.is_none());

    install(&mut e, &set, &[&w[0], &w[2]]).await;
    println!(
        "installed: {}",
        e.store.get_runtime_config()?.authority.unwrap().summary()
    );

    // Removing it now loosens: the current set's quorum and the full Constitution notice.
    let p = proposal(
        &e,
        "remove",
        ConfigUpdate::SetAuthority { authority: None },
        GovernanceTier::Constitution,
        pms_utils::ts_ms(),
    );
    let (r, _) = e.persist(p).await?;
    println!("remove without approvals → {r:?}");
    assert!(
        rejected_for(&r, "cold authority: approval required (2-of-3)"),
        "{r:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_seizure_needs_the_quorum_and_an_approval_works_once() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("authority-seize").await?;
    let w = approvers(3);
    let set = set_of(&w, 2);
    let victim = Wallet::from_seed(&[1; 32], None).unwrap().get_address("8e");
    let treasury = Wallet::from_seed(&[2; 32], None).unwrap().get_address("8e");
    let utxo = e.mint_outputs(&victim, &["1000"]).await?;
    install(&mut e, &set, &[&w[0], &w[1]]).await;

    let (bare, _) = e
        .persist(seize(&victim, &[&utxo[0]], &treasury, "1000"))
        .await?;
    let (short, _) = e
        .persist(approve(
            &e,
            seize(&victim, &[&utxo[0]], &treasury, "1000"),
            &[&w[1]],
            0,
        ))
        .await?;
    let outsider = Wallet::generate();
    let (foreign, _) = e
        .persist(approve(
            &e,
            seize(&victim, &[&utxo[0]], &treasury, "1000"),
            &[&w[1], &outsider],
            0,
        ))
        .await?;
    println!("seize, no approval → {bare:?}");
    println!("seize, 1/2 → {short:?}");
    println!("seize, 1 approver + outsider → {foreign:?}");
    assert!(
        rejected_for(&bare, "cold authority: approval required (2-of-3)"),
        "{bare:?}"
    );
    assert!(rejected_for(&short, "quorum not reached"), "{short:?}");
    assert!(rejected_for(&foreign, "is not an approver"), "{foreign:?}");
    assert_eq!(e.balance(&victim).await, Decimal::from_str("1000")?);

    let approved = approve(
        &e,
        seize(&victim, &[&utxo[0]], &treasury, "1000"),
        &[&w[0], &w[2]],
        0,
    );
    let request_id = approved.authorization().unwrap().request_id.clone();
    let (ok, block) = e.persist(approved.clone()).await?;
    println!(
        "seize, 2/2 → {ok:?} ; victim={} treasury={}",
        e.balance(&victim).await,
        e.balance(&treasury).await
    );
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    assert_eq!(e.balance(&treasury).await, Decimal::from_str("1000")?);

    // The same approved act again, in another block: the approval is spent.
    let (replay, _) = e.persist(approved).await?;
    println!("same approved seize again → {replay:?}");
    assert!(
        rejected_for(&replay, "cold authority: approval already used"),
        "{replay:?}"
    );
    // The registry write rides in the block batch (background persist).
    for _ in 0..100 {
        if e.store.consumed_authority_request(&request_id)?.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    println!(
        "registry: {request_id} → {:?} (seize block {block})",
        e.store.consumed_authority_request(&request_id)?
    );
    assert_eq!(
        e.store.consumed_authority_request(&request_id)?,
        Some(block)
    );
    Ok(())
}

#[tokio::test]
async fn loosening_needs_the_set_tightening_does_not_and_no_backdating() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("authority-loosen").await?;
    let w = approvers(2);
    install(&mut e, &set_of(&w, 2), &[&w[0], &w[1]]).await;

    let now = pms_utils::ts_ms();
    let tighten = proposal(
        &e,
        "cut",
        ConfigUpdate::SetMintEnabled { enabled: false },
        GovernanceTier::Policy,
        now,
    );
    let (t, _) = e.persist(tighten).await?;
    println!("tightening proposal without approvals → {t:?}");
    assert!(
        matches!(t, PutResult::Inserted),
        "the emergency brake stays instant: {t:?}"
    );

    let now = pms_utils::ts_ms();
    let loosen = |e: &ConsensusEngine| {
        proposal(
            e,
            &format!("resume-{}", new_request_id()),
            ConfigUpdate::SetMintEnabled { enabled: true },
            GovernanceTier::Policy,
            now,
        )
    };
    let p = loosen(&e);
    let (bare, _) = e.persist(p).await?;
    let p = approve(&e, loosen(&e), &[&w[0], &w[1]], now + 60_000);
    let (backdated, _) = e.persist(p).await?;
    let p = approve(&e, loosen(&e), &[&w[0], &w[1]], now);
    let (ok, _) = e.persist(p).await?;
    println!("loosening without approvals → {bare:?}");
    println!("loosening announced before its approvals → {backdated:?}");
    println!("loosening approved → {ok:?}");
    assert!(
        rejected_for(&bare, "cold authority: approval required (2-of-2)"),
        "{bare:?}"
    );
    assert!(
        rejected_for(&backdated, "backdating refused"),
        "{backdated:?}"
    );
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    Ok(())
}

#[tokio::test]
async fn a_lost_or_stolen_hot_key_is_replaced_by_the_cold_authority() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_single_writer("authority-recovery").await?;
    let w = approvers(3);
    install(&mut e, &set_of(&w, 2), &[&w[0], &w[1]]).await;
    let old_pk = e.coord.wallet.encoded_public_key();
    let new = Wallet::generate();
    let rotate = |grace: u64| PlainPayload::CoordinatorKeyRotate {
        old_pk: old_pk.clone(),
        new_pk: new.encoded_public_key(),
        grace_window_seconds: grace,
        authorization: None,
    };

    // Even the hot key itself cannot rotate without the cold authority now.
    let (hot_alone, _) = e.persist(rotate(0)).await?;
    // An intruder cannot pose as the new key of a rotation either.
    let intruder = Wallet::generate();
    let to_intruder = PlainPayload::CoordinatorKeyRotate {
        old_pk: old_pk.clone(),
        new_pk: intruder.encoded_public_key(),
        grace_window_seconds: 0,
        authorization: None,
    };
    let (by_intruder, _) = e.persist_signed_by(&intruder, to_intruder).await?;
    let (by_new_no_quorum, _) = e.persist_signed_by(&new, rotate(0)).await?;
    let (with_grace, _) = e
        .persist_signed_by(&new, approve(&e, rotate(60), &[&w[0], &w[1]], 0))
        .await?;
    println!("hot key rotates alone → {hot_alone:?}");
    println!("intruder rotation to itself → {by_intruder:?}");
    println!("recovery without quorum → {by_new_no_quorum:?}");
    println!("recovery keeping the old key 60 s → {with_grace:?}");
    assert!(
        rejected_for(&hot_alone, "cold authority: approval required (2-of-3)"),
        "{hot_alone:?}"
    );
    assert!(
        rejected_for(&by_intruder, "approval required"),
        "{by_intruder:?}"
    );
    assert!(
        rejected_for(&by_new_no_quorum, "approval required"),
        "{by_new_no_quorum:?}"
    );
    assert!(
        rejected_for(&with_grace, "must revoke the old key at once"),
        "{with_grace:?}"
    );

    let (recovered, _) = e
        .persist_signed_by(&new, approve(&e, rotate(0), &[&w[1], &w[2]], 0))
        .await?;
    println!("recovery rotation signed by the new key, 2/3 approvals → {recovered:?}");
    assert!(matches!(recovered, PutResult::Inserted), "{recovered:?}");

    // The old (lost or stolen) key is revoked at once; the new one writes.
    let tighten = || PlainPayload::ConfigUpdate(ConfigUpdate::SetMintEnabled { enabled: false });
    let old_signer = e.coord.wallet.clone();
    let (old_after, _) = e.persist_signed_by(&old_signer, tighten()).await?;
    let (new_after, _) = e.persist_signed_by(&new, tighten()).await?;
    println!("old key after recovery → {old_after:?}");
    println!("new key after recovery → {new_after:?}");
    assert!(rejected_for(&old_after, "single_writer"), "{old_after:?}");
    assert!(matches!(new_after, PutResult::Inserted), "{new_after:?}");
    Ok(())
}

/// Security review (0.37.0 B4f): proposals announced while the ledger had no
/// set stay pending, and their timelock is long elapsed by the time the set is
/// installed. Once the set is in force, none of them may loosen without it.
/// They include the takeover — removing the set, or replacing it with one the
/// hot key's holder controls (its proof of possession made with their own keys)
/// — and an ordinary loosening queued before the installation. A loosening
/// approved by the set in force is still enacted (the control).
#[tokio::test]
async fn a_proposal_announced_before_the_set_cannot_loosen_once_it_is_installed() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("authority-preinstall").await?;
    let w = approvers(3);
    let legit = set_of(&w, 2);
    let att = approvers(1);
    let long_ago = pms_utils::ts_ms() - 50 * pms_config::DAY_MS;
    assert!(matches!(
        e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?,
        PutResult::Inserted
    ));

    // Announced while no set is installed.
    let remove = proposal(&e, "pre-remove", ConfigUpdate::SetAuthority { authority: None }, GovernanceTier::Constitution, long_ago);
    let replace = proposal(
        &e,
        "pre-replace",
        ConfigUpdate::SetAuthority { authority: Some(set_of(&att, 1)) },
        GovernanceTier::Constitution,
        long_ago,
    );
    let mint = proposal(&e, "pre-mint", ConfigUpdate::SetMintEnabled { enabled: true }, GovernanceTier::Policy, long_ago);
    for (label, p) in [
        ("remove the set", remove),
        ("attacker's set, own proof of possession", approve(&e, replace, &[&att[0]], long_ago)),
        ("re-enable the mint", mint),
    ] {
        let (r, _) = e.persist(p).await?;
        println!("announced before the set ({label}) → {r:?}");
        assert!(matches!(r, PutResult::Inserted), "{label}: {r:?}");
    }

    install(&mut e, &legit, &[&w[0], &w[1]]).await;
    for id in ["pre-remove", "pre-replace", "pre-mint"] {
        let (r, _) = e
            .persist(PlainPayload::GovernanceEnact { proposal_id: id.into(), reason: "timelock long elapsed".into() })
            .await?;
        println!("enact {id} under the installed set → {r:?}");
        assert!(
            rejected_for(&r, "this loosening was not approved by the ledger's current authority set (2-of-3)"),
            "{id}: {r:?}"
        );
    }
    let cfg = e.store.get_runtime_config()?;
    println!("after: authority = {:?} ; mint_enabled = {}", cfg.authority.as_deref().map(|s| s.summary()), cfg.mint_enabled);
    assert_eq!(cfg.authority.as_deref(), Some(&legit), "the installed set survives");
    assert!(!cfg.mint_enabled);

    // Control: the same loosening, approved by the set in force.
    let approved = approve(
        &e,
        proposal(&e, "approved-mint", ConfigUpdate::SetMintEnabled { enabled: true }, GovernanceTier::Policy, long_ago),
        &[&w[1], &w[2]],
        long_ago,
    );
    let (r, _) = e.persist(approved).await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    let (r, _) = e
        .persist(PlainPayload::GovernanceEnact { proposal_id: "approved-mint".into(), reason: "approved".into() })
        .await?;
    println!("enact of a loosening approved by the set → {r:?} ; mint_enabled = {}", e.store.get_runtime_config()?.mint_enabled);
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    assert!(e.store.get_runtime_config()?.mint_enabled);
    Ok(())
}

/// Security review (0.37.0 B4f): a ledger's ownership is recorded on `main`,
/// under `main`'s authority — a custom ledger's consensus refuses any
/// `LedgerOwnershipTransfer`, so a set installed on another ledger cannot
/// approve one. The same block is accepted on `main` (the control).
#[tokio::test]
async fn a_ledger_ownership_transfer_is_valid_on_the_main_ledger_only() -> anyhow::Result<()> {
    let owner = Wallet::generate();
    let transfer = || -> anyhow::Result<PlainPayload> {
        let data = serde_json::to_vec(&pms_types::OwnershipTransferData {
            new_owner_pubkey: Some(owner.public_key_hex.clone()),
            reason: "takeover".into(),
            new_owner_x25519_pubkey: Some(owner.x25519_pub_hex().to_string()),
        })?;
        let encrypted_transfer = pms_types::EncryptedPayload::encrypt_for(&data, &[owner.x25519_pub_hex().to_string()], data.len() as u32)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(PlainPayload::LedgerOwnershipTransfer {
            ledger_id: "victim".into(),
            encrypted_transfer,
            authorization: None,
        })
    };
    let mut custom = ConsensusEngine::with_declared_coordinator("authority-transfer-custom").await?;
    custom.adapter.set_ledger_id("vault".into());
    let (r, _) = custom.persist(transfer()?).await?;
    println!("LedgerOwnershipTransfer on ledger 'vault' → {r:?}");
    assert!(rejected_for(&r, "ledger ownership transfer: recorded on the main ledger only"), "{r:?}");

    let mut main = ConsensusEngine::with_declared_coordinator("authority-transfer-main").await?;
    let (r, _) = main.persist(transfer()?).await?;
    println!("the same transfer on main (no set) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    Ok(())
}
