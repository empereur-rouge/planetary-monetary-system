//! Types de gouvernance timelock (plan §4 / `pms-spec-governance-timelock.md`).
//!
//! Un changement de paramètre gouverné passe par un **processus** : une
//! `GovernanceProposal` (annonce, ancrée DAG, timelockée) → délai incompressible
//! par palier d'impact → un `GovernanceEnact` (effet, ancré DAG) qui applique le
//! `ConfigUpdate`. Ici vivent les types partagés (palier, statut, enregistrement
//! stocké). Les payloads DAG sont dans `pms-types-payload`.

use crate::ConfigUpdate;
use serde::{Deserialize, Serialize};

/// Palier d'impact d'un changement gouverné — détermine le timelock (plan §4.2).
///
/// L'ordre des variants (`Operator < Policy < Constitution`) est **signifiant** :
/// `derive(PartialOrd, Ord)` l'utilise pour la comparaison `tier >= palier-min`
/// ([`crate::governance_policy::min_tier`]). Ne jamais réordonner les variants.
///
/// **Tolérance de casse en entrée** : la désérialisation accepte la forme
/// PascalCase (nom de variant : `"Operator"`) ET la forme lowercase (`"operator"`,
/// via `serde(alias)`). C'est volontaire : l'API publique RENVOIE les paliers en
/// lowercase (`as_str`, cf. `/v1/governance/*`), donc un client peut relire un
/// `tier` de réponse et le renvoyer tel quel dans un `propose` sans renormaliser.
/// La SÉRIALISATION reste PascalCase (inchangée : payload DAG + record stockés).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GovernanceTier {
    /// Calibrage opérationnel (fees, anti-spam) — délai court.
    #[serde(alias = "operator")]
    Operator,
    /// Politique (ouvrir une voie, burn rate, taux cible) — délai moyen.
    #[serde(alias = "policy")]
    Policy,
    /// Constitution (le couloir d'émission, le pouvoir de mint, qui gouverne) —
    /// délai long, la classe « règle inviolable ».
    #[serde(alias = "constitution")]
    Constitution,
}

impl GovernanceTier {
    /// Durée par défaut du timelock (ms) — 7 / 15 / 45 jours (plan §4.2 ✅).
    /// Surchargeable par config (testnet raccourci) en phase ultérieure ; les
    /// proposants calculent `enact_after` à partir de cette durée.
    pub fn default_duration_ms(&self) -> u64 {
        const DAY_MS: u64 = 86_400_000;
        match self {
            GovernanceTier::Operator => 7 * DAY_MS,
            GovernanceTier::Policy => 15 * DAY_MS,
            GovernanceTier::Constitution => 45 * DAY_MS,
        }
    }

    /// Label stable (logs, métriques, API).
    pub fn as_str(&self) -> &'static str {
        match self {
            GovernanceTier::Operator => "operator",
            GovernanceTier::Policy => "policy",
            GovernanceTier::Constitution => "constitution",
        }
    }
}

/// Statut d'une proposition dans son cycle de vie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovernanceStatus {
    /// Annoncée, en attente d'expiration du timelock.
    Pending,
    /// Timelock expiré + appliquée (le `ConfigUpdate` a pris effet).
    Enacted,
    /// Annulée pendant le timelock (jamais appliquée).
    Cancelled,
}

impl GovernanceStatus {
    /// Label stable.
    pub fn as_str(&self) -> &'static str {
        match self {
            GovernanceStatus::Pending => "pending",
            GovernanceStatus::Enacted => "enacted",
            GovernanceStatus::Cancelled => "cancelled",
        }
    }
}

/// Enregistrement persisté d'une proposition (CF `governance_proposals`).
///
/// Construit à la persistance d'un bloc `GovernanceProposal` (statut `Pending`),
/// muté à `Enacted` / `Cancelled` par les blocs `GovernanceEnact` /
/// `GovernanceCancel`. Source de vérité requêtable pour
/// `GET /v1/governance/{pending,history}` et pour la validation de l'enact
/// (timelock écoulé).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GovernanceProposalRecord {
    /// `SHA-256(update + tier + announced_at)` — déterministe.
    pub proposal_id: String,
    /// Le changement de config à appliquer à l'enact.
    pub update: ConfigUpdate,
    /// Palier d'impact (→ durée du timelock).
    pub tier: GovernanceTier,
    /// Justification publique de la proposition.
    pub reason: String,
    /// Horodatage de l'annonce (ms) — timestamp du bloc proposal.
    pub announced_at_ms: u64,
    /// Effet autorisé à partir de cet instant (ms) = `announced_at + durée(tier)`.
    /// **Invariant timelock** : un enact à `now < enact_after_ms` est REJETÉ.
    pub enact_after_ms: u64,
    /// Statut courant.
    pub status: GovernanceStatus,
    /// Block id du bloc `GovernanceProposal` qui a annoncé ce changement. Permet
    /// d'indexer les blocs de gouvernance sans scanner le DAG. (`#[serde(default)]`
    /// pour rester compatible avec d'éventuels records antérieurs à ce champ.)
    #[serde(default)]
    pub proposal_block_id: String,
    /// Block id du bloc `GovernanceEnact` (présent une fois enacté).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enact_block_id: Option<String>,
    /// Block id du bloc `GovernanceCancel` (présent une fois annulé).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_block_id: Option<String>,
    /// L'ensemble d'approbateurs du ledger dont le quorum a été vérifié à
    /// l'annonce (0.37.0 B4e) : présent quand un ensemble était installé et que
    /// la proposition desserrait. L'enact d'un desserrage exige que ce soit
    /// l'ensemble **en vigueur** : une proposition annoncée avant l'installation
    /// (ou sous un autre ensemble) ne peut plus desserrer sans être re-proposée
    /// avec ses approbations — cf. `cold_authority::enact_authorized`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_under: Option<std::sync::Arc<crate::AuthoritySet>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le `tier` se désérialise depuis PascalCase ET lowercase (tolérance d'entrée),
    /// mais se sérialise toujours en PascalCase (forme canonique du payload/record).
    /// Garantit qu'un client peut relire un `tier` de réponse (lowercase) et le
    /// renvoyer dans un `propose` sans renormaliser.
    #[test]
    fn tier_deserializes_both_cases_serializes_pascal() {
        // lowercase (forme renvoyée par l'API publique) accepté en entrée
        assert_eq!(
            serde_json::from_str::<GovernanceTier>("\"operator\"").unwrap(),
            GovernanceTier::Operator
        );
        assert_eq!(
            serde_json::from_str::<GovernanceTier>("\"constitution\"").unwrap(),
            GovernanceTier::Constitution
        );
        // PascalCase (nom de variant) reste accepté → rétro-compat
        assert_eq!(
            serde_json::from_str::<GovernanceTier>("\"Policy\"").unwrap(),
            GovernanceTier::Policy
        );
        // sérialisation inchangée = PascalCase (payload DAG + record stables)
        assert_eq!(
            serde_json::to_string(&GovernanceTier::Operator).unwrap(),
            "\"Operator\""
        );
        // label public stable = lowercase
        assert_eq!(GovernanceTier::Operator.as_str(), "operator");
        println!("tier: deser(operator|Operator)=ok, ser=Operator, as_str=operator ✓");
    }
}
