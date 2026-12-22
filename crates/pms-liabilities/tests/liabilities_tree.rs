//! Arbre de passif à parts, preuves, engagement signé et fichier de snapshot
//! (0.39.0 B5).
//!
//! Les valeurs attendues (racines, découpages, nonces, chemins) viennent de
//! l'implémentation de référence indépendante `scripts/liabilities-reference.py`,
//! écrite depuis la spécification (`docs/LIABILITIES_B5.md`), pas du code
//! testé.

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use pms_liabilities::{
    AssetProof, AssetTree, LiabilityBuilder, LiabilityCommitment, LiabilityError,
    LiabilitySnapshot, MAX_SHARES, PathStep, ProofBundle, Salt, Side, VerifyExpectations,
    Node, canonical_amount, exact_add, node_hash, share_scale, split_balance,
};
use pms_wallet::{SignerBackend, Wallet};
use proptest::prelude::*;
use rust_decimal::Decimal;
use std::str::FromStr;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn strs(v: &[Decimal]) -> Vec<String> {
    v.iter().map(canonical_amount).collect()
}

/// Sel de la fixture de référence : 0x00, 0x01, …, 0x1f.
fn ref_salt() -> Salt {
    let mut s = [0u8; 32];
    for (i, b) in s.iter_mut().enumerate() {
        *b = i as u8;
    }
    s
}

fn native_fixture() -> AssetTree {
    AssetTree::build(
        None,
        &ref_salt(),
        vec![
            ("alice".into(), dec("150")),
            ("bob".into(), dec("250.5")),
            ("carol".into(), dec("0.001")),
        ],
    )
    .unwrap()
}

fn gold_fixture() -> AssetTree {
    AssetTree::build(
        Some("gold".into()),
        &ref_salt(),
        vec![("dave".into(), dec("7")), ("erin".into(), dec("0.00000001"))],
    )
    .unwrap()
}

fn coordinator() -> Wallet {
    Wallet::from_seed(&[41u8; 32], None).unwrap()
}

fn signed(trees: &[AssetTree], signer: &Wallet, network: &str) -> LiabilityCommitment {
    let mut c = LiabilityCommitment::unsigned(
        network,
        "main",
        1_766_400_000_000,
        &signer.public_key_hex,
        trees,
    );
    c.signature = SignerBackend::sign(signer, &c.signing_message()).unwrap();
    c
}

/// Somme vérifiée de toutes les parts d'une identité dans un arbre.
fn proved(tree: &AssetTree, who: &str) -> Decimal {
    tree.proof_for(who, &ref_salt())
        .unwrap()
        .iter()
        .map(|p| p.verify_against(&tree.commitment(), who).unwrap())
        .sum()
}

/// Attentes d'un lot : clé, réseau, adresse, empreinte publiée.
fn expect<'a>(
    pk: &'a str,
    address: Option<&'a str>,
    published: Option<(&'a str, &'a str)>,
) -> VerifyExpectations<'a> {
    VerifyExpectations {
        coordinator_pk: pk,
        network_id: Some("pms-dev"),
        address,
        published,
    }
}

// ── 1. Valeurs de référence ─────────────────────────────────────────────

#[test]
fn roots_match_the_independent_reference() {
    let nc = native_fixture().commitment();
    let gc = gold_fixture().commitment();
    println!("native: root={} total={} leaves={}", nc.root, nc.total, nc.leaf_count);
    println!("gold:   root={} total={} leaves={}", gc.root, gc.total, gc.leaf_count);
    // scripts/liabilities-reference.py
    assert_eq!(nc.root, "46d42782f6c67852ab9269d362838bcec99107cd314ab11854a023adfa50d13a");
    assert_eq!(nc.total, "400.501");
    assert_eq!(nc.leaf_count, 10, "3 balances → 3 + 3 + 4 shares");
    assert_eq!(gc.root, "413e71c9f4c4126597acc77f7fce553228fef925637a2500757e2fd0995f2f25");
    assert_eq!(gc.total, "7.00000001");
    assert_eq!(gc.leaf_count, 5, "4 shares + 1 (a one-unit balance cannot split)");
}

