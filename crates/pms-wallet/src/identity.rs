//! Node identity without access to the raw signing key (B4c,
//! `docs/KEY_CUSTODY.md` §7.2–§7.3).
//!
//! Before B4c the node identity was a [`Wallet`]: whoever held it held the
//! raw secp256k1 key, and two other secrets were *derived from that key* —
//! the X25519 decryption key (`HKDF(priv, "pms/x25519-sk/v1")`) and the seeds
//! of the 2..256 coordinator fee shards (`HKDF(salt, priv, "pms/coord-shard/v1/" ‖ i)`).
//! A hardware signer cannot run HKDF on its secret, so the key could never
//! leave software.
//!
//! This module splits the three:
//!
//! * [`BlockSigner`] — "sign this message", nothing else. [`SoftwareSigner`]
//!   keeps a parsed k256 key in memory; a PKCS#11 backend (B4d) keeps it in a
//!   token. A [`Wallet`] is a `BlockSigner` too (shard keys, tests).
//! * [`NodeSecrets`] — the X25519 secret and the 256 shard seeds, sealed in
//!   their own envelope (`pms/node-secrets/v1`) and **bound to the public key
//!   of the signer** they belong to. [`NodeSecrets::derive_v1`] computes them
//!   with the v1 derivations from an existing key, so the published X25519 key
//!   and every shard address stay the same.
//! * [`NodeIdentity`] — what the server holds: a signer plus its secrets. It
//!   never contains the raw signing key outside the signer, and refuses
//!   secrets bound to another key.

use crate::node_key::{self, Zeroizing};
use crate::shard_derivation::{shard_seeds_v1, shard_wallet_from_seed};
use crate::types::{SignError, SignerBackend};
use crate::{Wallet, make_address, x25519_secret_v1};
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use k256::ecdsa::{Signature, SigningKey, signature::Signer};
use std::sync::Arc;
use x25519_dalek::{PublicKey as XPublic, StaticSecret};

/// Signs messages with the node's secp256k1 key without exposing it.
///
/// Contract shared by every backend: the signature is ECDSA secp256k1 over
/// `SHA-256(message bytes)`, **low-S**, DER-encoded, then base64 — exactly
/// what [`SignerBackend::sign`] produces for a [`Wallet`], so consensus
/// verification (`verify_block_signature`) cannot tell backends apart.
///
/// `sign` is synchronous and called from async tasks (block forging, P2P
/// handshake): a backend must answer in the time of a software signature or
/// run its device I/O off the async runtime itself.
pub trait BlockSigner: Send + Sync {
    /// Uncompressed SEC1 public key, hex (`04…`, 130 chars).
    fn public_key_hex(&self) -> &str;
    /// Signs `message` (see the trait contract).
    fn sign(&self, message: &str) -> Result<String, SignError>;
    /// Short backend name for logs (`software`, `pkcs11`).
    fn backend_name(&self) -> &'static str;
}

impl BlockSigner for Wallet {
    fn public_key_hex(&self) -> &str {
        &self.public_key_hex
    }
    fn sign(&self, message: &str) -> Result<String, SignError> {
        SignerBackend::sign(self, message)
    }
    fn backend_name(&self) -> &'static str {
        "software"
    }
}

impl<T: BlockSigner + ?Sized> BlockSigner for Arc<T> {
    fn public_key_hex(&self) -> &str {
        (**self).public_key_hex()
    }
    fn sign(&self, message: &str) -> Result<String, SignError> {
        (**self).sign(message)
    }
    fn backend_name(&self) -> &'static str {
        (**self).backend_name()
    }
}

/// In-memory k256 key, parsed once. Unlike a [`Wallet`] it has no public
/// field holding the key: it is reachable only through [`BlockSigner`].
/// Signatures are identical to the wallet's (RFC 6979, deterministic).
pub struct SoftwareSigner {
    key: SigningKey,
    public_key_hex: String,
}

impl SoftwareSigner {
    /// Takes the wallet's key; the wallet is consumed.
    pub fn new(wallet: Wallet) -> Result<Self> {
        let bytes = node_key::private_key_bytes(&wallet)?;
        let key = SigningKey::from_slice(&*bytes).map_err(|e| anyhow!("signing key: {e}"))?;
        Ok(Self {
            key,
            public_key_hex: wallet.public_key_hex.clone(),
        })
    }
}

