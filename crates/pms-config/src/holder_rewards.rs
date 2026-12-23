//! Récompenses aux détenteurs (0.40.0 B3) : politique par actif, couloir du
//! ledger, et calendrier d'effet (cf. `docs/HOLDER_REWARDS_B3.md`).
//!
//! Trois objets, tous des fonctions pures (le consensus les applique) :
//!
//! - [`HolderRewardPolicy`] : ce qu'un actif paie à ceux qui bloquent leurs
//!   avoirs — un taux par période, une longueur de période en jours du DAG, un
//!   budget par période et un plus petit blocage qui compte. Celle d'un actif
//!   custom est signée par son `creator` (`PlainPayload::HolderRewardPolicySet`) ;
//!   celle du PMS natif est une config du ledger main
//!   (`ConfigUpdate::SetNativeHolderRewardPolicy`, palier `Constitution`).
//! - [`HolderRewardCorridor`] : les bornes que le ledger impose à toute
//!   politique (taux, budget en part de la supply, longueur de période).
//!   `ConfigUpdate::SetHolderRewardCorridor`, palier `Constitution`. Sans
//!   couloir, aucune politique n'est admise.
//! - [`HolderRewardSchedule`] : la politique en vigueur et le changement en
//!   attente. **Un changement prend effet au début de la période suivante**,
//!   jamais pendant une période commencée ; une politique qui succède à une
//!   autre compte ses périodes depuis son propre premier jour
//!   ([`ActiveHolderRewardPolicy::start_day`]), si bien qu'un changement de
//!   longueur de période ne coupe jamais une période en deux.
//!
//! Interdit sous `closed_loop` : l'interrupteur `holder_rewards` l'est, et la
//! politique du PMS natif aussi ([`crate::RuntimeConfig::closed_loop_violation`]).

use crate::governance_policy::Direction;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Plus grand montant d'une politique (budget, plus petit blocage) : la borne
/// des montants au consensus (`pms_core::validations::output_form::MAX_AMOUNT`,
/// 10^18 ; un test du consensus lie les deux constantes).
pub const MAX_HOLDER_REWARD_AMOUNT: u64 = 1_000_000_000_000_000_000;

/// Plus longue période d'une politique, en jours du DAG.
pub const MAX_HOLDER_REWARD_PERIOD_DAYS: u32 = 366;

/// Base des points de base (10 000 = 100 %).
const BPS: u32 = 10_000;

/// Montant canonique d'une politique : décimal `> 0`, `≤`
/// [`MAX_HOLDER_REWARD_AMOUNT`], écrit sous sa forme normalisée (`"1.5"`, pas
/// `"1.50"` ni `" 1.5"`). La forme est imposée parce que la signature du
/// `creator` porte la chaîne : deux écritures d'un même montant donneraient
/// deux messages pour une seule politique.
fn canonical_amount(name: &str, raw: &str) -> Result<(), String> {
    let v = Decimal::from_str_exact(raw)
        .map_err(|_| format!("holder reward policy: {name} is not a decimal: {raw:?}"))?;
    if v <= Decimal::ZERO {
        return Err(format!("holder reward policy: {name} must be > 0"));
    }
    if v > Decimal::from(MAX_HOLDER_REWARD_AMOUNT) {
        return Err(format!("holder reward policy: {name} above 10^18"));
    }
    if v.normalize().to_string() != raw {
        return Err(format!(
            "holder reward policy: {name} must be written in canonical form ({} rather than {raw:?})",
            v.normalize()
        ));
    }
    Ok(())
}

/// Normalise un montant saisi (espaces, zéros de fin) vers la forme canonique
/// qu'exige [`HolderRewardPolicy::validate`]. `None` s'il n'est pas décimal.
/// Sert aux routes, qui préparent le message à signer.
pub fn canonical_holder_reward_amount(raw: &str) -> Option<String> {
    Decimal::from_str_exact(raw.trim())
        .ok()
        .map(|v| v.normalize().to_string())
}

/// Politique de récompense d'UN actif (cf. la doc du module).
///
/// Une récompense d'un blocage de montant `m` pour une période vaut au plus
/// `m × rate_bps / 10 000` ; le total d'une période est réduit au prorata si
/// le dû dépasse `period_budget` (B3d).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardPolicy {
    /// Récompense par période, en points de base du montant bloqué
    /// (`1..=10 000`).
    pub rate_bps: u32,
    /// Longueur d'une période, en jours du DAG
    /// (`1..=`[`MAX_HOLDER_REWARD_PERIOD_DAYS`]).
    pub period_days: u32,
    /// Plus grand total versé par période (décimal canonique, unités de
    /// l'actif).
    pub period_budget: String,
    /// Plus petit blocage qui compte (décimal canonique, unités de l'actif).
    pub min_lock_amount: String,
}

impl HolderRewardPolicy {
    /// Vérifie la forme (cf. les bornes de chaque champ). Ne dit rien du
    /// couloir : cf. [`HolderRewardCorridor::admits`].
    pub fn validate(&self) -> Result<(), String> {
        if self.rate_bps == 0 || self.rate_bps > BPS {
            return Err("holder reward policy: rate_bps must be in 1..=10000".into());
        }
        if self.period_days == 0 || self.period_days > MAX_HOLDER_REWARD_PERIOD_DAYS {
            return Err(format!(
                "holder reward policy: period_days must be in 1..={MAX_HOLDER_REWARD_PERIOD_DAYS}"
            ));
        }
        canonical_amount("period_budget", &self.period_budget)?;
        canonical_amount("min_lock_amount", &self.min_lock_amount)?;
        Ok(())
    }

