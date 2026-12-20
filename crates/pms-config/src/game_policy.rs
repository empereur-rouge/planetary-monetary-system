//! Politique gouvernée de règlement des gains de jeu (0.36.0 B1).
//!
//! Une [`GamePolicy`] autorise des **clés de service** à créer un actif custom
//! (l'EDN du jeu des cubes, par exemple) par lots signés (`GameSettle`), sous
//! des bornes que le consensus applique : budget du jour du DAG, plafond par
//! paiement, par lot et par identité d'adresse et par jour. Le moteur ne
//! connaît aucune règle de jeu : il ne garantit que ces bornes.
//!
//! Changée par `ConfigUpdate::SetGamePolicy` (palier `Policy`) : retirer une
//! clé, baisser une borne ou supprimer la politique resserre (instantané) ;
//! créer la politique, ajouter une clé ou monter une borne desserre (15 jours).
//! Cf. `docs/GAME_SETTLEMENT.md`.

use crate::governance_policy::Direction;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Longueur maximale d'un `batch_id` (caractères).
pub const MAX_GAME_BATCH_ID_LEN: usize = 64;

/// Plafond structurel de paiements par lot : un payload reste sous 64 Kio
/// (≈ 200 octets par output). La gouvernance peut le baisser, pas le dépasser.
pub const MAX_GAME_OUTPUTS_PER_BATCH: u32 = 250;

/// Bornes d'un jeu pour UN actif, sur UN ledger.
///
/// Montants en chaînes décimales (unités de l'actif), comme le reste de la
/// config ; [`GamePolicy::validate`] les vérifie à l'écriture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamePolicy {
    /// Clés publiques secp256k1 (hex SEC1) autorisées à signer des lots.
    pub service_keys: BTreeSet<String>,
    /// Total créable par jour du DAG (le non-dépensé n'est pas reporté).
    pub daily_budget: String,
    /// Plafond d'un paiement.
    pub max_per_output: String,
    /// Plafond de paiements par lot (≤ [`MAX_GAME_OUTPUTS_PER_BATCH`]).
    pub max_outputs_per_batch: u32,
    /// Plafond reçu par une identité d'adresse par jour du DAG.
    pub max_per_wallet_per_day: String,
}

/// Montant décimal > 0, normalisé.
fn positive(raw: &str) -> Option<Decimal> {
    Decimal::from_str_exact(raw.trim())
        .ok()
        .filter(|v| *v > Decimal::ZERO)
        .map(|v| v.normalize())
}

impl GamePolicy {
    /// Budget du jour, lu en décimal. Fail-closed : illisible ⇒ 0.
    pub fn daily_budget(&self) -> Decimal {
        positive(&self.daily_budget).unwrap_or(Decimal::ZERO)
    }

    /// Plafond d'un paiement. Fail-closed : illisible ⇒ 0.
    pub fn max_per_output(&self) -> Decimal {
        positive(&self.max_per_output).unwrap_or(Decimal::ZERO)
    }

    /// Plafond reçu par identité et par jour. Fail-closed : illisible ⇒ 0.
    pub fn max_per_wallet_per_day(&self) -> Decimal {
        positive(&self.max_per_wallet_per_day).unwrap_or(Decimal::ZERO)
    }

    /// `true` si `pubkey_hex` est une clé de service de cette politique (casse
    /// ignorée).
    pub fn has_service_key(&self, pubkey_hex: &str) -> bool {
        let k = pubkey_hex.trim();
        self.service_keys.iter().any(|s| s.eq_ignore_ascii_case(k))
    }

    /// Vérifie le format : au moins une clé, clés hex non vides, montants
    /// décimaux > 0, `1 ≤ max_outputs_per_batch ≤ MAX_GAME_OUTPUTS_PER_BATCH`.
    pub fn validate(&self) -> Result<(), String> {
        if self.service_keys.is_empty() {
            return Err("game policy: at least one service key".into());
        }
        for k in &self.service_keys {
            let k = k.trim();
            if k.is_empty() || hex::decode(k).is_err() {
                return Err(format!("game policy: service key is not hex: {k:?}"));
            }
        }
        for (name, raw) in [
            ("daily_budget", &self.daily_budget),
            ("max_per_output", &self.max_per_output),
            ("max_per_wallet_per_day", &self.max_per_wallet_per_day),
        ] {
            positive(raw).ok_or_else(|| format!("game policy: {name} must be a decimal > 0, got {raw:?}"))?;
        }
        if self.max_outputs_per_batch == 0 || self.max_outputs_per_batch > MAX_GAME_OUTPUTS_PER_BATCH {
            return Err(format!(
                "game policy: max_outputs_per_batch must be in 1..={MAX_GAME_OUTPUTS_PER_BATCH}"
            ));
        }
        Ok(())
    }

