use crate::SignerBackend;
use crate::utxo_store::gather_wallet_utxos_dec;
use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bech32::{FromBase32, Variant, decode};
use bip39::rand_core::OsRng;
use bip39::{Language, Mnemonic};
use hkdf::Hkdf;
use pms_storage::rocks_store::store::RocksStore;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fmt;
use std::fs;
use std::path::Path;
use x25519_dalek::{PublicKey as XPublic, StaticSecret};

#[derive(Clone, Serialize, Deserialize)]
pub struct Wallet {
    pub private_key_b64: String, // clé ECDSA (signatures)
    pub public_key_hex: String,  // pub ECDSA
    pub x25519_pub_hex: String,  // pub pour chiffrement (NOUVEAU)
    pub mnemonic_words: Option<Vec<String>>,
}

// `Debug` is implemented manually so that a stray `dbg!(wallet)` or
// `println!("{wallet:?}")` cannot leak the ECDSA private key or the BIP-39
// mnemonic into logs / stderr / error reports. Only public material is
// rendered; secrets are redacted with a length hint for debugging.
impl fmt::Debug for Wallet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Wallet")
            .field("public_key_hex", &self.public_key_hex)
            .field("x25519_pub_hex", &self.x25519_pub_hex)
            .field(
                "private_key_b64",
                &format_args!("<redacted {} chars>", self.private_key_b64.len()),
            )
            .field(
                "mnemonic_words",
                &self
                    .mnemonic_words
                    .as_ref()
                    .map(|w| format!("<redacted {} words>", w.len()))
                    .unwrap_or_else(|| "None".to_string()),
            )
            .finish()
    }
}

impl Wallet {
    pub fn generate() -> Self {
        let mnemonic = Mnemonic::generate_in_with(&mut OsRng, Language::English, 24).unwrap();
        let seed = mnemonic.to_seed_normalized("");
        let mnemonic_words = Some(mnemonic.words().map(|w| w.to_string()).collect());

        Self::from_seed(&seed, mnemonic_words).expect("wallet generation from valid mnemonic seed")
    }

    pub fn generate_with_entropy(entropy: [u8; 32]) -> Result<(Self, String), String> {
        let mnemonic = Mnemonic::from_entropy_in(Language::English, &entropy)
            .map_err(|e| format!("Failed to generate mnemonic: {e}"))?;
        let seed = mnemonic.to_seed_normalized("");
        let mnemonic_words = Some(mnemonic.words().map(|w| w.to_string()).collect());

        let wallet = Self::from_seed(&seed, mnemonic_words)?;
        Ok((wallet, mnemonic.to_string()))
    }

    pub fn from_word_list(words: &[&str]) -> Result<Self, String> {
        if words.len() != 24 {
            return Err("You must provide exactly 24 words".into());
        }

        let phrase = words.join(" ");
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &phrase)
            .map_err(|e| format!("Invalid mnemonic: {e}"))?;
        let seed = mnemonic.to_seed_normalized("");
        let mnemonic_words = Some(words.iter().map(|w| w.to_string()).collect());

