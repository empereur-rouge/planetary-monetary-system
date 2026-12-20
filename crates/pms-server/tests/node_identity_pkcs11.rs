//! Boot policy with a PKCS#11 signer, and blocks signed by the token through
//! the real consensus path (B4d). Runs in Docker with SoftHSM2:
//! `bash scripts/test-pkcs11.sh`. Ignored by default; without the token
//! environment the tests FAIL.
#![cfg(feature = "pkcs11")]

use pms_config::{NetworkMode, Pkcs11Settings, SecretSettings};
use pms_server::node_identity::{NodeKeySource, PKCS11_PIN_FILE_ENV, load_node_identity_with};
use pms_storage::PutResult;
use pms_testkit::forge_signed_wire_block_for_test;
use pms_wallet::node_key::{PASSPHRASE_ENV, PASSPHRASE_FILE_ENV, write_private_file};
use pms_wallet::pkcs11::{Pkcs11Config, import_key};
use pms_wallet::{NodeIdentity, NodeSecrets, Wallet};
use std::collections::HashMap;

const PASS: &str = "node secrets passphrase for pkcs11";

fn env_or_fail(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} not set — run bash scripts/test-pkcs11.sh"))
}

struct Token {
    settings: Pkcs11Settings,
    dir: tempfile::TempDir,
    pass_file: String,
    secrets_file: String,
}

/// Imports `wallet` into the token under a fresh label and seals its v1 node
/// secrets next to a passphrase file.
fn token_with(wallet: &Wallet) -> Token {
    let mut suffix = [0u8; 4];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut suffix);
    let settings = Pkcs11Settings {
        module_path: env_or_fail("PMS_PKCS11_MODULE"),
        token_label: env_or_fail("PMS_PKCS11_TOKEN_LABEL"),
        key_label: format!("node-{}", hex::encode(suffix)),
    };
    let cfg = Pkcs11Config::with_pin_file(
        &settings.module_path,
        &settings.token_label,
        &settings.key_label,
        &env_or_fail("PMS_PKCS11_PIN_FILE"),
        true,
    )
    .unwrap();
    import_key(&cfg, wallet).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let pass_file = dir.path().join("passphrase").to_str().unwrap().to_string();
    write_private_file(&pass_file, format!("{PASS}\n").as_bytes()).unwrap();
    let secrets_file = dir
        .path()
        .join("node-secrets.enc")
        .to_str()
        .unwrap()
        .to_string();
    NodeSecrets::derive_v1(wallet)
        .unwrap()
        .seal_to_file(PASS, &secrets_file)
        .unwrap();
    Token {
        settings,
        dir,
        pass_file,
        secrets_file,
    }
}

fn secrets(t: &Token, with_node_secrets: bool) -> SecretSettings {
    SecretSettings {
        pkcs11: Some(t.settings.clone()),
        node_secrets_encrypted_path: with_node_secrets.then(|| t.secrets_file.clone()),
        strict_key_permissions: true,
        ..Default::default()
    }
}

fn boot(
    s: &SecretSettings,
    mode: NetworkMode,
    env: &[(&str, &str)],
) -> anyhow::Result<(NodeIdentity, NodeKeySource)> {
    let env: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    load_node_identity_with(s, &mode, None, None, &|k| env.get(k).cloned())
}

#[tokio::test]
#[ignore]
async fn a_token_signed_block_passes_the_real_consensus_path() -> anyhow::Result<()> {
    // The testkit node: its key becomes the token key, so the token signs as
    // the node the adapter expects.
    let ctx = pms_testkit::make_test_ctx().await?;
    let t = token_with(&ctx.node_wallet);
    let pin = env_or_fail("PMS_PKCS11_PIN_FILE");
    let (id, src) = boot(
        &secrets(&t, true),
        NetworkMode::Mainnet,
        &[
            (PKCS11_PIN_FILE_ENV, &pin),
            (PASSPHRASE_FILE_ENV, &t.pass_file),
        ],
    )?;
    println!(
        "mainnet boot → {src}; backend={}; secrets {}",
        id.backend_name(),
        id.secrets_origin()
    );
    assert_eq!(id.backend_name(), "pkcs11");
    assert!(matches!(src, NodeKeySource::Pkcs11 { .. }));
    assert_eq!(id.public_key_hex(), ctx.node_wallet.public_key_hex);
    assert_eq!(id.get_address("8e"), ctx.node_wallet.get_address("8e"));

    let adapter = ctx.srv.adapter_arc();
    let parents = adapter.top_tips(1).await?;
    let meta = pms_wire::WireMeta::from(&ctx.settings);
    let wb = forge_signed_wire_block_for_test(parents.clone(), &meta, &id, 7, None);
    let mut tampered = forge_signed_wire_block_for_test(parents, &meta, &id, 8, None);
    tampered.signature_hex = wb.signature_hex.clone();
    let ok = adapter.persist_block(&wb).await?;
    let bad = adapter.persist_block(&tampered).await?;
    println!("token-signed block {} → {ok:?}", &wb.id[..16]);
    println!("same signature on another block → {bad:?}");
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    assert!(
        matches!(&bad, PutResult::Rejected(r) if r.contains("invalid signature")),
        "{bad:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn a_token_signer_without_node_secrets_or_with_an_env_passphrase_is_refused() {
    let wallet = Wallet::generate();
    let t = token_with(&wallet);
    let pin = env_or_fail("PMS_PKCS11_PIN_FILE");

    let no_secrets = boot(
        &secrets(&t, false),
        NetworkMode::Mainnet,
        &[(PKCS11_PIN_FILE_ENV, &pin)],
    )
    .err()
    .unwrap()
    .to_string();
    let env_pass = boot(
        &secrets(&t, true),
        NetworkMode::Mainnet,
        &[(PKCS11_PIN_FILE_ENV, &pin), (PASSPHRASE_ENV, PASS)],
    )
    .err()
    .unwrap()
    .to_string();
    let no_pin = boot(
        &secrets(&t, true),
        NetworkMode::Mainnet,
        &[(PASSPHRASE_FILE_ENV, &t.pass_file)],
    )
    .err()
    .unwrap()
    .to_string();
    let mut both = secrets(&t, true);
    both.node_identity_key_encrypted_path = Some("/somewhere/node.key.enc".into());
    let two_keys = boot(&both, NetworkMode::Testnet, &[])
        .err()
        .unwrap()
        .to_string();
    println!("pkcs11 without node secrets → {no_secrets}");
    println!("pkcs11, node-secrets passphrase in env → {env_pass}");
    println!("pkcs11 without PIN file → {no_pin}");
    println!("pkcs11 + envelope → {two_keys}");
    // Refused by the config rule, before the token is even opened.
    assert!(
        no_secrets.contains("needs [secrets].node_secrets_encrypted_path"),
        "{no_secrets}"
    );
    assert!(env_pass.contains("must come from a file"), "{env_pass}");
    assert!(no_pin.contains(PKCS11_PIN_FILE_ENV), "{no_pin}");
    assert!(two_keys.contains("exactly one signing key"), "{two_keys}");

    // Testnet, file passphrase: boots, same address as the imported key.
    let (id, _) = boot(
        &secrets(&t, true),
        NetworkMode::Testnet,
        &[
            (PKCS11_PIN_FILE_ENV, &pin),
            (PASSPHRASE_FILE_ENV, &t.pass_file),
        ],
    )
    .unwrap();
    assert_eq!(id.get_address("8e"), wallet.get_address("8e"));
}
