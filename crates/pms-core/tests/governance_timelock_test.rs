//! Gouvernance timelock — invariants protocole (plan §4 / `pms-spec-governance-timelock.md`).
//!
//! Ces tests forgent DIRECTEMENT des blocs `GovernanceProposal` / `GovernanceEnact`
//! pour exercer la validation `persist_block` sans passer par les endpoints :
//!
//! - **G3** : enact d'un *tighten* (timelock 0, légitimement instantané) →
//!   `apply_config_update` est exécuté, le `RuntimeConfig` reflète le changement,
//!   le statut passe `Enacted`. Prouve la moitié « apply » du timelock + l'instant
//!   du tighten (G5).
//! - **G2** : enact d'un *loosen* AVANT expiration (`now < enact_after`) →
//!   `PutResult::Rejected`, paramètre INCHANGÉ, proposition toujours `Pending`.
//! - **G4** : palier minimum imposé — proposer un paramètre Policy en tier Operator
//!   → rejeté (anti-déclassement de timelock).
//! - **DUP** : doublon de `proposal_id` → rejeté, record d'origine intact.
//!
//! Note : pas de test « anti-backdating » — il n'y a volontairement PAS de check
//! `announced_at ≈ horloge` (il casserait le sync P2P / replay, non-déterministe).
//! La validation `enact_after == announced_at + durée` reste, elle, déterministe.
//!
//! En mode dev (`coordinator_public_key = None`) la vérification d'autorité
//! coordinator est court-circuitée (cf. `authority.rs`), on isole donc la logique
//! de gouvernance, pas l'auth.
//!
//! Run : `cargo test -p pms-core --test governance_timelock_test -- --nocapture`

use std::sync::Arc;

use pms_config::{ConfigUpdate, GovernanceStatus, GovernanceTier, load_config};
use pms_core::{ConcurrentDag, CoreAdapter};
use pms_interface::NetDagAdapter;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_storage::{ConfigStorage, GovernanceStorage, PutResult};
use pms_testkit::{TestCoordinator, forge_signed_wire_block_for_test};
use pms_types::{Block, PayloadEnvelope, PlainPayload};
use pms_utils::compute_block_id;
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::WireMeta;

type DagRef = Arc<ConcurrentDag>;

const DAY_MS: u64 = 86_400_000;

/// Store Rocks éphémère + DAG genesis + adapter réel (policy dev : pas de
/// coordinateur configuré → autorité skip ; `enforce_parent_existence = false`).
/// Renvoie aussi le `store` (Arc partagé avec l'adapter) pour inspecter l'état
/// APRÈS persist (runtime config + statut de proposition).
async fn setup(
    tag: &str,
) -> anyhow::Result<(DagRef, Arc<dyn NetDagAdapter>, Arc<RocksStore>, WireMeta)> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join(format!("rocks-gov-{tag}"));
    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            256,
            "pms:test",
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );
    std::mem::forget(dir); // garde le tempdir vivant le temps du test
    let settings = load_config()?;
    let meta = WireMeta::from(&settings);
    let dag: DagRef = Arc::new(ConcurrentDag::new_with_genesis(Block::genesis(
        compute_block_id,
    )));
    let adapter: Arc<dyn NetDagAdapter> = CoreAdapter::new(dag.clone(), store.clone(), 0, None);
    Ok((dag, adapter, store, meta))
}

