//! Engagement de passif au consensus (0.39.0 B5, DAG 3.37.0,
//! `docs/LIABILITIES_B5.md` §5).
//!
//! Blocs `ReserveSnapshot` signés par le Coordinator et passés au VRAI
//! `persist_block`, sur RocksDB temporaire, Coordinator déclaré dans la
//! policy (comme en testnet / mainnet).
//!
//! Run : `cargo test -p pms-core --test liabilities_consensus_test -- --nocapture`

use pms_liabilities::{AssetTree, LiabilityCommitment};
use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, high_s_twin_b64, rejected_for};
use pms_types::PlainPayload;
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;
use std::str::FromStr;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

/// Arbres de la fixture : natif 150 + 250 = 400, or 7.
fn trees() -> Vec<AssetTree> {
    let salt = [11u8; 32];
    vec![
        AssetTree::build(
            None,
            &salt,
            vec![("alice".into(), dec("150")), ("bob".into(), dec("250"))],
        )
        .unwrap(),
        AssetTree::build(Some("gold".into()), &salt, vec![("carol".into(), dec("7"))]).unwrap(),
    ]
}

fn sign_as(c: &mut LiabilityCommitment, key: &Wallet) {
    c.signature = SignerBackend::sign(key, &c.signing_message()).unwrap();
}

/// Engagement de `trees` pour le réseau `network`, déclaré et signé par `key`.
fn signed_by(network: &str, key: &Wallet, trees: &[AssetTree]) -> LiabilityCommitment {
    let mut c =
        LiabilityCommitment::unsigned(network, "main", 1_766_400_000_000, &key.public_key_hex, trees);
    sign_as(&mut c, key);
    c
}

fn commitment(e: &ConsensusEngine, trees: &[AssetTree]) -> LiabilityCommitment {
    signed_by(&e.meta.network_id, &e.coord.wallet, trees)
}

fn snapshot(supply: &[(Option<&str>, &str)], liabilities: Option<LiabilityCommitment>) -> PlainPayload {
    PlainPayload::ReserveSnapshot {
        state_root: "ab".repeat(32),
        total_supply: supply
            .iter()
            .map(|(a, t)| (a.map(str::to_owned), t.to_string()))
            .collect(),
        utxo_count: 3,
        computed_at_ms: 1_766_400_000_000,
        liabilities,
    }
}

const SUPPLY: &[(Option<&str>, &str)] = &[(None, "400"), (Some("gold"), "7")];

#[tokio::test]
async fn a_commitment_that_matches_the_supply_is_anchored() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("liab-ok").await?;
    let c = commitment(&e, &trees());
    let (r, id) = e.persist(snapshot(SUPPLY, Some(c.clone()))).await?;
    println!("valid commitment → {r:?} (block {})", &id[..16]);
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // Un actif à supply nulle n'a pas d'arbre : ignoré dans la comparaison.
    let with_zero: Vec<(Option<&str>, &str)> =
        vec![(None, "400"), (Some("gold"), "7.00"), (Some("silver"), "0")];
    let (r, _) = e.persist(snapshot(&with_zero, Some(c))).await?;
    println!("supply with a zero asset and 7.00 for 7 → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // Sans engagement : le bloc d'avant 0.39.0, inchangé (pas de champ).
    let legacy = snapshot(SUPPLY, None);
    let json = serde_json::to_string(&legacy)?;
    println!("legacy payload JSON: {json}");
    assert!(!json.contains("liabilities"), "absent field keeps old ids");
    let (r, _) = e.persist(legacy).await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    Ok(())
}

