//! Boot policy of the node identity key (B4b, `docs/KEY_CUSTODY.md` §7.1),
//! exercised through the real `pms_server::node_identity::load_node_identity_with`
//! on real files: envelopes sealed by `pms_wallet::node_key`, passphrase
//! files with real permissions. The environment is the only thing injected.

use pms_config::{NetworkMode, SecretSettings};
use pms_server::node_identity::{NodeKeySource, load_node_identity_with};
use pms_wallet::node_key::{
    PASSPHRASE_ENV, PASSPHRASE_FILE_ENV, PassphraseSource, seal_wallet_to_file, write_private_file,
};
use pms_wallet::{NodeIdentity, NodeSecrets, SignerBackend, Wallet};
use std::collections::HashMap;

const PASS: &str = "a correct horse battery staple";

struct Fixture {
    dir: tempfile::TempDir,
    wallet: Wallet,
    envelope: String,
    pass_file: String,
    plain: String,
}

fn chmod(path: &str, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let wallet = Wallet::generate();
    let envelope = dir
        .path()
        .join("node.key.enc")
        .to_str()
        .unwrap()
        .to_string();
    seal_wallet_to_file(&wallet, PASS, &envelope).unwrap();
    let pass_file = dir.path().join("passphrase").to_str().unwrap().to_string();
    write_private_file(&pass_file, format!("{PASS}\n").as_bytes()).unwrap();
    let plain = dir.path().join("node.key").to_str().unwrap().to_string();
    Fixture {
        dir,
        wallet,
        envelope,
        pass_file,
        plain,
    }
}

fn write_plain(f: &Fixture) {
    let key = pms_wallet::node_key::private_key_bytes(&f.wallet).unwrap();
    write_private_file(&f.plain, hex::encode(*key).as_bytes()).unwrap();
}

fn secrets(plain: &str, envelope: Option<&str>, strict: bool) -> SecretSettings {
    SecretSettings {
        node_identity_key_path: plain.to_string(),
        node_identity_key_encrypted_path: envelope.map(str::to_string),
        strict_key_permissions: strict,
        ..Default::default()
    }
}

fn run(
    s: &SecretSettings,
    mode: NetworkMode,
    env: &[(&str, &str)],
) -> anyhow::Result<(NodeIdentity, NodeKeySource)> {
    run_with_coordinator(s, mode, None, env)
}

/// Same, with `[validation]`'s configured `(coordinator_public_key,
/// coordinator_x25519_public_key)`.
fn run_with_coordinator(
    s: &SecretSettings,
    mode: NetworkMode,
    coordinator: Option<(&str, &str)>,
    env: &[(&str, &str)],
) -> anyhow::Result<(NodeIdentity, NodeKeySource)> {
    let env: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    load_node_identity_with(
        s,
        &mode,
        coordinator.map(|c| c.0),
        coordinator.map(|c| c.1),
        &|k| env.get(k).cloned(),
    )
}