/// G3 + G5 — enact d'un *tighten* (timelock instantané) applique réellement le
/// `ConfigUpdate`.
///
/// `SetMaxMint { amount: 1 }` avec la config par défaut (`max_mint_per_block =
/// 1_000_000`) est un **tighten** (on baisse le plafond) → timelock 0 →
/// `enact_after == announced_at`. L'enact immédiat est donc LÉGITIME (pas de
/// back-dating) et applique : `max_mint_per_block` passe à 1, statut `Enacted`.
#[tokio::test]
async fn governance_tighten_enacts_instantly_and_applies() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("g3").await?;
    let wallet = Wallet::from_seed(&[42u8; 32], None).unwrap();
    let genesis_id = Block::genesis(compute_block_id).id;

    let before = store.get_runtime_config()?.max_mint_per_block;
    assert_eq!(
        before, 1_000_000,
        "baseline max_mint_per_block (dev default)"
    );
    println!("   baseline max_mint_per_block = {before}");

    // Tighten : enact_after = announced_at (timelock 0). announced_at = now (ancré).
    let now = pms_utils::ts_ms();
    let proposal_id = "g3-tighten-maxmint".to_string();
    let proposal = PlainPayload::GovernanceProposal {
        proposal_id: proposal_id.clone(),
        update: ConfigUpdate::SetMaxMint { amount: 1 },
        tier: GovernanceTier::Policy, // SetMaxMint exige au moins Policy
        reason: "tighten per-block mint cap (emergency)".to_string(),
        announced_at_ms: now,
        enact_after_ms: now, // tighten ⇒ instantané
        authorization: None,
    };
    let wb_prop = forge_signed_wire_block_for_test(
        vec![genesis_id],
        &meta,
        &wallet,
        1,
        Some(PayloadEnvelope::Plain(proposal)),
    );
    let r_prop = adapter.persist_block(&wb_prop).await?;
    println!("   proposal persist → {r_prop:?}");
    assert!(
        matches!(r_prop, PutResult::Inserted),
        "proposal must be inserted, got {r_prop:?}"
    );
    let rec = store
        .get_governance_proposal(&proposal_id)?
        .expect("stored");
    assert_eq!(
        rec.enact_after_ms, rec.announced_at_ms,
        "tighten ⇒ enact_after == announced_at (instant)"
    );

    // Enact immédiat → applique (now ≥ enact_after, légitime).
    let enact = PlainPayload::GovernanceEnact {
        proposal_id: proposal_id.clone(),
        reason: "enact tighten".to_string(),
    };
    let wb_enact = forge_signed_wire_block_for_test(
        vec![wb_prop.id.clone()],
        &meta,
        &wallet,
        2,
        Some(PayloadEnvelope::Plain(enact)),
    );
    let r_enact = adapter.persist_block(&wb_enact).await?;
    println!("   enact persist → {r_enact:?}");
    assert!(
        matches!(r_enact, PutResult::Inserted),
        "instant tighten enact must be inserted, got {r_enact:?}"
    );

    let after = store.get_runtime_config()?.max_mint_per_block;
    let status = store
        .get_governance_proposal(&proposal_id)?
        .expect("proposal")
        .status;
    println!(
        "   after enact: max_mint_per_block = {after}, status = {}",
        status.as_str()
    );
    assert_eq!(
        after, 1,
        "G3/G5: tighten enact MUST apply the ConfigUpdate (max_mint_per_block)"
    );
    assert_eq!(
        status,
        GovernanceStatus::Enacted,
        "G3: proposal status MUST become Enacted"
    );

    println!(
        "\n   G3/G5 PASSED: tighten enacté instantanément applique le ConfigUpdate + Enacted."
    );
    Ok(())
}

