//! Forme des montants et des adresses écrits par un bloc (0.40.0, restes de
//! 0.38.0 B7 §5).
//!
//! Deux règles de consensus, appliquées à **chaque** payload clair avant toute
//! lecture d'état, et à la transaction déchiffrée du chemin chiffré :
//!
//! 1. **Borne des montants.** Tout montant écrit (montant d'un output créé,
//!    frais, montant brûlé, bloqué, retiré, prix, quantité) est un décimal dont
//!    la valeur absolue ne dépasse pas [`MAX_AMOUNT`] (10^18). Avant, seules les
//!    routes de transfert la bornaient ; un bloc soumis par `/submit/block` ou
//!    reçu en P2P pouvait porter n'importe quel montant que `Decimal`
//!    représente (jusqu'à ~7,9 × 10^28), assez pour qu'une somme de quelques
//!    outputs déborde. Avec 10^18 par montant et au plus 64 outputs, une somme
//!    d'une transaction reste sous 10^20, loin de la limite de `Decimal`.
//! 2. **Adresses de sortie dépensables.** L'adresse d'un output créé a l'une
//!    des formes qu'une clé peut dépenser ([`is_output_address_form`]). Une
//!    autre forme (`0x0x<pk>`, faute de frappe, garbage) créait un UTXO que
//!    personne ne pourra jamais dépenser : des fonds perdus.
//!
//! Les routes HTTP restent plus strictes (`api_fn::recipient` : hex en
//! minuscules, pas d'adresse de réserve) ; tout ce qu'elles acceptent passe
//! ces règles.

use pms_errors::ValidationError;
use pms_types::{PlainPayload, SPONSOR_POOL_PREFIX, SpendCondition, TxOutput};
use rust_decimal::Decimal;
use std::str::FromStr;

use crate::validations::conditions::MULTISIG_ADDR_PREFIX;

/// Plus grand montant qu'un bloc peut écrire, en unités de l'actif : 10^18.
///
/// Partagé avec les routes de transfert (`MAX_REQUEST_AMOUNT` de
/// `pms-server`), qui le refusent dès la requête (`2020`).
pub const MAX_AMOUNT: u64 = 1_000_000_000_000_000_000;

/// Vérifie qu'un montant écrit est un décimal de valeur absolue au plus
/// [`MAX_AMOUNT`]. Le signe et la positivité restent l'affaire des règles de
/// chaque payload.
///
/// # Examples
///
/// ```
/// use pms_core::validations::output_form::check_amount_bound;
/// assert!(check_amount_bound("1000000000000000000").is_ok());
/// assert!(check_amount_bound("0.000000000000000001").is_ok());
/// assert!(check_amount_bound("1000000000000000000.1").is_err());
/// assert!(check_amount_bound("79228162514264337593543950335").is_err());
/// assert!(check_amount_bound("ten").is_err());
/// ```
pub fn check_amount_bound(raw: &str) -> Result<(), ValidationError> {
    let d = Decimal::from_str(raw).map_err(|_| ValidationError::InvalidAmount {
        reason: format!("amount not a valid decimal: '{raw}'"),
    })?;
    if d.abs() > Decimal::from(MAX_AMOUNT) {
        return Err(ValidationError::InvalidAmount {
            reason: format!("amount above the bound {MAX_AMOUNT}"),
        });
    }
    Ok(())
}

