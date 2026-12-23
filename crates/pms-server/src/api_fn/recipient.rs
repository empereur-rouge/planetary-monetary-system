//! Validation fail-fast d'une **adresse-destinataire** avant l'écriture d'un
//! output (mint, faucet, send, on-ramp).
//!
//! ## Pourquoi
//!
//! L'index d'adresse est keyé par le string-propriétaire **exact** écrit à la
//! création de l'output. Un `to` qui n'est aucune forme d'adresse dépensable
//! (typo de checksum bech32, pubkey secp tronquée / hors-courbe, garbage) crée
//! un UTXO que **personne** ne peut dépenser — des fonds « piégés » définitifs.
//!
//! La coin-selection multi-forme ([`crate::api_fn::tx_helpers::select_utxos_multi`])
//! récupère les fonds mintés vers une forme *valide* mais non-canonique (pubkey
//! hex minuscule). Ce garde-fou attrape l'autre moitié du problème : un `to`
//! qui n'est **pas** une forme valide du tout — rejeté AVANT de forger le bloc
//! (`ApiError::InvalidAddress`, code `2010`).
//!
//! ## Formes acceptées
//!
//! - **bech32m single-key** — checksum + payload 52 octets valides
//!   ([`pms_wallet::decode_address`]) ;
//! - **multisig canonique** — `msig1` + 40 hex minuscules (adresse M-of-N,
//!   [`pms_core::validations::conditions::multisig_address`]) ;
//! - **pubkey secp256k1 hex minuscule** — 33 (compressée) / 65 (non-compressée)
//!   octets, point valide sur la courbe, préfixe `0x` optionnel.
//!
//! La casse **minuscule** est imposée pour la forme hex : la coin-selection
//! indexe/retrouve la forme minuscule (cf. [`pms_wallet::spend_address_forms`]) —
//! accepter une casse mixte re-piégerait les fonds. bech32m et le hash20
//! multisig sont déjà minuscules par construction.

use crate::api_error::ApiError;
use axum::Json;
use http::StatusCode;
use pms_core::validations::conditions::MULTISIG_ADDR_PREFIX;
use pms_core::validations::output_form::{is_lower_hex, is_output_address_form};
use pms_types::SPONSOR_POOL_PREFIX;
use serde_json::{Value, json};

/// Valide qu'une adresse-destinataire est une forme dépensable connue.
/// Renvoie `Err(ApiError::InvalidAddress)` (code `2010`) sinon.
///
/// # Examples
///
/// ```
/// use pms_server::api_fn::recipient::validate_recipient_address;
/// use pms_wallet::{SignerBackend, Wallet};
///
/// let w = Wallet::from_seed(&[2u8; 32], None).unwrap();
/// // Forme canonique bech32m : OK.
/// assert!(validate_recipient_address(&w.get_address("8e")).is_ok());
/// // Forme SDK (pubkey hex minuscule) : OK.
/// assert!(validate_recipient_address(&w.public_key_hex).is_ok());
/// // Typo / garbage : rejeté.
/// assert!(validate_recipient_address("8e1zzzznot-an-address").is_err());
/// assert!(validate_recipient_address("").is_err());
/// ```
pub fn validate_recipient_address(to: &str) -> Result<(), ApiError> {
    let t = to.trim();
    if t.is_empty() {
        return Err(ApiError::InvalidAddress {
            addr: to.to_string(),
        });
    }

    // La règle du consensus (0.40.0, `output_form::is_output_address_form`),
    // plus deux restrictions HTTP : pas de réserve de sponsorisation (`spool1`,
    // alimentée par `SponsorDeposit`), et la forme hex en minuscules avec un
    // `0x` minuscule au plus (la coin-selection indexe la forme minuscule).
    // Tout ce que la route accepte, le consensus l'accepte donc aussi.
    let hex_form = pms_wallet::decode_address(t).is_err() && !t.starts_with(MULTISIG_ADDR_PREFIX);
    let lower_hex = || is_lower_hex(t.strip_prefix("0x").unwrap_or(t));
    if is_output_address_form(t) && !t.starts_with(SPONSOR_POOL_PREFIX) && (!hex_form || lower_hex()) {
        return Ok(());
    }

    Err(ApiError::InvalidAddress {
        addr: to.to_string(),
    })
}