/// G2 — enact d'un *loosen* AVANT expiration est REJETÉ, sans application.
///
/// `SetFeeRate` (loosen, palier Operator → 7 j) : `enact_after = announced_at +
/// 7 j`. L'enact immédiat (`now < enact_after`) → `Rejected("timelock")`.
#[tokio::test]
async fn governance_loosen_enact_before_timelock_rejected() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("g2").await?;
    let wallet = Wallet::from_seed(&[43u8; 32], None).unwrap();
    let genesis_id = Block::genesis(compute_block_id).id;

    let before = store.get_runtime_config()?.fee_rate_bps;
    const NEW_BPS: u32 = 9191;
    assert_ne!(before, NEW_BPS);
    println!("   baseline fee_rate_bps = {before}");

    let now = pms_utils::ts_ms();
    let proposal_id = "g2-loosen-feerate".to_string();
    let proposal = PlainPayload::GovernanceProposal {
        proposal_id: proposal_id.clone(),
        update: ConfigUpdate::SetFeeRate { bps: NEW_BPS },
        tier: GovernanceTier::Operator,
        reason: "raise fee (loosen, 7d timelock)".to_string(),
        announced_at_ms: now,
        enact_after_ms: now + 7 * DAY_MS, // loosen Operator ⇒ 7 j
        authorization: None,
    };
    let wb_prop = forge_signed_wire_block_for_test(
        vec![genesis_id],
        &meta,
        &wallet,
        1,
        Some(PayloadEnvelope::Plain(proposal)),
    );
    assert!(matches!(
        adapter.persist_block(&wb_prop).await?,
        PutResult::Inserted
    ));

    let enact = PlainPayload::GovernanceEnact {
        proposal_id: proposal_id.clone(),
        reason: "enact too early".to_string(),
    };
    let wb_enact = forge_signed_wire_block_for_test(
        vec![wb_prop.id.clone()],
        &meta,
        &wallet,
        2,
        Some(PayloadEnvelope::Plain(enact)),
    );
    let r_enact = adapter.persist_block(&wb_enact).await?;
    println!("   early enact persist → {r_enact:?}");
    match r_enact {
        PutResult::Rejected(reason) => assert!(
            reason.to_lowercase().contains("timelock"),
            "G2: enact must be rejected SPECIFICALLY for the timelock, got: {reason}"
        ),
        other => panic!("G2: enact before timelock MUST be Rejected, got {other:?}"),
    }

    let after = store.get_runtime_config()?.fee_rate_bps;
    let status = store
        .get_governance_proposal(&proposal_id)?
        .expect("proposal")
        .status;
    println!(
        "   after rejected enact: fee_rate_bps = {after}, status = {}",
        status.as_str()
    );
    assert_eq!(
        after, before,
        "G2: a rejected enact MUST NOT change the parameter"
    );
    assert_eq!(
        status,
        GovernanceStatus::Pending,
        "G2: a rejected enact leaves the proposal Pending"
    );

    println!("\n   G2 PASSED: loosen enact avant expiration REJETÉ (timelock), config inchangée.");
    Ok(())
}

/// G4 — palier minimum imposé : un paramètre Policy proposé en tier Operator est
/// rejeté (on ne peut pas déclasser le timelock).
#[tokio::test]
async fn governance_tier_below_minimum_rejected() -> anyhow::Result<()> {
    let (_dag, adapter, _store, meta) = setup("g4").await?;
    let wallet = Wallet::from_seed(&[45u8; 32], None).unwrap();
    let genesis_id = Block::genesis(compute_block_id).id;

    // SetBurnRate exige au moins Policy ; on le propose en Operator → rejet.
    let now = pms_utils::ts_ms();
    let proposal = PlainPayload::GovernanceProposal {
        proposal_id: "g4-burn-as-operator".to_string(),
        update: ConfigUpdate::SetBurnRate { bps: 1234 },
        tier: GovernanceTier::Operator, // trop bas pour SetBurnRate (min Policy)
        reason: "sneak a Policy change through Operator".to_string(),
        announced_at_ms: now,
        enact_after_ms: now + 7 * DAY_MS,
        authorization: None,
    };
    let wb = forge_signed_wire_block_for_test(
        vec![genesis_id],
        &meta,
        &wallet,
        1,
        Some(PayloadEnvelope::Plain(proposal)),
    );
    let r = adapter.persist_block(&wb).await?;
    println!("   under-tier proposal persist → {r:?}");
    match r {
        PutResult::Rejected(reason) => assert!(
            reason
                .to_lowercase()
                .contains("requires at least tier policy"),
            "G4: must be rejected for the min-tier, naming the required tier, got: {reason}"
        ),
        other => panic!("G4: a Policy param proposed as Operator MUST be Rejected, got {other:?}"),
    }

    println!("\n   G4 PASSED: palier minimum imposé (SetBurnRate en Operator rejeté).");
    Ok(())
}

