//! PKCS#11 signer backend (B4d, `docs/KEY_CUSTODY.md` §3, §7.3) — feature
//! `pkcs11`.
//!
//! The node's secp256k1 key lives in a PKCS#11 token (SoftHSM2 in tests; a
//! network HSM such as CloudHSM or Luna, or a YubiHSM 2 for low volumes, in
//! production). The process never holds the private key: it holds a logged-in
//! session and a handle.
//!
//! Signing follows the [`BlockSigner`] contract exactly:
//!
//! 1. `SHA-256(message)` is computed **locally** — the mechanism used is plain
//!    `CKM_ECDSA` on the digest. `CKM_ECDSA_SHA256` is not universal (SoftHSM
//!    2.6.1 does not offer it).
//! 2. The token returns raw `r ‖ s` (64 bytes); the signature is normalised to
//!    **low-S** (a token has no reason to produce it), verified against the
//!    public key **on the digest the token signed** — a faulty device never
//!    emits an invalid signature — then DER-encoded and base64'd.
//!
//! At [`Pkcs11Signer::open`] the curve is checked to be secp256k1 and a
//! self-test signature must verify, so a misconfigured token fails at boot,
//! not on the first block. If the token drops the session (network HSM
//! restart, logout), the next signature reopens and logs in again once.
//!
//! `cryptoki`'s `Session` is `Send` but not `Sync`: one session behind a mutex
//! serialises signatures, ~680 sig/s measured on SoftHSM2. A network HSM adds
//! a round trip per signature and blocks a runtime worker for its duration:
//! measure before mainnet use (`scripts/test-pkcs11.sh`,
//! `signing_throughput_on_this_token`); a session pool is the next step there.

use crate::identity::{BlockSigner, NodeSecrets};
use crate::types::SignError;
use crate::{Wallet, node_key};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::error::RvError;
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, KeyType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use k256::ecdsa::signature::hazmat::PrehashVerifier;
use k256::ecdsa::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use zeroize::Zeroize;

/// DER encoding of the secp256k1 OID (1.3.132.0.10), the `CKA_EC_PARAMS` of
/// every key this backend accepts.
pub const SECP256K1_EC_PARAMS: [u8; 7] = [0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x0a];

/// Message signed and verified once when a signer opens.
const SELF_TEST_MESSAGE: &str = "pms/pkcs11-self-test/v1";

/// Where the key is: module, token, key label, and the user PIN.
pub struct Pkcs11Config {
    /// Path of the PKCS#11 module (`.so`), e.g. `/usr/lib/softhsm/libsofthsm2.so`.
    pub module_path: String,
    /// `CKA_LABEL` of the token (trailing blanks of the token info ignored).
    pub token_label: String,
    /// `CKA_LABEL` shared by the private and the public key objects.
    pub key_label: String,
    /// User PIN, wiped when dropped.
    pub pin: node_key::Zeroizing<String>,
}

impl Pkcs11Config {
    /// Reads the PIN from `pin_file` with the rules of every secret file
    /// ([`node_key::read_secret_file`]).
    pub fn with_pin_file(
        module_path: &str,
        token_label: &str,
        key_label: &str,
        pin_file: &str,
        strict: bool,
    ) -> Result<Self> {
        Ok(Self {
            module_path: module_path.to_string(),
            token_label: token_label.to_string(),
            key_label: key_label.to_string(),
            pin: node_key::read_secret_file(pin_file, strict, "PKCS#11 PIN file")?,
        })
    }
}