    /// Sens du passage de `current` à `next` pour les détenteurs… et pour la
    /// dilution : `Tighten` si `next` ne peut émettre nulle part plus que
    /// `current` — supprimer la politique, baisser le taux ou le budget, monter
    /// le plus petit blocage, allonger la période (un même taux payé moins
    /// souvent). Créer une politique, ou tout autre changement, desserre. Un
    /// montant illisible vaut desserrage (conservateur).
    pub fn direction(current: Option<&Self>, next: Option<&Self>) -> Direction {
        let (cur, next) = match (current, next) {
            (_, None) => return Direction::Tighten,
            (None, Some(_)) => return Direction::Loosen,
            (Some(c), Some(n)) => (c, n),
        };
        let dec = |s: &str| Decimal::from_str_exact(s).ok();
        let budget_not_higher = matches!(
            (dec(&cur.period_budget), dec(&next.period_budget)),
            (Some(c), Some(n)) if n <= c
        );
        let min_lock_not_lower = matches!(
            (dec(&cur.min_lock_amount), dec(&next.min_lock_amount)),
            (Some(c), Some(n)) if n >= c
        );
        if next.rate_bps <= cur.rate_bps
            && next.period_days >= cur.period_days
            && budget_not_higher
            && min_lock_not_lower
        {
            Direction::Tighten
        } else {
            Direction::Loosen
        }
    }

    /// Résumé lisible (journaux, historique de gouvernance).
    pub fn summary(&self) -> String {
        format!(
            "{} bps / {} day(s), budget {} per period, locks >= {}",
            self.rate_bps, self.period_days, self.period_budget, self.min_lock_amount
        )
    }
}

/// Couloir du ledger : bornes de toute politique de récompense qui s'y inscrit
/// (custom ou native). Gouverné par le ledger, palier `Constitution`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardCorridor {
    /// Plus grand `rate_bps` admis (`1..=10 000`).
    pub max_rate_bps: u32,
    /// Plus grand `period_budget`, en points de base de la supply en
    /// circulation de l'actif au moment où la politique s'inscrit
    /// (`1..=10 000`).
    pub max_budget_supply_bps: u32,
    /// Plus courte période admise, en jours (`≥ 1`).
    pub min_period_days: u32,
    /// Plus longue période admise, en jours
    /// (`min_period_days..=`[`MAX_HOLDER_REWARD_PERIOD_DAYS`]).
    pub max_period_days: u32,
}

impl HolderRewardCorridor {
    /// Vérifie la forme des bornes.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_rate_bps == 0 || self.max_rate_bps > BPS {
            return Err("holder reward corridor: max_rate_bps must be in 1..=10000".into());
        }
        if self.max_budget_supply_bps == 0 || self.max_budget_supply_bps > BPS {
            return Err("holder reward corridor: max_budget_supply_bps must be in 1..=10000".into());
        }
        if self.min_period_days == 0
            || self.max_period_days < self.min_period_days
            || self.max_period_days > MAX_HOLDER_REWARD_PERIOD_DAYS
        {
            return Err(format!(
                "holder reward corridor: need 1 <= min_period_days <= max_period_days <= {MAX_HOLDER_REWARD_PERIOD_DAYS}"
            ));
        }
        Ok(())
    }

    /// `Ok` si `policy` tient dans le couloir quand l'actif a `supply` en
    /// circulation. **Source unique** du consensus et des routes. La politique
    /// doit avoir passé [`HolderRewardPolicy::validate`].
    pub fn admits(&self, policy: &HolderRewardPolicy, supply: Decimal) -> Result<(), String> {
        if policy.rate_bps > self.max_rate_bps {
            return Err(format!(
                "rate_bps {} above the corridor maximum {}",
                policy.rate_bps, self.max_rate_bps
            ));
        }
        if policy.period_days < self.min_period_days || policy.period_days > self.max_period_days {
            return Err(format!(
                "period_days {} outside the corridor {}..={}",
                policy.period_days, self.min_period_days, self.max_period_days
            ));
        }
        let max_budget = self.max_budget(supply).ok_or("budget bound overflow")?;
        let budget = Decimal::from_str_exact(&policy.period_budget)
            .map_err(|_| "unreadable period_budget".to_string())?;
        if budget > max_budget {
            return Err(format!(
                "period_budget {budget} above the corridor maximum {} ({} bps of the supply {supply})",
                max_budget.normalize(),
                self.max_budget_supply_bps
            ));
        }
        Ok(())
    }

    /// Plus grand budget par période admis pour un actif de supply `supply`
    /// (`None` en cas de débordement). Source unique de l'inscription et de la
    /// clôture.
    pub fn max_budget(&self, supply: Decimal) -> Option<Decimal> {
        supply
            .checked_mul(Decimal::from(self.max_budget_supply_bps))
            .and_then(|v| v.checked_div(Decimal::from(BPS)))
    }

    /// Sens du passage de `current` à `next` : `Tighten` si aucune borne ne
    /// s'élargit (retirer le couloir — plus aucune politique admise — resserre ;
    /// en poser un là où il n'y en avait aucun desserre).
    pub fn direction(current: Option<&Self>, next: Option<&Self>) -> Direction {
        match (current, next) {
            (_, None) => Direction::Tighten,
            (None, Some(_)) => Direction::Loosen,
            (Some(c), Some(n)) => {
                if n.max_rate_bps <= c.max_rate_bps
                    && n.max_budget_supply_bps <= c.max_budget_supply_bps
                    && n.min_period_days >= c.min_period_days
                    && n.max_period_days <= c.max_period_days
                {
                    Direction::Tighten
                } else {
                    Direction::Loosen
                }
            }
        }
    }

    /// Résumé lisible.
    pub fn summary(&self) -> String {
        format!(
            "rate <= {} bps, budget <= {} bps of supply, period {}..={} day(s)",
            self.max_rate_bps, self.max_budget_supply_bps, self.min_period_days, self.max_period_days
        )
    }
}

/// Politique en vigueur et son premier jour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveHolderRewardPolicy {
    /// La politique.
    pub policy: HolderRewardPolicy,
    /// Premier jour du DAG de sa période 0 : la période `P` couvre les jours
    /// `[start_day + P·period_days, start_day + (P+1)·period_days)`.
    pub start_day: u64,
    /// Bloc qui l'a inscrite.
    pub block_id: String,
}