#[test]
fn balances_split_like_the_reference() {
    let s = ref_salt();
    let cases: Vec<(Option<&str>, &str, &str, Vec<&str>)> = vec![
        (None, "alice", "150", vec!["0.04486547", "11.64110437", "138.31403016"]),
        (None, "bob", "250.5", vec!["143.41752101", "61.94758189", "45.1348971"]),
        (None, "carol", "0.001", vec!["0.00017601", "0.00031226", "0.00031807", "0.00019366"]),
        (Some("gold"), "dave", "7", vec!["4.67225985", "1.62503765", "0.38834269", "0.31435981"]),
        (Some("gold"), "erin", "0.00000001", vec!["0.00000001"]),
    ];
    for (asset, who, balance, want) in cases {
        let parts = split_balance(&s, asset, who, dec(balance), 8).unwrap();
        println!("{who:<6} {balance:>11} → {:?}", strs(&parts));
        assert_eq!(strs(&parts), want, "{who}");
        assert_eq!(parts.iter().sum::<Decimal>(), dec(balance));
    }
    // Un solde à plus de 8 décimales impose son échelle à l'arbre.
    let frank = vec![("frank".to_string(), dec("0.123456789012"))];
    assert_eq!(share_scale(&frank).unwrap(), 12);
    let fine = split_balance(&s, None, "frank", dec("0.123456789012"), 12).unwrap();
    println!("frank 0.123456789012 → {:?}", strs(&fine));
    assert_eq!(fine.iter().sum::<Decimal>(), dec("0.123456789012"));
    assert!(fine.iter().all(|p| *p > Decimal::ZERO));
}

#[test]
fn proofs_match_the_reference_including_promoted_nodes() {
    let tree = native_fixture();
    let alice = tree.proof_for("alice", &ref_salt()).unwrap();
    println!("alice share 0: {}", serde_json::to_string_pretty(&alice[0]).unwrap());
    assert_eq!(alice.len(), 3);
    assert_eq!((alice[0].share, alice[0].shares), (0, 3));
    assert_eq!(alice[0].amount, "0.04486547");
    assert_eq!(alice[0].nonce, "e03ba7a3892a3426f99d330a2d67735cf2f81b097bd808f090bfa6774a8a7510");
    let sums: Vec<&str> = alice[0].path.iter().map(|p| p.sum.as_str()).collect();
    assert_eq!(sums, vec!["0.00031807", "281.73155117", "107.08296726", "11.64129803"]);
    assert_eq!(alice[0].path[0].side, Side::Left);
    assert_eq!(
        alice[0].path[3].hash,
        "42e434a92c14e455a03d3bb1cbb345478d48450f9b06f6a20b4a6436992c0c97"
    );

    // erin est seule en dernière position : montée deux fois sans frère, puis
    // un seul frère (les 4 parts de dave) à gauche.
    let gold = gold_fixture();
    let erin = gold.proof_for("erin", &ref_salt()).unwrap();
    assert_eq!(
        erin[0].path,
        vec![PathStep {
            side: Side::Left,
            hash: "f614bed973eea012d3c9ff71334b787554024f50744668ee83712e463772e8e1".into(),
            sum: "7".into(),
        }]
    );

    for (who, bal) in [("alice", "150"), ("bob", "250.5"), ("carol", "0.001")] {
        let p = proved(&tree, who);
        println!("{who}: proved {p} of {}", tree.commitment().total);
        assert_eq!(p, dec(bal));
    }
    assert!(tree.proof_for("mallory", &ref_salt()).is_none());
}

// ── 1 bis. Grande supply : jamais d'arrondi ─────────────────────────────

