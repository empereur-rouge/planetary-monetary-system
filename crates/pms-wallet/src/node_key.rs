//! Loading the node identity (Coordinator) key from its encrypted envelope.
//!
//! The envelope format itself lives in [`crate::key_encryption`]. This module
//! answers the operational questions around it (B4b, `docs/KEY_CUSTODY.md` §7.1):
//!
//! * **Where does the passphrase come from?** Either a file named by
//!   [`PASSPHRASE_FILE_ENV`] (a Docker secret mounted read-only; the
//!   recommended path, because it survives restarts without leaving the value
//!   in `docker inspect` or `/proc/<pid>/environ`) or the legacy variable
//!   [`PASSPHRASE_ENV`]. Setting both is refused: the operator could not tell
//!   which one unlocked the key.
//! * **Which file format is this?** [`load_coordinator_key_file`] accepts both
//!   the encrypted envelope and the legacy 64-hex key, so offline tools
//!   (`treasury-sign`, `rotate-coordinator-key`) work on a sealed key without
//!   ever writing it in clear.
//!
//! Environment access goes through a `lookup` closure so the rules can be
//! tested without mutating the process environment.

use crate::Wallet;
use crate::key_encryption::EncryptedKeyFile;
use anyhow::{Result, anyhow, bail};
/// Re-exported so callers can build a [`Passphrase`] without depending on `zeroize`.
pub use zeroize::Zeroizing;

/// Legacy variable holding the passphrase itself.
pub const PASSPHRASE_ENV: &str = "PMS_COORDINATOR_KEY_PASSPHRASE";

/// Variable naming a file that holds the passphrase (Docker-secret style).
pub const PASSPHRASE_FILE_ENV: &str = "PMS_COORDINATOR_KEY_PASSPHRASE_FILE";

/// Variable naming the file that holds the PKCS#11 user PIN (B4d).
pub const PKCS11_PIN_FILE_ENV: &str = "PMS_PKCS11_PIN_FILE";

/// Minimum passphrase length accepted when **sealing** a key. Unsealing does
/// not enforce it, so an envelope made before this rule still opens.
pub const MIN_PASSPHRASE_LEN: usize = 12;

/// Where a resolved passphrase came from, for boot logs and policy checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassphraseSource {
    /// Read from the file at this path (named by [`PASSPHRASE_FILE_ENV`]).
    File(String),
    /// Read from [`PASSPHRASE_ENV`].
    Env,
    /// Typed at an interactive prompt (offline tools only).
    Prompt,
}

impl std::fmt::Display for PassphraseSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PassphraseSource::File(p) => write!(f, "file {p}"),
            PassphraseSource::Env => write!(f, "env {PASSPHRASE_ENV}"),
            PassphraseSource::Prompt => write!(f, "interactive prompt"),
        }
    }
}

/// A passphrase held in memory that is wiped when dropped.
pub struct Passphrase {
    /// The secret itself.
    pub value: Zeroizing<String>,
    /// Where it was read from.
    pub source: PassphraseSource,
}

/// Resolves the passphrase from the environment, as seen through `lookup`.
///
/// * `Ok(None)`: neither variable is set (an empty value counts as unset for
///   the file variable only).
/// * [`PASSPHRASE_FILE_ENV`]: the file must pass
///   [`Wallet::check_key_file_permissions`] (an error when `strict`), be valid
///   UTF-8, and be non-empty once its trailing line break is removed. Only
///   trailing `\n` / `\r` are stripped: other whitespace is part of the secret.
/// * [`PASSPHRASE_ENV`] set but empty is an error, as before B4b.
/// * Both set is an error.
pub fn resolve_passphrase(
    lookup: &dyn Fn(&str) -> Option<String>,
    strict: bool,
) -> Result<Option<Passphrase>> {
    let file = lookup(PASSPHRASE_FILE_ENV).filter(|p| !p.is_empty());
    let direct = lookup(PASSPHRASE_ENV);
    match (file, direct) {
        (Some(_), Some(_)) => bail!(
            "both {PASSPHRASE_FILE_ENV} and {PASSPHRASE_ENV} are set — keep only one \
             (the file is the recommended source)"
        ),
        (Some(path), None) => {
            let value = read_secret_file(&path, strict, "passphrase file")?;
            Ok(Some(Passphrase {
                value,
                source: PassphraseSource::File(path),
            }))
        }
        (None, Some(v)) => {
            if v.is_empty() {
                bail!("{PASSPHRASE_ENV} is set but empty");
            }
            Ok(Some(Passphrase {
                value: Zeroizing::new(v),
                source: PassphraseSource::Env,
            }))
        }
        (None, None) => Ok(None),
    }
}

