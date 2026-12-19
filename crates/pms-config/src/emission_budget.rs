//! Budget d'émission du PMS natif — calcul **pur**, partagé par le gate du
//! serveur (`pms-server::emission`) et par le consensus (`persist_block`).
//!
//! Une seule formule, une seule règle de rollover : le gate (pré-contrôle au
//! moment de forger) et le consensus (règle dure à la validation, 0.35.0 A3)
//! ne peuvent pas diverger sur ce qu'est le budget d'une période.
//!
//! `budget = supply_ref × clamp(taux_cible, plancher, plafond) × (epoch / 1 an)`

use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;
use serde::{Deserialize, Serialize};

/// Secondes par an — convention `/365` du moteur. 365 × 86 400.
pub const SECONDS_PER_YEAR: u64 = 365 * 86_400;

/// Paramètres du couloir d'émission. **Gouvernés** via `RuntimeConfig`
/// (`ConfigUpdate::SetEmissionCorridor`) avec repli sur le boot (`FeesSettings`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissionParams {
    /// Taux cible (% / an).
    pub target_pct: f64,
    /// Plafond DUR du couloir (% / an).
    pub ceiling_pct: f64,
    /// Plancher du couloir (% / an).
    pub floor_pct: f64,
    /// Durée d'une période (secondes).
    pub epoch_duration_sec: u64,
}

impl EmissionParams {
    /// Couloir effectif : valeurs gouvernées si posées, sinon celles du boot.
    pub fn from_config(fees: &crate::FeesSettings, runtime: &crate::RuntimeConfig) -> Self {
        let bps_to_pct = |bps: u32| bps as f64 / 100.0;
        Self {
            target_pct: runtime
                .emission_target_bps
                .map(bps_to_pct)
                .unwrap_or(fees.annual_inflation_percent),
            ceiling_pct: runtime
                .emission_ceiling_bps
                .map(bps_to_pct)
                .unwrap_or(fees.annual_ceiling_percent),
            floor_pct: runtime
                .emission_floor_bps
                .map(bps_to_pct)
                .unwrap_or(fees.annual_floor_percent),
            epoch_duration_sec: runtime
                .emission_epoch_duration_sec
                .unwrap_or(fees.emission_epoch_duration_sec),
        }
    }

    /// Index de la période contenant `now_ms`.
    pub fn epoch_of(&self, now_ms: u64) -> u64 {
        now_ms / self.epoch_duration_sec.saturating_mul(1000).max(1)
    }
}

/// Taux effectif borné au couloir `[plancher, plafond]`. **Pur.** Robuste si la
/// config a `floor > ceiling` (intervalle normalisé).
pub fn effective_rate_pct(target_pct: f64, ceiling_pct: f64, floor_pct: f64) -> f64 {
    let lo = floor_pct.min(ceiling_pct).max(0.0);
    let hi = ceiling_pct.max(floor_pct).max(0.0);
    target_pct.clamp(lo, hi)
}

/// Budget d'une période, arrondi à 8 décimales. `supply_ref` négative ou
/// `epoch_duration_sec == 0` ⇒ 0. **Pur.**
pub fn compute_epoch_budget(supply_ref: Decimal, p: EmissionParams) -> Decimal {
    if p.epoch_duration_sec == 0 {
        return Decimal::ZERO;
    }
    let eff = effective_rate_pct(p.target_pct, p.ceiling_pct, p.floor_pct);
    let rate = Decimal::from_f64(eff).unwrap_or(Decimal::ZERO) / Decimal::from(100u32);
    let frac_year = Decimal::from(p.epoch_duration_sec) / Decimal::from(SECONDS_PER_YEAR);
    (supply_ref.max(Decimal::ZERO) * rate * frac_year).round_dp(8)
}

/// État du budget de la période courante.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EmissionEpochState {
    /// Index de la période courante (`EmissionParams::epoch_of`).
    pub epoch_id: u64,
    /// Supply de référence figée au début de la période.
    pub supply_ref: Decimal,
    /// Budget de la période (calculé une fois au rollover).
    pub budget: Decimal,
    /// Cumul émis dans la période (monotone intra-epoch).
    pub emitted: Decimal,
}

impl EmissionEpochState {
    /// Budget restant de la période (jamais négatif).
    pub fn remaining(&self) -> Decimal {
        (self.budget - self.emitted).max(Decimal::ZERO)
    }