/// 1,5 × 10²¹ ne tient pas sur 96 bits à 8 décimales : avec des parts à
/// 8 décimales, `rust_decimal` aurait arrondi les sommes de l'arbre, son total
/// n'aurait plus égalé la supply, et le consensus aurait refusé tous les
/// snapshots du ledger (revue de sécurité B5). L'échelle des parts descend à
/// 7 ; les valeurs viennent de la référence Python (arithmétique entière).
#[test]
fn a_huge_supply_splits_at_a_coarser_scale_and_sums_exactly() {
    let balances = vec![
        ("whale1".to_string(), dec("500000000000000000000")),
        ("whale2".to_string(), dec("500000000000000000000")),
        ("whale3".to_string(), dec("500000000000000000000.5")),
    ];
    assert_eq!(share_scale(&balances).unwrap(), 7);
    let tree = AssetTree::build(Some("huge".into()), &ref_salt(), balances.clone()).unwrap();
    let c = tree.commitment();
    println!("huge: root={} total={} leaves={}", c.root, c.total, c.leaf_count);
    assert_eq!(c.root, "3653e3bc5332672c4b7aadd43b9b707a9b6839db61155c79341edcce60f2249d");
    assert_eq!(c.total, "1500000000000000000000.5");
    assert_eq!(c.leaf_count, 10);
    for (who, bal) in &balances {
        let sum: Decimal = tree
            .proof_for(who, &ref_salt())
            .unwrap()
            .iter()
            .map(|p| p.verify_against(&c, who).unwrap())
            .sum();
        assert_eq!(sum, *bal, "{who}");
    }
}

#[test]
fn rounding_additions_are_refused_everywhere() {
    // 7 × 10²⁸ + 0,5 : la somme exacte ne tient pas sur 96 bits à l'échelle
    // 1, et `checked_add` l'arrondit au lieu d'échouer. exact_add refuse.
    let big = dec("70000000000000000000000000000");
    let half = dec("0.5");
    let rounded = big.checked_add(half);
    println!("checked_add(7e28, 0.5) = {rounded:?} — silently rounded");
    assert_eq!(rounded, Some(big), "rust_decimal rounds instead of failing");
    assert_eq!(exact_add(big, half), None);
    assert_eq!(exact_add(Decimal::MAX, half), None, "a true overflow is refused too");
    assert_eq!(exact_add(dec("1.50"), dec("2.5")), Some(dec("4.00")));
    // Un nœud qui arrondirait est refusé, côté moteur comme côté vérificateur.
    let l = Node { hash: [1; 32], sum: big };
    let r = Node { hash: [2; 32], sum: half };
    assert_eq!(node_hash(&l, &r), Err(LiabilityError::Overflow));
    // Des soldes dont la somme ne serait pas exacte ne font pas d'arbre.
    let too_big = vec![("a".to_string(), big), ("b".to_string(), half)];
    assert_eq!(share_scale(&too_big), Err(LiabilityError::Overflow));
    assert_eq!(
        AssetTree::build(None, &[0u8; 32], too_big).map(|_| ()),
        Err(LiabilityError::Overflow)
    );
    // Une preuve dont un frère forcerait un arrondi est refusée.
    let tree = native_fixture();
    let mut p = tree.proof_for("alice", &ref_salt()).unwrap().remove(0);
    p.path[0].sum = canonical_amount(&big);
    println!("forged sibling = 7e28 → {:?}", p.compute_root("alice"));
    assert_eq!(p.compute_root("alice").map(|_| ()), Err(LiabilityError::Overflow));
}

// ── 2. Confidentialité : aucune preuve ne montre le solde d'un autre ─────