impl BlockSigner for SoftwareSigner {
    fn public_key_hex(&self) -> &str {
        &self.public_key_hex
    }
    fn sign(&self, message: &str) -> Result<String, SignError> {
        let sig: Signature = self.key.sign(message.as_bytes());
        Ok(base64::engine::general_purpose::STANDARD.encode(sig.to_der()))
    }
    fn backend_name(&self) -> &'static str {
        "software"
    }
}

/// AEAD domain of the node-secrets envelope — distinct from the node key's
/// (`pms/coordinator-key/v1`), so one envelope never opens as the other.
pub const NODE_SECRETS_AAD: &[u8] = b"pms/node-secrets/v1";

/// Number of shard seeds a node-secrets file carries: the maximum
/// `[fees].coord_shard_count`, so raising the shard count later needs no
/// new export.
pub const NODE_SECRETS_SHARDS: usize = 256;

const NODE_SECRETS_VERSION: u8 = 1;
const PUBKEY_LEN: usize = 65;

/// Where a node's secrets came from — logged at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretsOrigin {
    /// Derived from the software signing key with the v1 derivations.
    DerivedV1,
    /// Read from a node-secrets envelope at this path.
    File(String),
    /// Freshly generated for a key created inside a token.
    Generated,
}

impl std::fmt::Display for SecretsOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecretsOrigin::DerivedV1 => write!(f, "derived from the signing key (v1)"),
            SecretsOrigin::File(p) => write!(f, "file {p}"),
            SecretsOrigin::Generated => write!(f, "freshly generated"),
        }
    }
}

/// The secrets the node needs besides its signing key, bound to that key.
pub struct NodeSecrets {
    signer_pk: [u8; PUBKEY_LEN],
    x25519_sk: Zeroizing<[u8; 32]>,
    shard_seeds: Vec<Zeroizing<[u8; 32]>>,
    origin: SecretsOrigin,
}

impl NodeSecrets {
    /// Computes the secrets from a software key with the **v1 derivations**
    /// used since v0.7.4: same X25519 key, same shard addresses.
    pub fn derive_v1(wallet: &Wallet) -> Result<Self> {
        let master = node_key::private_key_bytes(wallet)?;
        let x25519_sk = Zeroizing::new(
            x25519_secret_v1(&*master).ok_or_else(|| anyhow!("x25519 derivation failed"))?,
        );
        let shard_seeds = shard_seeds_v1(&*master, NODE_SECRETS_SHARDS as u32)
            .map_err(anyhow::Error::msg)?
            .into_iter()
            .map(Zeroizing::new)
            .collect();
        Ok(Self {
            signer_pk: pubkey_bytes(&wallet.public_key_hex)?,
            x25519_sk,
            shard_seeds,
            origin: SecretsOrigin::DerivedV1,
        })
    }

    /// **Fresh** random secrets bound to `signer_pk_hex`, for a key generated
    /// inside a token (B4d): no raw key exists to run the v1 derivations, so
    /// the X25519 key and the shard addresses are new. Randomness from the OS.
    pub fn generate(signer_pk_hex: &str) -> Result<Self> {
        use rand::RngCore;
        let mut rng = rand::rng();
        let mut x25519_sk = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(&mut *x25519_sk);
        let shard_seeds = (0..NODE_SECRETS_SHARDS)
            .map(|_| {
                let mut s = Zeroizing::new([0u8; 32]);
                rng.fill_bytes(&mut *s);
                s
            })
            .collect();
        Ok(Self {
            signer_pk: pubkey_bytes(signer_pk_hex)?,
            x25519_sk,
            shard_seeds,
            origin: SecretsOrigin::Generated,
        })
    }

    /// Hex public key of the X25519 secret — what clients encrypt to.
    pub fn x25519_pub_hex(&self) -> String {
        let sk = StaticSecret::from(*self.x25519_sk);
        hex::encode(XPublic::from(&sk).as_bytes())
    }