    /// Passe à la période de `now_ms` si elle est postérieure. **Vers l'avant
    /// uniquement** : une horloge qui recule ne remet jamais `emitted` à zéro
    /// (sinon ré-émission ⇒ dépassement).
    pub fn roll_forward(&mut self, now_ms: u64, supply: Decimal, params: EmissionParams) {
        self.roll_to(params.epoch_of(now_ms), supply, params);
    }

    /// Passe à la période `epoch` si elle est postérieure (vers l'avant
    /// uniquement), budget calculé sur `supply`.
    pub fn roll_to(&mut self, epoch: u64, supply: Decimal, params: EmissionParams) {
        if epoch > self.epoch_id {
            self.epoch_id = epoch;
            self.supply_ref = supply.max(Decimal::ZERO);
            self.budget = compute_epoch_budget(self.supply_ref, params);
            self.emitted = Decimal::ZERO;
        }
    }
}

/// Tolérance d'horloge entre le Coordinator et un validateur : une période
/// déclarée peut être en avance de cette durée sur l'horloge locale (bord de
/// période). Même ordre de grandeur que la fraîcheur des enregistrements de
/// nœud (± 5 min).
pub const EPOCH_CLOCK_TOLERANCE_MS: u64 = 5 * 60 * 1000;

/// Comment un `Mint` de PMS natif se justifie au consensus (cf.
/// `pms_types::MintClaim`), réduit à ce que la règle doit savoir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMintKind {
    /// Allocation initiale, une seule fois, du montant déclaré
    /// (`[launch] genesis_supply`) ; `None` = aucune allocation déclarée.
    Genesis {
        /// Montant déclaré par le TOML.
        expected: Option<Decimal>,
    },
    /// Émission nouvelle : consomme le budget de la période `epoch` et relève
    /// le plafond.
    Budgeted {
        /// Période déclarée par le bloc (celle que le gate a réservée).
        epoch: u64,
    },
    /// Recyclage de frais : ne consomme pas de budget, ne relève pas le plafond.
    Recycled,
}

/// État de consensus du profil `closed_loop` pour le PMS natif (0.35.0 A3).
///
/// Invariant tenu à chaque `Mint` natif :
///
/// > `supply_en_circulation + montant ≤ issued_cap`, où
/// > `issued_cap = supply à l'adoption + Σ émissions budgétées depuis`.
///
/// - Une émission **budgétée** consomme le budget de la période (même formule
///   que le gate) puis relève `issued_cap` du montant.
/// - Un **recyclage** de frais ne relève rien : il ne peut que remplir l'espace
///   laissé par les frais détruits.
///
/// Le budget d'une période se calcule sur `issued_cap` (≥ supply en
/// circulation, puisque les frais brûlés la font baisser) : il est donc
/// toujours ≥ celui du gate, qui se calcule sur la supply en circulation — un
/// mint honnête passé par le gate n'est jamais refusé ici.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClosedLoopSupply {
    /// Budget de la période, vu par le consensus.
    pub epoch: EmissionEpochState,
    /// Plafond de supply native ; `None` tant qu'aucun mint natif n'a été vu
    /// sous `closed_loop` (initialisé alors à la supply en circulation).
    pub issued_cap: Option<Decimal>,
    /// L'allocation initiale (`Genesis`) a-t-elle déjà eu lieu ?
    pub genesis_done: bool,
}

/// DTO de persistance — Decimal en string pour un round-trip exact.
#[derive(Serialize, Deserialize)]
struct PersistedClosedLoopSupply {
    epoch_id: u64,
    supply_ref: String,
    budget: String,
    emitted: String,
    issued_cap: Option<String>,
    #[serde(default)]
    genesis_done: bool,
}