        Self::from_seed(&seed, mnemonic_words)
    }

    pub fn save_to_file(&self, path: &str) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, json).map_err(|e| e.to_string())
    }

    pub fn load_from_file(path: &str) -> Result<Self, String> {
        if !Path::new(path).exists() {
            return Err("Wallet file not found".into());
        }
        let json = fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&json).map_err(|e| e.to_string())
    }

    pub fn mnemonic_words(&self) -> Option<Vec<&str>> {
        self.mnemonic_words
            .as_ref()
            .map(|v| v.iter().map(String::as_str).collect())
    }

    pub fn get_address(&self, hrp: &str) -> String {
        use bech32::{ToBase32, Variant, encode};

        let pub_bytes = hex::decode(&self.public_key_hex).unwrap();
        let h20 = pubkey_hash20(&pub_bytes); // SHA256(pubkey)[..20]
        let xpk = hex::decode(&self.x25519_pub_hex).unwrap();

        let mut payload = Vec::with_capacity(52);
        payload.extend_from_slice(&h20);
        payload.extend_from_slice(&xpk);

        encode(hrp, payload.to_base32(), Variant::Bech32m).unwrap()
    }

    /// Fingerprint court pour affichage rapide (8 premiers chars).
    pub fn short_address(&self, hrp: &str) -> String {
        let addr = self.get_address(hrp);
        addr.chars().take(12).collect()
    }

    /// Recalcule (sk_hex, pk_hex) X25519 depuis private_key_b64.
    pub fn derive_x25519_pair_from_private_key_b64(&self) -> Option<(String, String)> {
        let ecdsa_priv = zeroize::Zeroizing::new(STANDARD.decode(&self.private_key_b64).ok()?);
        let sk = StaticSecret::from(x25519_secret_v1(&ecdsa_priv)?);
        let pk = XPublic::from(&sk);

        Some((hex::encode(sk.to_bytes()), hex::encode(pk.as_bytes())))
    }

    /// Clé secrète X25519 hex (runtime).
    pub fn x25519_sk_hex(&self) -> Option<String> {
        self.derive_x25519_pair_from_private_key_b64()
            .map(|(sk, _pk)| sk)
    }

    /// (Optionnel) check invariant : pk stockée == pk dérivée.
    pub fn assert_x25519_consistent(&self) -> bool {
        match self.derive_x25519_pair_from_private_key_b64() {
            Some((_sk, pk)) => pk.eq_ignore_ascii_case(&self.x25519_pub_hex),
            None => false,
        }
    }

    pub async fn balance(
        &self,
        store: &RocksStore,
        hrp: &str,
        scan_limit: usize,
    ) -> anyhow::Result<Decimal> {
        // On récupère la clé secrète x25519 pour déchiffrer
        let sk_hex = self
            .x25519_sk_hex()
            .ok_or_else(|| anyhow::anyhow!("Wallet sans mnemonic → pas de clé X25519"))?;

        // On appelle ton scanner UTXO déchiffré
        let utxos = gather_wallet_utxos_dec(
            store,
            &self.public_key_hex,
            &self.x25519_pub_hex,
            &sk_hex,
            hrp,
            scan_limit,
        )
        .await?;

        // Somme des UTXOs
        let mut total = Decimal::ZERO;
        for u in utxos {
            total += u.amount;
        }
        Ok(total)
    }

    /// Load a coordinator wallet from an AES-256-GCM encrypted file
    /// produced by [`crate::key_encryption::encrypt_key`] (see
    /// `tools-cli encrypt-coordinator-key`). Passphrase is consumed and
    /// zeroized by the underlying crypto helpers.
    ///
    /// The decrypted 32-byte private key is immediately promoted into a
    /// `Wallet` via the same path as [`Self::load_from_node_key_file`]'s
    /// 64-hex branch, so downstream signing code is unchanged.
    pub fn load_from_encrypted_file(path: &str, passphrase: String) -> Result<Self> {
        let p = Path::new(path);
        let raw = fs::read(p)
            .map_err(|e| anyhow::anyhow!("read encrypted key file {}: {e}", p.display()))?;
        let env: crate::key_encryption::EncryptedKeyFile = serde_json::from_slice(&raw)
            .map_err(|e| anyhow::anyhow!("parse encrypted key envelope: {e}"))?;
        Self::from_encrypted_envelope(&env, passphrase)
    }

    /// Decrypts an already-parsed envelope into a `Wallet` (same construction
    /// as [`Self::load_from_encrypted_file`], which reads and parses the file
    /// first). The passphrase is zeroized by the crypto helpers.
    pub fn from_encrypted_envelope(
        env: &crate::key_encryption::EncryptedKeyFile,
        mut passphrase: String,
    ) -> Result<Self> {
        let priv_bytes = crate::key_encryption::decrypt_key(env, &mut passphrase)?;

        // Reuse the same construction as the 64-hex branch below.
        let priv_b64 = STANDARD.encode(priv_bytes);
        let signing_key = k256::ecdsa::SigningKey::from_slice(&priv_bytes)
            .map_err(|e| anyhow::anyhow!("Invalid ECDSA private key from decrypted file: {e}"))?;
        let verify_key = signing_key.verifying_key();
        let pub_hex = hex::encode(verify_key.to_encoded_point(false).as_bytes());

        let mut w = Wallet {
            private_key_b64: priv_b64,
            public_key_hex: pub_hex,
            x25519_pub_hex: String::new(),
            mnemonic_words: None,
        };
        let (_sk, pk) = w
            .derive_x25519_pair_from_private_key_b64()
            .ok_or_else(|| anyhow::anyhow!("x25519 derivation failed from encrypted node key"))?;
        w.x25519_pub_hex = pk;

        // The on-stack `priv_bytes` array is dropped at end of scope; its
        // memory is not guaranteed-zeroed by Rust. Zero it explicitly here
        // so a core dump captured before scope ends doesn't keep the key.
        // (Not perfect protection — a copy may linger in `priv_b64` — but
        // every byte we can clear reduces the window.)
        let mut pb = priv_bytes;
        use zeroize::Zeroize;
        pb.zeroize();
        Ok(w)
    }

    /// Best-effort permission check on a coordinator key file.
    ///
    /// Warns if the file is group- or world-readable on Unix. Returns
    /// `Err` when `strict_permissions` is `true` so the caller can abort
    /// boot in production. On non-Unix platforms this is a no-op.
    pub fn check_key_file_permissions(path: &str, strict: bool) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(path).map_err(|e| anyhow::anyhow!("stat {path}: {e}"))?;
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                let msg = format!(
                    "key file {path} has permissive mode {:o}; expected 0600 / 0400 \
                     (group/world bits must be cleared — `chmod 600 {path}`)",
                    mode
                );
                if strict {
                    return Err(anyhow::anyhow!(msg));
                }
                tracing::error!(target = "pms_secrets", "{msg}");
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (path, strict); // no-op on Windows
        }
        Ok(())
    }

    /// Charge le wallet "node identity" depuis un fichier de clé.
    /// Le format exact dépend de ce que tu as choisi (JSON, binaire, etc.).
    pub fn load_from_node_key_file(path: &str) -> Result<Self> {
        let p = Path::new(path);

        // 1) Lire le fichier (trim whitespace)
        let raw_data =
            fs::read(p).map_err(|e| anyhow::anyhow!("read node key file {}: {e}", p.display()))?;
        let content_str = String::from_utf8(raw_data.clone()).unwrap_or_default();
        let trimmed = content_str.trim();

        // CAS A: Clé Privée Hexadécimale (64 chars) - Format 'keygen'
        // C'est ce qu'on attend pour le Coordinateur.
        if trimmed.len() == 64 {
            if let Ok(priv_bytes) = hex::decode(trimmed) {
                // On a une clé privée brute.
                // On reconstruit le wallet SANS dérivation BIP39.
                // Note: On encode en Base64 car c'est le format interne de Wallet.
                let priv_b64 = STANDARD.encode(&priv_bytes);

                // Dérive la PubKey ECDSA
                let signing_key = k256::ecdsa::SigningKey::from_slice(&priv_bytes)
                    .map_err(|e| anyhow::anyhow!("Invalid ECDSA private key from file: {e}"))?;
                let verify_key = signing_key.verifying_key();
                let pub_hex = hex::encode(verify_key.to_encoded_point(false).as_bytes());

                let mut w = Wallet {
                    private_key_b64: priv_b64,
                    public_key_hex: pub_hex,
                    x25519_pub_hex: String::new(),
                    mnemonic_words: None,
                };

                let (_sk, pk) = w
                    .derive_x25519_pair_from_private_key_b64()
                    .ok_or_else(|| anyhow::anyhow!("x25519 derivation failed from node key"))?;
                w.x25519_pub_hex = pk;

                return Ok(w);
            }
        }

        // CAS B: Seed Binaire (32 octets) - Format historique
        if raw_data.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(&raw_data);
            let wallet = Wallet::from_seed(&seed, None)
                .map_err(|e| anyhow::anyhow!("Wallet::from_seed failed: {e}"))?;
            return Ok(wallet);
        }

        // CAS C: Erreur
        Err(anyhow::anyhow!(
            "Invalid key file format. Expected 64 hex chars (Private Key) or 32 raw bytes (Seed). Got size {}",
            raw_data.len()
        ))
    }

    pub fn x25519_pub_hex(&self) -> &str {
        &self.x25519_pub_hex
    }

    /// Crée un wallet depuis 32 octets de clé privée ECDSA bruts.
    /// Source unique de la construction Wallet (secp + X25519 dérivé via HKDF).
    /// Préférer cet entry point quand on a déjà des bytes en main (BIP32, HSM,
    /// node.key.enc) — évite un roundtrip hex inutile.
    pub fn from_priv_bytes(priv_bytes: &[u8]) -> Result<Self, String> {
        if priv_bytes.len() != 32 {
            return Err(format!("Expected 32 bytes, got {}", priv_bytes.len()));
        }
        let priv_b64 = STANDARD.encode(priv_bytes);
        let signing_key = k256::ecdsa::SigningKey::from_slice(priv_bytes)
            .map_err(|e| format!("Invalid ECDSA private key: {}", e))?;
        let verify_key = signing_key.verifying_key();
        let pub_hex = hex::encode(verify_key.to_encoded_point(false).as_bytes());

        let mut w = Wallet {
            private_key_b64: priv_b64,
            public_key_hex: pub_hex,
            x25519_pub_hex: String::new(),
            mnemonic_words: None,
        };
        let (_sk, pk) = w
            .derive_x25519_pair_from_private_key_b64()
            .ok_or_else(|| "x25519 derivation failed from private key".to_string())?;
        w.x25519_pub_hex = pk;
        Ok(w)
    }

    /// Crée un wallet depuis une clé privée hexadécimale (64 chars).
    /// Wrapper sur [`Wallet::from_priv_bytes`].
    pub fn from_hex(priv_hex: &str) -> Result<Self, String> {
        let priv_bytes = hex::decode(priv_hex).map_err(|e| format!("Invalid hex: {}", e))?;
        Self::from_priv_bytes(&priv_bytes)
    }
}

