//! Facturation du gaz d'un actif custom, sponsorisée ou non (protocole 2.9 §3).
//!
//! # Le problème que ce module résout
//!
//! Le frais de protocole est libellé en PMS. Un transfert de token custom porte
//! un montant en unités de ce token, que le moteur ne sait pas convertir : il ne
//! connaît aucun prix de marché. Avant 2.9 il le convertissait implicitement au
//! taux 1:1 — un transfert de 1 000 000 EDN exigeait 30 000 PMS.
//!
//! Le pont est le `gas_rate` **déclaré par l'émetteur** : « une unité de mon
//! token vaut X PMS ». Il est borné par un couloir gouverné, parce que l'émetteur
//! a intérêt à sous-déclarer (son pool se vide moins vite) mais pourrait
//! sur-déclarer pour faire brûler le PMS de ses propres utilisateurs dans les
//! modes où c'est l'utilisateur qui paie.

use pms_types_payload::{GasSponsorMode, ResolvedAssetPolicy};
use rust_decimal::Decimal;

/// Qui règle le frais d'une transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GasPayer {
    /// L'utilisateur brûle son propre PMS (comportement historique).
    User,
    /// La réserve de l'émetteur est débitée ; l'utilisateur ne détient aucun PMS.
    Pool,
}

/// Pourquoi une transaction éligible sur le papier ne l'est finalement pas.
/// Chaîne statique : elle finit dans un log, jamais dans un message public
/// (anti-enumeration de la politique d'un émetteur).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// Montant sous le `min_transfer_amount` de l'émetteur — garde anti-spam de
    /// poussière : sans lui, mille transferts d'un satoshi vident un pool.
    BelowMinTransfer,
    /// Frais calculé au-dessus du `max_fee_per_tx_pms` que l'émetteur accepte de
    /// couvrir. Il paie jusqu'à sa borne, pas au-delà.
    AboveMaxFee,
}

/// Devis de gaz : combien, et à la charge de qui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GasQuote {
    pub fee: Decimal,
    pub payer: GasPayer,
    /// Renseigné quand la politique prévoyait le pool mais qu'un garde-fou l'a
    /// écarté — l'appelant décide alors s'il bascule sur l'utilisateur (mode
    /// `Preferred`) ou refuse la transaction (mode `Required`).
    pub ineligible: Option<Ineligible>,
}