impl ClosedLoopSupply {
    /// Sérialise pour le stockage.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&PersistedClosedLoopSupply {
            epoch_id: self.epoch.epoch_id,
            supply_ref: self.epoch.supply_ref.to_string(),
            budget: self.epoch.budget.to_string(),
            emitted: self.epoch.emitted.to_string(),
            issued_cap: self.issued_cap.map(|c| c.to_string()),
            genesis_done: self.genesis_done,
        })
        .expect("ClosedLoopSupply serializes")
    }

    /// Relit l'état stocké ; `None` si illisible (l'appelant refuse alors : fail-closed).
    pub fn from_json(s: &str) -> Option<Self> {
        let p: PersistedClosedLoopSupply = serde_json::from_str(s).ok()?;
        Some(Self {
            epoch: EmissionEpochState {
                epoch_id: p.epoch_id,
                supply_ref: Decimal::from_str_exact(&p.supply_ref).ok()?,
                budget: Decimal::from_str_exact(&p.budget).ok()?,
                emitted: Decimal::from_str_exact(&p.emitted).ok()?,
            },
            issued_cap: match p.issued_cap {
                Some(c) => Some(Decimal::from_str_exact(&c).ok()?),
                None => None,
            },
            genesis_done: p.genesis_done,
        })
    }

    /// Admet (ou refuse) un mint natif de `amount`. Ne modifie `self` que si
    /// le mint est admis. **Pur** : l'appelant persiste le résultat.
    ///
    /// La décision ne dépend de l'horloge locale (`now_ms`) que pour refuser
    /// une période déclarée trop en avance : rejouer l'historique plus tard
    /// donne le même résultat.
    pub fn admit(
        &mut self,
        kind: NativeMintKind,
        amount: Decimal,
        circulating_before: Decimal,
        now_ms: u64,
        params: EmissionParams,
    ) -> Result<(), String> {
        if amount <= Decimal::ZERO {
            return Err(format!("native mint amount must be positive, got {amount}"));
        }
        let mut next = self.clone();
        let cap = *next.issued_cap.get_or_insert(circulating_before);
        let cap = match kind {
            NativeMintKind::Genesis { expected } => {
                let Some(expected) = expected else {
                    return Err("genesis mint refused: no [launch] genesis_supply declared".into());
                };
                if next.genesis_done {
                    return Err("genesis mint refused: the genesis allocation already happened".into());
                }
                if next.epoch.epoch_id != 0 || !next.epoch.emitted.is_zero() {
                    return Err(
                        "genesis mint refused: it must come before any budgeted emission".into(),
                    );
                }
                if amount != expected {
                    return Err(format!(
                        "genesis mint refused: amount {amount} differs from the declared \
                         genesis_supply {expected}"
                    ));
                }
                next.genesis_done = true;
                let raised = cap + amount;
                next.issued_cap = Some(raised);
                raised
            }
            NativeMintKind::Budgeted { epoch } => {
                if epoch < next.epoch.epoch_id {
                    return Err(format!(
                        "emission refused: period {epoch} is already closed (current {})",
                        next.epoch.epoch_id
                    ));
                }
                let latest = params.epoch_of(now_ms.saturating_add(EPOCH_CLOCK_TOLERANCE_MS));
                if epoch > latest {
                    return Err(format!(
                        "emission refused: period {epoch} is in the future (latest {latest})"
                    ));
                }
                next.epoch.roll_to(epoch, cap, params);
                let remaining = next.epoch.remaining();
                if amount > remaining {
                    return Err(format!(
                        "emission budget exhausted at consensus (requested={amount}, \
                         remaining={remaining}, budget={})",
                        next.epoch.budget
                    ));
                }
                next.epoch.emitted += amount;
                let raised = cap + amount;
                next.issued_cap = Some(raised);
                raised
            }
            NativeMintKind::Recycled => cap,
        };
        if circulating_before + amount > cap {
            return Err(format!(
                "native supply cap exceeded (circulating={circulating_before} + mint={amount} \
                 > issued_cap={cap})"
            ));
        }
        *self = next;
        Ok(())
    }

    /// Place laissée sous le plafond (`issued_cap − circulating`) : ce qu'un
    /// recyclage de frais peut encore rendre. `None` si le plafond n'est pas
    /// encore initialisé.
    pub fn recycle_room(&self, circulating: Decimal) -> Option<Decimal> {
        self.issued_cap
            .map(|cap| (cap - circulating).max(Decimal::ZERO))
    }

    /// Déplace le plafond quand du PMS natif quitte (`delta < 0`) ou rejoint
    /// (`delta > 0`) ce ledger par le bridge : la supply en circulation bouge
    /// sans émission ni frais, le plafond suit.
    pub fn adjust_cap(&mut self, delta: Decimal, circulating: Decimal) {
        let cap = self.issued_cap.get_or_insert(circulating);
        *cap = (*cap + delta).max(Decimal::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> EmissionParams {
        EmissionParams {
            target_pct: 3.0,
            ceiling_pct: 10.0,
            floor_pct: 0.0,
            epoch_duration_sec: 86_400,
        }
    }
    const DAY_MS: u64 = 86_400_000;
    fn d(s: &str) -> Decimal {
        Decimal::from_str_exact(s).unwrap()
    }

    /// Golden indépendant : 1 000 000 × 3 % × 1/365 = 82.19178082 (8 décimales).
    #[test]
    fn budget_golden() {
        let b = compute_epoch_budget(d("1000000"), params());
        println!("budget(1e6, 3%, 1 day) = {b}");
        assert_eq!(b, d("82.19178082"));
        assert_eq!(effective_rate_pct(50.0, 10.0, 0.0), 10.0, "clamped to the ceiling");
    }

    /// Le plafond est initialisé à la supply vue au premier mint, une émission
    /// budgétée le relève, un recyclage ne fait que remplir ce que les frais
    /// ont détruit.
    #[test]
    fn closed_loop_supply_invariant() {
        let now = 20_000 * DAY_MS;
        let mut st = ClosedLoopSupply::default();

        // Émission budgétée de 50 sur une supply de 1 000 000 (budget 82.19…).
        st.admit(NativeMintKind::Budgeted { epoch: 20_000 }, d("50"), d("1000000"), now, params())
            .unwrap();
        println!("after budgeted 50: cap={:?} emitted={}", st.issued_cap, st.epoch.emitted);
        assert_eq!(st.issued_cap, Some(d("1000050")));
        assert_eq!(st.epoch.emitted, d("50"));

        // Le reste du budget est 32.19178082 : 40 de plus est refusé, état intact.
        let before = st.clone();
        let err = st
            .admit(NativeMintKind::Budgeted { epoch: 20_000 }, d("40"), d("1000050"), now, params())
            .unwrap_err();
        println!("budgeted 40 over budget → {err}");
        assert!(err.contains("emission budget exhausted"));
        assert_eq!(st, before, "a refused mint changes nothing");

        // Des frais ont brûlé 7 : la supply est à 1 000 043. Recycler 7 passe…
        st.admit(NativeMintKind::Recycled, d("7"), d("1000043"), now, params())
            .unwrap();
        // … recycler 1 de plus que ce qui a été détruit est refusé.
        let err = st
            .admit(NativeMintKind::Recycled, d("1"), d("1000050"), now, params())
            .unwrap_err();
        println!("recycle beyond burned → {err}");
        assert!(err.contains("native supply cap exceeded"));
        assert_eq!(st.issued_cap, Some(d("1000050")), "recycling never raises the cap");
    }

    /// Le budget du consensus se calcule sur le plafond (≥ supply en
    /// circulation) : il n'est jamais inférieur à celui du gate pour la même
    /// période, donc un mint honnête n'est pas refusé.
    #[test]
    fn consensus_budget_is_never_below_the_gate_budget() {
        let now = 20_000 * DAY_MS;
        let mut st = ClosedLoopSupply {
            issued_cap: Some(d("1000000")),
            ..Default::default()
        };
        let circulating = d("990000"); // 10 000 de frais brûlés
        let mut gate = EmissionEpochState::default();
        gate.roll_forward(now, circulating, params());
        let gate_residual = gate.remaining();
        st.admit(NativeMintKind::Budgeted { epoch: 20_000 }, gate_residual, circulating, now, params())
            .unwrap();
        println!(
            "gate budget={} consensus budget={}",
            gate.budget, st.epoch.budget
        );
        assert!(st.epoch.budget >= gate.budget);
    }

    /// La période déclarée rend la décision indépendante de l'horloge : une
    /// période close est refusée, une période future aussi (au-delà de la
    /// tolérance), et rejouer deux périodes successives bien plus tard passe.
    #[test]
    fn declared_period_rules() {
        let now = 20_000 * DAY_MS;
        let mut st = ClosedLoopSupply {
            issued_cap: Some(d("1000000")),
            ..Default::default()
        };
        st.admit(NativeMintKind::Budgeted { epoch: 20_000 }, d("1"), d("1000000"), now, params())
            .unwrap();
        let past = st
            .admit(NativeMintKind::Budgeted { epoch: 19_999 }, d("1"), d("1000001"), now, params())
            .unwrap_err();
        let future = st
            .admit(NativeMintKind::Budgeted { epoch: 20_001 }, d("1"), d("1000001"), now, params())
            .unwrap_err();
        println!("past period → {past}");
        println!("future period → {future}");
        assert!(past.contains("already closed"));
        assert!(future.contains("in the future"));
        // Bord de période : 2 minutes avant minuit, la période suivante passe
        // (tolérance de 5 minutes pour l'horloge du Coordinator).
        let edge = 20_001 * DAY_MS - 2 * 60 * 1000;
        st.admit(NativeMintKind::Budgeted { epoch: 20_001 }, d("1"), d("1000001"), edge, params())
            .unwrap();
        // Rejeu très tardif : la période 20 002 passe, budget recalculé sur le plafond.
        let much_later = 30_000 * DAY_MS;
        st.admit(NativeMintKind::Budgeted { epoch: 20_002 }, d("1"), d("1000002"), much_later, params())
            .unwrap();
        assert_eq!(st.epoch.epoch_id, 20_002);
        assert_eq!(st.issued_cap, Some(d("1000003")));
    }

    /// L'allocation initiale : une seule fois, montant exact, avant toute
    /// émission budgétée, et seulement si le TOML la déclare.
    #[test]
    fn genesis_rules() {
        let now = 20_000 * DAY_MS;
        let mut st = ClosedLoopSupply {
            issued_cap: Some(Decimal::ZERO),
            ..Default::default()
        };
        let undeclared = st
            .clone()
            .admit(NativeMintKind::Genesis { expected: None }, d("10"), Decimal::ZERO, now, params())
            .unwrap_err();
        let wrong = st
            .clone()
            .admit(NativeMintKind::Genesis { expected: Some(d("1000000")) }, d("999"), Decimal::ZERO, now, params())
            .unwrap_err();
        st.admit(NativeMintKind::Genesis { expected: Some(d("1000000")) }, d("1000000"), Decimal::ZERO, now, params())
            .unwrap();
        let twice = st
            .admit(NativeMintKind::Genesis { expected: Some(d("1000000")) }, d("1000000"), d("1000000"), now, params())
            .unwrap_err();
        println!("genesis undeclared → {undeclared}");
        println!("genesis wrong amount → {wrong}");
        println!("genesis twice → {twice}");
        assert!(undeclared.contains("no [launch] genesis_supply"));
        assert!(wrong.contains("differs from the declared"));
        assert!(twice.contains("already happened"));
        assert_eq!(st.issued_cap, Some(d("1000000")));
        assert!(st.genesis_done);
        // Après une émission budgétée, une genèse n'est plus possible.
        let mut late = ClosedLoopSupply {
            issued_cap: Some(d("100")),
            ..Default::default()
        };
        late.admit(NativeMintKind::Budgeted { epoch: 20_000 }, d("0.00000001"), d("100"), now, params())
            .unwrap();
        let after_emission = late
            .admit(NativeMintKind::Genesis { expected: Some(d("5")) }, d("5"), d("100.00000001"), now, params())
            .unwrap_err();
        assert!(after_emission.contains("before any budgeted emission"));
    }

    /// Le bridge déplace le plafond avec la supply : un lock le baisse, un
    /// mint de retour le relève ; la place de recyclage n'en est pas changée.
    #[test]
    fn bridge_moves_the_cap_with_the_supply() {
        let mut st = ClosedLoopSupply {
            issued_cap: Some(d("100")),
            ..Default::default()
        };
        assert_eq!(st.recycle_room(d("90")), Some(d("10")));
        st.adjust_cap(d("-30"), d("90")); // 30 PMS partent vers un autre ledger
        assert_eq!(st.recycle_room(d("60")), Some(d("10")), "room unchanged by a bridge lock");
        st.adjust_cap(d("30"), d("60")); // ils reviennent
        assert_eq!(st.issued_cap, Some(d("100")));
    }

    #[test]
    fn persisted_state_round_trips_exactly() {
        let st = ClosedLoopSupply {
            epoch: EmissionEpochState {
                epoch_id: 7,
                supply_ref: d("123.45678901"),
                budget: d("0.00000001"),
                emitted: d("0"),
            },
            issued_cap: Some(d("999999999.12345678")),
            genesis_done: true,
        };
        assert_eq!(ClosedLoopSupply::from_json(&st.to_json()), Some(st));
        assert_eq!(ClosedLoopSupply::from_json("{garbage"), None);
    }
}