/// Parse une adresse Bech32m et renvoie (hash20_hex, x25519_pub_hex)
pub fn decode_address(addr: &str) -> Result<(String, String), String> {
    let (hrp, data, variant) = decode(addr).map_err(|e| e.to_string())?;
    if variant != Variant::Bech32m {
        return Err("invalid bech32 variant".into());
    }
    // HRP optionnel: tu peux vérifier qu'il correspond à Wallet::bech32_hrp()
    let _ = hrp;

    let bytes: Vec<u8> = Vec::<u8>::from_base32(&data).map_err(|e| e.to_string())?;
    if bytes.len() != 52 {
        return Err(format!("invalid payload len {}, expected 52", bytes.len()));
    }
    let h20 = hex::encode(&bytes[..20]);
    let xpk = hex::encode(&bytes[20..]);
    Ok((h20, xpk))
}

/// `true` si `s` (hex, **sans** préfixe `0x`) encode une clé publique
/// secp256k1 valide : 33 octets (compressée) ou 65 (non-compressée) ET un point
/// réellement sur la courbe (pas seulement la bonne longueur).
///
/// Utilisé par la validation d'adresse-destinataire (fail-fast au mint/send) :
/// une pubkey hex tronquée ou hors-courbe n'a pas de clé privée correspondante
/// → des fonds mintés vers elle seraient à jamais indépensables.
///
/// # Examples
///
/// ```
/// use pms_wallet::{SignerBackend, Wallet, is_valid_secp_pubkey_hex};
///
/// let w = Wallet::from_seed(&[1u8; 32], None).unwrap();
/// assert!(is_valid_secp_pubkey_hex(&w.public_key_hex)); // pubkey non-compressée réelle
/// assert!(!is_valid_secp_pubkey_hex("04")); // trop court
/// assert!(!is_valid_secp_pubkey_hex("zz")); // pas hex
/// ```
pub fn is_valid_secp_pubkey_hex(s: &str) -> bool {
    match hex::decode(s) {
        Ok(bytes) if bytes.len() == 33 || bytes.len() == 65 => {
            k256::PublicKey::from_sec1_bytes(&bytes).is_ok()
        }
        _ => false,
    }
}

