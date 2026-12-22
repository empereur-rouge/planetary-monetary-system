//! Arbre de passif, preuves, engagement signé et fichier de snapshot
//! (0.39.0 B5).
//!
//! Les valeurs attendues des racines viennent de l'implémentation de
//! référence indépendante `scripts/liabilities-reference.py`, écrite depuis
//! la spécification (`docs/LIABILITIES_B5.md`), pas du code testé.

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use pms_liabilities::{
    AssetProof, AssetTree, LiabilityBuilder, LiabilityCommitment, LiabilityError,
    LiabilitySnapshot, PathStep, ProofBundle, Salt, Side, VerifyExpectations, canonical_amount,
};
use pms_wallet::{SignerBackend, Wallet};
use proptest::prelude::*;
use rust_decimal::Decimal;
use std::str::FromStr;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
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

// ── 1. Valeurs de référence ─────────────────────────────────────────────

#[test]
fn roots_match_the_independent_reference() {
    let native = native_fixture();
    let gold = AssetTree::build(
        Some("gold".into()),
        &ref_salt(),
        vec![("dave".into(), dec("7"))],
    )
    .unwrap();
    let nc = native.commitment();
    let gc = gold.commitment();
    println!("native: root={} total={} leaves={}", nc.root, nc.total, nc.leaf_count);
    println!("gold:   root={} total={} leaves={}", gc.root, gc.total, gc.leaf_count);
    // scripts/liabilities-reference.py
    assert_eq!(
        nc.root,
        "ced280e7982fb3e3bb9b1dca54bb3deccce4ed4d0df8b1c587f9e7d3f39980db"
    );
    assert_eq!(nc.total, "400.501");
    assert_eq!(nc.leaf_count, 3);
    assert_eq!(
        gc.root,
        "0550506111de90eb4cbded6379095d364f6e836e7231a8d213e5a8bf4e92fd08"
    );
    assert_eq!(gc.total, "7");
}

#[test]
fn proof_paths_match_the_reference_including_a_promoted_node() {
    let tree = native_fixture();
    let bob = tree.proof_for("bob", &ref_salt()).unwrap();
    println!("bob proof: {}", serde_json::to_string_pretty(&bob).unwrap());
    // bob est seul en position 2 : il monte sans frère au niveau 0, puis a
    // un seul frère (alice+carol) à gauche.
    assert_eq!(
        bob.nonce,
        "1fcd66c9e821cc2a40c7ad3c121599d06c952847f46265f50c6efa7ee178c668"
    );
    assert_eq!(
        bob.path,
        vec![PathStep {
            side: Side::Left,
            hash: "42ce80b4c2b4038700a2ba7e1d04711b846cdb9d01188123cdad60638024b78d".into(),
            sum: "150.001".into(),
        }]
    );
    let alice = tree.proof_for("alice", &ref_salt()).unwrap();
    assert_eq!(alice.path.len(), 2);
    assert_eq!(alice.path[0].side, Side::Right);
    assert_eq!(alice.path[0].sum, "0.001");
    assert_eq!(
        alice.path[1].hash,
        "ce684d1083359ddf8e07d70c195b99836678322181ff8cc04e94b0b72b3720f8"
    );
    let commit = tree.commitment();
    for who in ["alice", "bob", "carol"] {
        let p = tree.proof_for(who, &ref_salt()).unwrap();
        let amount = p.verify_against(&commit, who).unwrap();
        println!("{who}: proved {amount} of {}", commit.total);
    }
    assert!(tree.proof_for("mallory", &ref_salt()).is_none());
}

// ── 2. Chaque feuille de chaque taille se vérifie ───────────────────────