/// Reads a one-line secret file (passphrase, PIN): permissions checked by
/// [`Wallet::check_key_file_permissions`] (an error when `strict`), valid
/// UTF-8, non-empty once the trailing line break is removed. Only trailing
/// `\n` / `\r` are stripped: other whitespace is part of the secret. `what`
/// names the file in errors.
pub fn read_secret_file(path: &str, strict: bool, what: &str) -> Result<Zeroizing<String>> {
    Wallet::check_key_file_permissions(path, strict)?;
    let raw = Zeroizing::new(std::fs::read(path).map_err(|e| anyhow!("read {what} {path}: {e}"))?);
    let text = std::str::from_utf8(&raw).map_err(|_| anyhow!("{what} {path} is not valid UTF-8"))?;
    let value = Zeroizing::new(text.trim_end_matches(['\n', '\r']).to_string());
    if value.is_empty() {
        bail!("{what} {path} is empty");
    }
    Ok(value)
}

/// Resolves the passphrase from the real process environment.
pub fn resolve_passphrase_from_env(strict: bool) -> Result<Option<Passphrase>> {
    resolve_passphrase(&|k| std::env::var(k).ok(), strict)
}

/// Opens the encrypted envelope at `path` with `passphrase`.
pub fn unseal_wallet(path: &str, passphrase: &str) -> Result<Wallet> {
    // `load_from_encrypted_file` zeroizes the String it is given.
    Wallet::load_from_encrypted_file(path, passphrase.to_string())
}

/// Parses `bytes` as an encrypted key envelope, `None` if it is not one.
fn parse_envelope(bytes: &[u8]) -> Option<EncryptedKeyFile> {
    serde_json::from_slice(bytes).ok()
}

/// Does `bytes` look like an encrypted key envelope?
pub fn is_envelope(bytes: &[u8]) -> bool {
    parse_envelope(bytes).is_some()
}

/// Loads a Coordinator key file in either format: the encrypted envelope
/// (passphrase resolved through `lookup`) or the legacy plain key accepted by
/// [`Wallet::load_from_node_key_file`]. For offline tools; the engine itself
/// applies the stricter boot policy of `pms_server::node_identity`.
pub fn load_coordinator_key_file(
    path: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Wallet> {
    let raw = Zeroizing::new(std::fs::read(path).map_err(|e| anyhow!("read {path}: {e}"))?);
    if let Some(env) = parse_envelope(&raw) {
        let pass = resolve_passphrase(lookup, false)?.ok_or_else(|| {
            anyhow!(
                "{path} is an encrypted envelope: set {PASSPHRASE_FILE_ENV} (or {PASSPHRASE_ENV})"
            )
        })?;
        return Wallet::from_encrypted_envelope(&env, pass.value.as_str().to_string());
    }
    Wallet::load_from_node_key_file(path)
}

/// [`load_coordinator_key_file`] with the real process environment.
pub fn load_coordinator_key_file_from_env(path: &str) -> Result<Wallet> {
    load_coordinator_key_file(path, &|k| std::env::var(k).ok())
}

/// Raw 32-byte private key of a software wallet, wiped on drop. Used by the
/// offline tools that must seal a key or derive from it.
pub fn private_key_bytes(wallet: &Wallet) -> Result<Zeroizing<[u8; 32]>> {
    use base64::Engine as _;
    let v = Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(&wallet.private_key_b64)
            .map_err(|e| anyhow!("decode private key: {e}"))?,
    );
    let arr: [u8; 32] = v
        .as_slice()
        .try_into()
        .map_err(|_| anyhow!("private key must be 32 bytes, got {}", v.len()))?;
    Ok(Zeroizing::new(arr))
}