impl ActiveHolderRewardPolicy {
    /// Période qui contient le jour `day` (`None` avant `start_day`).
    pub fn period_of(&self, day: u64) -> Option<u64> {
        let pd = u64::from(self.policy.period_days.max(1));
        day.checked_sub(self.start_day).map(|d| d / pd)
    }

    /// Premier jour de la période `period`.
    pub fn period_start(&self, period: u64) -> u64 {
        let pd = u64::from(self.policy.period_days.max(1));
        self.start_day.saturating_add(period.saturating_mul(pd))
    }

    /// Fin de la période `period` en ms UNIX (exclue) : un blocage compte pour
    /// elle s'il est bloqué au moins jusque-là (`locked_until ≥ fin`). Une
    /// constante, sans horloge.
    pub fn period_end_ms(&self, period: u64) -> u64 {
        self.period_start(period.saturating_add(1))
            .saturating_mul(crate::DAY_MS)
    }
}

/// Changement inscrit, qui prend effet au jour `effective_day`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingHolderRewardChange {
    /// Nouvelle politique ; `None` = la politique s'arrête.
    pub policy: Option<HolderRewardPolicy>,
    /// Premier jour où elle s'applique : le début de la période suivante de la
    /// politique en vigueur au moment de l'inscription, ou le lendemain s'il
    /// n'y en avait aucune.
    pub effective_day: u64,
    /// Bloc qui l'a inscrite.
    pub block_id: String,
}

/// Calendrier de la politique d'UN actif : celle en vigueur et le changement
/// en attente (au plus un : un second changement inscrit avant l'échéance
/// remplace le premier). État de consensus, écrit par le bloc qui le change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardSchedule {
    /// Compteur anti-rejeu des signatures du `creator` : la signature porte la
    /// version courante, qui avance à chaque changement inscrit.
    pub version: u64,
    /// Politique en vigueur (au dernier changement inscrit).
    pub active: Option<ActiveHolderRewardPolicy>,
    /// Changement en attente.
    pub pending: Option<PendingHolderRewardChange>,
}

impl HolderRewardSchedule {
    /// Le calendrier tel qu'il est au jour `day` : un changement échu devient
    /// la politique en vigueur (ou l'arrête). Pur.
    pub fn settled_at(&self, day: u64) -> Self {
        let mut s = self.clone();
        if let Some(p) = s.pending.take_if(|p| p.effective_day <= day) {
            s.active = p.policy.map(|policy| ActiveHolderRewardPolicy {
                policy,
                start_day: p.effective_day,
                block_id: p.block_id,
            });
        }
        s
    }

    /// Politique qui s'applique au jour `day`.
    pub fn effective_on(&self, day: u64) -> Option<ActiveHolderRewardPolicy> {
        self.settled_at(day).active
    }

    /// Premier jour où un changement inscrit au jour `day` peut s'appliquer :
    /// début de la période suivante de la politique en vigueur, sinon le
    /// lendemain.
    pub fn next_boundary(&self, day: u64) -> u64 {
        Self::boundary_after(self.effective_on(day).as_ref(), day)
    }

    /// [`Self::next_boundary`] quand `active` est déjà la politique en vigueur
    /// au jour `day`.
    fn boundary_after(active: Option<&ActiveHolderRewardPolicy>, day: u64) -> u64 {
        match active {
            Some(a) => {
                let next = a.period_of(day).map_or(0, |p| p.saturating_add(1));
                a.period_start(next)
            }
            None => day.saturating_add(1),
        }
    }

    /// Le calendrier après l'inscription de `target` au jour `day` par le bloc
    /// `block_id` : effet au début de la période suivante
    /// ([`Self::next_boundary`]), version avancée. Revenir à la politique en
    /// vigueur annule le changement en attente. `None` si rien ne change.
    pub fn with_change(
        &self,
        target: Option<&HolderRewardPolicy>,
        day: u64,
        block_id: &str,
    ) -> Option<Self> {
        let mut s = self.settled_at(day);
        let effective_day = Self::boundary_after(s.active.as_ref(), day);
        let current = s.active.as_ref().map(|a| &a.policy);
        let pending = if current == target {
            None
        } else {
            Some(PendingHolderRewardChange {
                policy: target.cloned(),
                effective_day,
                block_id: block_id.to_string(),
            })
        };
        // Le même changement, inscrit par un autre bloc, n'en est pas un : la
        // comparaison ignore l'id du bloc.
        let key = |p: &Option<PendingHolderRewardChange>| p.as_ref().map(|p| (p.policy.clone(), p.effective_day));
        if key(&pending) == key(&s.pending) {
            return None;
        }
        s.pending = pending;
        s.version = s.version.saturating_add(1);
        Some(s)
    }

    /// Le calendrier arrêté **sur-le-champ** : plus de politique en vigueur ni
    /// en attente, version avancée. Seule exception à l'effet à la période
    /// suivante : l'entrée en `closed_loop`, où rémunérer les avoirs devient
    /// interdit à l'instant. `None` s'il n'y avait déjà rien.
    pub fn stopped(&self) -> Option<Self> {
        if self.active.is_none() && self.pending.is_none() {
            return None;
        }
        Some(Self {
            version: self.version.saturating_add(1),
            active: None,
            pending: None,
        })
    }
}

/// Un output bloqué, tel que l'index des blocages le retient (0.40.0 B3c).
///
/// L'index retient **tout** output créé avec `locked_until` et sans condition
/// de dépense (ou `PubKey`), dans tout actif, interrupteur allumé ou non : une
/// politique inscrite plus tard doit pouvoir compter un blocage pris avant
/// elle. Un output ne peut pas être dépensé avant `locked_until`, donc un
/// blocage indexé est resté en place jusque-là.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardLock {
    /// Bloc qui a créé l'output.
    pub txid: String,
    /// Index de l'output dans ce bloc.
    pub index: u32,
    /// Actif (`None` = PMS natif).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    /// Adresse propriétaire.
    pub address: String,
    /// Montant (décimal normalisé, unités de l'actif).
    pub amount: String,
    /// Fin du blocage (ms UNIX).
    pub locked_until: u64,
    /// Jour du DAG à la création de l'output.
    pub created_day: u64,
    /// Jour du DAG où l'output a été dépensé, s'il l'a été. Une dépense avant
    /// `locked_until` n'est possible que par le Coordinator (saisie,
    /// annulation, bridge) : un blocage dépensé pendant une période ne compte
    /// pas pour elle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_day: Option<u64>,
}