#[test]
fn every_leaf_verifies_for_tree_sizes_1_to_33() {
    for n in 1..=33usize {
        let balances: Vec<(String, Decimal)> = (0..n)
            .map(|i| (format!("id{i}"), Decimal::new(i as i64 + 1, 2)))
            .collect();
        let expected_total: Decimal = balances.iter().map(|(_, a)| *a).sum();
        let tree = AssetTree::build(Some("silver".into()), &[9u8; 32], balances).unwrap();
        let c = tree.commitment();
        assert_eq!(tree.root().sum, expected_total, "n={n}");
        assert_eq!(c.leaf_count, n as u64);
        let mut max_path = 0;
        for i in 0..n {
            let id = format!("id{i}");
            let p = tree.proof_for(&id, &[9u8; 32]).unwrap();
            max_path = max_path.max(p.path.len());
            assert_eq!(
                p.verify_against(&c, &id).unwrap(),
                Decimal::new(i as i64 + 1, 2)
            );
        }
        if n == 1 || n == 2 || n == 17 || n == 33 {
            println!("n={n:>2} total={} max_path={max_path}", c.total);
        }
    }
}

// ── 3. Falsifications d'une preuve ──────────────────────────────────────

#[test]
fn tampered_proofs_are_refused_with_the_right_reason() {
    let tree = native_fixture();
    let c = tree.commitment();
    let good = tree.proof_for("alice", &ref_salt()).unwrap();

    let mut cases: Vec<(&str, AssetProof, &str, LiabilityError)> = Vec::new();
    let mut p = good.clone();
    p.amount = "151".into();
    cases.push(("inflated own amount", p, "alice", LiabilityError::RootMismatch));
    let mut p = good.clone();
    p.path[1].sum = "-250.5".into();
    cases.push(("negative sibling sum", p, "alice", LiabilityError::NegativeAmount));
    let mut p = good.clone();
    p.path[1].sum = "0".into();
    cases.push(("sibling sum shrunk", p, "alice", LiabilityError::RootMismatch));
    let mut p = good.clone();
    p.path.pop();
    cases.push(("truncated path", p, "alice", LiabilityError::RootMismatch));
    let mut p = good.clone();
    p.path[0].side = Side::Left;
    cases.push(("flipped side", p, "alice", LiabilityError::RootMismatch));
    let mut p = good.clone();
    p.amount = "150.0".into();
    cases.push(("non-canonical amount", p, "alice", LiabilityError::NonCanonicalAmount));
    let mut p = good.clone();
    p.nonce = "00".repeat(32);
    cases.push(("wrong nonce", p, "alice", LiabilityError::RootMismatch));
    cases.push(("someone else's proof", good.clone(), "bob", LiabilityError::RootMismatch));
    let mut p = good.clone();
    p.path = (0..65)
        .map(|_| PathStep {
            side: Side::Left,
            hash: "00".repeat(32),
            sum: "0".into(),
        })
        .collect();
    cases.push(("path of 65 steps", p, "alice", LiabilityError::PathTooLong));
    let mut p = good.clone();
    p.asset_id = Some("gold".into());
    cases.push(("other asset", p, "alice", LiabilityError::UnknownAsset));

    for (name, proof, who, want) in cases {
        let got = proof.verify_against(&c, who);
        println!("{name:<24} -> {got:?}");
        assert_eq!(got, Err(want), "{name}");
    }

    // Un total engagé qui ne correspond pas à la somme de la racine.
    let mut lying = c.clone();
    lying.total = "400".into();
    assert_eq!(
        good.verify_against(&lying, "alice"),
        Err(LiabilityError::TotalMismatch)
    );
}

// ── 4. Engagement signé ─────────────────────────────────────────────────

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
    assert_eq!(
        c.verify(&w.public_key_hex.to_uppercase(), None),
        Ok(()),
        "signer comparison is case-insensitive hex"
    );

    let other = Wallet::from_seed(&[42u8; 32], None).unwrap();
    let mut mutations: Vec<(&str, LiabilityCommitment, LiabilityError)> = Vec::new();
    let mut m = c.clone();
    m.assets[0].total = "400.502".into();
    mutations.push(("total changed", m, LiabilityError::BadSignature));
    let mut m = c.clone();
    m.assets[0].root = "00".repeat(32);
    mutations.push(("root changed", m, LiabilityError::BadSignature));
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
    assert_eq!(
        c.verify(&other.public_key_hex, None),
        Err(LiabilityError::WrongSigner)
    );
    assert_eq!(
        c.verify(&w.public_key_hex, Some("pms-mainnet-v1")),
        Err(LiabilityError::WrongNetwork)
    );
}