    /// Sens du passage de `current` à `next` (une politique absente = rien de
    /// créable). `Tighten` si `next` ne permet nulle part plus que `current` :
    /// supprimer la politique, retirer une clé, baisser une borne. Créer une
    /// politique, ajouter une clé ou monter une borne desserre. Un montant
    /// illisible vaut desserrage (conservateur).
    pub fn direction(current: Option<&GamePolicy>, next: Option<&GamePolicy>) -> Direction {
        let (cur, next) = match (current, next) {
            (_, None) => return Direction::Tighten,
            (None, Some(_)) => return Direction::Loosen,
            (Some(c), Some(n)) => (c, n),
        };
        let not_higher = |c: &str, n: &str| match (positive(c), positive(n)) {
            (Some(c), Some(n)) => n <= c,
            _ => false,
        };
        let tightens = next.service_keys.iter().all(|k| cur.has_service_key(k))
            && not_higher(&cur.daily_budget, &next.daily_budget)
            && not_higher(&cur.max_per_output, &next.max_per_output)
            && not_higher(&cur.max_per_wallet_per_day, &next.max_per_wallet_per_day)
            && next.max_outputs_per_batch <= cur.max_outputs_per_batch;
        if tightens {
            Direction::Tighten
        } else {
            Direction::Loosen
        }
    }

    /// Résumé lisible pour les journaux et l'historique de gouvernance.
    pub fn summary(&self) -> String {
        format!(
            "{} key(s), {}/day, <= {}/payout, <= {} payouts/batch, <= {}/wallet/day",
            self.service_keys.len(),
            self.daily_budget,
            self.max_per_output,
            self.max_outputs_per_batch,
            self.max_per_wallet_per_day
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(keys: &[&str], budget: &str, per_output: &str, outputs: u32, per_wallet: &str) -> GamePolicy {
        GamePolicy {
            service_keys: keys.iter().map(|k| k.to_string()).collect(),
            daily_budget: budget.into(),
            max_per_output: per_output.into(),
            max_outputs_per_batch: outputs,
            max_per_wallet_per_day: per_wallet.into(),
        }
    }

    #[test]
    fn validation_refuses_malformed_policies() {
        let ok = policy(&["02ab"], "1000", "10", 100, "50");
        let cases = [
            ("no key", policy(&[], "1000", "10", 100, "50")),
            ("non-hex key", policy(&["zz"], "1000", "10", 100, "50")),
            ("zero budget", policy(&["02ab"], "0", "10", 100, "50")),
            ("bad amount", policy(&["02ab"], "1000", "ten", 100, "50")),
            ("0 outputs", policy(&["02ab"], "1000", "10", 0, "50")),
            ("too many outputs", policy(&["02ab"], "1000", "10", 251, "50")),
        ];
        println!("valid → {:?}", ok.validate());
        assert_eq!(ok.validate(), Ok(()));
        for (label, p) in cases {
            let r = p.validate();
            println!("{label} → {r:?}");
            assert!(r.is_err(), "{label}");
        }
    }

    #[test]
    fn direction_is_tighten_only_when_nothing_grows() {
        let base = policy(&["02aa", "02bb"], "1000", "10", 100, "50");
        let cases = [
            ("remove the policy", None, Direction::Tighten),
            ("same policy", Some(base.clone()), Direction::Tighten),
            ("drop a key", Some(policy(&["02aa"], "1000", "10", 100, "50")), Direction::Tighten),
            ("lower every bound", Some(policy(&["02AA"], "500", "5", 10, "20")), Direction::Tighten),
            ("add a key", Some(policy(&["02aa", "02bb", "02cc"], "1000", "10", 100, "50")), Direction::Loosen),
            ("raise the budget", Some(policy(&["02aa"], "1001", "10", 100, "50")), Direction::Loosen),
            ("raise a payout cap", Some(policy(&["02aa"], "1000", "11", 100, "50")), Direction::Loosen),
            ("more outputs", Some(policy(&["02aa"], "1000", "10", 101, "50")), Direction::Loosen),
            ("raise the wallet cap", Some(policy(&["02aa"], "1000", "10", 100, "51")), Direction::Loosen),
        ];
        for (label, next, want) in cases {
            let got = GamePolicy::direction(Some(&base), next.as_ref());
            println!("{label} → {got:?}");
            assert_eq!(got, want, "{label}");
        }
        let created = GamePolicy::direction(None, Some(&base));
        println!("create a policy → {created:?}");
        assert_eq!(created, Direction::Loosen);
    }
}
