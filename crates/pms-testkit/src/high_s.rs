//! Signatures ECDSA « high-S » pour les tests (0.38.0 B7f, F8 de
//! `docs/SECURITY_B7.md`).
//!
//! Une signature secp256k1 `(r, s)` a une jumelle `(r, n − s)` qui vérifie
//! mathématiquement le même message pour la même clé : c'est la malléabilité
//! ECDSA. Le système n'accepte que la forme basse (`s ≤ n/2`), et ce refus vient
//! de `k256` (`VerifyPrimitive::verify_prehashed` rejette `s.is_high()`). Ces
//! helpers fabriquent la jumelle haute d'une signature produite par un wallet,
//! pour épingler ce refus sur chaque vérificateur du système.
//!
//! # Examples
//!
//! ```
//! use k256::ecdsa::Signature;
//! use pms_wallet::{SignerBackend, Wallet};
//! let w = Wallet::from_seed(&[9u8; 32], None).unwrap();
//! let low = w.sign("hello").unwrap();
//! let high = pms_testkit::high_s_b64(&low);
//! assert_ne!(high, low);
//! assert_eq!(pms_testkit::high_s_b64(&high), low, "flipping twice gives the original back");
//! ```

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use k256::ecdsa::Signature;

/// La jumelle de `der` (signature DER) : même `r`, `s` remplacé par `n − s`,
/// en DER. Appliquée à une signature basse, elle rend la forme haute (et
/// inversement).
///
/// # Panics
///
/// Si `der` n'est pas une signature DER secp256k1.
pub fn flip_s_der(der: &[u8]) -> Vec<u8> {
    let sig = Signature::from_der(der).expect("a DER secp256k1 signature");
    let (r, s) = sig.split_scalars();
    let flipped = Signature::from_scalars(r.to_bytes(), (-s).to_bytes()).expect("(r, n − s)");
    flipped.to_der().as_bytes().to_vec()
}

/// [`flip_s_der`] sur une signature DER encodée en base64 (format des
/// `Unlock`, des blocs et des signatures détachées).
pub fn high_s_b64(sig_b64: &str) -> String {
    let der = B64.decode(sig_b64).expect("base64 signature");
    B64.encode(flip_s_der(&der))
}

/// [`flip_s_der`] sur une signature DER encodée en hex (format de la liste
/// signée des trésoreries).
pub fn high_s_hex(sig_hex: &str) -> String {
    hex::encode(flip_s_der(&hex::decode(sig_hex).expect("hex signature")))
}

/// `s` de la signature DER `der` est-il dans la moitié haute (`s > n/2`) ?
pub fn is_high_s(der: &[u8]) -> bool {
    // `normalize_s` ne rend une signature que si `s` était haut.
    Signature::from_der(der).expect("DER signature").normalize_s().is_some()
}

/// La jumelle haute de `low` (base64 DER), après avoir vérifié que c'en est
/// bien une : `low` est basse, la jumelle est haute, et la retourner à nouveau
/// rend `low`. Un test qui la voit refusée sait que seul `s` a changé.
pub fn high_s_twin_b64(low: &str) -> String {
    let high = high_s_b64(low);
    let der = |s: &str| B64.decode(s).expect("base64 signature");
    assert!(!is_high_s(&der(low)), "the wallet signs in low-S form");
    assert!(is_high_s(&der(&high)), "the twin is high-S");
    assert_eq!(high_s_b64(&high), low, "the twin is the same signature, s flipped");
    high
}