impl HolderRewardLock {
    /// `true` si l'entrée peut encore compter pour une période non clôturée
    /// au `ChainDay` du jour `day`, une fois les clôtures de ce jour faites :
    /// pas dépensée, et bloquée au-delà du début de `day`. Toute période encore
    /// ouverte finit après `day`, et un output dépensé ou débloqué avant ne
    /// peut plus l'être jusqu'à sa fin.
    pub fn outlives(&self, day: u64) -> bool {
        self.spent_day.is_none() && self.locked_until >= day.saturating_mul(crate::DAY_MS)
    }

    /// `true` si le blocage compte pour `period` (règle des périodes entières,
    /// §8.3) : créé avant son début, bloqué au moins jusqu'à sa fin, et pas
    /// dépensé avant sa fin. Le plus petit montant et le gel se jugent à part.
    pub fn eligible_for(&self, period: &HolderRewardPeriod) -> bool {
        self.created_day < period.start_day
            && self.locked_until >= period.end_ms()
            && self.spent_day.is_none_or(|d| d >= period.end_day)
    }
}

/// Période à clôturer : la politique en vigueur pendant la période, et ses
/// bornes en jours du DAG `[start_day, end_day)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderRewardPeriod {
    /// Politique de la période.
    pub policy: HolderRewardPolicy,
    /// Premier jour de la période.
    pub start_day: u64,
    /// Premier jour après la période.
    pub end_day: u64,
}

impl HolderRewardPeriod {
    /// Fin de la période en ms UNIX : un blocage compte s'il est bloqué au
    /// moins jusque-là.
    pub fn end_ms(&self) -> u64 {
        self.end_day.saturating_mul(crate::DAY_MS)
    }
}

/// Plus de périodes clôturées d'un coup pour un actif (borne d'un `ChainDay`
/// très en retard : 10 ans de périodes d'un jour).
pub const MAX_PERIODS_PER_CLOSE: usize = 3660;

impl HolderRewardSchedule {
    /// Périodes à clôturer au `ChainDay` du jour `day`, quand toutes celles qui
    /// finissent au plus tard à `closed_until` le sont déjà : celles qui
    /// finissent dans `(closed_until, day]`, dans l'ordre. Pur.
    ///
    /// Le calendrier est lu tel que stocké (avant `settled_at`) : la politique
    /// en vigueur couvre ses périodes jusqu'à l'échéance du changement en
    /// attente (un début de période, par construction), et la politique en
    /// attente les siennes à partir de cette échéance.
    pub fn periods_to_close(&self, closed_until: u64, day: u64) -> Vec<HolderRewardPeriod> {
        let mut instances: Vec<(HolderRewardPolicy, u64, Option<u64>)> = Vec::with_capacity(2);
        let until = self.pending.as_ref().map(|p| p.effective_day);
        if let Some(a) = &self.active {
            instances.push((a.policy.clone(), a.start_day, until));
        }
        if let Some(p) = &self.pending
            && let Some(policy) = &p.policy
        {
            instances.push((policy.clone(), p.effective_day, None));
        }
        let mut out = Vec::new();
        for (policy, start, limit) in instances {
            let pd = u64::from(policy.period_days.max(1));
            let mut k = closed_until.saturating_sub(start) / pd;
            loop {
                let p_start = start.saturating_add(k.saturating_mul(pd));
                let p_end = p_start.saturating_add(pd);
                if p_end > day || limit.is_some_and(|l| p_end > l) || out.len() >= MAX_PERIODS_PER_CLOSE {
                    break;
                }
                if p_end > closed_until {
                    out.push(HolderRewardPeriod { policy: policy.clone(), start_day: p_start, end_day: p_end });
                }
                k += 1;
            }
        }
        out
    }
}

/// Montant décimal ≥ 0 en unités entières de `decimals` décimales, arrondi
/// vers le bas. `None` s'il est négatif.
fn to_units(v: Decimal, decimals: u32) -> Option<num_bigint::BigUint> {
    use num_bigint::BigUint;
    if v.is_sign_negative() && !v.is_zero() {
        return None;
    }
    let mantissa = BigUint::from(v.mantissa().unsigned_abs());
    let scale = v.scale();
    let ten = BigUint::from(10u32);
    Some(if scale <= decimals {
        mantissa * ten.pow(decimals - scale)
    } else {
        mantissa / ten.pow(scale - decimals)
    })
}

/// Unités entières vers leur écriture décimale normalisée, sans borne de
/// taille (le total bloqué d'une période peut dépasser 96 bits).
fn units_to_string(units: &num_bigint::BigUint, decimals: u32) -> String {
    let digits = units.to_string();
    let dp = decimals as usize;
    let (int, frac) = if digits.len() > dp {
        digits.split_at(digits.len() - dp)
    } else {
        ("0", digits.as_str())
    };
    let frac = format!("{frac:0>dp$}");
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() { int.to_string() } else { format!("{int}.{frac}") }
}

/// Unités entières vers un décimal de `decimals` décimales. `None` hors de la
/// plage de `rust_decimal`.
fn from_units(units: &num_bigint::BigUint, decimals: u32) -> Option<Decimal> {
    let v: u128 = units.try_into().ok()?;
    let v: i128 = v.try_into().ok()?;
    Decimal::try_from_i128_with_scale(v, decimals).ok().map(|d| d.normalize())
}

