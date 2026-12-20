//! Boot policy for the node identity (Coordinator) key — B4b,
//! `docs/KEY_CUSTODY.md` §7.1.
//!
//! `bin/main.rs` calls [`load_node_identity`] once, before anything else uses
//! the key. The rules, in order:
//!
//! 1. **An envelope that is configured must exist.** Before B4b a missing
//!    `node_identity_key_encrypted_path` silently fell back to the plain-text
//!    `node_identity_key_path`; a typo in the path therefore downgraded the
//!    node to an unencrypted key without a word. That fallback is gone.
//! 2. **Mainnet runs on the envelope only.** No `node_identity_key_encrypted_path`
//!    = refusal (`SecretSettings::config_violation`, shared with the config
//!    check); a plain-text key file — the configured path, or `node.key` /
//!    `coordinator.key` next to the envelope — = refusal (it must be deleted,
//!    not merely unused); the passphrase must come from a
//!    file ([`pms_wallet::node_key::PASSPHRASE_FILE_ENV`]), never from a
//!    variable that `docker inspect` prints; key and passphrase files must be
//!    0600/0400 whatever `strict_key_permissions` says.
//! 3. Testnet and dev keep the plain-text path when no envelope is configured.
//! 4. **Node secrets** (B4c, `docs/KEY_CUSTODY.md` §7.2): with
//!    `[secrets].node_secrets_encrypted_path`, the X25519 key and the shard
//!    seeds come from that envelope (same passphrase), not from the signing
//!    key; it must exist. Without it they are derived from the software key
//!    (v1, the pre-B4c behaviour). Either way, when the node holds the
//!    configured Coordinator key, its X25519 key must equal
//!    `coordinator_x25519_public_key` — otherwise what clients encrypt to the
//!    Coordinator could not be read.

use anyhow::{Result, anyhow, bail};
use pms_config::{NetworkMode, SecretSettings, Settings};
use pms_wallet::node_key::{self, PASSPHRASE_FILE_ENV, Passphrase, PassphraseSource};
use pms_wallet::{BlockSigner, NodeIdentity, NodeSecrets, SoftwareSigner, Wallet};
use std::path::Path;
use std::sync::Arc;

/// Where the loaded key came from — logged at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKeySource {
    /// Encrypted envelope at this path, unlocked with a passphrase from `passphrase`.
    Envelope {
        /// Path of the envelope.
        path: String,
        /// Where the passphrase was read.
        passphrase: PassphraseSource,
    },
    /// Plain-text key file (refused on mainnet).
    PlainText {
        /// Path of the key file.
        path: String,
    },
    /// Key pair in a PKCS#11 token (B4d).
    Pkcs11 {
        /// Module path.
        module: String,
        /// Token label.
        token: String,
        /// Key label.
        key: String,
    },
}

impl std::fmt::Display for NodeKeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NodeKeySource::Envelope { path, passphrase } => {
                write!(
                    f,
                    "encrypted envelope {path} (passphrase from {passphrase})"
                )
            }
            NodeKeySource::PlainText { path } => write!(f, "PLAIN-TEXT key {path}"),
            NodeKeySource::Pkcs11 { module, token, key } => {
                write!(f, "PKCS#11 key {key:?} in token {token:?} ({module})")
            }
        }
    }
}

/// Loads the node identity from the process environment and `settings`.
pub fn load_node_identity(settings: &Settings) -> Result<(NodeIdentity, NodeKeySource)> {
    load_node_identity_with(
        &settings.secrets,
        &settings.network.mode,
        settings.validation.coordinator_public_key.as_deref(),
        settings.validation.coordinator_x25519_public_key.as_deref(),
        &|k| std::env::var(k).ok(),
    )
}