/// DUP — un second `GovernanceProposal` réutilisant un `proposal_id` connu est
/// rejeté au niveau DAG (pas d'overwrite aveugle), record d'origine intact.
#[tokio::test]
async fn governance_duplicate_proposal_id_rejected_no_overwrite() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("dup").await?;
    let wallet = Wallet::from_seed(&[44u8; 32], None).unwrap();
    let genesis_id = Block::genesis(compute_block_id).id;
    let proposal_id = "dup-proposal-feerate".to_string();
    let now = pms_utils::ts_ms();

    let p1 = PlainPayload::GovernanceProposal {
        proposal_id: proposal_id.clone(),
        update: ConfigUpdate::SetFeeRate { bps: 1111 },
        tier: GovernanceTier::Operator,
        reason: "original".to_string(),
        announced_at_ms: now,
        enact_after_ms: now + 7 * DAY_MS,
        authorization: None,
    };
    let wb1 = forge_signed_wire_block_for_test(
        vec![genesis_id.clone()],
        &meta,
        &wallet,
        1,
        Some(PayloadEnvelope::Plain(p1)),
    );
    assert!(matches!(
        adapter.persist_block(&wb1).await?,
        PutResult::Inserted
    ));

    // Doublon : MÊME proposal_id, contenu différent → REJETÉ.
    let now2 = pms_utils::ts_ms();
    let p2 = PlainPayload::GovernanceProposal {
        proposal_id: proposal_id.clone(),
        update: ConfigUpdate::SetFeeRate { bps: 2222 },
        tier: GovernanceTier::Operator,
        reason: "attempted overwrite".to_string(),
        announced_at_ms: now2,
        enact_after_ms: now2 + 7 * DAY_MS,
        authorization: None,
    };
    let wb2 = forge_signed_wire_block_for_test(
        vec![wb1.id.clone()],
        &meta,
        &wallet,
        2,
        Some(PayloadEnvelope::Plain(p2)),
    );
    let r2 = adapter.persist_block(&wb2).await?;
    println!("   duplicate proposal persist → {r2:?}");
    match r2 {
        PutResult::Rejected(reason) => assert!(
            reason.to_lowercase().contains("already exists"),
            "must be rejected SPECIFICALLY for the duplicate id, got: {reason}"
        ),
        other => panic!("duplicate proposal_id MUST be Rejected, got {other:?}"),
    }

    let rec = store
        .get_governance_proposal(&proposal_id)?
        .expect("original record");
    println!("   original record after dup: reason={:?}", rec.reason);
    assert_eq!(
        rec.reason, "original",
        "the original proposal must NOT be overwritten"
    );
    assert_eq!(rec.status, GovernanceStatus::Pending);

    println!("\n   DUP PASSED: doublon de proposal_id rejeté, record d'origine intact.");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// RAW `PlainPayload::ConfigUpdate` — fermeture du contournement du timelock
// (0.35.0 phase A1).
//
// Avant A1, un bloc `ConfigUpdate` brut signé par le Coordinator était appliqué
// immédiatement par `persist_block`, quel que soit son sens : la clé Coordinator
// pouvait lever le mode restreint (45 j de préavis) ou baisser les frais (7 j)
// sans passer par `GovernanceProposal` → `GovernanceEnact`. Ces tests passent par
// le VRAI chokepoint `persist_block` (celui de `/submit/block` et du P2P).
// ─────────────────────────────────────────────────────────────────────────────

/// Forge (via `TestCoordinator::forge_config_update`) et persiste un
/// `ConfigUpdate` brut ; renvoie le résultat de persist et l'id du bloc.
async fn persist_raw_config_update(
    adapter: &Arc<dyn NetDagAdapter>,
    meta: &WireMeta,
    coord: &TestCoordinator,
    parent: String,
    update: ConfigUpdate,
) -> anyhow::Result<(PutResult, String)> {
    let wb = coord.forge_config_update(vec![parent], meta, update);
    let id = wb.id.clone();
    Ok((adapter.persist_block(&wb).await?, id))
}

/// A1 — un resserrage brut reste instantané : couper le mint est un contrôle
/// d'urgence (spec gouvernance §3), il ne doit jamais attendre un timelock.
#[tokio::test]
async fn raw_config_update_tighten_still_applies_instantly() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("raw-tighten").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    assert!(store.get_runtime_config()?.mint_enabled, "baseline: mint on");
    let (r, _) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        ConfigUpdate::SetMintEnabled { enabled: false },
    )
    .await?;
    let after = store.get_runtime_config()?;
    println!("   raw SetMintEnabled(false) → {r:?} ; mint_enabled={}", after.mint_enabled);
    assert!(matches!(r, PutResult::Inserted), "tighten must be inserted, got {r:?}");
    assert!(!after.mint_enabled, "kill-switch must apply instantly");
    Ok(())
}