/// A logged-in user session on the token named by `cfg` (a session of this
/// process already logged in counts: PKCS#11 login state is per application).
#[doc(hidden)]
pub fn open_session(cfg: &Pkcs11Config) -> Result<Session> {
    let ctx = Pkcs11::new(&cfg.module_path)
        .with_context(|| format!("load PKCS#11 module {}", cfg.module_path))?;
    match ctx.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK)) {
        Ok(()) | Err(cryptoki::error::Error::Pkcs11(RvError::CryptokiAlreadyInitialized, _)) => {}
        Err(e) => return Err(anyhow!("C_Initialize: {e}")),
    }
    let slot = ctx
        .get_slots_with_token()
        .context("list PKCS#11 slots")?
        .into_iter()
        .find(|s| {
            ctx.get_token_info(*s)
                .map(|t| t.label().trim_end() == cfg.token_label)
                .unwrap_or(false)
        })
        .ok_or_else(|| anyhow!("no PKCS#11 token labelled {:?}", cfg.token_label))?;
    let session = ctx.open_rw_session(slot).context("open PKCS#11 session")?;
    let pin = AuthPin::from(cfg.pin.as_str().to_string());
    match session.login(UserType::User, Some(&pin)) {
        Ok(()) | Err(cryptoki::error::Error::Pkcs11(RvError::UserAlreadyLoggedIn, _)) => {}
        Err(e) => bail!("PKCS#11 login refused: {e}"),
    }
    Ok(session)
}

/// The single EC object of `class` labelled `key_label`.
#[doc(hidden)]
pub fn find_key(session: &Session, class: ObjectClass, key_label: &str) -> Result<ObjectHandle> {
    let found = session.find_objects(&[
        Attribute::Class(class),
        Attribute::KeyType(KeyType::EC),
        Attribute::Label(key_label.as_bytes().to_vec()),
    ])?;
    match found.as_slice() {
        [one] => Ok(*one),
        [] => bail!("no EC {class} labelled {key_label:?} in the token"),
        many => bail!(
            "{} EC {class} objects labelled {key_label:?}: ambiguous",
            many.len()
        ),
    }
}

/// Uncompressed SEC1 point from a `CKA_EC_POINT` value: the standard DER
/// OCTET STRING (`04 41 ‖ point`) or, as some modules return it, the raw point.
fn ec_point(value: &[u8]) -> Result<&[u8]> {
    let point = match value {
        [0x04, 0x41, rest @ ..] if rest.len() == 65 => rest,
        raw => raw,
    };
    if point.len() != 65 || point[0] != 0x04 {
        bail!("unsupported CKA_EC_POINT encoding ({} bytes)", value.len());
    }
    Ok(point)
}

/// The token's public key (checked to be on secp256k1) and its hex encoding.
fn public_key(session: &Session, handle: ObjectHandle) -> Result<(VerifyingKey, String)> {
    let attrs =
        session.get_attributes(handle, &[AttributeType::EcParams, AttributeType::EcPoint])?;
    let mut params = None;
    let mut point = None;
    for a in attrs {
        match a {
            Attribute::EcParams(p) => params = Some(p),
            Attribute::EcPoint(p) => point = Some(p),
            _ => {}
        }
    }
    if params.as_deref() != Some(&SECP256K1_EC_PARAMS[..]) {
        bail!("token key is not on secp256k1 (CKA_EC_PARAMS {params:02x?})");
    }
    let point = point.ok_or_else(|| anyhow!("token key has no CKA_EC_POINT"))?;
    let point = ec_point(&point)?;
    let vk = VerifyingKey::from_sec1_bytes(point).map_err(|e| anyhow!("token public key: {e}"))?;
    Ok((vk, hex::encode(point)))
}

/// Is this a session-level failure a fresh session and login can cure? A
/// logout or a token restart also invalidates the private key's handle
/// (`CKR_OBJECT_HANDLE_INVALID` / `CKR_KEY_HANDLE_INVALID`): the reopen finds
/// the key again by label, and fails clearly if it is really gone.
fn session_lost(e: &cryptoki::error::Error) -> bool {
    matches!(
        e,
        cryptoki::error::Error::Pkcs11(
            RvError::SessionHandleInvalid
                | RvError::SessionClosed
                | RvError::UserNotLoggedIn
                | RvError::DeviceRemoved
                | RvError::TokenNotPresent
                | RvError::ObjectHandleInvalid
                | RvError::KeyHandleInvalid,
            _
        )
    )
}

struct LiveSession {
    session: Session,
    key: ObjectHandle,
}