fn err_of(r: anyhow::Result<(NodeIdentity, NodeKeySource)>) -> String {
    match r {
        Ok((_, src)) => panic!("expected a refusal, got a key from {src}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn mainnet_boots_on_the_envelope_with_a_passphrase_file() {
    let f = fixture();
    chmod(&f.envelope, 0o400);
    let s = secrets("", Some(&f.envelope), false);
    let (w, src) = run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    )
    .unwrap();
    println!("mainnet → {src}; pk={}…", &w.encoded_public_key()[..24]);
    assert_eq!(w.encoded_public_key(), f.wallet.encoded_public_key());
    assert_eq!(w.x25519_pub_hex(), f.wallet.x25519_pub_hex());
    assert_eq!(
        src,
        NodeKeySource::Envelope {
            path: f.envelope.clone(),
            passphrase: PassphraseSource::File(f.pass_file.clone()),
        }
    );
}

#[test]
fn mainnet_refuses_a_plain_text_key() {
    let f = fixture();
    write_plain(&f);
    let s = secrets(&f.plain, None, true);
    let err = err_of(run(&s, NetworkMode::Mainnet, &[]));
    println!("mainnet, plain key only → {err}");
    assert!(
        err.contains("mainnet refuses a plain-text node key"),
        "{err}"
    );
}

#[test]
fn mainnet_refuses_a_plain_text_copy_next_to_the_envelope() {
    let f = fixture();
    write_plain(&f);
    let s = secrets(&f.plain, Some(&f.envelope), true);
    let err = err_of(run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    println!("mainnet, envelope + plain copy → {err}");
    assert!(err.contains("copy of the node key"), "{err}");
    assert!(err.contains("delete it"), "{err}");

    // Same config, plain copy deleted → boots.
    std::fs::remove_file(&f.plain).unwrap();
    let (w, _) = run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    )
    .unwrap();
    println!(
        "after deleting the copy → pk={}…",
        &w.encoded_public_key()[..24]
    );
    assert_eq!(w.encoded_public_key(), f.wallet.encoded_public_key());
}

/// The shipped mainnet config names no plain path: a leftover `node.key` /
/// `coordinator.key` next to the envelope must still be caught.
#[test]
fn mainnet_refuses_a_legacy_plain_copy_that_no_config_names() {
    let f = fixture();
    let s = secrets("", Some(&f.envelope), true);
    for legacy in ["node.key", "coordinator.key"] {
        let path = f.dir.path().join(legacy);
        write_private_file(path.to_str().unwrap(), b"00").unwrap();
        let err = err_of(run(
            &s,
            NetworkMode::Mainnet,
            &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
        ));
        println!("mainnet, leftover {legacy} → {err}");
        assert!(
            err.contains(&format!("{legacy} exists next to")),
            "{err}"
        );
        std::fs::remove_file(&path).unwrap();
    }
    // Outside mainnet a leftover copy is tolerated (testnet keeps plain keys).
    std::fs::write(f.dir.path().join("node.key"), b"00").unwrap();
    let (w, _) = run(
        &s,
        NetworkMode::Testnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    )
    .unwrap();
    assert_eq!(w.encoded_public_key(), f.wallet.encoded_public_key());
}

#[test]
fn mainnet_refuses_a_passphrase_from_an_environment_variable() {
    let f = fixture();
    let s = secrets("", Some(&f.envelope), true);
    let err = err_of(run(&s, NetworkMode::Mainnet, &[(PASSPHRASE_ENV, PASS)]));
    println!("mainnet, passphrase in env → {err}");
    assert!(err.contains("must come from a file"), "{err}");
}

#[cfg(unix)]
#[test]
fn mainnet_enforces_permissions_even_when_strict_is_off() {
    let f = fixture();
    let s = secrets("", Some(&f.envelope), false);
    chmod(&f.envelope, 0o644);
    let e1 = err_of(run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    chmod(&f.envelope, 0o600);
    chmod(&f.pass_file, 0o644);
    let e2 = err_of(run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    println!("mainnet, envelope 0644 → {e1}");
    println!("mainnet, passphrase 0644 → {e2}");
    assert!(e1.contains("node.key.enc has permissive mode 644"), "{e1}");
    assert!(e2.contains("passphrase has permissive mode 644"), "{e2}");

    // Testnet with strict=false only warns.
    let (w, _) = run(
        &s,
        NetworkMode::Testnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    )
    .unwrap();
    assert_eq!(w.encoded_public_key(), f.wallet.encoded_public_key());
}

#[test]
fn a_configured_envelope_that_is_missing_never_falls_back_to_plain_text() {
    let f = fixture();
    write_plain(&f);
    let missing = f.dir.path().join("typo.enc");
    let s = secrets(&f.plain, Some(missing.to_str().unwrap()), false);
    let err = err_of(run(
        &s,
        NetworkMode::Testnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    println!("testnet, envelope path typo → {err}");
    assert!(err.contains("does not exist"), "{err}");
    assert!(err.contains("refusing to fall back"), "{err}");
}

#[test]
fn testnet_keeps_the_plain_text_key_and_the_env_passphrase() {
    let f = fixture();
    write_plain(&f);
    let (w1, src1) = run(&secrets(&f.plain, None, false), NetworkMode::Testnet, &[]).unwrap();
    let (w2, src2) = run(
        &secrets(&f.plain, Some(&f.envelope), false),
        NetworkMode::Testnet,
        &[(PASSPHRASE_ENV, PASS)],
    )
    .unwrap();
    println!("testnet plain → {src1}");
    println!("testnet envelope → {src2}");
    assert_eq!(
        src1,
        NodeKeySource::PlainText {
            path: f.plain.clone()
        }
    );
    assert!(matches!(
        src2,
        NodeKeySource::Envelope {
            passphrase: PassphraseSource::Env,
            ..
        }
    ));
    assert_eq!(w1.encoded_public_key(), f.wallet.encoded_public_key());
    assert_eq!(w2.encoded_public_key(), f.wallet.encoded_public_key());
}

#[test]
fn wrong_or_missing_passphrase_is_a_clear_refusal() {
    let f = fixture();
    let s = secrets("", Some(&f.envelope), false);
    let none = err_of(run(&s, NetworkMode::Testnet, &[]));
    std::fs::write(&f.pass_file, "not the passphrase\n").unwrap();
    let wrong = err_of(run(
        &s,
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    println!("no passphrase → {none}");
    println!("wrong passphrase → {wrong}");
    assert!(none.contains(PASSPHRASE_FILE_ENV), "{none}");
    assert!(wrong.contains("wrong passphrase"), "{wrong}");
}

// ── B4c : secrets du nœud séparés de la clé de signature ──────────────────

/// Les secrets exportés (dérivation v1) donnent la même clé X25519 et les mêmes
/// shards que la clé elle-même : migrer vers le fichier ne change aucune adresse.
#[test]
fn node_secrets_file_keeps_the_x25519_key_and_the_shard_addresses() {
    let f = fixture();
    let secrets_path = f.dir.path().join("node-secrets.enc");
    let secrets_path = secrets_path.to_str().unwrap().to_string();
    NodeSecrets::derive_v1(&f.wallet).unwrap().seal_to_file(PASS, &secrets_path).unwrap();
    let mut s = secrets("", Some(&f.envelope), true);
    s.node_secrets_encrypted_path = Some(secrets_path);
    let coord = (f.wallet.public_key_hex.as_str(), f.wallet.x25519_pub_hex());
    let (id, src) = run_with_coordinator(
        &s,
        NetworkMode::Mainnet,
        Some(coord),
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    )
    .unwrap();
    println!(
        "mainnet with node secrets → {src}; secrets {}; x25519={}",
        id.secrets_origin(),
        id.x25519_pub_hex()
    );
    assert_eq!(id.x25519_pub_hex(), f.wallet.x25519_pub_hex());
    assert_eq!(Some(id.x25519_secret_hex().to_string()), f.wallet.x25519_sk_hex());
    assert!(matches!(id.secrets_origin(), pms_wallet::SecretsOrigin::File(_)));
    let legacy = pms_wallet::shard_derivation::derive_coord_shard_set(&f.wallet, 32).unwrap();
    let now = id.coord_shards(32).unwrap();
    assert!(legacy.iter().zip(&now).all(|(a, b)| a.get_address("8e") == b.get_address("8e")));
    println!("32 shard addresses unchanged; shard31={}", now[31].get_address("8e"));
}

#[test]
fn node_secrets_that_do_not_match_the_coordinator_are_refused() {
    let f = fixture();
    let other = Wallet::generate();
    let secrets_path = f.dir.path().join("node-secrets.enc");
    let secrets_path = secrets_path.to_str().unwrap().to_string();
    NodeSecrets::derive_v1(&other).unwrap().seal_to_file(PASS, &secrets_path).unwrap();
    let mut s = secrets("", Some(&f.envelope), true);
    s.node_secrets_encrypted_path = Some(secrets_path.clone());
    let coord = (f.wallet.public_key_hex.as_str(), f.wallet.x25519_pub_hex());
    let err = err_of(run_with_coordinator(
        &s,
        NetworkMode::Mainnet,
        Some(coord),
        &[(PASSPHRASE_FILE_ENV, &f.pass_file)],
    ));
    println!("someone else's node secrets → {err}");
    // Refused by the binding of the secrets to their signer (identity
    // invariant), before the config-level X25519 check.
    assert!(err.contains("not to the signer"), "{err}");

    std::fs::remove_file(&secrets_path).unwrap();
    let err = err_of(run(&s, NetworkMode::Mainnet, &[(PASSPHRASE_FILE_ENV, &f.pass_file)]));
    println!("configured node secrets missing → {err}");
    assert!(err.contains("node secrets") && err.contains("do not exist"), "{err}");
}

/// An engine built WITHOUT `--features pkcs11` must refuse a PKCS#11 config
/// with the cause, not fall back to anything.
#[cfg(not(feature = "pkcs11"))]
#[test]
fn a_pkcs11_config_on_an_engine_built_without_it_is_refused() {
    let s = SecretSettings {
        pkcs11: Some(pms_config::Pkcs11Settings {
            module_path: "/usr/lib/softhsm/libsofthsm2.so".into(),
            token_label: "pms".into(),
            key_label: "node".into(),
        }),
        node_secrets_encrypted_path: Some("/nonexistent/node-secrets.enc".into()),
        ..Default::default()
    };
    let err = err_of(run(&s, NetworkMode::Mainnet, &[]));
    println!("pkcs11 config, engine without the feature → {err}");
    assert!(err.contains("rebuild with `--features pkcs11`"), "{err}");
}

/// Mainnet with the key in a token: ANY software copy of the key next to the
/// node secrets is refused — the sealed envelope too, since its passphrase is
/// mounted for the node secrets. Checked before the token is even opened, so
/// it holds on an engine built with or without `pkcs11`.
#[test]
fn mainnet_pkcs11_refuses_a_leftover_envelope_and_requires_node_secrets() {
    let f = fixture();
    let secrets_file = f.dir.path().join("node-secrets.enc");
    let secrets_file = secrets_file.to_str().unwrap().to_string();
    NodeSecrets::derive_v1(&f.wallet).unwrap().seal_to_file(PASS, &secrets_file).unwrap();
    let p11 = pms_config::Pkcs11Settings {
        module_path: "/nonexistent/libpkcs11.so".into(),
        token_label: "pms".into(),
        key_label: "node".into(),
    };
    // f.envelope = <dir>/node.key.enc, right next to the node secrets.
    let s = SecretSettings {
        pkcs11: Some(p11.clone()),
        node_secrets_encrypted_path: Some(secrets_file),
        ..Default::default()
    };
    let leftover = err_of(run(&s, NetworkMode::Mainnet, &[(PASSPHRASE_FILE_ENV, &f.pass_file)]));
    let no_secrets = err_of(run(
        &SecretSettings {
            pkcs11: Some(p11),
            ..Default::default()
        },
        NetworkMode::Testnet,
        &[],
    ));
    println!("mainnet pkcs11 + leftover node.key.enc → {leftover}");
    println!("pkcs11 without node secrets → {no_secrets}");
    assert!(leftover.contains("node.key.enc exists next to"), "{leftover}");
    assert!(leftover.contains("no software copy may stay on the host"), "{leftover}");
    assert!(no_secrets.contains("needs [secrets].node_secrets_encrypted_path"), "{no_secrets}");
}