/// A1 — lever le mode restreint par un bloc brut est REFUSÉ : ce desserrage
/// coûte 45 jours de préavis public, la clé Coordinator ne peut pas l'abréger.
#[tokio::test]
async fn raw_config_update_cannot_lift_restricted_mode() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("raw-restricted").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    // Fermer la boucle = resserrage → accepté instantanément.
    let (r_on, on_id) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        ConfigUpdate::SetRestrictedMode { enabled: true },
    )
    .await?;
    println!("   raw SetRestrictedMode(true)  → {r_on:?}");
    assert!(matches!(r_on, PutResult::Inserted), "closing the loop is a tighten, got {r_on:?}");
    assert!(store.get_runtime_config()?.restricted_mode, "restricted mode now on");

    // La rouvrir par un bloc brut → refusé, l'état reste fermé.
    let (r_off, _) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        on_id,
        ConfigUpdate::SetRestrictedMode { enabled: false },
    )
    .await?;
    let after = store.get_runtime_config()?;
    println!(
        "   raw SetRestrictedMode(false) → {r_off:?} ; restricted_mode={}",
        after.restricted_mode
    );
    match &r_off {
        PutResult::Rejected(reason) => assert!(
            reason.contains("raw ConfigUpdate must tighten"),
            "rejection must name the timelock rule, got: {reason}"
        ),
        other => panic!("lifting restricted mode via a raw block must be rejected, got {other:?}"),
    }
    assert!(after.restricted_mode, "restricted mode must stay ON");
    Ok(())
}

/// A1 — un réglage sans sens « réducteur de risque » (frais) est traité en
/// desserrage par `governance_policy::direction` : brut ⇒ refusé, frais inchangés.
#[tokio::test]
async fn raw_config_update_fee_change_is_rejected() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("raw-fee").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    let (r, _) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        ConfigUpdate::SetFeeRate { bps: 1 },
    )
    .await?;
    let after = store.get_runtime_config()?;
    println!("   raw SetFeeRate(1) → {r:?} ; fee_rate_bps={}", after.fee_rate_bps);
    assert!(
        matches!(&r, PutResult::Rejected(reason) if reason.contains("raw ConfigUpdate must tighten")),
        "fee change via raw block must be rejected for the timelock reason, got {r:?}"
    );
    assert_eq!(after.fee_rate_bps, 300, "fee rate must keep its default 300 bps");
    Ok(())
}

/// A1 — un batch qui cache un desserrage derrière un resserrage est refusé EN
/// BLOC : rien n'est appliqué, pas même la partie resserrante.
#[tokio::test]
async fn raw_config_update_mixed_batch_is_rejected_whole() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("raw-batch").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    let (r, _) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false },
            ConfigUpdate::SetFeeRate { bps: 1 },
        ]),
    )
    .await?;
    let after = store.get_runtime_config()?;
    println!(
        "   raw Batch[mint off, fee 1] → {r:?} ; mint_enabled={} fee_rate_bps={}",
        after.mint_enabled, after.fee_rate_bps
    );
    assert!(
        matches!(&r, PutResult::Rejected(reason) if reason.contains("raw ConfigUpdate must tighten")),
        "mixed batch must be rejected for the timelock reason, got {r:?}"
    );
    assert!(after.mint_enabled, "no part of a rejected batch may apply");
    assert_eq!(after.fee_rate_bps, 300, "fee rate unchanged");
    Ok(())
}