    /// Where these secrets came from.
    pub fn origin(&self) -> &SecretsOrigin {
        &self.origin
    }

    /// The first `count` coordinator fee shards (`count ≤ 256`).
    pub fn coord_shards(&self, count: u32) -> Result<Vec<Wallet>> {
        let count = count as usize;
        if count > self.shard_seeds.len() {
            bail!(
                "coord_shard_count={count} exceeds the {} shard seeds in the node secrets",
                self.shard_seeds.len()
            );
        }
        self.shard_seeds[..count]
            .iter()
            .map(|s| shard_wallet_from_seed(s).map_err(anyhow::Error::msg))
            .collect()
    }

    /// Plaintext layout v1: `version (1) ‖ signer pk (65, SEC1 uncompressed) ‖
    /// x25519_sk (32) ‖ n (u16 BE) ‖ n × seed (32)`.
    fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(
            1 + PUBKEY_LEN + 34 + 32 * self.shard_seeds.len(),
        ));
        out.push(NODE_SECRETS_VERSION);
        out.extend_from_slice(&self.signer_pk);
        out.extend_from_slice(&*self.x25519_sk);
        out.extend_from_slice(&(self.shard_seeds.len() as u16).to_be_bytes());
        for seed in &self.shard_seeds {
            out.extend_from_slice(&**seed);
        }
        out
    }

    fn from_bytes(b: &[u8], origin: SecretsOrigin) -> Result<Self> {
        const HEAD: usize = 1 + PUBKEY_LEN + 32 + 2;
        if b.len() < HEAD || b[0] != NODE_SECRETS_VERSION {
            bail!("node secrets: unsupported layout");
        }
        let n = u16::from_be_bytes([b[HEAD - 2], b[HEAD - 1]]) as usize;
        if n == 0 || b.len() != HEAD + 32 * n {
            bail!("node secrets: length does not match {n} shard seeds");
        }
        let mut signer_pk = [0u8; PUBKEY_LEN];
        signer_pk.copy_from_slice(&b[1..1 + PUBKEY_LEN]);
        let mut x25519_sk = Zeroizing::new([0u8; 32]);
        x25519_sk.copy_from_slice(&b[1 + PUBKEY_LEN..1 + PUBKEY_LEN + 32]);
        let shard_seeds = b[HEAD..]
            .chunks_exact(32)
            .map(|c| {
                let mut s = Zeroizing::new([0u8; 32]);
                s.copy_from_slice(c);
                s
            })
            .collect();
        Ok(Self {
            signer_pk,
            x25519_sk,
            shard_seeds,
            origin,
        })
    }

    /// Seals the secrets at `path` (0600) with `passphrase` (≥ 12 chars); the
    /// file is reopened and compared before returning `Ok`.
    pub fn seal_to_file(&self, passphrase: &str, path: &str) -> Result<()> {
        node_key::seal_bytes_to_file(&self.to_bytes(), NODE_SECRETS_AAD, passphrase, path)
    }

    /// Opens a node-secrets envelope.
    pub fn unseal_from_file(path: &str, passphrase: &str) -> Result<Self> {
        let plain = node_key::open_bytes_from_file(path, NODE_SECRETS_AAD, passphrase)?;
        Self::from_bytes(&plain, SecretsOrigin::File(path.to_string()))
    }
}

pub(crate) fn pubkey_bytes(hex_pk: &str) -> Result<[u8; PUBKEY_LEN]> {
    hex::decode(hex_pk)
        .ok()
        .and_then(|v| <[u8; PUBKEY_LEN]>::try_from(v.as_slice()).ok())
        .ok_or_else(|| anyhow!("signer public key must be 65-byte uncompressed SEC1 hex"))
}

/// What the server holds as its identity: a signer and its secrets.
///
/// Mirrors the read API the server used on [`Wallet`] (`encoded_public_key`,
/// `get_address`, `x25519_pub_hex`, `sign`), so call sites are unchanged;
/// there is no accessor to a raw signing key.
pub struct NodeIdentity {
    signer: Arc<dyn BlockSigner>,
    x25519_pub_hex: String,
    secrets: NodeSecrets,
}

