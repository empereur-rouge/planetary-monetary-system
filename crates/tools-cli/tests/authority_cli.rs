//! `tools-cli authority-approve` and the approved `rotate-coordinator-key`
//! (0.37.0 B4e), driven as a binary — what an approver runs offline.
//!
//! * approvals are added to the request file, each one verifying over the
//!   message the subject yields;
//! * an outsider key, a file whose `message` was swapped, and a run without a
//!   terminal nor `--yes` are refused, and leave the file unchanged;
//! * a recovery rotation: `--request-out` writes the request, two approvers
//!   sign it, `--approvals` forges the block signed by the NEW key with grace
//!   0 — and the consensus rule (`cold_authority::verify`) accepts it; the same
//!   approvals do not authorize another rotation.
//!
//! Run: `cargo test -p tools-cli --test authority_cli -- --nocapture`

use pms_config::{AuthoritySet, RuntimeConfig};
use pms_core::validations::cold_authority;
use pms_core::validations::signature::verify_detached_signature;
use pms_types::{AuthorityRequest, PayloadEnvelope, PlainPayload};
use pms_wallet::{SignerBackend, Wallet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NET: &str = "pms-test-v1";

fn workdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pms-authority-cli-{tag}-{}", pms_types::new_request_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A plain 64-hex key file for `w`.
fn key_file(dir: &Path, name: &str, w: &Wallet) -> String {
    let p = dir.join(name);
    let bytes = pms_wallet::node_key::private_key_bytes(w).unwrap();
    std::fs::write(&p, hex::encode(*bytes)).unwrap();
    p.to_string_lossy().into_owned()
}

fn cli(args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_tools-cli"))
        .args(args)
        .env_remove("PMS_COORDINATOR_KEY_PASSPHRASE_FILE")
        .env_remove("PMS_COORDINATOR_KEY_PASSPHRASE")
        .stdin(Stdio::null())
        .output()
        .expect("run tools-cli");
    println!(
        "$ tools-cli {}\n  exit={:?}\n  stdout: {}\n  stderr: {}",
        args.join(" "),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    out
}

fn read(path: &str) -> AuthorityRequest {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn set_of(w: &[&Wallet], threshold: u8) -> AuthoritySet {
    AuthoritySet {
        threshold,
        approvers: w.iter().map(|w| w.public_key_hex.to_ascii_lowercase()).collect(),
    }
}

#[test]
fn approvers_add_verified_approvals_and_refuse_what_they_cannot_read() {
    let dir = workdir("approve");
    let (a, b, outsider) = (Wallet::generate(), Wallet::generate(), Wallet::generate());
    let set = set_of(&[&a, &b], 2);
    let seize = PlainPayload::Seize {
        from_address: "8e1victim".into(),
        inputs: vec![],
        outputs: vec![],
        reason: "court order 42".into(),
        authorization: None,
    };
    let request = AuthorityRequest::for_payload(&seize, NET, "main", 1_000, vec![set.clone()]).unwrap();
    let req = dir.join("request.json").to_string_lossy().into_owned();
    std::fs::write(&req, serde_json::to_string_pretty(&request).unwrap()).unwrap();
    let (ka, kb, ko) = (
        key_file(&dir, "a.key", &a),
        key_file(&dir, "b.key", &b),
        key_file(&dir, "o.key", &outsider),
    );

    let out = cli(&["authority-approve", &req, "--key", &ka]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a terminal"));
    assert!(read(&req).approvals.is_empty());

    let out = cli(&["authority-approve", &req, "--key", &ko, "--yes"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not an approver"));
    assert!(read(&req).approvals.is_empty());

    for k in [&ka, &kb, &kb] {
        let out = cli(&["authority-approve", &req, "--key", k, "--yes"]);
        assert!(out.status.success());
    }
    let done = read(&req);
    println!("approvals: {:?}", done.approvals.iter().map(|x| &x.pubkey_hex[..16]).collect::<Vec<_>>());
    assert_eq!(done.approvals.len(), 2, "b signing twice keeps one approval");
    for x in &done.approvals {
        assert!(verify_detached_signature(done.message().as_bytes(), &x.pubkey_hex, &x.signature_b64).is_ok());
    }
    // The consensus accepts the approved seize.
    let mut approved = seize.clone();
    *approved.authorization_slot().unwrap() = Some(done.authorization());
    let cfg = RuntimeConfig {
        authority: Some(set.into()),
        ..Default::default()
    };
    let verdict = cold_authority::verify(&approved, &cfg, NET, "main");
    println!("consensus verdict: {verdict:?}");
    assert_eq!(verdict, Ok(Some(done.request_id.clone())));

    // A served `message` that is not the subject's: refused, file unchanged.
    let mut doc = serde_json::to_value(&done).unwrap();
    doc["message"] = serde_json::json!("pms/authority-approval/v1\nsomething else");
    std::fs::write(&req, doc.to_string()).unwrap();
    let out = cli(&["authority-approve", &req, "--key", &ka, "--yes"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not the one its subject yields"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_recovery_rotation_is_requested_approved_and_signed_by_the_new_key() {
    let dir = workdir("rotate");
    let (lost, new, a, b) = (Wallet::generate(), Wallet::generate(), Wallet::generate(), Wallet::generate());
    let old_pk = lost.encoded_public_key();
    let kn = key_file(&dir, "new.key", &new);
    let (ka, kb) = (key_file(&dir, "a.key", &a), key_file(&dir, "b.key", &b));
    let req = dir.join("rotation.json").to_string_lossy().into_owned();
    let block = dir.join("block.json").to_string_lossy().into_owned();
    let parent = "ab".repeat(32);

    let out = cli(&[
        "rotate-coordinator-key", "--old-pk", &old_pk, "--new-key", &kn, "--recovery",
        "--network-id", NET, "--request-out", &req,
    ]);
    assert!(out.status.success());
    let request = read(&req);
    assert_eq!(request.kind, "CoordinatorKeyRotate");
    assert_eq!(request.subject["CoordinatorKeyRotate"]["grace_window_seconds"], serde_json::json!(0));

    let out = cli(&[
        "rotate-coordinator-key", "--old-pk", &old_pk, "--new-key", &kn, "--recovery",
        "--network-id", NET, "--parent", &parent, "--approvals", &req,
    ]);
    assert!(!out.status.success(), "no approval yet");
    assert!(String::from_utf8_lossy(&out.stderr).contains("carries no approval yet"));

    for k in [&ka, &kb] {
        assert!(cli(&["authority-approve", &req, "--key", k, "--yes"]).status.success());
    }
    // The same approvals for a normal rotation (grace 60, signed by the old key): refused.
    let ko = key_file(&dir, "lost.key", &lost);
    let out = cli(&[
        "rotate-coordinator-key", "--old-key", &ko, "--new-key", &kn, "--network-id", NET,
        "--parent", &parent, "--approvals", &req,
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not approve this rotation"));

    let out = cli(&[
        "rotate-coordinator-key", "--old-pk", &old_pk, "--new-key", &kn, "--recovery",
        "--network-id", NET, "--parent", &parent, "--approvals", &req, "--out", &block,
    ]);
    assert!(out.status.success());
    let wire: pms_wire::WireBlock = serde_json::from_str(&std::fs::read_to_string(&block).unwrap()).unwrap();
    let payload = match serde_json::from_str::<PayloadEnvelope>(wire.payload_json.as_deref().unwrap()).unwrap() {
        PayloadEnvelope::Plain(p) => p,
        other => panic!("{other:?}"),
    };
    println!("block {} signed by {}…", &wire.id[..16], &wire.signer_pk_hex[..16]);
    assert_eq!(wire.signer_pk_hex, new.encoded_public_key(), "signed by the new key");
    assert!(cold_authority::is_recovery_rotation(&payload, &wire.signer_pk_hex));
    let cfg = RuntimeConfig {
        authority: Some(set_of(&[&a, &b], 2).into()),
        ..Default::default()
    };
    let verdict = cold_authority::verify(&payload, &cfg, NET, "main");
    println!("consensus verdict: {verdict:?}");
    assert_eq!(verdict, Ok(Some(request.request_id.clone())));
    std::fs::remove_dir_all(&dir).ok();
}