/// A1 (revue) — une proposition « resserrante » (timelock 0) laissée en attente
/// ne peut pas être enactée après que la config a bougé au point d'en faire un
/// DESSERRAGE. Scénario : plafond d'accepteurs proposé à 50 (aucun plafond →
/// resserrage instantané), puis abaissé à 5 par un bloc brut ; enacter le 50
/// rouvrirait la boucle sans les 45 jours. L'enact doit être refusé.
#[tokio::test]
async fn stale_instant_proposal_cannot_loosen_at_enact() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("stale-instant").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;
    assert_eq!(store.get_runtime_config()?.max_acceptors, None, "baseline: no cap");

    let now = pms_utils::ts_ms();
    let proposal_id = "stale-cap-50".to_string();
    let proposal = PlainPayload::GovernanceProposal {
        proposal_id: proposal_id.clone(),
        update: ConfigUpdate::SetMaxAcceptors { max: Some(50) },
        tier: GovernanceTier::Constitution,
        reason: "cap the acceptor registry".to_string(),
        announced_at_ms: now,
        enact_after_ms: now, // aucun plafond → 50 : resserrage, instantané
        authorization: None,
    };
    let wb_prop = forge_signed_wire_block_for_test(
        vec![genesis_id],
        &meta,
        &coord.wallet,
        1,
        Some(PayloadEnvelope::Plain(proposal)),
    );
    let r = adapter.persist_block(&wb_prop).await?;
    println!("   propose cap=50 (instant) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "instant proposal must be stored, got {r:?}");

    // La config bouge : plafond abaissé à 5 par un bloc brut (resserrage admis).
    let (r, raw_id) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        wb_prop.id.clone(),
        ConfigUpdate::SetMaxAcceptors { max: Some(5) },
    )
    .await?;
    println!("   raw cap=5 → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "lowering the cap is a tighten, got {r:?}");
    assert_eq!(store.get_runtime_config()?.max_acceptors, Some(5));

    // Enacter la proposition périmée relèverait le plafond 5 → 50 : refusé.
    let enact = PlainPayload::GovernanceEnact {
        proposal_id: proposal_id.clone(),
        reason: "enact stale proposal".to_string(),
    };
    let wb_enact = forge_signed_wire_block_for_test(
        vec![raw_id],
        &meta,
        &coord.wallet,
        3,
        Some(PayloadEnvelope::Plain(enact)),
    );
    let r = adapter.persist_block(&wb_enact).await?;
    let after = store.get_runtime_config()?;
    let status = store
        .get_governance_proposal(&proposal_id)?
        .expect("stored")
        .status;
    println!(
        "   enact stale cap=50 → {r:?} ; max_acceptors={:?} status={}",
        after.max_acceptors,
        status.as_str()
    );
    match &r {
        PutResult::Rejected(reason) => assert!(
            reason.contains("config changed since the proposal"),
            "rejection must name the stale-notice rule, got: {reason}"
        ),
        other => panic!("stale instant proposal must not enact, got {other:?}"),
    }
    assert_eq!(after.max_acceptors, Some(5), "cap must stay at 5");
    assert_eq!(status, GovernanceStatus::Pending, "proposal stays pending");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// PROFIL DE LANCEMENT `closed_loop` au consensus (0.35.0 phase A2). Ces tests
// forgent les blocs directement : ils prouvent que la règle tient sans le
// handler HTTP (chemin de `/submit/block` et du P2P).
// ─────────────────────────────────────────────────────────────────────────────

/// Forge et persiste une proposition `Constitution` (préavis 45 j depuis
/// `announced_at_ms`) ; renvoie (résultat, id bloc).
#[allow(clippy::too_many_arguments)]
async fn persist_constitution_proposal(
    adapter: &Arc<dyn NetDagAdapter>,
    meta: &WireMeta,
    coord: &TestCoordinator,
    parent: String,
    nonce: u64,
    proposal_id: &str,
    update: ConfigUpdate,
    announced_at_ms: u64,
) -> anyhow::Result<(PutResult, String)> {
    let wb = forge_signed_wire_block_for_test(
        vec![parent],
        meta,
        &coord.wallet,
        nonce,
        Some(PayloadEnvelope::Plain(PlainPayload::GovernanceProposal {
            proposal_id: proposal_id.to_string(),
            update,
            tier: GovernanceTier::Constitution,
            reason: "test".to_string(),
            announced_at_ms,
            enact_after_ms: announced_at_ms + 45 * DAY_MS,
            authorization: None,
        })),
    );
    let id = wb.id.clone();
    Ok((adapter.persist_block(&wb).await?, id))
}

/// Sous `closed_loop`, une proposition qui allumerait un interrupteur interdit
/// est refusée au consensus dès l'annonce, même forgée hors handler.
#[tokio::test]
async fn closed_loop_rejects_forbidden_feature_proposal_at_consensus() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("cl-proposal").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    let (r, closed_id) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        ConfigUpdate::SetLaunchProfile {
            profile: pms_config::LaunchProfile::ClosedLoop,
            genesis_supply: None,
        },
    )
    .await?;
    let cfg = store.get_runtime_config()?;
    println!(
        "   raw SetLaunchProfile(closed_loop) → {r:?} ; fiat_onramp={}",
        cfg.features.fiat_onramp
    );
    assert!(matches!(r, PutResult::Inserted), "entering closed_loop is a tighten");
    assert!(!cfg.features.fiat_onramp);

    let now = pms_utils::ts_ms();
    let (r, _) = persist_constitution_proposal(
        &adapter,
        &meta,
        &coord,
        closed_id,
        2,
        "cl-onramp-on",
        ConfigUpdate::SetFeature {
            feature: pms_config::Feature::FiatOnramp,
            enabled: true,
        },
        now, // préavis correct (45 j) : seul le profil doit refuser
    )
    .await?;
    println!("   proposal SetFeature(fiat_onramp=true) → {r:?}");
    match &r {
        PutResult::Rejected(reason) => assert_eq!(
            reason,
            "governance proposal: feature 'fiat_onramp' is forbidden by the closed_loop launch profile"
        ),
        other => panic!("forbidden proposal must be rejected, got {other:?}"),
    }
    assert!(store.get_governance_proposal("cl-onramp-on")?.is_none(), "nothing stored");
    Ok(())
}

