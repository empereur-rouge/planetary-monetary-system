//! Address encoding shared by every layer (0.38.0 B7c): the bech32m payload,
//! the pubkey → hash20 derivation and the accounting **identity** of an
//! address. Moved here from `pms-wallet` / `pms-core` so the storage layer
//! (which keys freezes by identity) uses the same single source; both crates
//! re-export these functions under their former paths.

/// Parse une adresse Bech32m et renvoie `(hash20_hex, x25519_pub_hex)`.
pub fn decode_address(addr: &str) -> Result<(String, String), String> {
    use bech32::{FromBase32, Variant, decode};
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

/// Hash20 canonique d'une clé publique secp256k1 : `SHA256(pubkey)[..20]`.
///
/// **Source unique** de la dérivation pubkey→hash20 dont dépendent l'adresse
/// bech32m (`pms_wallet::make_address` / `Wallet::get_address`), le binding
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

/// Canonicalise une adresse-propriétaire vers son **identité** stable, de sorte
/// que les formes équivalentes d'une même clé collapsent sur une seule entrée.
///
/// C'est le pendant « clé de comptabilité » de `pms_core::validations::ownership::unlock_matches_address` (même
/// relation forme↔hash20) : partout où un flux/propriété doit être attribué à
/// une partie **indépendamment de l'encodage** de l'adresse stockée
/// (comptabilité de settlement, conservation d'un burn), keyer par
/// `address_identity` plutôt que par la string brute. Les deux formes d'un même
/// wallet (pubkey secp hex « forme SDK » et bech32m « forme nœud ») ont la même
/// identité — c'est ce qui débloque les fonds mintés vers la forme hex.
///
/// - **pubkey secp hex brute** (33 ou 65 octets, préfixe `0x`/`0X` optionnel) →
///   `sha256(pubkey)[..20]` hex, exactement le hash20 que le bech32m embarque ;
/// - **bech32m** → son hash20 (20 premiers octets du payload) ;
/// - **autre forme** (multisig `msig1…`, adresse inconnue) → `"nonkey:"` + le
///   string en minuscules (aucun collapse — déjà canonique, pas d'équivalent
///   hex). Le préfixe `nonkey:` est **essentiel** : sans lui, une string de 40
///   hex (= un hash20 nu, non-pubkey non-bech32m) collapserait sur l'identité
///   d'une partie réelle (`sha256(pubkey)[..20]` fait aussi 40 hex) → un output
///   de settlement adressé à un hash20 nu passerait la comptabilité tout en
///   étant **indépensable** (aucune clé ne déverrouille un hash20 nu →
///   « black-hole » de la royalty). Le préfixe rend ce collapse impossible.
///
/// # Examples
///
/// ```
/// use pms_types_transaction::address_identity;
/// // Une pubkey secp (ici 33 octets = 66 hex) : `0x` et la casse sont
/// // normalisés vers la même identité (sha256(pubkey)[..20]).
/// let pk = String::from("02") + &"ab".repeat(32); // 33 octets
/// assert_eq!(
///     address_identity(&pk),
///     address_identity(&format!("0x{}", pk.to_uppercase())),
/// );
/// // Une forme inconnue est keyée par elle-même, préfixée `nonkey:`.
/// assert_eq!(address_identity("MSIG1abc"), "nonkey:msig1abc");
/// // Un hash20 nu (40 hex) NE collapse PAS sur l'identité d'une pubkey/bech32m.
/// let bare_hash20 = "ab".repeat(20); // 40 hex = 20 octets
/// assert_eq!(address_identity(&bare_hash20), format!("nonkey:{bare_hash20}"));
/// ```
pub fn address_identity(addr: &str) -> String {
    let a = addr.trim();

    // Forme pubkey secp brute (0x/0X optionnel) : identité = sha256(pubkey)[..20].
    // La contrainte de longueur (33 compressé / 65 non-compressé) évite de hasher
    // par erreur un hex arbitraire qui ne serait pas une clé.
    if let Ok(pk) = hex::decode(strip_hex_prefix(a)) {
        if pk.len() == 33 || pk.len() == 65 {
            // Même dérivation pubkey→hash20 que make_address / get_address.
            return hex::encode(pubkey_hash20(&pk));
        }
    }

    // Forme bech32m : identité = hash20 (20 premiers octets du payload).
    if let Ok((h20_hex, _x25519)) = decode_address(a) {
        return h20_hex;
    }

    // Forme inconnue/multisig : keyée par elle-même, PRÉFIXÉE pour ne jamais
    // collisionner avec un hash20 réel (cf. doc — anti « black-hole »).
    format!("nonkey:{}", a.to_lowercase())
}

/// Retire **un** préfixe `0x` / `0X` d'une forme hex (pubkey brute), au plus.
///
/// Seule normalisation du préfixe pour les deux règles qui doivent rester
/// d'accord : l'identité d'une adresse ([`address_identity`], qui porte le
/// gel) et l'appartenance d'une sortie à une clé (`unlock_matches_address`,
/// pms-core). Si la dépense retirait les préfixes répétés et pas l'identité,
/// une sortie `0x0x<pk>` serait dépensable par `pk` sans être son identité, et
/// une identité gelée s'y ferait payer puis dépenserait (revue de sécurité
/// B7g, 0.38.0). Avec un seul préfixe retiré partout, `0x0x<pk>` n'appartient
/// à aucune clé.
///
/// # Examples
///
/// ```
/// use pms_types_transaction::strip_hex_prefix;
/// assert_eq!(strip_hex_prefix("0x04ab"), "04ab");
/// assert_eq!(strip_hex_prefix("0X04ab"), "04ab");
/// assert_eq!(strip_hex_prefix("0x0x04ab"), "0x04ab", "one prefix only");
/// assert_eq!(strip_hex_prefix("04ab"), "04ab");
/// ```
pub fn strip_hex_prefix(s: &str) -> &str {
    s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s)
}