#[tokio::test]
async fn a_commitment_that_does_not_cover_the_supply_is_refused() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("liab-supply").await?;
    let c = commitment(&e, &trees());
    let cases: Vec<(&str, Vec<(Option<&str>, &str)>)> = vec![
        ("native supply above the tree", vec![(None, "401"), (Some("gold"), "7")]),
        ("native supply below the tree", vec![(None, "399.99"), (Some("gold"), "7")]),
        ("an asset outside the tree", vec![(None, "400"), (Some("gold"), "7"), (Some("silver"), "5")]),
        ("an asset missing from the supply", vec![(None, "400")]),
    ];
    for (name, supply) in cases {
        let (r, _) = e.persist(snapshot(&supply, Some(c.clone()))).await?;
        println!("{name:<34} → {r:?}");
        assert!(
            rejected_for(&r, "liabilities totals differ from total_supply"),
            "{name}: {r:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_commitment_not_signed_by_the_block_signer_is_refused() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("liab-sig").await?;
    let intruder = Wallet::from_seed(&[66u8; 32], None).unwrap();
    let good = commitment(&e, &trees());

    // Engagement d'une autre clé, posé dans un bloc du Coordinator.
    let foreign = signed_by(&e.meta.network_id, &intruder, &trees());
    let (r, _) = e.persist(snapshot(SUPPLY, Some(foreign))).await?;
    println!("commitment of another key        → {r:?}");
    assert!(rejected_for(&r, "not signed by the block signer"), "{r:?}");

    // Bonne clé déclarée, signature d'une autre.
    let mut forged = good.clone();
    sign_as(&mut forged, &intruder);
    let (r, _) = e.persist(snapshot(SUPPLY, Some(forged))).await?;
    println!("coordinator pk, intruder sig     → {r:?}");
    assert!(rejected_for(&r, "invalid liabilities commitment signature"), "{r:?}");

    // Racine changée après signature.
    let mut edited = good.clone();
    edited.assets[0].root = "cd".repeat(32);
    let (r, _) = e.persist(snapshot(SUPPLY, Some(edited))).await?;
    println!("root edited after signing        → {r:?}");
    assert!(rejected_for(&r, "invalid liabilities commitment signature"), "{r:?}");

    // Jumeau high-S de la vraie signature.
    let mut twin = good.clone();
    twin.signature = high_s_twin_b64(&good.signature);
    let (r, _) = e.persist(snapshot(SUPPLY, Some(twin))).await?;
    println!("high-S twin of the signature     → {r:?}");
    assert!(rejected_for(&r, "invalid liabilities commitment signature"), "{r:?}");

    // L'intrus ne peut pas non plus ancrer lui-même (bloc à lui) : seule la
    // clé du Coordinator écrit (single-writer, avant même l'autorité du
    // payload).
    let own = signed_by(&e.meta.network_id, &intruder, &trees());
    let (r, _) = e
        .persist_signed_by(&intruder.clone(), snapshot(SUPPLY, Some(own)))
        .await?;
    println!("intruder's own block             → {r:?}");
    assert!(
        rejected_for(&r, "is not in the active coordinator key set"),
        "{r:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_malformed_or_foreign_network_commitment_is_refused() -> anyhow::Result<()> {
    let mut e = ConsensusEngine::with_declared_coordinator("liab-shape").await?;
    let coord = e.coord.wallet.clone();

    let other_net = signed_by("pms-mainnet-v1-not-this-one", &coord, &trees());
    let (r, _) = e.persist(snapshot(SUPPLY, Some(other_net))).await?;
    println!("commitment for another network   → {r:?}");
    assert!(rejected_for(&r, "for another network"), "{r:?}");

    let mut unsorted = commitment(&e, &trees());
    unsorted.assets.reverse();
    sign_as(&mut unsorted, &coord);
    let (r, _) = e.persist(snapshot(SUPPLY, Some(unsorted))).await?;
    println!("assets out of order (re-signed)  → {r:?}");
    assert!(rejected_for(&r, "malformed liabilities commitment"), "{r:?}");

    let mut v2 = commitment(&e, &trees());
    v2.version = 2;
    sign_as(&mut v2, &coord);
    let (r, _) = e.persist(snapshot(SUPPLY, Some(v2))).await?;
    println!("version 2 (re-signed)            → {r:?}");
    assert!(rejected_for(&r, "malformed liabilities commitment"), "{r:?}");
    Ok(())
}