/// Montants dus pour une période, dans l'ordre des blocages éligibles
/// `amounts`, au taux `rate_bps` sous le budget `budget`, arrondis vers le bas
/// à `decimals` décimales (le reste n'est jamais émis). Renvoie aussi le total
/// bloqué éligible `T`. **Exact**, en entiers non bornés :
///
/// - si `T × rate / 10 000 ≤ budget` : `⌊m × rate / 10 000⌋` ;
/// - sinon (prorata, même taux réduit pour tous) : `⌊m × budget / T⌋`, ce qui
///   vaut `m × rate / 10 000 × f` avec `f = budget / (T × rate / 10 000)`.
///
/// La somme des dus ne dépasse jamais le budget. Le total `T` est rendu en
/// écriture décimale, sans borne (il peut dépasser la plage de `Decimal`) ;
/// chaque dû, lui, est ≤ budget. `Err` si un montant est négatif.
pub fn holder_reward_dues(
    amounts: &[Decimal],
    rate_bps: u32,
    budget: Decimal,
    decimals: u32,
) -> Result<(Vec<Decimal>, String), String> {
    use num_bigint::BigUint;
    let units: Vec<BigUint> = amounts
        .iter()
        .map(|a| to_units(*a, decimals).ok_or("holder reward dues: negative amount"))
        .collect::<Result<_, _>>()?;
    let total: BigUint = units.iter().sum();
    let total_str = units_to_string(&total, decimals);
    let budget_u = to_units(budget, decimals).ok_or("holder reward dues: negative budget")?;
    let rate = BigUint::from(rate_bps);
    let bps = BigUint::from(BPS);
    let full = &total * &rate <= &budget_u * &bps;
    let mut dues = Vec::with_capacity(units.len());
    for m in &units {
        let due = if full || total == BigUint::ZERO {
            m * &rate / &bps
        } else {
            m * &budget_u / &total
        };
        dues.push(from_units(&due, decimals).ok_or("holder reward dues: due out of range")?);
    }
    Ok((dues, total_str))
}

/// Taux et budget d'une période **bornés au couloir en vigueur à la clôture**
/// (décision du propriétaire, §8bis.6) : un resserrage agit à la clôture
/// suivante, y compris sur une période commencée. Sans couloir, rien n'est dû.
pub fn clamp_to_corridor(
    policy: &HolderRewardPolicy,
    corridor: Option<&HolderRewardCorridor>,
    supply: Decimal,
) -> (u32, Decimal) {
    let Some(c) = corridor else {
        return (0, Decimal::ZERO);
    };
    let rate = policy.rate_bps.min(c.max_rate_bps);
    let cap = c.max_budget(supply).unwrap_or(Decimal::ZERO);
    let budget = Decimal::from_str_exact(&policy.period_budget).unwrap_or(Decimal::ZERO);
    (rate, budget.min(cap).max(Decimal::ZERO))
}

/// Clôture d'une période pour un actif, inscrite par le `ChainDay` qui la
/// termine (0.40.0 B3d). Immuable : les dus qu'elle crée sont réglés par des
/// blocs `HolderRewardPayout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardClosure {
    /// Actif (`None` = PMS natif).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    /// Premier jour de la période.
    pub start_day: u64,
    /// Premier jour après la période.
    pub end_day: u64,
    /// Taux appliqué (politique bornée au couloir).
    pub rate_bps: u32,
    /// Budget appliqué (politique bornée au couloir).
    pub budget: String,
    /// Total bloqué éligible `T`.
    pub total_locked: String,
    /// Somme des dus créés (≤ budget).
    pub total_due: String,
    /// Nombre de dus créés.
    pub dues: u32,
    /// Raison d'une clôture sans dus (interrupteur éteint, `closed_loop`,
    /// pas de couloir, état indisponible) ; `None` si les dus ont été calculés.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub void_reason: Option<String>,
    /// Bloc `ChainDay` qui l'a inscrite.
    pub block_id: String,
}