impl NodeIdentity {
    /// Identity from a signer and its secrets. Refuses secrets bound to
    /// another key: they would decrypt with the wrong X25519 key and pay
    /// fees to someone else's shards.
    pub fn new(signer: Arc<dyn BlockSigner>, secrets: NodeSecrets) -> Result<Self> {
        if !hex::encode(secrets.signer_pk).eq_ignore_ascii_case(signer.public_key_hex()) {
            bail!(
                "node secrets ({}) belong to key {}…, not to the signer {}…",
                secrets.origin,
                &hex::encode(secrets.signer_pk)[..20],
                &signer.public_key_hex()[..20.min(signer.public_key_hex().len())]
            );
        }
        Ok(Self {
            x25519_pub_hex: secrets.x25519_pub_hex(),
            signer,
            secrets,
        })
    }

    /// Software identity whose secrets come from `secrets` (file or v1).
    pub fn software_with(wallet: Wallet, secrets: NodeSecrets) -> Result<Self> {
        Self::new(Arc::new(SoftwareSigner::new(wallet)?), secrets)
    }

    /// Software identity with the v1 derivations — identical to the pre-B4c
    /// behaviour (same X25519 key, same shard addresses).
    pub fn software(wallet: Wallet) -> Result<Self> {
        let secrets = NodeSecrets::derive_v1(&wallet)?;
        Self::software_with(wallet, secrets)
    }

    /// Signer backend name (`software`, `pkcs11`).
    pub fn backend_name(&self) -> &'static str {
        self.signer.backend_name()
    }

    /// Where the node secrets came from.
    pub fn secrets_origin(&self) -> &SecretsOrigin {
        self.secrets.origin()
    }

    /// Uncompressed SEC1 public key hex of the signer.
    pub fn public_key_hex(&self) -> &str {
        self.signer.public_key_hex()
    }

    /// Public key hex (same as [`SignerBackend::encoded_public_key`] on a wallet).
    pub fn encoded_public_key(&self) -> String {
        self.public_key_hex().to_string()
    }

    /// X25519 public key hex.
    pub fn x25519_pub_hex(&self) -> &str {
        &self.x25519_pub_hex
    }

    /// X25519 secret key hex, for decrypting payloads addressed to the node.
    /// Wiped when dropped.
    pub fn x25519_secret_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(*self.secrets.x25519_sk))
    }

    /// Bech32m address (`hash20(secp pub) ‖ x25519 pub`).
    pub fn get_address(&self, hrp: &str) -> String {
        make_address(hrp, self.public_key_hex(), &self.x25519_pub_hex)
    }

    /// Signs through the backend (see [`BlockSigner`]).
    pub fn sign(&self, message: &str) -> Result<String, SignError> {
        self.signer.sign(message)
    }

    /// The first `count` coordinator fee shards, from the node secrets — not
    /// from the signing key.
    pub fn coord_shards(&self, count: u32) -> Result<Vec<Wallet>> {
        self.secrets.coord_shards(count)
    }
}