#[test]
fn commitment_structure_rules() {
    let w = coordinator();
    let gold = AssetTree::build(Some("gold".into()), &ref_salt(), vec![("d".into(), dec("1"))])
        .unwrap();
    let mut c = signed(&[native_fixture(), gold], &w, "pms-dev");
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

// ── 5. Lot de preuves d'une adresse réelle ──────────────────────────────

#[test]
fn bundle_binds_the_address_identity_under_both_forms() {
    let w = coordinator();
    let holder = Wallet::from_seed(&[77u8; 32], None).unwrap();
    let bech32 = holder.get_address("8e");
    let identity = pms_types_transaction::address_identity(&bech32);
    assert_eq!(
        identity,
        pms_types_transaction::address_identity(&holder.public_key_hex),
        "both forms of one key are one identity"
    );

    let mut b = LiabilityBuilder::default();
    b.add(None, &identity, dec("10")).unwrap();
    b.add(None, "someone-else", dec("5")).unwrap();
    b.add(Some("gold"), &identity, dec("2.25")).unwrap();
    let salt = [3u8; 32];
    let trees = b.finish(&salt).unwrap();
    let c = signed(&trees, &w, "pms-dev");
    let snap = LiabilitySnapshot::new("blk".into(), salt, c, trees).unwrap();
    let bundle = snap.proof_bundle(&identity);
    println!("bundle: {}", serde_json::to_string_pretty(&bundle).unwrap());

    for addr in [bech32.as_str(), holder.public_key_hex.as_str()] {
        let v = bundle
            .verify(&VerifyExpectations {
                coordinator_pk: &w.public_key_hex,
                network_id: Some("pms-dev"),
                address: Some(addr),
                published: Some(("blk", &snap.commitment)),
            })
            .unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].asset_id, None);
        assert_eq!(v[0].amount, dec("10"));
        assert_eq!(v[0].total, dec("15"));
        assert_eq!(v[1].asset_id.as_deref(), Some("gold"));
        assert_eq!(v[1].amount, dec("2.25"));
    }

    let stranger = Wallet::from_seed(&[78u8; 32], None).unwrap();
    let wrong = bundle.verify(&VerifyExpectations {
        coordinator_pk: &w.public_key_hex,
        network_id: None,
        address: Some(&stranger.get_address("8e")),
        published: None,
    });
    println!("stranger's address -> {wrong:?}");
    assert_eq!(wrong, Err(LiabilityError::IdentityMismatch));

    let mut dup = bundle.clone();
    dup.proofs.push(dup.proofs[0].clone());
    assert_eq!(
        dup.verify(&VerifyExpectations {
            coordinator_pk: &w.public_key_hex,
            network_id: None,
            address: None,
            published: None,
        }),
        Err(LiabilityError::DuplicateProof)
    );

    let empty = snap.proof_bundle("nobody");
    assert!(empty.proofs.is_empty());
    assert_eq!(
        empty
            .verify(&VerifyExpectations {
                coordinator_pk: &w.public_key_hex,
                network_id: None,
                address: None,
                published: None,
            })
            .unwrap(),
        vec![]
    );

    // Lié à l'engagement publié : un autre bloc, ou un engagement signé mais
    // jamais publié (et donc jamais confronté à la supply), est refusé.
    let mut b = LiabilityBuilder::default();
    b.add(None, &identity, dec("10")).unwrap();
    let salt2 = [4u8; 32];
    let trees2 = b.finish(&salt2).unwrap();
    let off_chain = signed(&trees2, &w, "pms-dev");
    let hidden = LiabilitySnapshot::new("blk".into(), salt2, off_chain, trees2).unwrap();
    for (name, published) in [
        ("published under another block", ("other-blk", &snap.commitment)),
        ("signed but not the published commitment", ("blk", &snap.commitment)),
    ] {
        let candidate = if name.starts_with("signed") { hidden.proof_bundle(&identity) } else { bundle.clone() };
        let got = candidate.verify(&VerifyExpectations {
            coordinator_pk: &w.public_key_hex,
            network_id: None,
            address: Some(&bech32),
            published: Some(published),
        });
        println!("{name:<42} -> {got:?}");
        assert_eq!(got, Err(LiabilityError::NotPublished), "{name}");
    }
}

