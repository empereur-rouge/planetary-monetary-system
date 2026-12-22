//! Encodages canoniques partagés par l'arbre, l'engagement et le fichier.

use crate::LiabilityError;
use rust_decimal::Decimal;

/// Forme canonique d'un montant : `Decimal` normalisé en texte (`"1.5"`,
/// `"100"`, `"0"`). C'est la seule forme hashée et la seule acceptée en
/// entrée.
///
/// # Examples
///
/// ```
/// use pms_liabilities::canonical_amount;
/// use rust_decimal::Decimal;
/// assert_eq!(canonical_amount(&Decimal::new(150, 2)), "1.5");
/// ```
pub fn canonical_amount(d: &Decimal) -> String {
    d.normalize().to_string()
}

/// Lit un montant : décimal exact, ≥ 0, sous forme canonique.
///
/// Refuser les formes non canoniques garantit qu'un même montant n'a qu'une
/// représentation, donc qu'un seul hash.
///
/// # Examples
///
/// ```
/// use pms_liabilities::{parse_amount, LiabilityError};
/// assert!(parse_amount("1.5").is_ok());
/// assert_eq!(parse_amount("1.50"), Err(LiabilityError::NonCanonicalAmount));
/// assert_eq!(parse_amount("-2"), Err(LiabilityError::NegativeAmount));
/// ```
pub fn parse_amount(s: &str) -> Result<Decimal, LiabilityError> {
    let d = Decimal::from_str_exact(s).map_err(|_| LiabilityError::NonCanonicalAmount)?;
    if d.is_sign_negative() && !d.is_zero() {
        return Err(LiabilityError::NegativeAmount);
    }
    if canonical_amount(&d) != s {
        return Err(LiabilityError::NonCanonicalAmount);
    }
    Ok(d)
}

/// Fait entrer `bytes` dans le hash, précédé de sa longueur (4 octets
/// big-endian).
pub(crate) fn hash_lp(h: &mut sha2::Sha256, bytes: &[u8]) {
    use sha2::Digest;
    let len = u32::try_from(bytes.len()).expect("field longer than 4 GiB");
    h.update(len.to_be_bytes());
    h.update(bytes);
}

/// Octets de l'actif dans les hash : `""` pour le natif du ledger.
pub(crate) fn asset_bytes(asset_id: Option<&str>) -> &[u8] {
    asset_id.unwrap_or("").as_bytes()
}

/// Décode 32 octets hex (hash, nonce, sel).
pub(crate) fn decode32(s: &str, what: &'static str) -> Result<[u8; 32], LiabilityError> {
    let v = hex::decode(s).map_err(|_| LiabilityError::MalformedHex(what))?;
    v.try_into().map_err(|_| LiabilityError::MalformedHex(what))
}

/// Refuse un `asset_id` vide : le natif s'écrit `None`, et `Some("")` aurait
/// le même hash que lui.
pub(crate) fn check_asset_id(asset_id: Option<&str>) -> Result<(), LiabilityError> {
    match asset_id {
        Some("") => Err(LiabilityError::EmptyAssetId),
        _ => Ok(()),
    }
}