/// Seals `wallet`'s private key into an envelope written at `out_path` (0600),
/// refusing a passphrase shorter than [`MIN_PASSPHRASE_LEN`], then **reopens**
/// it and checks it yields the same key: the envelope is often the only copy,
/// so `Ok` means it really opens with this passphrase. Same format as
/// [`crate::key_encryption::encrypt_key`].
pub fn seal_wallet_to_file(wallet: &Wallet, passphrase: &str, out_path: &str) -> Result<()> {
    let key = private_key_bytes(wallet)?;
    seal_bytes_to_file(
        &*key,
        crate::key_encryption::COORDINATOR_KEY_AAD,
        passphrase,
        out_path,
    )
}

/// Seals `plaintext` for the domain `aad` into a 0600 envelope at `path`,
/// refusing a passphrase shorter than [`MIN_PASSPHRASE_LEN`], then reopens it
/// and checks the bytes come back identical. Shared by the node key and the
/// node secrets.
pub fn seal_bytes_to_file(
    plaintext: &[u8],
    aad: &[u8],
    passphrase: &str,
    path: &str,
) -> Result<()> {
    if passphrase.chars().count() < MIN_PASSPHRASE_LEN {
        bail!("passphrase must be at least {MIN_PASSPHRASE_LEN} characters");
    }
    let mut pass = passphrase.to_string();
    let env = crate::key_encryption::seal_bytes(plaintext, aad, &mut pass)?;
    write_private_file(path, serde_json::to_string_pretty(&env)?.as_bytes())?;
    if open_bytes_from_file(path, aad, passphrase)?.as_slice() != plaintext {
        bail!("sealed envelope {path} does not reopen to the same content");
    }
    Ok(())
}

/// Opens the envelope at `path` for the domain `aad`.
pub fn open_bytes_from_file(
    path: &str,
    aad: &[u8],
    passphrase: &str,
) -> Result<Zeroizing<Vec<u8>>> {
    let raw = Zeroizing::new(std::fs::read(path).map_err(|e| anyhow!("read {path}: {e}"))?);
    let env = parse_envelope(&raw).ok_or_else(|| anyhow!("{path} is not an encrypted envelope"))?;
    let mut pass = passphrase.to_string();
    crate::key_encryption::open_bytes(&env, aad, &mut pass)
}