/// [`load_node_identity`] with the environment seen through `lookup` (tests).
/// `coordinator_pk` / `coordinator_x25519` are `[validation]`'s configured keys.
pub fn load_node_identity_with(
    secrets: &SecretSettings,
    mode: &NetworkMode,
    coordinator_pk: Option<&str>,
    coordinator_x25519: Option<&str>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(NodeIdentity, NodeKeySource)> {
    let strict = secrets.strict_key_permissions || mode.is_prod();
    let key = load_signing_key(secrets, mode, strict, lookup)?;
    // Secrets in one place: the file when configured, otherwise the v1
    // derivation — which needs the software key. A signer without one (B4d,
    // hardware) cannot boot without the file.
    let node_secrets = match secrets.node_secrets_path() {
        Some(path) => {
            if !Path::new(path).exists() {
                bail!("configured node secrets {path} do not exist");
            }
            Wallet::check_key_file_permissions(path, strict)?;
            let pass = match &key.passphrase {
                Some(p) => p.value.clone(),
                None => required_passphrase(lookup, strict, mode.is_prod(), "node secrets", path)?.value,
            };
            NodeSecrets::unseal_from_file(path, &pass)?
        }
        None => match &key.v1_source {
            Some(wallet) => NodeSecrets::derive_v1(wallet)?,
            None => bail!(
                "a {} signer has no key to derive the node secrets from: set \
                 [secrets].node_secrets_encrypted_path (tools-cli export-node-secrets)",
                key.signer.backend_name()
            ),
        },
    };
    let identity = NodeIdentity::new(key.signer, node_secrets)?;
    let configured = |v: Option<&str>| v.filter(|s| !s.is_empty()).map(str::to_string);
    if let (Some(pk), Some(x)) = (configured(coordinator_pk), configured(coordinator_x25519)) {
        if pk.eq_ignore_ascii_case(identity.public_key_hex())
            && !x.eq_ignore_ascii_case(identity.x25519_pub_hex())
        {
            bail!(
                "node X25519 key {} differs from [validation].coordinator_x25519_public_key {x}: \
                 payloads encrypted to the Coordinator would be unreadable — the node \
                 secrets do not belong to this key",
                identity.x25519_pub_hex()
            );
        }
    }
    Ok((identity, key.source))
}

/// The signing key, by the rules 1–3 of the module docs.
struct LoadedKey {
    signer: Arc<dyn BlockSigner>,
    /// The software key, when there is one: the source of the v1 derivation
    /// of the node secrets. Dropped once the identity is built.
    v1_source: Option<Wallet>,
    source: NodeKeySource,
    /// The passphrase that opened the envelope, reused for the node secrets.
    passphrase: Option<Passphrase>,
}

impl LoadedKey {
    fn software(
        wallet: Wallet,
        source: NodeKeySource,
        passphrase: Option<Passphrase>,
    ) -> Result<Self> {
        Ok(Self {
            signer: Arc::new(SoftwareSigner::new(wallet.clone())?),
            v1_source: Some(wallet),
            source,
            passphrase,
        })
    }
}

fn load_signing_key(
    secrets: &SecretSettings,
    mode: &NetworkMode,
    strict: bool,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<LoadedKey> {
    if let Some(why) = secrets.config_violation(mode) {
        bail!(why);
    }
    let mainnet = mode.is_prod();

    if let Some(p11) = &secrets.pkcs11 {
        // config_violation guarantees the node secrets path. With the key in
        // a token, ANY software copy next to them is refused — an envelope
        // included: its passphrase is mounted for the node secrets.
        if mainnet && let Some(anchor) = secrets.node_secrets_path() {
            refuse_software_copies(secrets, anchor, KeyBackend::Pkcs11)?;
        }
        return load_pkcs11_key(p11, strict, lookup);
    }

    let Some(enc_path) = secrets.encrypted_key_path() else {
        // Not mainnet (config_violation above): the plain-text key is allowed.
        let path = secrets.plain_key_path().ok_or_else(|| {
            anyhow!("no node key configured ([secrets].node_identity_key_path is empty)")
        })?;
        Wallet::check_key_file_permissions(path, strict)?;
        let wallet = Wallet::load_from_node_key_file(path)?;
        let source = NodeKeySource::PlainText {
            path: path.to_string(),
        };
        return LoadedKey::software(wallet, source, None);
    };

    if !Path::new(enc_path).exists() {
        bail!(
            "configured encrypted node key {enc_path} does not exist — refusing to \
             fall back to the plain-text key"
        );
    }
    if mainnet {
        refuse_software_copies(secrets, enc_path, KeyBackend::Envelope)?;
    }
    Wallet::check_key_file_permissions(enc_path, strict)?;
    let pass = required_passphrase(lookup, strict, mainnet, "encrypted node key", enc_path)?;
    let wallet = node_key::unseal_wallet(enc_path, &pass.value)?;
    let source = NodeKeySource::Envelope {
        path: enc_path.to_string(),
        passphrase: pass.source.clone(),
    };
    LoadedKey::software(wallet, source, Some(pass))
}

/// The passphrase of a sealed file, by the same rules everywhere: required;
/// on mainnet from a file only (never an env variable `docker inspect` shows).
fn required_passphrase(
    lookup: &dyn Fn(&str) -> Option<String>,
    strict: bool,
    mainnet: bool,
    what: &str,
    path: &str,
) -> Result<Passphrase> {
    let pass = node_key::resolve_passphrase(lookup, strict)?
        .ok_or_else(|| anyhow!("{what} {path} needs its passphrase: set {PASSPHRASE_FILE_ENV}"))?;
    if mainnet && pass.source == PassphraseSource::Env {
        bail!(
            "mainnet: the passphrase must come from a file ({PASSPHRASE_FILE_ENV}), \
             not from an environment variable visible in `docker inspect`"
        );
    }
    Ok(pass)
}

pub use pms_wallet::node_key::PKCS11_PIN_FILE_ENV;

#[cfg(feature = "pkcs11")]
fn load_pkcs11_key(
    p11: &pms_config::Pkcs11Settings,
    strict: bool,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<LoadedKey> {
    let pin_file = lookup(PKCS11_PIN_FILE_ENV)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow!("[secrets.pkcs11] needs its PIN: set {PKCS11_PIN_FILE_ENV}"))?;
    let cfg = pms_wallet::pkcs11::Pkcs11Config::with_pin_file(
        &p11.module_path,
        &p11.token_label,
        &p11.key_label,
        &pin_file,
        strict,
    )?;
    let signer = pms_wallet::pkcs11::Pkcs11Signer::open(cfg)?;
    Ok(LoadedKey {
        signer: Arc::new(signer),
        v1_source: None,
        source: NodeKeySource::Pkcs11 {
            module: p11.module_path.clone(),
            token: p11.token_label.clone(),
            key: p11.key_label.clone(),
        },
        passphrase: None,
    })
}

#[cfg(not(feature = "pkcs11"))]
fn load_pkcs11_key(
    _p11: &pms_config::Pkcs11Settings,
    _strict: bool,
    _lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<LoadedKey> {
    bail!(
        "[secrets.pkcs11] is configured but this engine was built without PKCS#11 \
         support — rebuild with `--features pkcs11`"
    )
}

/// Where the node's signing key lives — decides which other copies are forbidden.
#[derive(Clone, Copy)]
enum KeyBackend {
    /// Sealed envelope: no plain-text copy may sit beside it.
    Envelope,
    /// PKCS#11 token: no software copy at all, sealed or not.
    Pkcs11,
}

/// On mainnet, refuses to boot while a forbidden copy of the key sits next to
/// the key material at `anchor` (the envelope, or the node secrets).
fn refuse_software_copies(secrets: &SecretSettings, anchor: &str, backend: KeyBackend) -> Result<()> {
    let mut forbidden = plain_copies(secrets, anchor);
    if let KeyBackend::Pkcs11 = backend {
        let dir = Path::new(anchor).parent().unwrap_or_else(|| Path::new("."));
        forbidden.push(dir.join(SEALED_KEY_NAME).to_string_lossy().into_owned());
    }
    if let Some(p) = forbidden.into_iter().find(|p| Path::new(p).exists()) {
        let why = match backend {
            KeyBackend::Envelope => "the envelope is the only copy the node may hold",
            KeyBackend::Pkcs11 => "with the key in a PKCS#11 token, no software copy may stay on the host",
        };
        bail!("mainnet: a copy of the node key {p} exists next to {anchor} — delete it ({why})");
    }
    Ok(())
}

/// File name of the sealed node key written by the deploy tooling.
pub const SEALED_KEY_NAME: &str = "node.key.enc";

/// Plain-text key files that must not exist on mainnet: the configured
/// `node_identity_key_path` (if any) and the names earlier deployments wrote
/// next to the envelope (`node.key`, `coordinator.key`). The shipped mainnet
/// config no longer names a plain path, so the legacy names are what catch a
/// leftover copy.
fn plain_copies(secrets: &SecretSettings, enc_path: &str) -> Vec<String> {
    let dir = Path::new(enc_path)
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let mut out: Vec<String> = secrets
        .plain_key_path()
        .map(str::to_string)
        .into_iter()
        .collect();
    for legacy in LEGACY_PLAIN_KEY_NAMES {
        out.push(dir.join(legacy).to_string_lossy().into_owned());
    }
    out
}

/// File names earlier deployments used for the plain-text Coordinator key.
pub const LEGACY_PLAIN_KEY_NAMES: [&str; 2] = ["node.key", "coordinator.key"];
