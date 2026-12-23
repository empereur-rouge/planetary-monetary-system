//! Politique de gouvernance — palier minimum par paramètre + asymétrie
//! *tighten-now / loosen-later* (`pms-spec-governance-timelock.md` §2-§3).
//!
//! Deux règles structurent quel timelock s'applique à une proposition :
//!
//! 1. **Palier minimum par paramètre** ([`min_tier`]) — chaque `ConfigUpdate`
//!    exige un palier d'impact MINIMUM. On ne peut pas faire passer un changement
//!    du couloir d'émission (Constitution, 45 j) en « Operator 7 j ». Le palier
//!    est *déclaré* par le proposant mais *validé* `>= min_tier` au protocole.
//!
//! 2. **Asymétrie tighten/loosen** ([`direction`], [`required_timelock_ms`]) —
//!    **resserrer** (réduire un risque pour les détenteurs : couper le mint,
//!    baisser un plafond) peut être **instantané** ; **desserrer** (augmenter un
//!    risque : reprendre le mint, hausser un plafond) exige le timelock **plein**
//!    du palier. On n'attend pas 45 j pour stopper une fuite, mais on attend 45 j
//!    pour s'autoriser à émettre plus.
//!
//! La direction est calculée par le PROTOCOLE (persist) à partir de la config
//! courante, pas déclarée par le proposant — un proposant ne peut donc pas
//! réclamer un timelock instantané pour un desserrage. La validation re-dérive
//! l'`enact_after` attendu et rejette toute incohérence.

use crate::governance::GovernanceTier;
use crate::runtime::{ConfigUpdate, RuntimeConfig};
use rust_decimal::Decimal;

/// Sens d'un changement vis-à-vis du **risque pour les détenteurs**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Resserre (réduit un risque) — éligible au timelock instantané (urgence).
    Tighten,
    /// Desserre (augmente un risque) — exige le timelock plein du palier.
    Loosen,
}