/// Hash20 canonique d'une clé publique secp256k1 : `SHA256(pubkey)[..20]`.
///
/// **Source unique** de la dérivation pubkey→hash20 dont dépendent l'adresse
/// bech32m ([`make_address`] / [`Wallet::get_address`]), le binding
/// d'autorisation (`pms_core::validations::ownership::unlock_matches_address`) et
/// l'identité de comptabilité (`…::ownership::address_identity`). Toutes ces
/// fonctions doivent produire des octets IDENTIQUES — les lier à ce helper
/// empêche une divergence silencieuse qui re-piégerait les fonds.
pub fn pubkey_hash20(pubkey_bytes: &[u8]) -> [u8; 20] {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(pubkey_bytes);
    let mut h20 = [0u8; 20];
    h20.copy_from_slice(&digest[..20]);
    h20
}

pub fn make_address(hrp: &str, ecdsa_pub_hex: &str, x25519_pub_hex: &str) -> String {
    use bech32::{ToBase32, Variant, encode};

    let pub_bytes = hex::decode(ecdsa_pub_hex).expect("pub hex");
    let h20 = pubkey_hash20(&pub_bytes); // SHA256(pubkey)[..20]

    let xpk = hex::decode(x25519_pub_hex).expect("x25519 hex");

    let mut payload = Vec::with_capacity(52);
    payload.extend_from_slice(&h20);
    payload.extend_from_slice(&xpk);

    encode(hrp, payload.to_base32(), Variant::Bech32m).expect("bech32m")
}