#[test]
fn no_proof_reveals_another_holders_balance() {
    let salt = [21u8; 32];
    let balances: Vec<(String, Decimal)> = (0..200)
        .map(|i| (format!("holder{i}"), Decimal::new(1_000 + i * 37, 2)))
        .collect();
    let tree = AssetTree::build(None, &salt, balances.clone()).unwrap();
    let real: std::collections::HashSet<String> =
        balances.iter().map(|(_, b)| canonical_amount(b)).collect();
    let mut checked = 0;
    for (who, _) in &balances {
        for p in tree.proof_for(who, &salt).unwrap() {
            assert!(!real.contains(&p.amount), "{who}: a share equals a real balance");
            for step in &p.path {
                checked += 1;
                assert!(
                    !real.contains(&step.sum),
                    "{who}: a sibling sum {} equals someone's balance",
                    step.sum
                );
            }
        }
    }
    println!(
        "200 holders → {} leaves (2..{MAX_SHARES} shares each); {checked} sibling sums checked, none is a real balance",
        tree.leaf_count()
    );
    assert!(tree.leaf_count() > 400 && tree.leaf_count() < 800, "leaf count is not the holder count");
}

// ── 3. Chaque solde de chaque taille se vérifie ─────────────────────────

#[test]
fn every_balance_verifies_for_1_to_33_holders() {
    for n in 1..=33usize {
        let balances: Vec<(String, Decimal)> = (0..n)
            .map(|i| (format!("id{i}"), Decimal::new(i as i64 + 1, 2)))
            .collect();
        let expected_total: Decimal = balances.iter().map(|(_, a)| *a).sum();
        let salt = [9u8; 32];
        let tree = AssetTree::build(Some("silver".into()), &salt, balances.clone()).unwrap();
        let c = tree.commitment();
        assert_eq!(tree.root().sum, expected_total, "n={n}");
        assert_eq!(tree.holder_count(), n as u64);
        for (id, bal) in &balances {
            let parts = tree.proof_for(id, &salt).unwrap();
            assert!((1..=MAX_SHARES as usize).contains(&parts.len()));
            let sum: Decimal = parts.iter().map(|p| p.verify_against(&c, id).unwrap()).sum();
            assert_eq!(sum, *bal, "n={n} {id}");
        }
        if [1, 2, 17, 33].contains(&n) {
            println!("n={n:>2} total={} leaves={}", c.total, c.leaf_count);
        }
    }
}

// ── 4. Falsifications d'une part ────────────────────────────────────────

#[test]
fn tampered_shares_are_refused_with_the_right_reason() {
    let tree = native_fixture();
    let c = tree.commitment();
    let good = tree.proof_for("alice", &ref_salt()).unwrap().remove(0);
    type Mutation = fn(&mut AssetProof);
    let cases: Vec<(&str, Mutation, &str, LiabilityError)> = vec![
        ("inflated own share", |p| p.amount = "1.04486547".into(), "alice", LiabilityError::RootMismatch),
        ("negative sibling sum", |p| p.path[1].sum = "-281.73155117".into(), "alice", LiabilityError::NegativeAmount),
        ("sibling sum shrunk", |p| p.path[1].sum = "0".into(), "alice", LiabilityError::RootMismatch),
        ("truncated path", |p| { p.path.pop(); }, "alice", LiabilityError::RootMismatch),
        ("flipped side", |p| p.path[0].side = Side::Right, "alice", LiabilityError::RootMismatch),
        ("non-canonical amount", |p| p.amount = "0.044865470".into(), "alice", LiabilityError::NonCanonicalAmount),
        ("wrong nonce", |p| p.nonce = "00".repeat(32), "alice", LiabilityError::RootMismatch),
        ("other share index", |p| p.share = 1, "alice", LiabilityError::RootMismatch),
        ("other share count", |p| p.shares = 4, "alice", LiabilityError::RootMismatch),
        ("share index out of range", |p| p.share = 3, "alice", LiabilityError::IncompleteShares),
        ("too many shares", |p| p.shares = MAX_SHARES + 1, "alice", LiabilityError::IncompleteShares),
        ("someone else's proof", |_| {}, "bob", LiabilityError::RootMismatch),
        ("other asset", |p| p.asset_id = Some("gold".into()), "alice", LiabilityError::UnknownAsset),
        (
            "path of 65 steps",
            |p| p.path = (0..65).map(|_| PathStep { side: Side::Left, hash: "00".repeat(32), sum: "0".into() }).collect(),
            "alice",
            LiabilityError::PathTooLong,
        ),
    ];
    for (name, mutate, who, want) in cases {
        let mut proof = good.clone();
        mutate(&mut proof);
        let got = proof.verify_against(&c, who);
        println!("{name:<26} -> {got:?}");
        assert_eq!(got, Err(want), "{name}");
    }
    let mut lying = c.clone();
    lying.total = "400".into();
    assert_eq!(good.verify_against(&lying, "alice"), Err(LiabilityError::TotalMismatch));
}

