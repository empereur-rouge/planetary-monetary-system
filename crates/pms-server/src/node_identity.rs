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

use anyhow::{Result, anyhow, bail};
use pms_config::{NetworkMode, SecretSettings, Settings};
use pms_wallet::Wallet;
use pms_wallet::node_key::{self, PASSPHRASE_FILE_ENV, PassphraseSource};
use std::path::Path;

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
        }
    }
}

/// Loads the node identity key from the process environment and `settings`.
pub fn load_node_identity(settings: &Settings) -> Result<(Wallet, NodeKeySource)> {
    load_node_identity_with(&settings.secrets, &settings.network.mode, &|k| {
        std::env::var(k).ok()
    })
}

/// [`load_node_identity`] with the environment seen through `lookup` (tests).
pub fn load_node_identity_with(
    secrets: &SecretSettings,
    mode: &NetworkMode,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(Wallet, NodeKeySource)> {
    if let Some(why) = secrets.config_violation(mode) {
        bail!(why);
    }
    let mainnet = mode.is_prod();
    let strict = secrets.strict_key_permissions || mainnet;

    let Some(enc_path) = secrets.encrypted_key_path() else {
        // Not mainnet (config_violation above): the plain-text key is allowed.
        let path = secrets.plain_key_path().ok_or_else(|| {
            anyhow!("no node key configured ([secrets].node_identity_key_path is empty)")
        })?;
        Wallet::check_key_file_permissions(path, strict)?;
        let wallet = Wallet::load_from_node_key_file(path)?;
        return Ok((
            wallet,
            NodeKeySource::PlainText {
                path: path.to_string(),
            },
        ));
    };

    if !Path::new(enc_path).exists() {
        bail!(
            "configured encrypted node key {enc_path} does not exist — refusing to \
             fall back to the plain-text key"
        );
    }
    if mainnet {
        if let Some(p) = plain_copies(secrets, enc_path)
            .into_iter()
            .find(|p| Path::new(p).exists())
        {
            bail!(
                "mainnet: a plain-text key file {p} exists next to the encrypted \
                 envelope — delete it (the envelope is the only copy the node may hold)"
            );
        }
    }
    Wallet::check_key_file_permissions(enc_path, strict)?;
    let pass = node_key::resolve_passphrase(lookup, strict)?.ok_or_else(|| {
        anyhow!("encrypted node key {enc_path} needs its passphrase: set {PASSPHRASE_FILE_ENV}")
    })?;
    if mainnet && pass.source == PassphraseSource::Env {
        bail!(
            "mainnet: the passphrase must come from a file ({PASSPHRASE_FILE_ENV}), \
             not from an environment variable visible in `docker inspect`"
        );
    }
    let wallet = node_key::unseal_wallet(enc_path, &pass.value)?;
    Ok((
        wallet,
        NodeKeySource::Envelope {
            path: enc_path.to_string(),
            passphrase: pass.source,
        },
    ))
}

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