impl LiveSession {
    fn open(cfg: &Pkcs11Config) -> Result<Self> {
        let session = open_session(cfg)?;
        let key = find_key(&session, ObjectClass::PRIVATE_KEY, &cfg.key_label)?;
        Ok(Self { session, key })
    }
}

/// Signs through a PKCS#11 token (see the module docs).
pub struct Pkcs11Signer {
    cfg: Pkcs11Config,
    live: Mutex<LiveSession>,
    verifying_key: VerifyingKey,
    public_key_hex: String,
}

impl Pkcs11Signer {
    /// Opens the token, finds the key pair labelled `cfg.key_label`, checks
    /// the curve and runs a self-test signature. Keeps `cfg` (PIN included,
    /// wiped on drop) to reopen a dropped session.
    pub fn open(cfg: Pkcs11Config) -> Result<Self> {
        let live = LiveSession::open(&cfg)?;
        let public = find_key(&live.session, ObjectClass::PUBLIC_KEY, &cfg.key_label)?;
        let (verifying_key, public_key_hex) = public_key(&live.session, public)?;
        let signer = Self {
            cfg,
            live: Mutex::new(live),
            verifying_key,
            public_key_hex,
        };
        signer
            .sign(SELF_TEST_MESSAGE)
            .map_err(|e| anyhow!("PKCS#11 self-test signature failed: {e}"))?;
        Ok(signer)
    }

    /// `C_Sign(CKM_ECDSA)` on `digest`, reopening the session once if the
    /// token dropped it.
    fn sign_digest(&self, digest: &[u8]) -> Result<Vec<u8>, SignError> {
        let mut live = self
            .live
            .lock()
            .map_err(|_| SignError::Backend("PKCS#11 session lock poisoned".into()))?;
        match live.session.sign(&Mechanism::Ecdsa, live.key, digest) {
            Ok(raw) => Ok(raw),
            Err(e) if session_lost(&e) => {
                tracing::warn!(target = "pms_pkcs11", error = %e, "PKCS#11 session lost — reopening");
                *live = LiveSession::open(&self.cfg)
                    .map_err(|e| SignError::Backend(format!("reopen PKCS#11 session: {e}")))?;
                live.session
                    .sign(&Mechanism::Ecdsa, live.key, digest)
                    .map_err(|e| SignError::Backend(format!("C_Sign after reopen: {e}")))
            }
            Err(e) => Err(SignError::Backend(format!("C_Sign: {e}"))),
        }
    }
}

impl BlockSigner for Pkcs11Signer {
    fn public_key_hex(&self) -> &str {
        &self.public_key_hex
    }

    fn sign(&self, message: &str) -> Result<String, SignError> {
        let digest = Sha256::digest(message.as_bytes());
        let raw = self.sign_digest(&digest)?;
        let sig = Signature::from_slice(&raw).map_err(|e| {
            SignError::Backend(format!("token signature ({} bytes): {e}", raw.len()))
        })?;
        let sig = sig.normalize_s().unwrap_or(sig);
        self.verifying_key
            .verify_prehash(&digest, &sig)
            .map_err(|_| SignError::Backend("token signature does not verify".into()))?;
        Ok(base64::engine::general_purpose::STANDARD.encode(sig.to_der()))
    }

    fn backend_name(&self) -> &'static str {
        "pkcs11"
    }
}

/// The custody flags of a key pair, shared by import and generation: token
/// objects, private key sensitive, non-extractable, sign-only. `C_GenerateKeyPair`
/// takes them as they are — the mechanism sets `CKA_CLASS` / `CKA_KEY_TYPE`
/// and the private key takes its curve from the public template (giving them
/// again is refused: `CKR_ATTRIBUTE_READ_ONLY` on SoftHSM2).
fn key_pair_templates(label: &str, id: &[u8]) -> (Vec<Attribute>, Vec<Attribute>) {
    let named = |mut v: Vec<Attribute>| {
        v.extend([
            Attribute::Token(true),
            Attribute::Label(label.as_bytes().to_vec()),
            Attribute::Id(id.to_vec()),
        ]);
        v
    };
    let public = named(vec![
        Attribute::Verify(true),
        Attribute::EcParams(SECP256K1_EC_PARAMS.to_vec()),
    ]);
    let private = named(vec![
        Attribute::Private(true),
        Attribute::Sensitive(true),
        Attribute::Extractable(false),
        Attribute::Sign(true),
    ]);
    (public, private)
}