// ── 5. Engagement signé et empreinte ────────────────────────────────────

/// Jumeau high-S d'une signature DER base64 (s ↦ n − s). Copie voulue de
/// `pms_testkit::high_s_twin_b64` : cette crate reste sans dépendance vers le
/// moteur, tests compris.
fn high_s_twin(sig_b64: &str) -> String {
    let der = B64.decode(sig_b64).unwrap();
    let sig = k256::ecdsa::Signature::from_der(&der).unwrap();
    let (r, s) = sig.split_scalars();
    let neg_s = -*s.as_ref();
    let twin = k256::ecdsa::Signature::from_scalars(r.to_bytes(), neg_s.to_bytes()).unwrap();
    assert!(twin.normalize_s().is_some(), "twin must be high-S");
    B64.encode(twin.to_der().as_bytes())
}

#[test]
fn commitment_signature_binds_every_field() {
    let w = coordinator();
    let trees = vec![native_fixture()];
    let c = signed(&trees, &w, "pms-testnet-v1");
    println!("signing message:\n{}", c.signing_message());
    assert_eq!(c.verify(&w.public_key_hex, Some("pms-testnet-v1")), Ok(()));
    assert_eq!(c.verify(&w.public_key_hex.to_uppercase(), None), Ok(()), "case-insensitive hex");

    let other = Wallet::from_seed(&[42u8; 32], None).unwrap();
    let mut mutations: Vec<(&str, LiabilityCommitment, LiabilityError)> = Vec::new();
    let mut m = c.clone();
    m.assets[0].total = "400.502".into();
    mutations.push(("total changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.assets[0].root = "00".repeat(32);
    mutations.push(("root changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.assets[0].leaf_count += 1;
    mutations.push(("leaf count changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.ledger_id = "eden".into();
    mutations.push(("ledger changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.computed_at_ms += 1;
    mutations.push(("time changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.signature = high_s_twin(&c.signature);
    mutations.push(("high-S twin", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.signature = SignerBackend::sign(&other, &c.signing_message()).unwrap();
    mutations.push(("signed by another key", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.version = 2;
    mutations.push(("version 2", m, LiabilityError::UnsupportedVersion));
    for (name, m, want) in mutations {
        let got = m.verify(&w.public_key_hex, None);
        println!("{name:<22} -> {got:?}");
        assert_eq!(got, Err(want), "{name}");
    }
    assert_eq!(c.verify(&other.public_key_hex, None), Err(LiabilityError::WrongSigner));
    assert_eq!(c.verify(&w.public_key_hex, Some("pms-mainnet-v1")), Err(LiabilityError::WrongNetwork));
}

#[test]
fn the_fingerprint_commits_to_every_signed_field_and_reveals_none() {
    use sha2::{Digest, Sha256};
    let w = coordinator();
    let c = signed(&[native_fixture(), gold_fixture()], &w, "pms-dev");
    let id = c.id();
    println!("commitment id = {id}");
    assert_eq!(id, hex::encode(Sha256::digest(c.signing_message().as_bytes())));
    assert_eq!(id.len(), 64);
    let mut other = c.clone();
    other.assets[1].total = "7".into();
    assert_ne!(other.id(), id, "a total change changes the fingerprint");
    let mut unsigned = c.clone();
    unsigned.signature = String::new();
    assert_eq!(unsigned.id(), id, "the fingerprint does not depend on the signature bytes");
    for secret in ["400.501", "7.00000001", "gold"] {
        assert!(!id.contains(secret), "the fingerprint shows {secret}");
    }
}

#[test]
fn commitment_structure_rules() {
    let w = coordinator();
    let mut c = signed(&[native_fixture(), gold_fixture()], &w, "pms-dev");
    assert_eq!(c.check_structure(), Ok(()));
    c.assets.swap(0, 1);
    assert_eq!(c.check_structure(), Err(LiabilityError::UnsortedAssets));
    c.assets.swap(0, 1);
    let dup = c.assets[1].clone();
    c.assets.push(dup);
    assert_eq!(c.check_structure(), Err(LiabilityError::UnsortedAssets));
    c.assets.pop();
    c.assets[0].root = c.assets[0].root.to_uppercase();
    assert_eq!(c.check_structure(), Err(LiabilityError::MalformedHex("root")));
    c.assets[0].root = c.assets[0].root.to_lowercase();
    c.assets[0].total = "0".into();
    assert_eq!(c.check_structure(), Err(LiabilityError::EmptyTree));
    c.assets[0].total = "400.501".into();
    c.assets[0].asset_id = Some(String::new());
    assert_eq!(c.check_structure(), Err(LiabilityError::EmptyAssetId));
    println!("structure rules: unsorted, duplicate, upper-case hex, zero total, empty asset id refused");
}

// ── 6. Lot de preuves d'une adresse réelle ──────────────────────────────

#[test]
fn bundle_binds_the_address_identity_and_the_published_fingerprint() {
    let w = coordinator();
    let pk = w.public_key_hex.clone();
    let holder = Wallet::from_seed(&[77u8; 32], None).unwrap();
    let bech32 = holder.get_address("8e");
    let identity = pms_types_transaction::address_identity(&bech32);
    assert_eq!(identity, pms_types_transaction::address_identity(&holder.public_key_hex));

    let mut b = LiabilityBuilder::default();
    b.add(None, &identity, dec("10")).unwrap();
    b.add(None, "someone-else", dec("5")).unwrap();
    b.add(Some("gold"), &identity, dec("2.25")).unwrap();
    let salt = [3u8; 32];
    let trees = b.finish(&salt).unwrap();
    let c = signed(&trees, &w, "pms-dev");
    let snap = LiabilitySnapshot::new("blk".into(), salt, c, trees).unwrap();
    let published_id = snap.commitment.id();
    let bundle = snap.proof_bundle(&identity);
    println!("bundle: {}", serde_json::to_string_pretty(&bundle).unwrap());

    for addr in [bech32.as_str(), holder.public_key_hex.as_str()] {
        let v = bundle
            .verify(&expect(&pk, Some(addr), Some(("blk", &published_id))))
            .unwrap();
        println!("verified via {}… → {v:?}", &addr[..12]);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].asset_id.clone(), v[0].amount, v[0].total), (None, dec("10"), dec("15")));
        assert_eq!((v[1].asset_id.as_deref(), v[1].amount), (Some("gold"), dec("2.25")));
        assert!(v.iter().all(|b| (1..=MAX_SHARES).contains(&b.shares)));
    }

    let stranger = Wallet::from_seed(&[78u8; 32], None).unwrap().get_address("8e");
    assert_eq!(
        bundle.verify(&expect(&pk, Some(&stranger), None)),
        Err(LiabilityError::IdentityMismatch)
    );

    let mut missing = bundle.clone();
    missing.proofs.remove(0);
    let got = missing.verify(&expect(&pk, None, None));
    println!("one share dropped → {got:?}");
    assert_eq!(got, Err(LiabilityError::IncompleteShares));
    let mut dup = bundle.clone();
    let first = dup.proofs.iter().position(|p| p.asset_id.is_none()).unwrap();
    let last = dup.proofs.iter().rposition(|p| p.asset_id.is_none()).unwrap();
    assert_ne!(first, last);
    dup.proofs[last] = dup.proofs[first].clone();
    assert_eq!(dup.verify(&expect(&pk, None, None)), Err(LiabilityError::DuplicateProof));

    // Lié à l'empreinte publiée : un autre bloc, ou un engagement signé mais
    // jamais publié (et donc jamais confronté à la supply), est refusé.
    let mut b2 = LiabilityBuilder::default();
    b2.add(None, &identity, dec("10")).unwrap();
    let salt2 = [4u8; 32];
    let trees2 = b2.finish(&salt2).unwrap();
    let off_chain = signed(&trees2, &w, "pms-dev");
    let hidden = LiabilitySnapshot::new("blk".into(), salt2, off_chain, trees2).unwrap();
    for (name, candidate, block) in [
        ("published under another block", bundle.clone(), "other-blk"),
        ("signed but not the published commitment", hidden.proof_bundle(&identity), "blk"),
    ] {
        let got = candidate.verify(&expect(&pk, Some(&bech32), Some((block, &published_id))));
        println!("{name:<42} -> {got:?}");
        assert_eq!(got, Err(LiabilityError::NotPublished), "{name}");
    }

    let empty = snap.proof_bundle("nobody");
    assert!(empty.proofs.is_empty());
    assert_eq!(empty.verify(&expect(&pk, None, None)).unwrap(), vec![]);
}

// ── 7. Fichier de snapshot ──────────────────────────────────────────────

fn sample_snapshot() -> (LiabilitySnapshot, Wallet) {
    let w = coordinator();
    let mut b = LiabilityBuilder::default();
    for i in 0..20 {
        b.add(None, &format!("user{i}"), Decimal::new(100 + i, 1)).unwrap();
    }
    b.add(Some("gold"), "user3", dec("1")).unwrap();
    let salt = [5u8; 32];
    let trees = b.finish(&salt).unwrap();
    let c = signed(&trees, &w, "pms-dev");
    (LiabilitySnapshot::new("block-1".into(), salt, c, trees).unwrap(), w)
}

#[test]
fn snapshot_file_round_trips_and_detects_any_edit() {
    let (snap, w) = sample_snapshot();
    let mut buf = Vec::new();
    snap.write_jsonl(&mut buf).unwrap();
    let text = String::from_utf8(buf.clone()).unwrap();
    println!(
        "file: {} lines ({} balances, {} leaves), {} bytes; header: {}",
        text.lines().count(),
        snap.holder_count(),
        snap.leaf_count(),
        buf.len(),
        text.lines().next().unwrap()
    );
    assert_eq!(text.lines().count(), 1 + 21, "one line per balance, not per share");

    let back = LiabilitySnapshot::read_jsonl(buf.as_slice()).unwrap();
    assert_eq!(back.commitment, snap.commitment);
    assert_eq!(back.commitment.verify(&w.public_key_hex, None), Ok(()));
    assert_eq!(back.proof_bundle("user3"), snap.proof_bundle("user3"));

    let edits: Vec<(&str, String)> = vec![
        ("one balance edited", text.replacen("\"amount\":\"10\"", "\"amount\":\"11\"", 1)),
        (
            "one balance dropped",
            text.lines().enumerate().filter(|(i, _)| *i != 5).map(|(_, l)| format!("{l}\n")).collect(),
        ),
        ("one balance added", format!("{text}{{\"asset_id\":null,\"identity\":\"ghost\",\"amount\":\"1\"}}\n")),
        ("salt changed", text.replacen(&hex::encode([5u8; 32]), &hex::encode([6u8; 32]), 1)),
    ];
    for (name, edited) in edits {
        assert_ne!(edited, text, "{name}: the edit must change the file");
        let got = LiabilitySnapshot::read_jsonl(edited.as_bytes()).map(|_| ());
        println!("{name:<20} -> {got:?}");
        assert_eq!(
            got,
            Err(LiabilityError::SnapshotMismatch("trees do not recompute the commitment")),
            "{name}"
        );
    }
    let dup = format!("{text}{}\n", text.lines().nth(1).unwrap());
    assert_eq!(
        LiabilitySnapshot::read_jsonl(dup.as_bytes()).map(|_| ()),
        Err(LiabilityError::DuplicateIdentity)
    );
}

// ── 8. Agrégation ───────────────────────────────────────────────────────

#[test]
fn builder_aggregates_skips_zero_and_refuses_bad_input() {
    let mut b = LiabilityBuilder::default();
    b.add(None, "a", dec("1.25")).unwrap();
    b.add(None, "a", dec("0.75")).unwrap();
    b.add(None, "z", dec("0")).unwrap();
    b.add(Some("gold"), "zero-only", dec("0")).unwrap();
    assert_eq!(b.add(None, "a", dec("-1")), Err(LiabilityError::NegativeAmount));
    assert_eq!(b.add(Some(""), "a", dec("1")), Err(LiabilityError::EmptyAssetId));
    assert_eq!(b.add(None, "", dec("1")), Err(LiabilityError::EmptyIdentity));
    let trees = b.finish(&[0u8; 32]).unwrap();
    println!("trees: {:?}", trees.iter().map(|t| t.commitment()).collect::<Vec<_>>());
    assert_eq!(trees.len(), 1, "an asset with only zero balances has no tree");
    assert_eq!(trees[0].holder_count(), 1, "zero balance not emitted");
    assert!((2..=4).contains(&trees[0].leaf_count()));
    assert_eq!(canonical_amount(&trees[0].root().sum), "2");
}

// ── 9. Propriété : chaque solde d'un arbre honnête se prouve exactement ──

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, max_shrink_iters: 64, ..ProptestConfig::default() })]
    #[test]
    fn honest_trees_prove_every_balance(
        amounts in proptest::collection::vec(1u64..=10_000_000_000u64, 1..120),
        scale in 0u32..=12,
        salt in proptest::array::uniform32(any::<u8>()),
    ) {
        let balances: Vec<(String, Decimal)> = amounts
            .iter()
            .enumerate()
            .map(|(i, a)| (format!("id{i}"), Decimal::from_i128_with_scale(*a as i128, scale)))
            .collect();
        let total: Decimal = balances.iter().map(|(_, a)| *a).sum();
        let tree = AssetTree::build(None, &salt, balances.clone()).unwrap();
        let c = tree.commitment();
        prop_assert_eq!(tree.root().sum, total);
        for (id, amount) in &balances {
            let parts = tree.proof_for(id, &salt).unwrap();
            let mut sum = Decimal::ZERO;
            for p in &parts {
                sum += p.verify_against(&c, id).unwrap();
            }
            prop_assert_eq!(sum, amount.normalize());
            let mut lie = parts[0].clone();
            lie.amount = canonical_amount(&(Decimal::from_str(&lie.amount).unwrap() + Decimal::new(1, 8)));
            prop_assert_eq!(lie.verify_against(&c, id), Err(LiabilityError::RootMismatch));
        }
    }
}

#[test]
fn proof_bundle_round_trips_through_json() {
    let (snap, _) = sample_snapshot();
    let b = snap.proof_bundle("user7");
    let s = serde_json::to_string(&b).unwrap();
    let back: ProofBundle = serde_json::from_str(&s).unwrap();
    println!("bundle JSON ({} bytes): {s}", s.len());
    assert_eq!(back, b);
}