/// Palier d'impact MINIMUM requis pour modifier ce paramètre (table §2).
///
/// Défaut sûr : tout ce qui touche le pouvoir de mint = au moins `Policy` ;
/// la distribution / le burn / les voies = `Policy` ; le calibrage de fees =
/// `Operator`. (Le couloir d'émission `SetEmissionCorridor` = `Constitution`
/// sera ajouté en P3 avec sa variante.)
pub fn min_tier(update: &ConfigUpdate) -> GovernanceTier {
    match update {
        // ── Constitution : le couloir d'émission (la classe « inviolable ») ──
        ConfigUpdate::SetEmissionCorridor { .. } => GovernanceTier::Constitution,
        // Le mode restreint décrit les DROITS DES PORTEURS sur leurs avoirs
        // (boucle fermée : pas de pair-à-pair, pas de bridge, pas de custody),
        // pas un calibrage d'exploitation. Le lever élargit unilatéralement ce
        // que les avoirs déjà émis permettent de faire — c'est la classe
        // inviolable, au même titre que le couloir d'émission. 45 jours.
        ConfigUpdate::SetRestrictedMode { .. } => GovernanceTier::Constitution,
        // Hausser le plafond d'accepteurs, c'est élargir la boucle — donc
        // matériellement le même acte que lever le mode. Même palier, sinon le
        // plafond deviendrait la porte de sortie à bas coût qu'on vient de fermer.
        ConfigUpdate::SetMaxAcceptors { .. } => GovernanceTier::Constitution,
        // Le profil de lancement dit ce que la monnaie peut faire (argent réel,
        // prix, rémunération, vote) : la classe inviolable. 45 jours pour le quitter.
        ConfigUpdate::SetLaunchProfile { .. } => GovernanceTier::Constitution,
        // Chaque interrupteur porte son palier (Constitution pour tout ce que
        // `closed_loop` interdit, Policy pour les règlements de jeu).
        ConfigUpdate::SetFeature { feature, .. } => feature.governance_tier(),
        // Les limites de transfert bornent ce qu'une adresse peut faire de ses
        // avoirs au quotidien : une règle d'usage, pas la nature de la monnaie.
        // 15 jours pour les relever.
        ConfigUpdate::SetTransferLimits { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetGamePolicy { .. } => GovernanceTier::Policy,
        // Rémunérer les avoirs touche à la nature de la monnaie (interdit sous
        // `closed_loop`, comme son interrupteur) : classe inviolable.
        ConfigUpdate::SetHolderRewardCorridor { .. } => GovernanceTier::Constitution,
        ConfigUpdate::SetNativeHolderRewardPolicy { .. } => GovernanceTier::Constitution,
        // L'autorité froide décide de qui peut desserrer : classe inviolable.
        ConfigUpdate::SetAuthority { .. } => GovernanceTier::Constitution,

        // ── Politique : pouvoir de mint, distribution, burn, voies ──
        ConfigUpdate::SetMintEnabled { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetMaxMint { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetCoordinatorFee { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetTreasuryFee { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetFeeDistribution { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetBurnRate { .. } => GovernanceTier::Policy,
        ConfigUpdate::SetMintFee { .. } => GovernanceTier::Policy,

        // ── Operator : calibrage opérationnel (fees, anti-spam) ──
        ConfigUpdate::SetFeeRate { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetBaseFee { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetMinPow { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetFeeTiers { .. } => GovernanceTier::Operator,
        ConfigUpdate::ClearFeeTiers => GovernanceTier::Operator,
        ConfigUpdate::SetTokenCreationFee { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetNftMintFee { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetNftFeeExemptTypes { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetContractDeploymentFee { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetStorageFeePerKb { .. } => GovernanceTier::Operator,
        ConfigUpdate::SetDynamicFee { .. } => GovernanceTier::Operator,
        // Le couloir du `gas_rate` (2.9) borne un prix déclaré par les
        // émetteurs : calibrage anti-abus, pas pouvoir de mint ni distribution.
        ConfigUpdate::SetGasRateCorridor { .. } => GovernanceTier::Operator,
        // La franchise est une SUBVENTION du réseau : elle engage la trésorerie
        // commune, pas un simple calibrage de frais. Palier Politique.
        ConfigUpdate::SetGasFranchise { .. } => GovernanceTier::Policy,

        // ── Batch : le palier le plus élevé de ses composants ──
        ConfigUpdate::BatchUpdate(updates) => updates
            .iter()
            .map(min_tier)
            .max()
            .unwrap_or(GovernanceTier::Operator),
    }
}

/// Sens du changement relativement à la config COURANTE (risque détenteurs).
///
/// Seuls les paramètres liés à l'émission ont un *tighten* éligible à l'instant
/// (couper/réduire le mint). Tout le reste est traité comme `Loosen` (timelock
/// plein) — défaut conservateur : un paramètre dont le sens n'est pas clairement
/// « réducteur de risque » ne mérite pas le passe-droit d'urgence.
pub fn direction(update: &ConfigUpdate, current: &RuntimeConfig) -> Direction {
    match update {
        // Couper le mint resserre ; le reprendre desserre.
        ConfigUpdate::SetMintEnabled { enabled } => {
            if *enabled {
                Direction::Loosen
            } else {
                Direction::Tighten
            }
        }
        // Fermer la boucle resserre (les porteurs perdent le pair-à-pair, le
        // bridge et la voie custodiale) ⇒ instantané : on n'attend pas 45 jours
        // pour tenir un engagement de restriction. L'ouvrir desserre, et c'est
        // le desserrage le plus lourd du moteur : il rend négociables des avoirs
        // qui ne l'étaient pas, pour TOUS les porteurs, sans leur accord. Le
        // préavis de 45 j leur ouvre un droit de sortie avant que ça n'arrive.
        ConfigUpdate::SetRestrictedMode { enabled } => {
            if *enabled {
                Direction::Tighten
            } else {
                Direction::Loosen
            }
        }
        // Entrer en boucle fermée resserre (instantané) ; la quitter desserre.
        ConfigUpdate::SetLaunchProfile { profile, .. } => match profile {
            crate::LaunchProfile::ClosedLoop => Direction::Tighten,
            crate::LaunchProfile::Open => Direction::Loosen,
        },
        // Éteindre un interrupteur resserre (instantané) ; l'allumer desserre.
        ConfigUpdate::SetFeature { enabled, .. } => {
            if *enabled {
                Direction::Loosen
            } else {
                Direction::Tighten
            }
        }
        // Poser un plafond là où il n'y en avait aucun, ou l'abaisser, RESSERRE
        // (moins d'accepteurs possibles) ⇒ instantané. Le hausser ou le retirer
        // DESSERRE ⇒ timelock plein. Le défaut `None` vaut « aucune limite »,
        // donc poser la première borne est bien un resserrage — à l'inverse du
        // couloir d'émission, dont le défaut est plus restrictif que l'absence.
        ConfigUpdate::SetMaxAcceptors { max } => match (current.max_acceptors, *max) {
            (Some(cur), Some(new)) if new <= cur => Direction::Tighten,
            (None, Some(_)) => Direction::Tighten,
            _ => Direction::Loosen,
        },
        // Baisser le plafond par bloc resserre ; le hausser desserre.
        ConfigUpdate::SetMaxMint { amount } => {
            if *amount < current.max_mint_per_block {
                Direction::Tighten
            } else {
                Direction::Loosen
            }
        }
        // Couloir d'émission : baisser le plafond ET la cible resserre (moins de
        // dilution possible) ⇒ instantané ; toute hausse desserre ⇒ timelock plein.
        // Si le couloir n'est pas encore gouverné (valeurs `None`, on retombe sur
        // le boot), on traite par défaut comme un DESSERRAGE : le premier passage
        // sous gouvernance prend le timelock plein (conservateur).
        //
        // Les QUATRE champs comptent (0.35.0 A1) : hausser le PLANCHER force une
        // émission minimale plus forte (le taux effectif est clampé vers le haut),
        // et changer la DURÉE d'epoch déplace l'index d'epoch — ce qui peut ouvrir
        // un budget neuf immédiatement. Seul un couloir dont aucune borne ne monte
        // ET dont l'epoch est inchangé est un resserrage.
        ConfigUpdate::SetEmissionCorridor {
            ceiling_bps,
            floor_bps,
            target_bps,
            epoch_duration_sec,
        } => match (
            current.emission_ceiling_bps,
            current.emission_target_bps,
            current.emission_floor_bps,
            current.emission_epoch_duration_sec,
        ) {
            (Some(cur_ceiling), Some(cur_target), Some(cur_floor), Some(cur_epoch))
                if *ceiling_bps <= cur_ceiling
                    && *target_bps <= cur_target
                    && *floor_bps <= cur_floor
                    && *epoch_duration_sec == cur_epoch =>
            {
                Direction::Tighten
            }
            _ => Direction::Loosen,
        },
        // Couloir du `gas_rate` (2.9) : POSER ou RESSERRER des bornes réduit ce
        // qu'un émetteur peut déclarer — donc ce qu'il peut faire brûler à ses
        // utilisateurs en mode Disabled/Preferred ⇒ resserrage, instantané.
        // Élargir ou retirer une borne rouvre cette latitude ⇒ timelock plein.
        // Passer d'aucune borne à une borne est bien un resserrage (le défaut
        // `None` = aucune limite), à l'inverse du couloir d'émission dont le
        // défaut est le boot config, plus restrictif que l'absence.
        ConfigUpdate::SetGasRateCorridor { min, max } => {
            let dec = |o: &Option<String>| {
                o.as_deref()
                    .map(str::trim)
                    .and_then(|s| rust_decimal::Decimal::from_str_exact(s).ok())
            };
            // Une borne resserre si elle se durcit ; poser une borne là où il
            // n'y en avait aucune resserre (défaut `None` = aucune limite) ;
            // retirer une borne existante desserre. Exprimé UNE fois, appliqué
            // aux deux côtés — deux blocs jumeaux se désynchronisent.
            let tightens = |cur: Option<Decimal>,
                            new: Option<Decimal>,
                            harder: fn(Decimal, Decimal) -> bool| {
                match (cur, new) {
                    (Some(c), Some(n)) => harder(n, c),
                    (Some(_), None) => false,
                    _ => true,
                }
            };
            let min_ok = tightens(dec(&current.gas_rate_min), dec(min), |n, c| n >= c);
            let max_ok = tightens(dec(&current.gas_rate_max), dec(max), |n, c| n <= c);
            if min_ok && max_ok {
                Direction::Tighten
            } else {
                Direction::Loosen
            }
        }
        // Limites de transfert : cf. `TransferLimits::direction_to` (baisser,
        // poser une limite ou retirer une exemption resserre ; le reste desserre).
        ConfigUpdate::SetTransferLimits { limits } => {
            current.transfer_limits.direction_to(limits)
        }
        // Jeu : cf. `GamePolicy::direction` (créer, ajouter une clé ou monter
        // une borne desserre ; retirer ou baisser resserre).
        ConfigUpdate::SetAuthority { authority } => {
            crate::AuthoritySet::direction(current.authority.as_deref(), authority.as_ref())
        }
        ConfigUpdate::SetGamePolicy { asset_id, policy } => crate::GamePolicy::direction(
            current.game_settlement.get(asset_id),
            policy.as_ref(),
        ),
        // Récompenses (0.40.0 B3) : cf. `HolderRewardCorridor::direction` et
        // `HolderRewardPolicy::direction` (rien ne peut émettre plus ⇒ resserre).
        ConfigUpdate::SetHolderRewardCorridor { corridor } => crate::HolderRewardCorridor::direction(
            current.holder_rewards_corridor.as_ref(),
            corridor.as_ref(),
        ),
        ConfigUpdate::SetNativeHolderRewardPolicy { policy } => crate::HolderRewardPolicy::direction(
            current.native_holder_rewards.as_ref(),
            policy.as_ref(),
        ),
        // Un batch est tighten SEULEMENT si TOUS ses composants le sont (sinon un
        // desserrage caché passerait en instantané).
        ConfigUpdate::BatchUpdate(updates) => {
            if !updates.is_empty()
                && updates
                    .iter()
                    .all(|u| direction(u, current) == Direction::Tighten)
            {
                Direction::Tighten
            } else {
                Direction::Loosen
            }
        }
        // Tout le reste : pas de passe-droit d'urgence.
        _ => Direction::Loosen,
    }
}

/// Timelock requis (ms) pour ce changement, vu la config courante + le palier
/// déclaré.
///
/// - `Tighten` ⇒ **0** (instantané) : `enact_after == announced_at`.
/// - `Loosen`  ⇒ durée pleine du palier déclaré (`tier.default_duration_ms()`).
///
/// C'est la fonction PARTAGÉE par le handler `propose` (qui en dérive
/// `enact_after`) et la validation persist (qui re-vérifie l'égalité) — un seul
/// point de vérité pour éviter toute divergence.
pub fn required_timelock_ms(
    update: &ConfigUpdate,
    current: &RuntimeConfig,
    declared_tier: GovernanceTier,
) -> u64 {
    match direction(update, current) {
        Direction::Tighten => 0,
        Direction::Loosen => declared_tier.default_duration_ms(),
    }
}

/// Préavis manquant pour appliquer un changement maintenant (cf. [`notice_elapsed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticeShortfall {
    /// Préavis exigé par la config COURANTE (ms) — 0 si le changement resserre.
    pub required_ms: u64,
    /// Instant à partir duquel le changement pourra s'appliquer (ms epoch).
    pub due_ms: u64,
}

/// LA règle d'application d'un changement de config, partagée par le bloc
/// `ConfigUpdate` brut et le `GovernanceEnact` : un changement ne s'applique à
/// `now_ms` que si le préavis exigé **par la config courante** est écoulé depuis
/// son annonce, et jamais avant l'`enact_after` figé à la proposition.
///
/// `due = max(enact_after_ms, announced_at_ms + required_timelock_ms(update, current, tier))`
///
/// - **Bloc brut** : annoncé à l'instant (`announced_at = enact_after = now`),
///   palier `min_tier(update)`. Comme chaque palier a une durée non nulle, il ne
///   passe que si le changement **resserre** (préavis requis 0).
/// - **Enact** : valeurs de la proposition. Une proposition instantanée devenue
///   un desserrage parce que la config a bougé exige désormais le préavis plein
///   depuis son annonce.
///
/// L'appelant évalue cette règle sur la config exacte qu'il va modifier, sous le
/// verrou d'écriture (`ConfigStorage::apply_config_update_checked`).
pub fn notice_elapsed(
    update: &ConfigUpdate,
    current: &RuntimeConfig,
    tier: GovernanceTier,
    announced_at_ms: u64,
    enact_after_ms: u64,
    now_ms: u64,
) -> Result<(), NoticeShortfall> {
    let required_ms = required_timelock_ms(update, current, tier);
    let due_ms = enact_after_ms.max(announced_at_ms.saturating_add(required_ms));
    if now_ms >= due_ms {
        Ok(())
    } else {
        Err(NoticeShortfall {
            required_ms,
            due_ms,
        })
    }
}

/// Valide que le palier déclaré respecte le minimum du paramètre (table §2).
///
/// Retourne `Err(message)` si `declared_tier < min_tier(update)` — le message
/// est non-sensible (noms de palier), remonté à l'opérateur (code `3071`).
pub fn validate_tier(update: &ConfigUpdate, declared_tier: GovernanceTier) -> Result<(), String> {
    let required = min_tier(update);
    if declared_tier < required {
        return Err(format!(
            "governance tier too low: {} requires at least tier {} (declared {})",
            update.description(),
            required.as_str(),
            declared_tier.as_str()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Config par défaut pour les tests de direction (max_mint_per_block = 1_000_000).
    fn cfg() -> RuntimeConfig {
        RuntimeConfig::default()
    }

    #[test]
    fn min_tier_table_golden() {
        // Golden hardcodés (anti-tautologie) : les paliers attendus par paramètre.
        assert_eq!(
            min_tier(&ConfigUpdate::SetFeeRate { bps: 100 }),
            GovernanceTier::Operator
        );
        assert_eq!(
            min_tier(&ConfigUpdate::SetBurnRate { bps: 100 }),
            GovernanceTier::Policy
        );
        assert_eq!(
            min_tier(&ConfigUpdate::SetMintEnabled { enabled: true }),
            GovernanceTier::Policy
        );
        assert_eq!(
            min_tier(&ConfigUpdate::SetMaxMint { amount: 5 }),
            GovernanceTier::Policy
        );
        // Batch = max des composants (Operator + Policy ⇒ Policy).
        let batch = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetFeeRate { bps: 1 },
            ConfigUpdate::SetBurnRate { bps: 1 },
        ]);
        assert_eq!(min_tier(&batch), GovernanceTier::Policy);
        println!(
            "min_tier: fee=Operator, burn=Policy, mint_enabled=Policy, batch(op,pol)=Policy ✓"
        );
    }

    #[test]
    fn emission_corridor_is_constitution_and_directional() {
        let corridor = |c: u32, t: u32| ConfigUpdate::SetEmissionCorridor {
            ceiling_bps: c,
            floor_bps: 0,
            target_bps: t,
            epoch_duration_sec: 86_400,
        };
        // Le couloir d'émission = Constitution (la classe inviolable, G4 pour le couloir).
        assert_eq!(min_tier(&corridor(2000, 200)), GovernanceTier::Constitution);

        // Direction : avec un couloir déjà gouverné (ceiling 1000, target 200) —
        // baisser ceiling ET target = tighten ; toute hausse = loosen.
        // Un couloir gouverné a toujours ses QUATRE champs posés
        // (`SetEmissionCorridor` les écrit ensemble).
        let mut c = cfg();
        c.emission_ceiling_bps = Some(1000);
        c.emission_target_bps = Some(200);
        c.emission_floor_bps = Some(0);
        c.emission_epoch_duration_sec = Some(86_400);
        assert_eq!(
            direction(&corridor(500, 100), &c),
            Direction::Tighten,
            "baisse ceiling+target = tighten"
        );
        // 0.35.0 A1 — hausser le PLANCHER force plus d'émission : desserrage,
        // même si ceiling et target ne bougent pas (le taux effectif est clampé
        // vers le haut par le plancher).
        let raise_floor = ConfigUpdate::SetEmissionCorridor {
            ceiling_bps: 1000,
            floor_bps: 200,
            target_bps: 200,
            epoch_duration_sec: 86_400,
        };
        assert_eq!(
            direction(&raise_floor, &c),
            Direction::Loosen,
            "hausse floor = loosen"
        );
        // Changer la durée d'epoch déplace l'index d'epoch (budget neuf possible
        // tout de suite) : desserrage, même vers une durée plus longue.
        let other_epoch = ConfigUpdate::SetEmissionCorridor {
            ceiling_bps: 500,
            floor_bps: 0,
            target_bps: 100,
            epoch_duration_sec: 172_800,
        };
        assert_eq!(
            direction(&other_epoch, &c),
            Direction::Loosen,
            "changement d'epoch = loosen"
        );
        // Un couloir partiellement posé (champ manquant) ne peut pas être comparé
        // borne à borne : défaut conservateur = loosen.
        let mut partial = c.clone();
        partial.emission_floor_bps = None;
        assert_eq!(
            direction(&corridor(500, 100), &partial),
            Direction::Loosen,
            "floor inconnu = loosen"
        );
        assert_eq!(
            direction(&corridor(2000, 200), &c),
            Direction::Loosen,
            "hausse ceiling = loosen"
        );
        assert_eq!(
            direction(&corridor(1000, 400), &c),
            Direction::Loosen,
            "hausse target = loosen"
        );

        // Premier passage sous gouvernance (couloir None) = loosen (timelock plein).
        let fresh = cfg();
        assert!(fresh.emission_ceiling_bps.is_none());
        assert_eq!(
            direction(&corridor(500, 100), &fresh),
            Direction::Loosen,
            "first governance set = loosen"
        );
        println!(
            "corridor: min_tier=Constitution; lower=Tighten, raise ceiling/target/floor=Loosen, epoch change=Loosen, first-set=Loosen ✓"
        );
    }

    /// Le mode restreint (protocole 2.10) : palier Constitution + asymétrie.
    ///
    /// C'est le test qui porte la promesse réglementaire : **fermer la boucle est
    /// instantané, l'ouvrir coûte 45 jours de préavis public**. Si cette
    /// assertion tombe, l'engagement « le porteur ne peut utiliser ses avoirs que
    /// dans le réseau limité » n'en est plus un.
    #[test]
    fn restricted_mode_is_constitution_and_asymmetric() {
        const DAY_MS: u64 = 86_400_000;
        let on = ConfigUpdate::SetRestrictedMode { enabled: true };
        let off = ConfigUpdate::SetRestrictedMode { enabled: false };
        let c = cfg();

        // Palier : la classe inviolable, comme le couloir d'émission.
        assert_eq!(min_tier(&on), GovernanceTier::Constitution);
        assert_eq!(min_tier(&off), GovernanceTier::Constitution);

        // Direction : fermer resserre, ouvrir desserre.
        assert_eq!(
            direction(&on, &c),
            Direction::Tighten,
            "fermer la boucle = resserrage"
        );
        assert_eq!(
            direction(&off, &c),
            Direction::Loosen,
            "ouvrir la boucle = desserrage"
        );

        // Timelock, valeurs golden hardcodées (anti-tautologie : 45 j en ms).
        assert_eq!(
            required_timelock_ms(&on, &c, GovernanceTier::Constitution),
            0,
            "activer le mode restreint doit être instantané"
        );
        assert_eq!(
            required_timelock_ms(&off, &c, GovernanceTier::Constitution),
            3_888_000_000,
            "lever le mode restreint doit coûter 45 jours pleins"
        );
        assert_eq!(
            3_888_000_000u64,
            45 * DAY_MS,
            "le golden doit bien valoir 45 jours"
        );

        // On ne peut pas déclasser la levée en palier court.
        for weak in [GovernanceTier::Operator, GovernanceTier::Policy] {
            let err = validate_tier(&off, weak).unwrap_err();
            println!("validate_tier(lever, {}) → Err: {err}", weak.as_str());
            assert!(
                err.contains("requires at least tier constitution"),
                "le refus doit nommer le palier exigé: {err}"
            );
        }
        assert!(validate_tier(&off, GovernanceTier::Constitution).is_ok());

        println!(
            "restricted_mode: min_tier=Constitution ; activer=0ms (instant) ; lever={} ms (45 j) ✓",
            required_timelock_ms(&off, &c, GovernanceTier::Constitution)
        );
    }

    /// Un desserrage ne doit pas pouvoir se cacher dans un batch de resserrages.
    ///
    /// Scénario d'attaque : proposer `[couper le mint (tighten), lever le mode
    /// restreint (loosen)]` en espérant que le batch hérite du passe-droit
    /// instantané. Le batch doit rester `Loosen`, et son palier minimum doit
    /// monter à Constitution.
    #[test]
    fn lifting_the_restriction_cannot_hide_in_a_batch() {
        const DAY_MS: u64 = 86_400_000;
        let c = cfg();
        let sneaky = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false }, // tighten, instantané seul
            ConfigUpdate::SetRestrictedMode { enabled: false }, // loosen, 45 j
        ]);

        assert_eq!(
            min_tier(&sneaky),
            GovernanceTier::Constitution,
            "le batch hérite du palier le plus élevé de ses composants"
        );
        assert_eq!(
            direction(&sneaky, &c),
            Direction::Loosen,
            "un seul composant desserrant suffit à retirer le passe-droit"
        );
        assert_eq!(
            required_timelock_ms(&sneaky, &c, GovernanceTier::Constitution),
            3_888_000_000,
            "le batch doit coûter les 45 jours pleins"
        );

        // Et le batch tout-resserrage reste bien instantané (pas de faux positif).
        let honest = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false },
            ConfigUpdate::SetRestrictedMode { enabled: true },
        ]);
        assert_eq!(direction(&honest, &c), Direction::Tighten);
        assert_eq!(
            required_timelock_ms(&honest, &c, GovernanceTier::Constitution),
            0
        );

        println!(
            "batch [mint_off + lever] → Loosen, {} ms (45 j) ; batch [mint_off + fermer] → Tighten, 0 ms ✓",
            45 * DAY_MS
        );
    }

    /// Le plafond d'accepteurs referme la porte de sortie à bas coût.
    ///
    /// Sans lui, l'opérateur annulait l'effet de la boucle fermée en inscrivant
    /// tout le monde comme accepteur — instantanément, pendant que
    /// `restricted_mode` affichait toujours `true`. Le plafond ne prouve pas
    /// qu'un réseau est limité ; il rend la nullification **coûteuse et
    /// publique** au lieu de silencieuse. D'où le même palier que la levée du
    /// mode : sinon le plafond deviendrait lui-même la sortie à bas coût.
    #[test]
    fn acceptor_cap_closes_the_cheap_exit() {
        const DAY_MS: u64 = 86_400_000;
        let mut c = cfg();

        // Même palier que `SetRestrictedMode` : élargir la boucle == la lever.
        assert_eq!(
            min_tier(&ConfigUpdate::SetMaxAcceptors { max: Some(200) }),
            GovernanceTier::Constitution
        );
        assert_eq!(
            min_tier(&ConfigUpdate::SetMaxAcceptors { max: None }),
            GovernanceTier::Constitution
        );

        // Poser la PREMIÈRE borne resserre (le défaut `None` = aucune limite).
        assert!(c.max_acceptors.is_none());
        assert_eq!(
            direction(&ConfigUpdate::SetMaxAcceptors { max: Some(200) }, &c),
            Direction::Tighten,
            "poser une borne là où il n'y en avait aucune = resserrage"
        );

        // Avec une borne en place : baisser resserre, hausser desserre.
        c.max_acceptors = Some(200);
        assert_eq!(
            direction(&ConfigUpdate::SetMaxAcceptors { max: Some(50) }, &c),
            Direction::Tighten
        );
        assert_eq!(
            direction(&ConfigUpdate::SetMaxAcceptors { max: Some(200) }, &c),
            Direction::Tighten,
            "égal n'élargit pas"
        );
        assert_eq!(
            direction(&ConfigUpdate::SetMaxAcceptors { max: Some(10_000) }, &c),
            Direction::Loosen
        );
        // RETIRER la borne est le desserrage maximal — il rouvre l'illimité.
        assert_eq!(
            direction(&ConfigUpdate::SetMaxAcceptors { max: None }, &c),
            Direction::Loosen,
            "retirer le plafond rouvre la nullification silencieuse"
        );

        // Coût : hausser ou retirer = 45 jours pleins, comme lever le mode.
        assert_eq!(
            required_timelock_ms(
                &ConfigUpdate::SetMaxAcceptors { max: None },
                &c,
                GovernanceTier::Constitution
            ),
            3_888_000_000
        );
        assert_eq!(
            required_timelock_ms(
                &ConfigUpdate::SetMaxAcceptors { max: Some(10) },
                &c,
                GovernanceTier::Constitution
            ),
            0,
            "resserrer le plafond doit rester instantané"
        );

        println!(
            "max_acceptors: min_tier=Constitution ; poser/baisser=0ms ; hausser/retirer={} ms (45 j) ✓",
            45 * DAY_MS
        );
    }

    #[test]
    fn tier_ordering_is_increasing_impact() {
        assert!(GovernanceTier::Operator < GovernanceTier::Policy);
        assert!(GovernanceTier::Policy < GovernanceTier::Constitution);
        println!("tier order: Operator < Policy < Constitution ✓");
    }

    #[test]
    fn validate_tier_rejects_below_minimum() {
        // Proposer un SetBurnRate (min Policy) en Operator → rejeté (G4).
        let burn = ConfigUpdate::SetBurnRate { bps: 100 };
        let err = validate_tier(&burn, GovernanceTier::Operator).unwrap_err();
        println!("validate_tier(burn, Operator) → Err: {err}");
        assert!(
            err.contains("requires at least tier policy"),
            "must name the required tier: {err}"
        );
        // Policy ou Constitution → OK.
        assert!(validate_tier(&burn, GovernanceTier::Policy).is_ok());
        assert!(validate_tier(&burn, GovernanceTier::Constitution).is_ok());
    }

    #[test]
    fn direction_tighten_loosen_golden() {
        let c = cfg();
        // Couper le mint = tighten ; le reprendre = loosen.
        assert_eq!(
            direction(&ConfigUpdate::SetMintEnabled { enabled: false }, &c),
            Direction::Tighten
        );
        assert_eq!(
            direction(&ConfigUpdate::SetMintEnabled { enabled: true }, &c),
            Direction::Loosen
        );
        // Baisser le plafond/bloc (< 1_000_000) = tighten ; le hausser = loosen.
        assert_eq!(
            direction(&ConfigUpdate::SetMaxMint { amount: 1 }, &c),
            Direction::Tighten
        );
        assert_eq!(
            direction(&ConfigUpdate::SetMaxMint { amount: 9_000_000 }, &c),
            Direction::Loosen
        );
        // Un fee change n'a pas de passe-droit → loosen.
        assert_eq!(
            direction(&ConfigUpdate::SetFeeRate { bps: 100 }, &c),
            Direction::Loosen
        );
        println!(
            "direction: mint_off=Tighten, mint_on=Loosen, maxmint↓=Tighten, maxmint↑=Loosen, fee=Loosen ✓"
        );
    }

    #[test]
    fn launch_profile_and_features_are_governed_asymmetrically() {
        const DAY: u64 = 86_400_000;
        let c = cfg();
        let enter = ConfigUpdate::SetLaunchProfile {
            profile: crate::LaunchProfile::ClosedLoop,
            genesis_supply: None,
        };
        let leave = ConfigUpdate::SetLaunchProfile {
            profile: crate::LaunchProfile::Open,
            genesis_supply: None,
        };
        let pools_on = ConfigUpdate::SetFeature {
            feature: crate::Feature::MarketPools,
            enabled: true,
        };
        let pools_off = ConfigUpdate::SetFeature {
            feature: crate::Feature::MarketPools,
            enabled: false,
        };
        let game_on = ConfigUpdate::SetFeature {
            feature: crate::Feature::GameSettlement,
            enabled: true,
        };
        let t = |u: &ConfigUpdate| required_timelock_ms(u, &c, min_tier(u));
        println!(
            "enter={} leave={} pools_on={} pools_off={} game_on={} (ms)",
            t(&enter),
            t(&leave),
            t(&pools_on),
            t(&pools_off),
            t(&game_on)
        );
        assert_eq!(min_tier(&enter), GovernanceTier::Constitution);
        assert_eq!(t(&enter), 0, "entering closed_loop is instant");
        assert_eq!(t(&leave), 45 * DAY, "leaving closed_loop costs 45 days");
        assert_eq!(min_tier(&pools_on), GovernanceTier::Constitution);
        assert_eq!(t(&pools_on), 45 * DAY, "a forbidden feature takes 45 days to turn on");
        assert_eq!(t(&pools_off), 0, "turning a feature off is instant");
        assert_eq!(min_tier(&game_on), GovernanceTier::Policy);
        assert_eq!(t(&game_on), 15 * DAY, "game settlement is a Policy switch (15 days)");
    }

    #[test]
    fn notice_elapsed_is_the_single_application_rule() {
        const T: u64 = 1_800_000_000_000; // instant arbitraire (ms)
        const DAY: u64 = 86_400_000;
        let c = cfg();

        // Bloc brut = annoncé à l'instant, palier minimum.
        let raw = |u: &ConfigUpdate| notice_elapsed(u, &c, min_tier(u), T, T, T);
        let mint_off = ConfigUpdate::SetMintEnabled { enabled: false };
        let fee = ConfigUpdate::SetFeeRate { bps: 1 };
        assert_eq!(raw(&mint_off), Ok(()), "raw tighten applies now");
        assert_eq!(
            raw(&fee),
            Err(NoticeShortfall {
                required_ms: 7 * DAY,
                due_ms: T + 7 * DAY
            }),
            "raw loosen needs the Operator notice (7 d)"
        );

        // Enact d'un desserrage : refusé à J+6, accepté à J+7 pile.
        let at = |now| notice_elapsed(&fee, &c, GovernanceTier::Operator, T, T + 7 * DAY, now);
        assert!(at(T + 6 * DAY).is_err(), "before the timelock");
        assert_eq!(at(T + 7 * DAY), Ok(()), "exactly at enact_after");

        // Proposition instantanée (plafond posé à 50) devenue desserrage
        // parce que la config a été abaissée à 5 : exige 45 j depuis l'annonce,
        // même si son enact_after figé vaut l'annonce.
        let mut lowered = cfg();
        lowered.max_acceptors = Some(5);
        let cap50 = ConfigUpdate::SetMaxAcceptors { max: Some(50) };
        let stale = notice_elapsed(&cap50, &lowered, GovernanceTier::Constitution, T, T, T + DAY);
        assert_eq!(
            stale,
            Err(NoticeShortfall {
                required_ms: 45 * DAY,
                due_ms: T + 45 * DAY
            }),
            "stale instant proposal now needs the full Constitution notice"
        );
        println!(
            "notice_elapsed: raw tighten=Ok, raw fee={:?}, stale cap=50 → {:?} ✓",
            raw(&fee),
            stale
        );
    }

    #[test]
    fn required_timelock_asymmetry_golden() {
        let c = cfg();
        const DAY_MS: u64 = 86_400_000;
        // Tighten (couper le mint) → 0 (instantané), quel que soit le palier.
        assert_eq!(
            required_timelock_ms(
                &ConfigUpdate::SetMintEnabled { enabled: false },
                &c,
                GovernanceTier::Constitution
            ),
            0
        );
        // Loosen (reprendre le mint) → durée pleine du palier déclaré (Policy = 15 j).
        assert_eq!(
            required_timelock_ms(
                &ConfigUpdate::SetMintEnabled { enabled: true },
                &c,
                GovernanceTier::Policy
            ),
            15 * DAY_MS
        );
        // Loosen fee en Operator → 7 j.
        assert_eq!(
            required_timelock_ms(
                &ConfigUpdate::SetFeeRate { bps: 100 },
                &c,
                GovernanceTier::Operator
            ),
            7 * DAY_MS
        );
        println!("timelock: mint_off=0 (instant), mint_on(Policy)=15d, fee(Operator)=7d ✓");
    }

    #[test]
    fn batch_tighten_only_if_all_tighten() {
        let c = cfg();
        // Tous tighten → tighten (instant).
        let all_tighten = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false },
            ConfigUpdate::SetMaxMint { amount: 1 },
        ]);
        assert_eq!(direction(&all_tighten, &c), Direction::Tighten);
        // Un loosen caché → tout le batch devient loosen (pas de passe-droit).
        let mixed = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false }, // tighten
            ConfigUpdate::SetFeeRate { bps: 100 },           // loosen
        ]);
        assert_eq!(direction(&mixed, &c), Direction::Loosen);
        // Batch VIDE → Loosen (jamais Tighten par vacuité de `all()`) : un batch
        // vide ne doit pas décrocher un timelock instantané.
        assert_eq!(
            direction(&ConfigUpdate::BatchUpdate(vec![]), &c),
            Direction::Loosen
        );
        println!(
            "batch: all-tighten=Tighten, mixed=Loosen, empty=Loosen (no smuggled/vacuous loosen) ✓"
        );
    }

    /// Limites de transfert (0.35.0 A6) : palier Policy ; poser ou baisser =
    /// 0 ms, relever = 15 jours pleins (goldens hardcodés).
    #[test]
    fn transfer_limits_are_policy_and_directional() {
        let set = |per_day: Option<u32>| ConfigUpdate::SetTransferLimits {
            limits: crate::TransferLimits {
                max_transfers_per_day: per_day,
                ..crate::TransferLimits::default()
            },
        };
        assert_eq!(min_tier(&set(Some(10))), GovernanceTier::Policy);
        let open = cfg();
        let first = required_timelock_ms(&set(Some(10)), &open, GovernanceTier::Policy);
        let mut limited = cfg();
        limited.transfer_limits.max_transfers_per_day = Some(10);
        let lower = required_timelock_ms(&set(Some(5)), &limited, GovernanceTier::Policy);
        let raise = required_timelock_ms(&set(Some(11)), &limited, GovernanceTier::Policy);
        let remove = required_timelock_ms(&set(None), &limited, GovernanceTier::Policy);
        println!("first limit={first}ms lower={lower}ms raise={raise}ms remove={remove}ms");
        assert_eq!(first, 0);
        assert_eq!(lower, 0);
        assert_eq!(raise, 1_296_000_000, "15 days");
        assert_eq!(remove, 1_296_000_000, "15 days");
        // Un batch qui cache un relèvement derrière un resserrage reste un desserrage.
        let batch = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false },
            set(Some(11)),
        ]);
        assert_eq!(direction(&batch, &limited), Direction::Loosen);
    }

    /// Politique de jeu (0.36.0 B1) : palier Policy ; créer = 15 jours,
    /// supprimer ou baisser = instantané. Goldens hardcodés.
    #[test]
    fn game_policy_is_policy_and_directional() {
        let policy = |budget: &str| crate::GamePolicy {
            service_keys: ["02ab".to_string()].into_iter().collect(),
            daily_budget: budget.into(),
            max_per_output: "10".into(),
            max_outputs_per_batch: 100,
            max_per_wallet_per_day: "50".into(),
        };
        let set = |p: Option<crate::GamePolicy>| ConfigUpdate::SetGamePolicy {
            asset_id: "edenite".into(),
            policy: p,
        };
        assert_eq!(min_tier(&set(Some(policy("1000")))), GovernanceTier::Policy);
        let none = cfg();
        let create = required_timelock_ms(&set(Some(policy("1000"))), &none, GovernanceTier::Policy);
        let mut live = cfg();
        live.game_settlement.insert("edenite".into(), policy("1000"));
        let lower = required_timelock_ms(&set(Some(policy("500"))), &live, GovernanceTier::Policy);
        let raise = required_timelock_ms(&set(Some(policy("2000"))), &live, GovernanceTier::Policy);
        let remove = required_timelock_ms(&set(None), &live, GovernanceTier::Policy);
        println!("create={create}ms lower={lower}ms raise={raise}ms remove={remove}ms");
        assert_eq!(create, 1_296_000_000, "15 days");
        assert_eq!(lower, 0);
        assert_eq!(raise, 1_296_000_000, "15 days");
        assert_eq!(remove, 0);
    }
}
