//! PKCS#11 signer against a real token (B4d). Runs in Docker with SoftHSM2:
//! `bash scripts/test-pkcs11.sh` (initialises the token, exports
//! `PMS_PKCS11_MODULE`, `PMS_PKCS11_TOKEN_LABEL`, `PMS_PKCS11_PIN_FILE`).
//! Ignored by default; without those variables the tests FAIL, they never
//! pass silently.
#![cfg(feature = "pkcs11")]

use base64::Engine as _;
use cryptoki::object::{Attribute, AttributeType, ObjectClass};
use k256::ecdsa::signature::Verifier;
use k256::ecdsa::{Signature, VerifyingKey};
use pms_wallet::node_key::write_private_file;
use pms_wallet::pkcs11::{
    Pkcs11Config, Pkcs11Signer, find_key, generate_key, import_key, open_session,
};
use pms_wallet::{BlockSigner, NodeIdentity, NodeSecrets, SignerBackend, Wallet};
use std::sync::Arc;
use std::time::Instant;

fn env_or_fail(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} not set — run bash scripts/test-pkcs11.sh"))
}

/// Token config with a fresh key label, so tests never collide.
fn config(label_prefix: &str) -> Pkcs11Config {
    let mut suffix = [0u8; 4];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut suffix);
    config_labelled(&format!("{label_prefix}-{}", hex::encode(suffix)))
}

fn config_labelled(key_label: &str) -> Pkcs11Config {
    Pkcs11Config::with_pin_file(
        &env_or_fail("PMS_PKCS11_MODULE"),
        &env_or_fail("PMS_PKCS11_TOKEN_LABEL"),
        key_label,
        &env_or_fail("PMS_PKCS11_PIN_FILE"),
        true,
    )
    .expect("pkcs11 config")
}

fn der_sig(sig_b64: &str) -> Signature {
    Signature::from_der(
        &base64::engine::general_purpose::STANDARD
            .decode(sig_b64)
            .unwrap(),
    )
    .unwrap()
}

#[test]
#[ignore]
fn an_imported_key_signs_blocks_the_consensus_verifier_accepts() {
    let cfg = config("imported");
    let label = cfg.key_label.clone();
    let wallet = Wallet::generate();
    import_key(&cfg, &wallet).unwrap();
    let signer = Pkcs11Signer::open(cfg).unwrap();
    println!(
        "imported key {label} → token pk {}…",
        &signer.public_key_hex()[..24]
    );
    assert_eq!(
        signer.public_key_hex(),
        wallet.public_key_hex,
        "same key, same public key"
    );

    for i in 0..32 {
        let msg = format!("canonical wireblock message #{i}");
        let sig = signer.sign(&msg).unwrap();
        assert!(
            wallet.verify(&msg, &sig).unwrap(),
            "signature {i} rejected by the wallet verifier"
        );
        assert!(!wallet.verify("tampered", &sig).unwrap());
        assert!(
            der_sig(&sig).normalize_s().is_none(),
            "signature {i} is high-S"
        );
    }
    println!("32 token signatures: all verify, all low-S");

    // Same key ⇒ with its v1 secrets, the identity keeps every address.
    let id = NodeIdentity::new(Arc::new(signer), NodeSecrets::derive_v1(&wallet).unwrap()).unwrap();
    println!(
        "identity backend={} addr={}",
        id.backend_name(),
        id.get_address("8e")
    );
    assert_eq!(id.backend_name(), "pkcs11");
    assert_eq!(id.get_address("8e"), wallet.get_address("8e"));
    assert_eq!(id.x25519_pub_hex(), wallet.x25519_pub_hex());
    assert_eq!(
        id.coord_shards(4).unwrap()[3].get_address("8e"),
        pms_wallet::shard_derivation::derive_coord_shard_wallet(&wallet, 3)
            .unwrap()
            .get_address("8e")
    );
}

#[test]
#[ignore]
fn a_key_generated_in_the_token_never_leaves_it() {
    let cfg = config("generated");
    let label = cfg.key_label.clone();
    let dir = tempfile::tempdir().unwrap();
    let secrets_path = dir.path().join("node-secrets.enc");
    let secrets_path = secrets_path.to_str().unwrap().to_string();
    let pk = generate_key(&cfg, |s| {
        s.seal_to_file("generated secrets passphrase", &secrets_path)
    })
    .unwrap();
    let secrets =
        NodeSecrets::unseal_from_file(&secrets_path, "generated secrets passphrase").unwrap();

    // The private key is sensitive and non-extractable: its value cannot be
    // read — through the real session code of the backend.
    let session = open_session(&cfg).unwrap();
    let handle = find_key(&session, ObjectClass::PRIVATE_KEY, &label).unwrap();
    let attrs = session
        .get_attributes(handle, &[AttributeType::Value, AttributeType::Extractable])
        .unwrap();
    println!("reading CKA_VALUE of the private key → {attrs:?}");
    assert!(
        !attrs.iter().any(|a| matches!(a, Attribute::Value(_))),
        "the private key value must not be readable"
    );
    assert!(
        attrs
            .iter()
            .any(|a| matches!(a, Attribute::Extractable(false)))
    );
    drop(session);

    let signer = Pkcs11Signer::open(cfg).unwrap();
    println!(
        "generated in token: pk {}… secrets {}",
        &pk[..24],
        secrets.origin()
    );
    assert_eq!(signer.public_key_hex(), pk);
    let vk = VerifyingKey::from_sec1_bytes(&hex::decode(&pk).unwrap()).unwrap();
    assert!(
        vk.verify(b"block", &der_sig(&signer.sign("block").unwrap()))
            .is_ok()
    );

    let id = NodeIdentity::new(Arc::new(signer), secrets).unwrap();
    assert_eq!(id.public_key_hex(), pk);

    // Secrets of another key are refused with a token signer too.
    let other = NodeSecrets::derive_v1(&Wallet::generate()).unwrap();
    let err = NodeIdentity::new(
        Arc::new(Pkcs11Signer::open(config_labelled(&label)).unwrap()),
        other,
    )
    .err()
    .unwrap()
    .to_string();
    println!("someone else's secrets → {err}");
    assert!(err.contains("not to the signer"), "{err}");
}