/// Writes `bytes` to `path` with mode 0600, created that way (no window where
/// the file is world-readable).
pub fn write_private_file(path: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| anyhow!("create {path}: {e}"))?;
    f.write_all(bytes)
        .map_err(|e| anyhow!("write {path}: {e}"))?;
    #[cfg(unix)]
    {
        // `mode` only applies on creation: tighten a pre-existing file too.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| anyhow!("chmod 600 {path}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SignerBackend;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn write(dir: &tempfile::TempDir, name: &str, body: &[u8], mode: u32) -> String {
        let p = dir.path().join(name);
        std::fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        p.to_str().unwrap().to_string()
    }

    #[test]
    fn passphrase_file_strips_only_the_trailing_line_break() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(&dir, "pass", b"  correct horse battery  \r\n", 0o600);
        let e = env(&[(PASSPHRASE_FILE_ENV, &p)]);
        let got = resolve_passphrase(&|k| e.get(k).cloned(), true)
            .unwrap()
            .unwrap();
        println!("resolved from {} → {:?}", got.source, got.value.as_str());
        assert_eq!(got.value.as_str(), "  correct horse battery  ");
        assert_eq!(got.source, PassphraseSource::File(p));
    }

    #[test]
    fn both_sources_set_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(&dir, "pass", b"0123456789abcdef", 0o600);
        let e = env(&[(PASSPHRASE_FILE_ENV, &p), (PASSPHRASE_ENV, "other")]);
        let err = resolve_passphrase(&|k| e.get(k).cloned(), false)
            .err()
            .unwrap()
            .to_string();
        println!("both set → {err}");
        assert!(err.contains("both"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn group_readable_passphrase_file_is_refused_when_strict() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(&dir, "pass", b"0123456789abcdef", 0o640);
        let e = env(&[(PASSPHRASE_FILE_ENV, &p)]);
        let strict = resolve_passphrase(&|k| e.get(k).cloned(), true);
        let lax = resolve_passphrase(&|k| e.get(k).cloned(), false);
        let err = strict.err().unwrap().to_string();
        println!("strict 0640 → {err}; lax 0640 → ok={}", lax.is_ok());
        assert!(err.contains("permissive mode 640"), "{err}");
        assert!(lax.unwrap().is_some());
    }

    #[test]
    fn empty_sources_are_errors_and_absent_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let empty = write(&dir, "pass", b"\n", 0o600);
        let e1 = env(&[(PASSPHRASE_FILE_ENV, &empty)]);
        let e2 = env(&[(PASSPHRASE_ENV, "")]);
        let e3 = env(&[]);
        let r1 = resolve_passphrase(&|k| e1.get(k).cloned(), true)
            .err()
            .unwrap();
        let r2 = resolve_passphrase(&|k| e2.get(k).cloned(), true)
            .err()
            .unwrap();
        let r3 = resolve_passphrase(&|k| e3.get(k).cloned(), true).unwrap();
        println!(
            "empty file → {r1}; empty env → {r2}; none → {}",
            r3.is_none()
        );
        assert!(r1.to_string().contains("is empty"));
        assert!(r2.to_string().contains("set but empty"));
        assert!(r3.is_none());
    }

    #[test]
    fn sealed_key_round_trips_through_both_loaders() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = Wallet::generate();
        let pass_path = write(&dir, "pass", b"a long enough passphrase\n", 0o600);
        let e = env(&[(PASSPHRASE_FILE_ENV, &pass_path)]);
        let lookup = |k: &str| e.get(k).cloned();
        let pass = resolve_passphrase(&lookup, true).unwrap().unwrap();
        let out = dir.path().join("node.key.enc");
        let out = out.to_str().unwrap();
        seal_wallet_to_file(&wallet, &pass.value, out).unwrap();

        let raw = std::fs::read(out).unwrap();
        let text = String::from_utf8(raw.clone()).unwrap();
        let priv_hex = hex::encode(*private_key_bytes(&wallet).unwrap());
        println!(
            "envelope: {} bytes, is_envelope={}",
            raw.len(),
            is_envelope(&raw)
        );
        assert!(is_envelope(&raw));
        assert!(
            !text.contains(&priv_hex),
            "envelope must not contain the key in clear"
        );
        assert!(!text.contains(&wallet.private_key_b64));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(out).unwrap().permissions().mode() & 0o777;
            println!("envelope mode = {mode:o}");
            assert_eq!(mode, 0o600);
        }

        let a = unseal_wallet(out, &pass.value).unwrap();
        let b = load_coordinator_key_file(out, &lookup).unwrap();
        println!("unsealed pk = {}…", &a.encoded_public_key()[..20]);
        assert_eq!(a.encoded_public_key(), wallet.encoded_public_key());
        assert_eq!(b.encoded_public_key(), wallet.encoded_public_key());
        assert_eq!(a.x25519_pub_hex(), wallet.x25519_pub_hex());

        // Legacy hex file still loads through the same entry point.
        let hex_path = write(&dir, "node.key", priv_hex.as_bytes(), 0o600);
        let c = load_coordinator_key_file(&hex_path, &|_| None).unwrap();
        assert_eq!(c.encoded_public_key(), wallet.encoded_public_key());

        // An envelope without any passphrase source is a clear error.
        let err = load_coordinator_key_file(out, &|_| None)
            .err()
            .unwrap()
            .to_string();
        println!("envelope without passphrase → {err}");
        assert!(err.contains(PASSPHRASE_FILE_ENV), "{err}");
    }

    #[test]
    fn short_passphrase_cannot_seal() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = Wallet::generate();
        let out = dir.path().join("k.enc");
        let err = seal_wallet_to_file(&wallet, "short", out.to_str().unwrap())
            .err()
            .unwrap()
            .to_string();
        println!("short passphrase → {err}");
        assert!(err.contains("at least 12"), "{err}");
        assert!(!out.exists(), "nothing written on refusal");
    }

    #[test]
    fn wrong_passphrase_is_reported_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = Wallet::generate();
        let out = dir.path().join("k.enc");
        let out = out.to_str().unwrap();
        seal_wallet_to_file(&wallet, "the right passphrase", out).unwrap();
        let err = unseal_wallet(out, "the wrong passphrase")
            .err()
            .unwrap()
            .to_string();
        println!("wrong passphrase → {err}");
        assert!(err.contains("wrong passphrase"), "{err}");
    }
}
