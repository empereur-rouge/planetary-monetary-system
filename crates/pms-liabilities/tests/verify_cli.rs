//! Le binaire `pms-liabilities-verify`, lancé comme un détenteur ou un
//! auditeur le lancerait (0.39.0 B5) : codes de sortie et sorties réels.

use pms_liabilities::{LiabilityBuilder, LiabilityCommitment, LiabilitySnapshot};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;
use std::path::PathBuf;
use std::process::Command;

struct Fixture {
    dir: PathBuf,
    coordinator: Wallet,
    holder_addr: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("pms-liab-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let coordinator = Wallet::from_seed(&[51u8; 32], None).unwrap();
    let holder = Wallet::from_seed(&[52u8; 32], None).unwrap();
    let holder_addr = holder.get_address("8e");
    let identity = pms_types_transaction::address_identity(&holder_addr);

    let mut b = LiabilityBuilder::default();
    b.add(None, &identity, Decimal::new(4200, 2)).unwrap();
    for i in 0..9 {
        b.add(None, &format!("other{i}"), Decimal::new(10 + i, 0)).unwrap();
    }
    let salt = [8u8; 32];
    let trees = b.finish(&salt).unwrap();
    let mut c = LiabilityCommitment::unsigned(
        "pms-dev",
        "main",
        1_766_400_000_000,
        &coordinator.public_key_hex,
        &trees,
    );
    c.signature = SignerBackend::sign(&coordinator, &c.signing_message()).unwrap();
    let snap = LiabilitySnapshot::new("cli-block".into(), salt, c, trees).unwrap();

    let bundle = snap.proof_bundle(&identity);
    let latest = serde_json::json!({"block_id": "cli-block", "computed_at_ms": 1, "commitment_id": snap.commitment.id()});
    std::fs::write(dir.join("latest.json"), latest.to_string()).unwrap();
    let other = serde_json::json!({"block_id": "another-block", "computed_at_ms": 1, "commitment_id": snap.commitment.id()});
    std::fs::write(dir.join("latest-other-block.json"), other.to_string()).unwrap();
    std::fs::write(dir.join("proof.json"), serde_json::to_vec_pretty(&bundle).unwrap()).unwrap();
    let mut tampered = bundle.clone();
    tampered.proofs[0].amount = "420.5".into();
    std::fs::write(dir.join("tampered.json"), serde_json::to_vec(&tampered).unwrap()).unwrap();
    let mut file = Vec::new();
    snap.write_jsonl(&mut file).unwrap();
    std::fs::write(dir.join("snapshot.jsonl"), &file).unwrap();
    let edited = String::from_utf8(file)
        .unwrap()
        .replacen("\"amount\":\"42\"", "\"amount\":\"41\"", 1);
    std::fs::write(dir.join("edited.jsonl"), edited).unwrap();
    Fixture {
        dir,
        coordinator,
        holder_addr,
    }
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_pms-liabilities-verify"))
        .args(args)
        .output()
        .expect("run pms-liabilities-verify");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    println!("$ pms-liabilities-verify {}\n  exit={code}\n{stdout}{stderr}", args.join(" "));
    (code, stdout, stderr)
}

#[test]
fn the_cli_verifies_a_holder_proof_and_refuses_a_tampered_one() {
    let f = fixture("proof");
    let proof = f.dir.join("proof.json");
    let pk = f.coordinator.public_key_hex.clone();

    let (code, out, _) = run(&[
        "proof",
        proof.to_str().unwrap(),
        "--coordinator",
        &pk,
        "--address",
        &f.holder_addr,
        "--network",
        "pms-dev",
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("VERIFIED snapshot block cli-block"), "{out}");
    assert!(out.contains("asset=(native) amount=42 ("), "{out}");
    assert!(out.contains("shares) included in total=168"), "{out}");

    assert!(out.contains("(claimed: pass --latest"), "{out}");

    // Lié à la racine publiée (`GET /v1/liabilities/latest`).
    let latest = f.dir.join("latest.json");
    let (code, out, _) = run(&[
        "proof",
        proof.to_str().unwrap(),
        "--coordinator",
        &pk,
        "--latest",
        latest.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("VERIFIED snapshot block cli-block (the published one)"), "{out}");
    let other_latest = f.dir.join("latest-other-block.json");
    let (code, _, err) = run(&[
        "proof",
        proof.to_str().unwrap(),
        "--coordinator",
        &pk,
        "--latest",
        other_latest.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("REFUSED: proof is not for the published commitment"), "{err}");

    let tampered = f.dir.join("tampered.json");
    let (code, _, err) = run(&["proof", tampered.to_str().unwrap(), "--coordinator", &pk]);
    assert_eq!(code, 1);
    assert!(err.contains("REFUSED: recomputed root does not match the commitment"), "{err}");

    let other = Wallet::from_seed(&[53u8; 32], None).unwrap();
    let (code, _, err) = run(&[
        "proof",
        proof.to_str().unwrap(),
        "--coordinator",
        &other.public_key_hex,
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("REFUSED: commitment is not signed by the expected key"), "{err}");

    let (code, _, err) = run(&[
        "proof",
        proof.to_str().unwrap(),
        "--coordinator",
        &pk,
        "--address",
        &other.get_address("8e"),
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("REFUSED: proof identity does not match the address"), "{err}");

    let (code, _, err) = run(&["proof", proof.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(err.contains("--coordinator is required"), "{err}");
}

#[test]
fn the_cli_reloads_a_snapshot_file_and_refuses_an_edited_one() {
    let f = fixture("snap");
    let pk = f.coordinator.public_key_hex.clone();
    let (code, out, _) = run(&[
        "snapshot",
        f.dir.join("snapshot.jsonl").to_str().unwrap(),
        "--coordinator",
        &pk,
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("VERIFIED snapshot file for block cli-block"), "{out}");
    assert!(out.contains("balances=10 leaves="), "{out}");
    assert!(out.contains("total=168"), "{out}");

    let (code, _, err) = run(&[
        "snapshot",
        f.dir.join("edited.jsonl").to_str().unwrap(),
        "--coordinator",
        &pk,
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("REFUSED: snapshot does not match its commitment"), "{err}");
}