/// `true` si `s` est non vide et uniquement fait de `[0-9a-f]` (hex canonique
/// minuscule). Partagé avec la validation HTTP (`api_fn::recipient`).
pub fn is_lower_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `true` si une clé peut dépenser un output adressé à `addr`.
///
/// Formes admises, exactement celles que les règles de dépense reconnaissent
/// (`ownership::unlock_matches_address`, `conditions`) :
/// - **bech32m** dont le payload fait 52 octets (checksum valide) ;
/// - **clé publique secp256k1 hex** de 33 ou 65 octets, point valide sur la
///   courbe, avec au plus un préfixe `0x`/`0X` et dans n'importe quelle casse
///   (la dépense compare sans tenir compte de la casse) ;
/// - **multisig** `msig1` + 40 hex minuscules (`conditions::multisig_address`) ;
/// - **réserve de sponsorisation** `spool1` + 40 hex minuscules
///   (`sponsor_pool_address`), que dépensent les règles de la réserve.
///
/// Aucun espace autour : aucun producteur n'en écrit, et une adresse ne doit
/// avoir qu'une écriture.
///
/// # Examples
///
/// ```
/// use pms_core::validations::output_form::is_output_address_form;
/// use pms_wallet::{SignerBackend, Wallet};
///
/// let w = Wallet::from_seed(&[7u8; 32], None).unwrap();
/// assert!(is_output_address_form(&w.get_address("pms")));
/// assert!(is_output_address_form(&w.public_key_hex));
/// assert!(is_output_address_form(&format!("0x{}", w.public_key_hex)));
/// assert!(!is_output_address_form(&format!("0x0x{}", w.public_key_hex)));
/// assert!(is_output_address_form(&format!("msig1{}", "ab".repeat(20))));
/// assert!(!is_output_address_form("alice"));
/// assert!(!is_output_address_form(""));
/// ```
pub fn is_output_address_form(addr: &str) -> bool {
    // Vide ou entouré d'espaces : aucun décodage ci-dessous ne l'accepte.
    if pms_wallet::decode_address(addr).is_ok() {
        return true;
    }
    for prefix in [MULTISIG_ADDR_PREFIX, SPONSOR_POOL_PREFIX] {
        if let Some(rest) = addr.strip_prefix(prefix) {
            return rest.len() == 40 && is_lower_hex(rest);
        }
    }
    pms_wallet::is_valid_secp_pubkey_hex(pms_types::strip_hex_prefix(addr))
}

/// Applique les deux règles du module à des outputs créés : montant borné et
/// adresse dépensable.
///
/// Une adresse `msig1…` n'est dépensable que sous la condition MultiSig dont
/// elle est l'engagement (aucune clé ne la déverrouille seule) : sans cette
/// condition, l'output est refusé comme une adresse inconnue.
/// `conditions::validate_output_conditions` vérifie ensuite que l'adresse est
/// bien celle de l'ensemble.
pub fn check_outputs_form(outputs: &[TxOutput]) -> Result<(), ValidationError> {
    for (index, out) in outputs.iter().enumerate() {
        check_amount_bound(&out.amount)?;
        let multisig_without_condition = out.address.starts_with(MULTISIG_ADDR_PREFIX)
            && !matches!(out.spend_condition, Some(SpendCondition::MultiSig { .. }));
        if !is_output_address_form(&out.address) || multisig_without_condition {
            return Err(ValidationError::InvalidOutputAddress { index });
        }
    }
    Ok(())
}

/// Applique les deux règles du module à une transaction : ses outputs et son
/// frais. Pour la transaction déchiffrée du chemin chiffré
/// (`validate_txutxo_full`), qui ne passe pas par [`check_payload_form`].
pub fn check_tx_form(tx: &pms_types::Transaction) -> Result<(), ValidationError> {
    check_outputs_form(&tx.outputs)?;
    check_amount_bound(&tx.fee)
}

/// Applique les deux règles du module à un payload clair : ses outputs créés
/// ([`PlainPayload::outputs`]) et ses autres montants
/// ([`PlainPayload::scalar_amounts`]), et les adresses qu'il nomme hors de ses
/// outputs ([`PlainPayload::scalar_addresses`]). Trois `match` exhaustifs
/// portent la couverture : une nouvelle variante doit y être classée.
pub fn check_payload_form(p: &PlainPayload) -> Result<(), ValidationError> {
    if let Some(outputs) = p.outputs() {
        check_outputs_form(&outputs)?;
    }
    for raw in p.scalar_amounts() {
        check_amount_bound(raw)?;
    }
    // Un futur propriétaire nommé hors des outputs (le destinataire d'un
    // `BridgeLock`) : refusé quand l'output naîtra, le montant resterait
    // verrouillé ici. On le refuse à la source.
    if p.scalar_addresses().into_iter().any(|a| !is_output_address_form(a)) {
        return Err(ValidationError::InvalidDestinationAddress);
    }
    Ok(())
}