fn ensure_label_free(session: &Session, label: &str) -> Result<()> {
    let existing = session.find_objects(&[Attribute::Label(label.as_bytes().to_vec())])?;
    if !existing.is_empty() {
        bail!("the token already holds objects labelled {label:?} — refusing to add a second key");
    }
    Ok(())
}

/// Removes every object labelled `label` (best effort) — rollback of a
/// half-created key, so a failed import or keygen does not burn the label.
fn destroy_label(session: &Session, label: &str) {
    if let Ok(objects) = session.find_objects(&[Attribute::Label(label.as_bytes().to_vec())]) {
        for o in objects {
            let _ = session.destroy_object(o);
        }
    }
}

/// Imports an existing software key into the token as a non-extractable,
/// sensitive key pair labelled `cfg.key_label` — same public key, so the same
/// addresses. Export the node secrets (`tools-cli export-node-secrets`)
/// **before**: once the key is in the token, nothing can derive them. All or
/// nothing: if either object cannot be created, neither is left behind.
pub fn import_key(cfg: &Pkcs11Config, wallet: &Wallet) -> Result<()> {
    let session = open_session(cfg)?;
    ensure_label_free(&session, &cfg.key_label)?;
    let point = crate::identity::pubkey_bytes(&wallet.public_key_hex)?;
    let mut der_point = vec![0x04, point.len() as u8];
    der_point.extend_from_slice(&point);
    let id = Sha256::digest(point)[..8].to_vec();
    let (mut public, mut private) = key_pair_templates(&cfg.key_label, &id);
    let object = |class| [Attribute::Class(class), Attribute::KeyType(KeyType::EC)];
    public.extend(object(ObjectClass::PUBLIC_KEY));
    public.push(Attribute::EcPoint(der_point));
    private.extend(object(ObjectClass::PRIVATE_KEY));
    private.push(Attribute::EcParams(SECP256K1_EC_PARAMS.to_vec()));
    private.push(Attribute::Value(
        node_key::private_key_bytes(wallet)?.to_vec(),
    ));

    let created = session
        .create_object(&private)
        .context("create private key object")
        .and_then(|_| {
            session
                .create_object(&public)
                .context("create public key object")
        });
    // The template held a plain copy of the private key: wipe it.
    for a in &mut private {
        if let Attribute::Value(v) = a {
            v.zeroize();
        }
    }
    if let Err(e) = created {
        destroy_label(&session, &cfg.key_label);
        return Err(e);
    }
    Ok(())
}

/// Generates a key pair **inside** the token (the private key never exists
/// outside it) and fresh node secrets bound to it (no v1 derivation is
/// possible without the raw key: new X25519 key, new shard addresses).
/// `seal` stores the secrets (e.g. [`NodeSecrets::seal_to_file`]); if it
/// fails, the key pair is destroyed so the label stays free. Returns the
/// public key hex.
pub fn generate_key(
    cfg: &Pkcs11Config,
    seal: impl FnOnce(&NodeSecrets) -> Result<()>,
) -> Result<String> {
    let session = open_session(cfg)?;
    ensure_label_free(&session, &cfg.key_label)?;
    let mut id = [0u8; 8];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut id);
    let (public, private) = key_pair_templates(&cfg.key_label, &id);
    let (pub_handle, _) = session
        .generate_key_pair(&Mechanism::EccKeyPairGen, &public, &private)
        .context("generate secp256k1 key pair in the token")?;
    let sealed = public_key(&session, pub_handle).and_then(|(_, pk_hex)| {
        let secrets = NodeSecrets::generate(&pk_hex)?;
        seal(&secrets)?;
        Ok(pk_hex)
    });
    if sealed.is_err() {
        destroy_label(&session, &cfg.key_label);
    }
    sealed
}