pub fn address_candidates(hrp: &str, ecdsa_pub_hex: &str, x25519_pub_hex: &str) -> Vec<String> {
    let mut out = Vec::new();

    // Normalise (enlève "0x", lowercase)
    let pk = ecdsa_pub_hex.trim_start_matches("0x").to_lowercase();
    let xpk = x25519_pub_hex.trim_start_matches("0x").to_lowercase();

    // Formes brutes possibles
    out.push(pk.clone());
    out.push(format!("0x{}", pk));
    if !xpk.is_empty() {
        out.push(xpk.clone());
        out.push(format!("0x{}", xpk));
    }

    // Bech32m = hash20(ECDSA pub) || x25519_pub
    if !pk.is_empty() && !xpk.is_empty() && hex::decode(&pk).is_ok() && hex::decode(&xpk).is_ok() {
        // make_address panique sur mauvais hex → on garde la garde au-dessus
        out.push(make_address(hrp, &pk, &xpk));
    }

    out
}

/// Encodages d'adresse **propriétaire** équivalents d'un wallet à clé unique,
/// ordonnés **canonique d'abord**, pour le lookup d'UTXO / la coin-selection.
///
/// Les fonds d'un wallet peuvent être indexés sous n'importe lequel de ces
/// strings-propriétaire selon l'encodage utilisé par l'émetteur à la création
/// de l'output :
/// 1. **bech32m** (`make_address` / [`Wallet::get_address`]) — la forme
///    canonique que le nœud dérive nativement (`get_address(hrp)`) dans les
///    chemins de dépense (`market/settle`, `send-simple`, `token/burn`) ;
/// 2. **pubkey secp256k1 hex brute** (l'`address` historique du SDK
///    TypeScript), en clair puis préfixée `0x`.
///
/// Comme l'index d'adresse est keyé par le string-propriétaire **exact** écrit
/// à la création, des fonds mintés vers une forme sont invisibles à un chemin
/// de dépense qui dérive une autre forme (fonds « piégés »). Unir ces formes
/// permet à un wallet de toujours dépenser ce qu'il possède, quel que soit
/// l'encodage utilisé au mint.
///
/// L'ordre place la forme bech32m canonique en premier pour que la coin
/// selection garde son fast-path (early-exit) dans le cas commun : la forme
/// brute n'est balayée que si la canonique ne couvre pas la cible.
///
/// Les formes purement x25519 de [`address_candidates`] sont exclues : une clé
/// de chiffrement n'est jamais un propriétaire d'UTXO.
///
/// # Examples
///
/// ```
/// use pms_wallet::{SignerBackend, Wallet, spend_address_forms};
///
/// let w = Wallet::from_seed(&[7u8; 32], None).unwrap();
/// let forms = spend_address_forms("8e", &w.public_key_hex, &w.x25519_pub_hex);
/// // La 1re forme est exactement l'adresse canonique du wallet.
/// assert_eq!(forms[0], w.get_address("8e"));
/// // La pubkey brute (forme SDK) est aussi couverte.
/// assert!(forms.iter().any(|f| f == &w.public_key_hex.to_lowercase()));
/// ```
pub fn spend_address_forms(hrp: &str, ecdsa_pub_hex: &str, x25519_pub_hex: &str) -> Vec<String> {
    let pk = ecdsa_pub_hex.trim().trim_start_matches("0x").to_lowercase();
    let xpk = x25519_pub_hex
        .trim()
        .trim_start_matches("0x")
        .to_lowercase();

    let mut out = Vec::with_capacity(3);

    // 1) Forme canonique bech32m — tentée en premier (fast-path inchangé).
    if !pk.is_empty() && !xpk.is_empty() && hex::decode(&pk).is_ok() && hex::decode(&xpk).is_ok() {
        out.push(make_address(hrp, &pk, &xpk));
    }

    // 2) Pubkey secp brute (forme SDK historique), en clair puis 0x-préfixée.
    if !pk.is_empty() && hex::decode(&pk).is_ok() {
        out.push(pk.clone());
        out.push(format!("0x{}", pk));
    }

    out
}

/// The v1 X25519 secret of a secp256k1 key: `HKDF-SHA256(salt = None,
/// ikm = private key bytes, info = "pms/x25519-sk/v1")`. Single definition,
/// used by [`Wallet::derive_x25519_pair_from_private_key_b64`] and by the
/// node-secrets export (`identity::NodeSecrets::derive_v1`).
pub fn x25519_secret_v1(ecdsa_priv: &[u8]) -> Option<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(None, ecdsa_priv);
    let mut sk_bytes = [0u8; 32];
    hk.expand(b"pms/x25519-sk/v1", &mut sk_bytes).ok()?;
    Some(sk_bytes)
}