/// Variante « tuple » de [`validate_recipient_address`] pour les handlers legacy
/// qui renvoient `impl IntoResponse` (pas encore migrés à `ApiError` + `?`).
///
/// Renvoie `Some(rejet)` si `to` n'est pas une forme dépensable, `None` sinon.
/// Le status/message/code sont **dérivés de `ApiError::InvalidAddress`** → une
/// seule source de vérité : pas de `2010` codé en dur ni de message divergent
/// avec les handlers migrés (règle du repo : toute erreur passe par `ApiError`).
pub fn reject_bad_recipient(to: &str) -> Option<(StatusCode, Json<Value>)> {
    validate_recipient_address(to).err().map(|e| {
        (
            e.http_status(),
            Json(json!({ "error": e.public_message(), "code": e.code() })),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_core::validations::conditions::multisig_address;
    use pms_wallet::{SignerBackend, Wallet};

    #[test]
    fn accepts_bech32m_canonical() {
        let w = Wallet::from_seed(&[3u8; 32], None).unwrap();
        let addr = w.get_address("8e");
        println!("bech32m={addr}");
        assert!(validate_recipient_address(&addr).is_ok());
    }

    #[test]
    fn accepts_raw_secp_pubkey_lowercase_and_0x() {
        let w = Wallet::from_seed(&[4u8; 32], None).unwrap();
        let pk = w.public_key_hex.clone();
        println!("pubkey={pk}");
        assert!(
            validate_recipient_address(&pk).is_ok(),
            "bare lowercase pubkey"
        );
        assert!(
            validate_recipient_address(&format!("0x{pk}")).is_ok(),
            "0x-prefixed"
        );
    }

    #[test]
    fn accepts_multisig_address() {
        let a = multisig_address(2, &["04aa".into(), "04bb".into()]);
        println!("multisig={a}");
        assert!(validate_recipient_address(&a).is_ok());
    }

    #[test]
    fn rejects_uppercase_pubkey_hex() {
        // Casse non canonique : re-piégerait les fonds (index case-sensitive,
        // spend_address_forms produit la forme minuscule) → rejet fail-fast.
        let w = Wallet::from_seed(&[5u8; 32], None).unwrap();
        let upper = w.public_key_hex.to_uppercase();
        println!("UPPER pubkey={upper}");
        let r = validate_recipient_address(&upper);
        println!("→ {r:?}");
        assert!(
            r.is_err(),
            "uppercase hex must be rejected (non-canonical case)"
        );
    }

    #[test]
    fn rejects_bech32m_with_bad_checksum() {
        let w = Wallet::from_seed(&[6u8; 32], None).unwrap();
        let mut addr = w.get_address("8e");
        // Corrompt le dernier caractère (checksum bech32m) → typo réaliste.
        let last = addr.pop().unwrap();
        addr.push(if last == 'q' { 'p' } else { 'q' });
        println!("corrupted bech32m={addr}");
        assert!(
            validate_recipient_address(&addr).is_err(),
            "bad checksum must be rejected"
        );
    }

    #[test]
    fn rejects_truncated_pubkey_and_garbage() {
        assert!(
            validate_recipient_address("04deadbeef").is_err(),
            "trop court pour une pubkey"
        );
        assert!(validate_recipient_address("not-an-address").is_err());
        assert!(validate_recipient_address("").is_err());
        assert!(validate_recipient_address("   ").is_err());
        // 65 octets hex mais point hors-courbe (04 + 128 zéros) → rejeté.
        let off_curve = format!("04{}", "0".repeat(128));
        println!("off-curve len={}", off_curve.len());
        assert!(
            validate_recipient_address(&off_curve).is_err(),
            "point hors-courbe rejeté"
        );
    }

    /// 0.40.0 : la route n'accepte qu'un sous-ensemble de ce que le consensus
    /// accepte (`output_form::is_output_address_form`) — un paiement accepté
    /// ici n'est jamais refusé au bloc pour son adresse — et elle refuse en
    /// plus la réserve `spool1` et la forme hex en majuscules.
    #[test]
    fn the_route_accepts_a_subset_of_the_consensus_forms() {
        use pms_core::validations::output_form::is_output_address_form;
        let w = Wallet::from_seed(&[9u8; 32], None).unwrap();
        let pk = w.public_key_hex.clone();
        let msig = multisig_address(1, &[pk.clone()]);
        let spool = pms_types::sponsor_pool_address("gold");
        let cases = [
            (w.get_address("8e"), true, true),
            (pk.clone(), true, true),
            (format!("0x{pk}"), true, true),
            (msig, true, true),
            (pk.to_uppercase(), false, true),
            (format!("0X{pk}"), false, true),
            (spool, false, true),
            (format!("0x0x{pk}"), false, false),
            ("alice".to_string(), false, false),
        ];
        for (addr, route, consensus) in cases {
            let r = validate_recipient_address(&addr).is_ok();
            let c = is_output_address_form(&addr);
            println!("{:.24}… route={r} consensus={c}", addr);
            assert_eq!((r, c), (route, consensus), "{addr}");
            assert!(!r || c, "route ⊂ consensus: {addr}");
        }
    }
}