/// Calcule le frais de gaz d'un transfert d'actif custom et désigne le payeur.
///
/// ```text
/// fee = clamp( plancher_réseau ,  montant × gas_rate × ratio × congestion ,  max_fee_émetteur )
/// ```
///
/// - **`gas_rate` absent** ⇒ composante proportionnelle nulle : seul le plancher
///   s'applique. C'est le comportement de la phase 0, conservé pour tout asset
///   qui n'a pas déclaré de prix.
/// - **Le plancher gagne toujours.** Un `max_fee_per_tx_pms` inférieur au
///   plancher ne fait pas descendre le frais en dessous : un émetteur ne peut pas
///   sous-coter le coût anti-spam du réseau, il peut seulement refuser de couvrir
///   au-delà de sa borne (et alors la transaction n'est pas sponsorisée).
/// - Le résultat est arrondi à 8 décimales (précision du protocole).
///
/// `user_can_pay` : l'appelant a-t-il constaté que l'utilisateur détient assez de
/// PMS. C'est la seule entrée non dérivable de la politique, d'où son passage en
/// argument plutôt qu'une lecture d'état ici — cette fonction reste pure.
pub fn quote_sponsored_gas(
    policy: &ResolvedAssetPolicy,
    transfer_amount: Decimal,
    floor_pms: Decimal,
    fee_ratio: Decimal,
    congestion_multiplier: Decimal,
    user_can_pay: bool,
) -> GasQuote {
    // 1) Assiette proportionnelle, convertie en PMS par le taux déclaré.
    let proportional = match policy.gas_rate {
        Some(rate) => transfer_amount
            .checked_mul(rate)
            .and_then(|v| v.checked_mul(fee_ratio))
            .unwrap_or(Decimal::MAX),
        None => Decimal::ZERO,
    };
    let scaled = if congestion_multiplier > Decimal::ONE {
        proportional
            .checked_mul(congestion_multiplier)
            .unwrap_or(Decimal::MAX)
    } else {
        proportional
    };

    // 2) Plancher réseau, puis borne de l'émetteur — dans cet ordre, et le
    //    plancher est ré-appliqué pour qu'une borne trop basse ne l'écrase pas.
    let mut fee = scaled.max(floor_pms);
    let mut ineligible = None;
    if let Some(max) = policy.max_fee_per_tx_pms
        && fee > max
    {
        ineligible = Some(Ineligible::AboveMaxFee);
        fee = max.max(floor_pms);
    }
    let fee = fee.round_dp(8);

    // 3) Éligibilité au sponsoring : le montant doit dépasser le minimum que
    //    l'émetteur juge digne d'être sponsorisé.
    if policy
        .min_transfer_amount
        .is_some_and(|min| transfer_amount < min)
    {
        ineligible = Some(Ineligible::BelowMinTransfer);
    }

    // 4) Désignation du payeur.
    let payer = match policy.mode {
        // Le pool n'entre jamais en jeu.
        GasSponsorMode::Disabled => GasPayer::User,
        // Un garde-fou écarté renvoie la charge à l'utilisateur ; le refus, s'il
        // ne peut pas payer, est la décision de l'appelant.
        GasSponsorMode::Preferred | GasSponsorMode::Required if ineligible.is_some() => {
            GasPayer::User
        }
        // L'utilisateur d'abord s'il en a les moyens : l'argent de l'émetteur
        // est préservé pour ceux qui ne détiennent pas de PMS.
        GasSponsorMode::Preferred if user_can_pay => GasPayer::User,
        GasSponsorMode::Preferred | GasSponsorMode::Required => GasPayer::Pool,
    };

    GasQuote {
        fee,
        payer,
        ineligible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_types_payload::SponsorLimits;
    use rust_decimal_macros::dec;

    /// Valeurs par défaut du réseau : `base_fee = 0.0000001`, `fee_rate_bps = 300`.
    const FLOOR: Decimal = dec!(0.0000001);
    const RATIO: Decimal = dec!(0.03);

    fn policy(mode: GasSponsorMode, gas_rate: Option<Decimal>) -> ResolvedAssetPolicy {
        ResolvedAssetPolicy {
            mode,
            gas_rate,
            creator: "pms1creator".into(),
            daily_cap_pms: None,
            per_address_daily_tx: None,
            min_transfer_amount: None,
            max_fee_per_tx_pms: None,
            allowlist_only: false,
        }
    }

    #[test]
    fn gas_rate_is_the_bridge_from_token_units_to_pms() {
        // 1 EDN = 0.0004 PMS. Transférer 100 000 EDN, c'est déplacer 40 PMS de
        // valeur ; le frais est 3 % de ces 40 PMS.
        let p = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        let q = quote_sponsored_gas(&p, dec!(100000), FLOOR, RATIO, Decimal::ONE, false);
        println!("--- 100 000 EDN à 0.0004 PMS/unité ---");
        println!("  valeur transférée : {} PMS", dec!(100000) * dec!(0.0004));
        println!("  frais             : {} PMS (payeur {:?})", q.fee, q.payer);
        assert_eq!(q.fee, dec!(1.2), "100000 × 0.0004 × 3 %");
        assert_eq!(q.payer, GasPayer::Pool);
    }

    #[test]
    fn micro_transfers_stay_proportional_down_to_the_floor() {
        // L'objection à un tarif forfaitaire est qu'il écrase les micro-paiements.
        // Ici le frais reste proportionnel jusqu'au plancher anti-spam, qui n'est
        // atteint que très bas. On teste les deux côtés de la bascule.
        let p = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        let cases = [dec!(1), dec!(0.1), dec!(0.01), dec!(0.001), dec!(0.0001)];
        println!("--- échelle des micro-transferts (1 EDN = 0.0004 PMS, ratio 3 %) ---");
        let mut last = Decimal::MAX;
        for amount in cases {
            let raw = amount * dec!(0.0004) * RATIO;
            let q = quote_sponsored_gas(&p, amount, FLOOR, RATIO, Decimal::ONE, false);
            let mode = if q.fee == FLOOR { "plancher" } else { "proportionnel" };
            println!("  {amount:>8} EDN → brut {raw:.10} → facturé {} PMS ({mode})", q.fee);
            assert!(q.fee >= FLOOR, "jamais sous le plancher réseau");
            assert!(q.fee <= last, "le frais décroît avec le montant");
            last = q.fee;
        }

        // Bascule : 0.01 EDN est encore au-dessus du plancher (1.2e-7 > 1e-7)…
        let above = quote_sponsored_gas(&p, dec!(0.01), FLOOR, RATIO, Decimal::ONE, false);
        assert_eq!(above.fee, dec!(0.00000012), "toujours proportionnel");
        // …0.001 EDN passe dessous et paie le plancher.
        let below = quote_sponsored_gas(&p, dec!(0.001), FLOOR, RATIO, Decimal::ONE, false);
        assert_eq!(below.fee, FLOOR, "sous le plancher, on paie le plancher");
    }

    #[test]
    fn without_gas_rate_only_the_floor_applies() {
        // Un asset qui n'a pas déclaré de prix garde le comportement phase 0 :
        // le moteur ne peut pas le convertir, donc pas de proportionnel.
        let p = policy(GasSponsorMode::Required, None);
        let q = quote_sponsored_gas(&p, dec!(1000000), FLOOR, RATIO, Decimal::ONE, false);
        println!("  1 000 000 unités sans gas_rate → {} PMS", q.fee);
        assert_eq!(q.fee, FLOOR);
    }

    #[test]
    fn issuer_max_fee_caps_exposure_but_cannot_undercut_the_network_floor() {
        let mut p = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        p.max_fee_per_tx_pms = Some(dec!(0.5));
        let big = quote_sponsored_gas(&p, dec!(100000), FLOOR, RATIO, Decimal::ONE, false);
        println!("--- borne de l'émetteur à 0.5 PMS ---");
        println!("  frais brut 1.2 → facturé {} PMS, inéligible={:?}, payeur={:?}",
                 big.fee, big.ineligible, big.payer);
        assert_eq!(big.fee, dec!(0.5), "borné à ce que l'émetteur accepte de couvrir");
        assert_eq!(big.ineligible, Some(Ineligible::AboveMaxFee));
        assert_eq!(big.payer, GasPayer::User, "au-delà de sa borne, l'émetteur ne paie pas");

        // Une borne SOUS le plancher réseau ne peut pas faire descendre le frais.
        let mut sneaky = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        sneaky.max_fee_per_tx_pms = Some(dec!(0.00000001));
        let q = quote_sponsored_gas(&sneaky, dec!(100000), FLOOR, RATIO, Decimal::ONE, false);
        println!("  borne 0.00000001 (sous le plancher) → frais {} PMS", q.fee);
        assert_eq!(q.fee, FLOOR, "un émetteur ne peut pas sous-coter le coût anti-spam du réseau");
    }

    #[test]
    fn dust_below_min_transfer_is_not_sponsored() {
        // LE garde anti-vidange : sans lui, mille transferts d'un satoshi
        // suffisent à brûler la réserve d'un émetteur.
        let mut p = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        p.min_transfer_amount = Some(dec!(1));
        let dust = quote_sponsored_gas(&p, dec!(0.0001), FLOOR, RATIO, Decimal::ONE, false);
        let real = quote_sponsored_gas(&p, dec!(50), FLOOR, RATIO, Decimal::ONE, false);
        println!("--- minimum sponsorisable = 1 EDN ---");
        println!("  0.0001 EDN → payeur {:?} ({:?})", dust.payer, dust.ineligible);
        println!("  50 EDN     → payeur {:?}", real.payer);
        assert_eq!(dust.payer, GasPayer::User, "la poussière n'est PAS sponsorisée");
        assert_eq!(dust.ineligible, Some(Ineligible::BelowMinTransfer));
        assert_eq!(real.payer, GasPayer::Pool);
    }

    #[test]
    fn preferred_spends_the_users_pms_before_the_issuers() {
        let p = policy(GasSponsorMode::Preferred, Some(dec!(0.0004)));
        let rich = quote_sponsored_gas(&p, dec!(50), FLOOR, RATIO, Decimal::ONE, true);
        let broke = quote_sponsored_gas(&p, dec!(50), FLOOR, RATIO, Decimal::ONE, false);
        println!("--- mode Preferred ---");
        println!("  utilisateur avec PMS  → {:?}", rich.payer);
        println!("  utilisateur sans PMS  → {:?}", broke.payer);
        assert_eq!(rich.payer, GasPayer::User, "l'argent de l'émetteur est préservé");
        assert_eq!(broke.payer, GasPayer::Pool);
        assert_eq!(rich.fee, broke.fee, "le montant ne dépend pas du payeur");
    }

    #[test]
    fn disabled_never_touches_the_pool() {
        let p = policy(GasSponsorMode::Disabled, Some(dec!(0.0004)));
        for can_pay in [true, false] {
            let q = quote_sponsored_gas(&p, dec!(50), FLOOR, RATIO, Decimal::ONE, can_pay);
            println!("  Disabled, user_can_pay={can_pay} → {:?}", q.payer);
            assert_eq!(q.payer, GasPayer::User, "un asset non sponsorisé ne touche jamais un pool");
        }
    }

    #[test]
    fn congestion_multiplier_scales_the_proportional_part() {
        let p = policy(GasSponsorMode::Required, Some(dec!(0.0004)));
        let calm = quote_sponsored_gas(&p, dec!(100000), FLOOR, RATIO, Decimal::ONE, false);
        let busy = quote_sponsored_gas(&p, dec!(100000), FLOOR, RATIO, dec!(2.5), false);
        println!("  ×1.0 → {} PMS | ×2.5 → {} PMS", calm.fee, busy.fee);
        assert_eq!(calm.fee, dec!(1.2));
        assert_eq!(busy.fee, dec!(3.0));
    }

    #[test]
    fn resolved_policy_treats_corrupt_amounts_as_absent_not_zero() {
        // Le registre valide le format à l'écriture, donc ce cas n'arrive que sur
        // une base corrompue. Le repli SÛR est « limite absente », jamais « zéro »
        // (qui bloquerait tout) ni « infini » (qui ouvrirait le pool).
        let meta = pms_types_payload::TokenMetadata {
            asset_id: "x".into(), symbol: "X".into(), name: "X".into(), decimals: 8,
            max_supply: None, creator: "c".into(), mint_authority: "c".into(),
            demurrage_bps_per_day: None, collateral_address: None,
            collateral_asset_id: None, collateral_ratio_bps: None,
            royalty_bps: None, royalty_beneficiary: None, royalty_version: 0,
            gas_rate: Some("pas-un-nombre".into()),
            gas_sponsor_mode: Some(GasSponsorMode::Required),
            sponsor_limits: Some(SponsorLimits {
                max_fee_per_tx_pms: Some("???".into()),
                ..Default::default()
            }),
            sponsor_version: 0,
        };
        let rp = meta.resolve_sponsor_policy();
        println!("  gas_rate corrompu → {:?}, max_fee corrompu → {:?}", rp.gas_rate, rp.max_fee_per_tx_pms);
        assert!(rp.gas_rate.is_none());
        assert!(rp.max_fee_per_tx_pms.is_none());
        // Et le devis retombe sur le plancher, sans planter.
        let q = quote_sponsored_gas(&rp, dec!(1000), FLOOR, RATIO, Decimal::ONE, false);
        assert_eq!(q.fee, FLOOR);
    }
}