// ── 6. Fichier de snapshot ──────────────────────────────────────────────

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
    (
        LiabilitySnapshot::new("block-1".into(), salt, c, trees).unwrap(),
        w,
    )
}

#[test]
fn snapshot_file_round_trips_and_detects_any_edit() {
    let (snap, w) = sample_snapshot();
    let mut buf = Vec::new();
    snap.write_jsonl(&mut buf).unwrap();
    let text = String::from_utf8(buf.clone()).unwrap();
    println!(
        "file: {} lines, {} bytes; header: {}",
        text.lines().count(),
        buf.len(),
        text.lines().next().unwrap()
    );
    assert_eq!(text.lines().count(), 1 + 21);

    let back = LiabilitySnapshot::read_jsonl(buf.as_slice()).unwrap();
    assert_eq!(back.commitment, snap.commitment);
    assert_eq!(back.commitment.verify(&w.public_key_hex, None), Ok(()));
    assert_eq!(back.proof_bundle("user3"), snap.proof_bundle("user3"));

    let edits: Vec<(&str, String)> = vec![
        (
            "one balance edited",
            text.replacen("\"amount\":\"10\"", "\"amount\":\"11\"", 1),
        ),
        (
            "one leaf dropped",
            text.lines()
                .enumerate()
                .filter(|(i, _)| *i != 5)
                .map(|(_, l)| format!("{l}\n"))
                .collect(),
        ),
        (
            "one leaf added",
            format!("{text}{{\"asset_id\":null,\"identity\":\"ghost\",\"amount\":\"1\"}}\n"),
        ),
        ("salt changed", text.replacen(&hex::encode([5u8; 32]), &hex::encode([6u8; 32]), 1)),
    ];
    for (name, edited) in edits {
        assert_ne!(edited, text, "{name}: the edit must change the file");
        let got = LiabilitySnapshot::read_jsonl(edited.as_bytes()).map(|_| ());
        println!("{name:<20} -> {got:?}");
        assert_eq!(
            got,
            Err(LiabilityError::SnapshotMismatch(
                "trees do not recompute the commitment"
            )),
            "{name}"
        );
    }
    let dup = format!(
        "{text}{}\n",
        text.lines().nth(1).unwrap()
    );
    assert_eq!(
        LiabilitySnapshot::read_jsonl(dup.as_bytes()).map(|_| ()),
        Err(LiabilityError::DuplicateIdentity)
    );
}

// ── 7. Agrégation ───────────────────────────────────────────────────────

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
    println!(
        "trees: {:?}",
        trees.iter().map(|t| t.commitment()).collect::<Vec<_>>()
    );
    assert_eq!(trees.len(), 1, "an asset with only zero balances has no tree");
    assert_eq!(trees[0].leaf_count(), 1, "zero balance not emitted");
    assert_eq!(canonical_amount(&trees[0].root().sum), "2");
}

// ── 8. Propriété : toute preuve d'un arbre honnête se vérifie ──────────

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, max_shrink_iters: 64, ..ProptestConfig::default() })]
    #[test]
    fn honest_trees_prove_every_balance(
        amounts in proptest::collection::vec(1u64..=10_000_000_000u64, 1..200),
        scale in 0u32..=8,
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
            let p = tree.proof_for(id, &salt).unwrap();
            prop_assert_eq!(p.verify_against(&c, id).unwrap(), amount.normalize());
            let mut lie = p.clone();
            lie.amount = canonical_amount(&(*amount + Decimal::new(1, scale)));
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