impl BlockSigner for NodeIdentity {
    fn public_key_hex(&self) -> &str {
        NodeIdentity::public_key_hex(self)
    }
    fn sign(&self, message: &str) -> Result<String, SignError> {
        NodeIdentity::sign(self, message)
    }
    fn backend_name(&self) -> &'static str {
        NodeIdentity::backend_name(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shard_derivation::{derive_coord_shard_set, derive_coord_shard_wallet};

    #[test]
    fn software_identity_keeps_every_published_key_and_address() {
        let w = Wallet::from_seed(&[0x42u8; 32], None).unwrap();
        let id = NodeIdentity::software(w.clone()).unwrap();
        println!(
            "pk={}… x25519={} addr={} secrets={}",
            &id.public_key_hex()[..20],
            id.x25519_pub_hex(),
            id.get_address("8e"),
            id.secrets_origin()
        );
        assert_eq!(id.encoded_public_key(), w.encoded_public_key());
        assert_eq!(id.x25519_pub_hex(), w.x25519_pub_hex());
        assert_eq!(Some(id.x25519_secret_hex().to_string()), w.x25519_sk_hex());
        assert_eq!(id.get_address("8e"), w.get_address("8e"));
        assert_eq!(id.secrets_origin(), &SecretsOrigin::DerivedV1);
        let legacy = derive_coord_shard_set(&w, 32).unwrap();
        let now = id.coord_shards(32).unwrap();
        for (i, (a, b)) in legacy.iter().zip(&now).enumerate() {
            assert_eq!(a.get_address("8e"), b.get_address("8e"), "shard {i}");
        }
        println!(
            "32 shard addresses identical to the v1 derivation; shard0={}",
            now[0].get_address("8e")
        );
        assert!(id.coord_shards(257).is_err());
    }

    #[test]
    fn software_signer_signs_exactly_like_the_wallet() {
        let w = Wallet::generate();
        let signer = SoftwareSigner::new(w.clone()).unwrap();
        let msg = "canonical block message";
        let a = BlockSigner::sign(&signer, msg).unwrap();
        let b = SignerBackend::sign(&w, msg).unwrap();
        println!("software signer sig={}… wallet sig={}…", &a[..16], &b[..16]);
        assert_eq!(a, b, "RFC 6979: same key, same message, same signature");
        assert!(w.verify(msg, &a).unwrap());
        assert!(!w.verify("another message", &a).unwrap());
        assert_eq!(signer.public_key_hex(), w.public_key_hex);
    }

    #[test]
    fn node_secrets_round_trip_and_stay_in_their_domain() {
        let dir = tempfile::tempdir().unwrap();
        let w = Wallet::generate();
        let secrets = NodeSecrets::derive_v1(&w).unwrap();
        let path = dir.path().join("node-secrets.enc");
        let path = path.to_str().unwrap();
        secrets
            .seal_to_file("node secrets passphrase", path)
            .unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        println!("node secrets envelope: {} bytes", text.len());
        assert!(!text.contains(&w.x25519_sk_hex().unwrap()));

        let back = NodeSecrets::unseal_from_file(path, "node secrets passphrase").unwrap();
        assert_eq!(back.origin(), &SecretsOrigin::File(path.to_string()));
        let id = NodeIdentity::software_with(w.clone(), back).unwrap();
        assert_eq!(id.x25519_pub_hex(), w.x25519_pub_hex());
        assert_eq!(
            id.coord_shards(256).unwrap()[255].get_address("8e"),
            derive_coord_shard_wallet(&w, 255)
                .unwrap()
                .get_address("8e")
        );

        // The node-key loader refuses this envelope (other AEAD domain).
        let err = node_key::unseal_wallet(path, "node secrets passphrase")
            .err()
            .unwrap()
            .to_string();
        println!("node secrets opened as a node key → {err}");
        assert!(
            err.contains("wrong passphrase or corrupt envelope"),
            "{err}"
        );
        // …and the reverse.
        let key = dir.path().join("node.key.enc");
        let key = key.to_str().unwrap();
        node_key::seal_wallet_to_file(&w, "node secrets passphrase", key).unwrap();
        let err = NodeSecrets::unseal_from_file(key, "node secrets passphrase")
            .err()
            .unwrap()
            .to_string();
        println!("node key opened as node secrets → {err}");
        assert!(
            err.contains("wrong passphrase or corrupt envelope"),
            "{err}"
        );
    }

    #[test]
    fn node_secrets_of_another_key_are_refused() {
        let mine = Wallet::generate();
        let theirs = NodeSecrets::derive_v1(&Wallet::generate()).unwrap();
        let err = NodeIdentity::software_with(mine, theirs)
            .err()
            .unwrap()
            .to_string();
        println!("someone else's secrets → {err}");
        assert!(err.contains("not to the signer"), "{err}");
    }

    #[test]
    fn truncated_node_secrets_are_refused() {
        let w = Wallet::generate();
        let s = NodeSecrets::derive_v1(&w).unwrap();
        let bytes = s.to_bytes();
        let err = NodeSecrets::from_bytes(&bytes[..bytes.len() - 1], SecretsOrigin::DerivedV1)
            .err()
            .unwrap()
            .to_string();
        println!("truncated → {err}");
        assert!(err.contains("length does not match"), "{err}");
    }
}