/// A failed keygen leaves nothing in the token: the label stays usable.
#[test]
#[ignore]
fn a_failed_keygen_does_not_burn_the_label() {
    let cfg = config("rollback");
    let label = cfg.key_label.clone();
    let err = generate_key(&cfg, |_| anyhow::bail!("disk full"))
        .err()
        .unwrap()
        .to_string();
    let session = open_session(&cfg).unwrap();
    let left = session
        .find_objects(&[Attribute::Label(label.as_bytes().to_vec())])
        .unwrap();
    println!(
        "keygen whose sealing fails → {err}; objects left under {label:?}: {}",
        left.len()
    );
    assert!(err.contains("disk full"), "{err}");
    assert!(left.is_empty(), "{} objects left behind", left.len());
    drop(session);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.enc");
    generate_key(&cfg, |s| {
        s.seal_to_file("rollback secrets passphrase", path.to_str().unwrap())
    })
    .unwrap();
}

/// The token drops the session (here: a logout from another session of this
/// process — PKCS#11 login state is per application). The next signature
/// reopens and logs in again, and still verifies.
#[test]
#[ignore]
fn a_dropped_session_is_reopened() {
    let cfg = config("reopen");
    let label = cfg.key_label.clone();
    let wallet = Wallet::generate();
    import_key(&cfg, &wallet).unwrap();
    let signer = Pkcs11Signer::open(cfg).unwrap();
    let before = signer.sign("before logout").unwrap();

    let other = open_session(&config_labelled(&label)).unwrap();
    other.logout().unwrap();
    drop(other);

    let after = signer.sign("after logout").unwrap();
    println!(
        "signature after the token logged us out → {}…",
        &after[..16]
    );
    assert!(wallet.verify("before logout", &before).unwrap());
    assert!(wallet.verify("after logout", &after).unwrap());
}

#[test]
#[ignore]
fn misconfigurations_are_refused_with_their_cause() {
    let cfg = config("refusals");
    import_key(&cfg, &Wallet::generate()).unwrap();

    let dup = import_key(&cfg, &Wallet::generate())
        .err()
        .unwrap()
        .to_string();
    println!("second key under the same label → {dup}");
    assert!(dup.contains("already holds objects labelled"), "{dup}");

    let e1 = Pkcs11Signer::open(config_labelled("no-such-key"))
        .err()
        .unwrap()
        .to_string();
    let mut wrong_token = config("refusals");
    wrong_token.token_label = "no-such-token".into();
    let e2 = Pkcs11Signer::open(wrong_token).err().unwrap().to_string();
    println!("unknown key label → {e1}");
    println!("unknown token → {e2}");
    assert!(e1.contains("no EC") && e1.contains("no-such-key"), "{e1}");
    assert!(e2.contains("no PKCS#11 token labelled"), "{e2}");
}

/// A wrong PIN must be refused. Run last and alone (`zz_`, `--test-threads=1`):
/// PKCS#11 login state is per process, and some modules lock the token after
/// repeated failures.
#[test]
#[ignore]
fn zz_a_wrong_pin_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let pin_file = dir.path().join("wrong-pin");
    let pin_file = pin_file.to_str().unwrap();
    write_private_file(pin_file, b"000000\n").unwrap();
    let cfg = Pkcs11Config::with_pin_file(
        &env_or_fail("PMS_PKCS11_MODULE"),
        &env_or_fail("PMS_PKCS11_TOKEN_LABEL"),
        "any",
        pin_file,
        true,
    )
    .unwrap();
    match Pkcs11Signer::open(cfg) {
        Err(e) => {
            println!("wrong PIN → {e}");
            assert!(e.to_string().contains("login refused"), "{e}");
        }
        Ok(_) => panic!("a wrong PIN opened the token"),
    }
}

#[test]
#[ignore]
fn signing_throughput_on_this_token() {
    let cfg = config("bench");
    import_key(&cfg, &Wallet::generate()).unwrap();
    let signer = Pkcs11Signer::open(cfg).unwrap();
    const N: usize = 500;
    let t = Instant::now();
    for i in 0..N {
        signer.sign(&format!("block {i}")).unwrap();
    }
    let per_s = N as f64 / t.elapsed().as_secs_f64();
    println!("{N} signatures through PKCS#11 (SoftHSM2, one session): {per_s:.0} sig/s");
    assert!(per_s > 50.0, "{per_s:.0} sig/s");
}