/// Montant dû à un blocage pour une période clôturée, à régler par un
/// `HolderRewardPayout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HolderRewardDue {
    /// Actif (`None` = PMS natif).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    /// Premier jour de la période clôturée.
    pub start_day: u64,
    /// Bloc du blocage.
    pub txid: String,
    /// Index du blocage.
    pub index: u32,
    /// Adresse du blocage, qui reçoit le versement.
    pub address: String,
    /// Montant dû (décimal normalisé, > 0).
    pub amount: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(rate: u32, days: u32, budget: &str, min_lock: &str) -> HolderRewardPolicy {
        HolderRewardPolicy {
            rate_bps: rate,
            period_days: days,
            period_budget: budget.into(),
            min_lock_amount: min_lock.into(),
        }
    }

    fn corridor(rate: u32, budget: u32, min: u32, max: u32) -> HolderRewardCorridor {
        HolderRewardCorridor {
            max_rate_bps: rate,
            max_budget_supply_bps: budget,
            min_period_days: min,
            max_period_days: max,
        }
    }

    #[test]
    fn policy_form_is_checked_field_by_field() {
        let ok = policy(50, 7, "1000", "10");
        println!("valid → {:?}", ok.validate());
        assert_eq!(ok.validate(), Ok(()));
        let cases = [
            ("rate 0", policy(0, 7, "1000", "10"), "rate_bps"),
            ("rate > 100 %", policy(10_001, 7, "1000", "10"), "rate_bps"),
            ("period 0", policy(50, 0, "1000", "10"), "period_days"),
            ("period > 366", policy(50, 367, "1000", "10"), "period_days"),
            ("budget 0", policy(50, 7, "0", "10"), "period_budget must be > 0"),
            ("budget negative", policy(50, 7, "-1", "10"), "period_budget must be > 0"),
            ("budget not decimal", policy(50, 7, "ten", "10"), "not a decimal"),
            ("budget > 10^18", policy(50, 7, "1000000000000000001", "10"), "above 10^18"),
            ("trailing zero", policy(50, 7, "1000.50", "10"), "canonical form (1000.5"),
            ("space", policy(50, 7, " 1000", "10"), "not a decimal"),
            ("min lock 0", policy(50, 7, "1000", "0"), "min_lock_amount must be > 0"),
        ];
        for (label, p, needle) in cases {
            let r = p.validate();
            println!("{label:20} → {r:?}");
            assert!(matches!(&r, Err(e) if e.contains(needle)), "{label}: {r:?}");
        }
        assert_eq!(canonical_holder_reward_amount(" 1000.50 ").as_deref(), Some("1000.5"));
        assert_eq!(canonical_holder_reward_amount("x"), None);
    }

    #[test]
    fn corridor_bounds_rate_period_and_budget_share() {
        let c = corridor(100, 50, 7, 30); // ≤ 1 %, budget ≤ 0,5 % de la supply, 7..=30 j
        assert_eq!(c.validate(), Ok(()));
        let supply = Decimal::from(1_000_000);
        let cases = [
            ("inside", policy(100, 7, "5000", "1"), None),
            ("rate above", policy(101, 7, "5000", "1"), Some("rate_bps 101 above")),
            ("period too short", policy(100, 6, "5000", "1"), Some("period_days 6 outside")),
            ("period too long", policy(100, 31, "5000", "1"), Some("period_days 31 outside")),
            ("budget above 0.5 %", policy(100, 7, "5000.01", "1"), Some("period_budget 5000.01 above the corridor maximum 5000")),
        ];
        for (label, p, want) in cases {
            let r = c.admits(&p, supply);
            println!("{label:18} → {r:?}");
            match want {
                None => assert_eq!(r, Ok(()), "{label}"),
                Some(n) => assert!(matches!(&r, Err(e) if e.contains(n)), "{label}: {r:?}"),
            }
        }
        // Un actif sans supply n'admet aucun budget.
        let r = c.admits(&policy(100, 7, "0.00000001", "1"), Decimal::ZERO);
        println!("zero supply        → {r:?}");
        assert!(r.is_err());
        for (label, bad) in [
            ("rate 0", corridor(0, 50, 7, 30)),
            ("budget > 100 %", corridor(100, 10_001, 7, 30)),
            ("min > max", corridor(100, 50, 31, 30)),
            ("min 0", corridor(100, 50, 0, 30)),
            ("max > 366", corridor(100, 50, 7, 367)),
        ] {
            let r = bad.validate();
            println!("corridor {label:14} → {r:?}");
            assert!(r.is_err(), "{label}");
        }
    }

    #[test]
    fn directions_tighten_only_when_nothing_can_emit_more() {
        let base = policy(100, 7, "1000", "10");
        let cases = [
            ("remove", None, Direction::Tighten),
            ("same", Some(base.clone()), Direction::Tighten),
            ("lower rate", Some(policy(50, 7, "1000", "10")), Direction::Tighten),
            ("longer period", Some(policy(100, 14, "1000", "10")), Direction::Tighten),
            ("lower budget", Some(policy(100, 7, "999", "10")), Direction::Tighten),
            ("higher min lock", Some(policy(100, 7, "1000", "11")), Direction::Tighten),
            ("higher rate", Some(policy(101, 7, "1000", "10")), Direction::Loosen),
            ("shorter period", Some(policy(100, 6, "1000", "10")), Direction::Loosen),
            ("higher budget", Some(policy(100, 7, "1001", "10")), Direction::Loosen),
            ("lower min lock", Some(policy(100, 7, "1000", "9")), Direction::Loosen),
        ];
        for (label, next, want) in cases {
            let got = HolderRewardPolicy::direction(Some(&base), next.as_ref());
            println!("policy {label:16} → {got:?}");
            assert_eq!(got, want, "{label}");
        }
        assert_eq!(HolderRewardPolicy::direction(None, Some(&base)), Direction::Loosen);

        let c = corridor(100, 50, 7, 30);
        let cases = [
            ("remove", None, Direction::Tighten),
            ("narrower", Some(corridor(50, 25, 14, 28)), Direction::Tighten),
            ("higher rate", Some(corridor(101, 50, 7, 30)), Direction::Loosen),
            ("higher budget", Some(corridor(100, 51, 7, 30)), Direction::Loosen),
            ("shorter min", Some(corridor(100, 50, 6, 30)), Direction::Loosen),
            ("longer max", Some(corridor(100, 50, 7, 31)), Direction::Loosen),
        ];
        for (label, next, want) in cases {
            let got = HolderRewardCorridor::direction(Some(&c), next.as_ref());
            println!("corridor {label:14} → {got:?}");
            assert_eq!(got, want, "{label}");
        }
        assert_eq!(HolderRewardCorridor::direction(None, Some(&c)), Direction::Loosen);
    }

    /// P+1 : une politique inscrite le jour 100 s'applique le 101 ; un
    /// changement inscrit en cours de période attend la période suivante ; une
    /// nouvelle longueur de période compte depuis son propre premier jour.
    #[test]
    fn a_change_waits_for_the_next_period_and_never_splits_one() {
        let weekly = policy(100, 7, "1000", "10");
        let s0 = HolderRewardSchedule::default();
        let s1 = s0.with_change(Some(&weekly), 100, "b1").unwrap();
        println!("first policy on day 100 → {s1:?}");
        assert_eq!(s1.version, 1);
        assert_eq!(s1.effective_on(100), None, "not on the day it is set");
        let a = s1.effective_on(101).unwrap();
        assert_eq!((a.start_day, a.period_of(101), a.period_of(107), a.period_of(108)), (101, Some(0), Some(0), Some(1)));
        assert_eq!(a.period_end_ms(0), 108 * crate::DAY_MS, "period 0 = days 101..=107");

        // Jour 105 (période 0 : 101..=107) : un taux plus bas attend le 108.
        let lower = policy(40, 7, "1000", "10");
        let s2 = s1.with_change(Some(&lower), 105, "b2").unwrap();
        println!("lower rate on day 105 → pending {:?}", s2.pending);
        assert_eq!(s2.pending.as_ref().map(|p| p.effective_day), Some(108));
        assert_eq!(s2.effective_on(107).unwrap().policy.rate_bps, 100, "the started period keeps its rate");
        assert_eq!(s2.effective_on(108).unwrap().policy.rate_bps, 40);

        // Un second changement avant l'échéance remplace le premier.
        let monthly = policy(300, 30, "4000", "10");
        let s3 = s2.with_change(Some(&monthly), 106, "b3").unwrap();
        println!("monthly on day 106 → pending {:?}", s3.pending);
        assert_eq!((s3.version, s3.pending.as_ref().map(|p| p.effective_day)), (3, Some(108)));
        let m = s3.effective_on(150).unwrap();
        println!("on day 150 → start {} period {:?}", m.start_day, m.period_of(150));
        assert_eq!((m.start_day, m.policy.period_days, m.period_of(150), m.period_of(138)), (108, 30, Some(1), Some(1)));

        // Revenir à la politique en vigueur annule l'attente ; la redemander est un refus.
        let s4 = s3.with_change(Some(&weekly), 107, "b4").unwrap();
        assert_eq!(s4.pending, None);
        let again = s4.with_change(Some(&weekly), 107, "b5");
        println!("same policy again → {again:?}");
        assert_eq!(again, None, "nothing to change");

        // Retrait : la politique court jusqu'à la fin de sa période.
        let s5 = s4.with_change(None, 110, "b6").unwrap();
        println!("removed on day 110 → pending {:?}", s5.pending);
        assert_eq!(s5.pending.as_ref().map(|p| p.effective_day), Some(115));
        let twice = s5.with_change(None, 111, "b6-bis");
        println!("same removal from another block → {twice:?}");
        assert_eq!(twice, None, "nothing to change");
        assert!(s5.effective_on(114).is_some());
        assert_eq!(s5.effective_on(115), None);
        // Après l'échéance, plus rien à retirer.
        let gone = s5.with_change(None, 120, "b7");
        println!("remove again on day 120 → {gone:?}");
        assert_eq!(gone, None);
        // Arrêt immédiat (entrée en closed_loop) : rien en vigueur ni en attente.
        let halted = s5.stopped().unwrap();
        println!("stopped on the spot → {halted:?}");
        assert_eq!((halted.version, halted.active.is_none(), halted.pending.is_none()), (s5.version + 1, true, true));
        assert_eq!(halted.effective_on(112), None);
        assert_eq!(halted.stopped(), None, "nothing left to stop");
        // Et une nouvelle politique repart du lendemain.
        let s6 = s5.with_change(Some(&weekly), 120, "b8").unwrap();
        assert_eq!(s6.effective_on(121).map(|a| a.start_day), Some(121));
        assert_eq!(s6.active, None, "the removal was settled");
    }

    /// Une entrée d'index sert tant qu'elle n'est ni dépensée ni débloquée
    /// avant le jour considéré.
    #[test]
    fn a_lock_outlives_a_day_until_spent_or_unlocked() {
        let day = 100u64;
        let lock = |locked_until: u64, spent: bool| HolderRewardLock {
            txid: "t".into(),
            index: 0,
            asset_id: None,
            address: "a".into(),
            amount: "1".into(),
            locked_until,
            created_day: 90,
            spent_day: spent.then_some(95),
        };
        let start = day * crate::DAY_MS;
        let cases = [
            ("locked past the day", lock(start + 1, false), true),
            ("locked exactly to the day's start", lock(start, false), true),
            ("unlocked before the day", lock(start - 1, false), false),
            ("spent", lock(start + 10 * crate::DAY_MS, true), false),
        ];
        for (label, l, want) in cases {
            println!("{label:34} → outlives({day}) = {}", l.outlives(day));
            assert_eq!(l.outlives(day), want, "{label}");
        }
        let json = serde_json::to_string(&lock(start, false)).unwrap();
        println!("{json}");
        assert!(!json.contains("spent") && !json.contains("asset_id"), "compact encoding");

        // Éligibilité à la période [100, 107) : créé avant, bloqué jusqu'à la
        // fin, pas dépensé avant la fin (une saisie le jour 106 l'exclut).
        let period = HolderRewardPeriod { policy: policy(100, 7, "1000", "10"), start_day: 100, end_day: 107 };
        let base = HolderRewardLock { created_day: 99, locked_until: 107 * crate::DAY_MS, ..lock(0, false) };
        let cases = [
            ("created before, locked to the end", base.clone(), true),
            ("created on the first day", HolderRewardLock { created_day: 100, ..base.clone() }, false),
            ("unlocked a ms before the end", HolderRewardLock { locked_until: 107 * crate::DAY_MS - 1, ..base.clone() }, false),
            ("spent on the last day (seized)", HolderRewardLock { spent_day: Some(106), ..base.clone() }, false),
            ("spent after the end", HolderRewardLock { spent_day: Some(107), ..base.clone() }, true),
        ];
        for (label, l, want) in cases {
            println!("{label:36} → eligible = {}", l.eligible_for(&period));
            assert_eq!(l.eligible_for(&period), want, "{label}");
        }
    }

    fn d(s: &str) -> Decimal {
        Decimal::from_str_exact(s).unwrap()
    }

    /// Dus exacts : taux plein si le budget suffit, sinon prorata ⌊m × B / T⌋ ;
    /// arrondi vers le bas aux décimales de l'actif ; somme ≤ budget ; montants
    /// dont le produit dépasse 96 bits.
    #[test]
    fn dues_are_exact_floored_and_never_exceed_the_budget() {
        // Budget large : 1 % de 600 et 400.
        let (dues, t) = holder_reward_dues(&[d("600"), d("400")], 100, d("1000"), 8).unwrap();
        println!("full rate     → {dues:?} T={t}");
        assert_eq!((dues, t), (vec![d("6"), d("4")], "1000".to_string()));
        // Budget court : dû 10, budget 5 ⇒ moitié pour chacun.
        let (dues, _) = holder_reward_dues(&[d("600"), d("400")], 100, d("5"), 8).unwrap();
        println!("prorata 1/2   → {dues:?}");
        assert_eq!(dues, vec![d("3"), d("2")]);
        // Prorata non décimal : 1 / 3 chacun, plancher à 8 décimales, reste non émis.
        let (dues, _) = holder_reward_dues(&[d("1"), d("1"), d("1")], 10_000, d("1"), 8).unwrap();
        let sum: Decimal = dues.iter().sum();
        println!("prorata 1/3   → {dues:?} sum={sum}");
        assert_eq!(dues, vec![d("0.33333333"); 3]);
        assert!(sum <= d("1"));
        // Arrondi vers le bas à 2 décimales.
        let (dues, _) = holder_reward_dues(&[d("0.99")], 50, d("100"), 2).unwrap();
        println!("floor 2 dp    → {dues:?}");
        assert_eq!(dues, vec![d("0")], "0.99 × 0.5 % = 0.00495 → 0.00");
        // m × budget ≈ 10^18 × 10^17 · 10^16 : bien au-delà de 96 bits.
        let (dues, t) = holder_reward_dues(&[d("1000000000000000000"), d("1000000000000000000")], 10_000, d("100000000000000000"), 8).unwrap();
        println!("huge amounts  → {dues:?} T={t}");
        assert_eq!(dues, vec![d("50000000000000000"), d("50000000000000000")]);
        assert_eq!(t, "2000000000000000000");
        // Total au-delà de 96 bits (18 décimales) : la période n'est pas vidée.
        let whale = d("70000000000");
        let (dues, t) = holder_reward_dues(&[whale, whale], 1, d("1"), 18).unwrap();
        println!("total beyond 2^96 units → {dues:?} T={t}");
        assert_eq!((dues, t.as_str()), (vec![d("0.5"), d("0.5")], "140000000000"));
        assert_eq!(units_to_string(&num_bigint::BigUint::from(1234u32), 3), "1.234");
        assert_eq!(units_to_string(&num_bigint::BigUint::from(5u32), 3), "0.005");
        assert_eq!(units_to_string(&num_bigint::BigUint::from(0u32), 3), "0");
        // Aucun blocage.
        assert_eq!(holder_reward_dues(&[], 100, d("5"), 8).unwrap(), (vec![], "0".to_string()));
        assert!(holder_reward_dues(&[d("-1")], 100, d("5"), 8).is_err());
    }

    #[test]
    fn the_corridor_in_force_at_close_caps_rate_and_budget() {
        let p = policy(100, 7, "5000", "10");
        let c = corridor(50, 10, 1, 30); // ≤ 0,5 %, budget ≤ 0,1 % de la supply
        let cases = [
            ("no corridor", None, d("1000000"), (0, d("0"))),
            ("rate capped, budget capped by supply", Some(&c), d("1000000"), (50, d("1000"))),
            ("budget under the supply cap", Some(&c), d("100000000"), (50, d("5000"))),
            ("zero supply", Some(&c), d("0"), (50, d("0"))),
        ];
        for (label, corr, supply, want) in cases {
            let got = clamp_to_corridor(&p, corr, supply);
            println!("{label:38} → {got:?}");
            assert_eq!(got, want, "{label}");
        }
    }

    /// Les périodes à clôturer : seulement celles finies, jamais deux fois, la
    /// politique en vigueur jusqu'à l'échéance du changement, puis la nouvelle.
    #[test]
    fn periods_to_close_follow_the_schedule() {
        let weekly = policy(100, 7, "1000", "10");
        let s = HolderRewardSchedule::default().with_change(Some(&weekly), 100, "b1").unwrap(); // effet 101
        let starts = |v: Vec<HolderRewardPeriod>| v.iter().map(|p| (p.start_day, p.end_day)).collect::<Vec<_>>();
        println!("day 107 → {:?}", starts(s.periods_to_close(0, 107)));
        assert!(s.periods_to_close(0, 107).is_empty(), "period 101..108 not over");
        assert_eq!(starts(s.periods_to_close(0, 108)), vec![(101, 108)]);
        assert_eq!(starts(s.periods_to_close(108, 108)), vec![], "never twice");
        // ChainDay très en retard : trois périodes d'un coup.
        assert_eq!(starts(s.periods_to_close(0, 122)), vec![(101, 108), (108, 115), (115, 122)]);
        assert_eq!(starts(s.periods_to_close(108, 123)), vec![(108, 115), (115, 122)]);
        // Changement inscrit le 110 (effet 115, nouvelle longueur 30 j).
        let monthly = policy(300, 30, "4000", "10");
        let s2 = s.settled_at(110).with_change(Some(&monthly), 110, "b2").unwrap();
        let periods = s2.periods_to_close(108, 150);
        println!("weekly then monthly → {:?}", starts(periods.clone()));
        assert_eq!(starts(periods.clone()), vec![(108, 115), (115, 145)]);
        assert_eq!((periods[0].policy.rate_bps, periods[1].policy.rate_bps), (100, 300));
        assert_eq!(periods[1].end_ms(), 145 * crate::DAY_MS);
        // Retrait inscrit le 110 : la semaine 108..115 se clôt, rien après.
        let s3 = s.settled_at(110).with_change(None, 110, "b3").unwrap();
        assert_eq!(starts(s3.periods_to_close(108, 200)), vec![(108, 115)]);
        // Aucune politique : rien.
        assert!(HolderRewardSchedule::default().periods_to_close(0, 1000).is_empty());
    }

    /// Le calendrier encodé est lisible tel quel au redémarrage.
    #[test]
    fn schedule_roundtrips_through_json() {
        let s = HolderRewardSchedule::default()
            .with_change(Some(&policy(100, 7, "1000", "10")), 5, "b1")
            .unwrap();
        let json = serde_json::to_string(&s).unwrap();
        println!("{json}");
        assert_eq!(serde_json::from_str::<HolderRewardSchedule>(&json).unwrap(), s);
    }
}