/// Une proposition faite en profil ouvert, pour allumer un interrupteur que
/// `closed_loop` interdit, ne peut plus être enactée une fois la boucle fermée —
/// même après son préavis complet. L'invariant de `apply_update` refuse.
#[tokio::test]
async fn closed_loop_blocks_enact_of_a_proposal_made_while_open() -> anyhow::Result<()> {
    let (_dag, adapter, store, meta) = setup("cl-enact").await?;
    let coord = TestCoordinator::with_seed(&[42u8; 32]);
    let genesis_id = Block::genesis(compute_block_id).id;

    // Proposition en profil ouvert, préavis déjà écoulé (annonce dans le passé).
    let announced = pms_utils::ts_ms() - 46 * DAY_MS;
    let (r, prop_id) = persist_constitution_proposal(
        &adapter,
        &meta,
        &coord,
        genesis_id,
        1,
        "open-pools-on",
        ConfigUpdate::SetFeature {
            feature: pms_config::Feature::MarketPools,
            enabled: true,
        },
        announced,
    )
    .await?;
    println!("   proposal (open) SetFeature(market_pools=true) → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "allowed while open, got {r:?}");

    let (r, closed_id) = persist_raw_config_update(
        &adapter,
        &meta,
        &coord,
        prop_id,
        ConfigUpdate::SetLaunchProfile {
            profile: pms_config::LaunchProfile::ClosedLoop,
            genesis_supply: None,
        },
    )
    .await?;
    assert!(matches!(r, PutResult::Inserted));

    let wb_enact = forge_signed_wire_block_for_test(
        vec![closed_id],
        &meta,
        &coord.wallet,
        3,
        Some(PayloadEnvelope::Plain(PlainPayload::GovernanceEnact {
            proposal_id: "open-pools-on".to_string(),
            reason: "enact after notice".to_string(),
        })),
    );
    let r = adapter.persist_block(&wb_enact).await?;
    let cfg = store.get_runtime_config()?;
    println!(
        "   enact under closed_loop → {r:?} ; market_pools={}",
        cfg.features.market_pools
    );
    match &r {
        PutResult::Rejected(reason) => assert!(
            reason.contains("feature 'market_pools' is forbidden by the closed_loop launch profile"),
            "got: {reason}"
        ),
        other => panic!("enact must be refused under closed_loop, got {other:?}"),
    }
    assert!(!cfg.features.market_pools, "switch stays off");
    Ok(())
}
