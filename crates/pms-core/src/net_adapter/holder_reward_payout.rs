//! Clôture des périodes et versement des récompenses au consensus (0.40.0 B3d).
//!
//! **Clôture** ([`CoreAdapter::close_holder_reward_periods`]) — au `ChainDay`
//! du jour `d`, sous le verrou du jour en écriture (aucun bloc qui déplace des
//! UTXOs n'est en vol : l'index est figé), AVANT la purge de l'index. Pour
//! chaque actif à calendrier, chaque période qui finit dans
//! `(dernière clôture, d]` est clôturée :
//!
//! 1. taux et budget **bornés au couloir en vigueur** (§8bis.6), budget borné à
//!    sa part de la supply en circulation de l'actif ;
//! 2. éligibles : blocages de l'actif créés avant le début de la période
//!    (`created_day < start`), bloqués au moins jusqu'à sa fin
//!    (`locked_until ≥ fin`), d'au moins `min_lock_amount`, dont l'adresse n'est
//!    pas gelée ;
//! 3. dus exacts ([`pms_config::holder_reward_dues`]) — prorata si le budget
//!    est court, arrondi vers le bas, jamais au-delà du budget.
//!
//! Interrupteur éteint, `closed_loop`, pas de couloir : la clôture est inscrite
//! **vide** (raison à l'appui) — rien n'est dû pour cette période, elle ne sera
//! jamais rattrapée.
//!
//! **Versement** ([`CoreAdapter::admit_holder_reward_payout`] puis
//! [`CoreAdapter::commit_holder_reward_payout`]) — un `HolderRewardPayout`
//! forgé par le Coordinator : chaque ligne doit être exactement un dû non
//! réglé (adresse, montant, actif, output libre). Les dus sont réglés
//! atomiquement au commit-point : un rejeu ou un bloc concurrent perd ici.
//! Pour un actif custom, le `max_supply` est vérifié sous le verrou
//! d'émission de l'actif, tenu jusqu'à `apply_diff` (comme `GameSettle`).
//! Pour le PMS natif hors `closed_loop`, le consensus applique le kill-switch
//! `mint_enabled` ; le budget d'émission est réservé par la tâche de
//! versement avant de forger (`EmissionGate`, comme les autres voies de mint
//! natif du profil `open`).

use std::collections::HashSet;

use pms_config::{
    Feature, HolderRewardClosure, HolderRewardDue, RuntimeConfig, clamp_to_corridor, holder_reward_dues,
};
use pms_storage::HolderRewardWrites;
use pms_types::{HolderRewardPayoutLine, MAX_HOLDER_REWARD_PAYOUT_LINES, SpendCondition, TxOutput};
use rust_decimal::Decimal;

use super::holder_rewards::{HOLDER_REWARD_FORBIDDEN, HOLDER_REWARD_REJECTION, HOLDER_REWARD_SWITCH_OFF};
use crate::CoreAdapter;

/// Refus : `mint_enabled = false` (kill-switch). API `5031`.
pub const HOLDER_REWARD_MINT_DISABLED: &str = "holder rewards: mint_enabled=false (kill-switch)";

fn rej(msg: impl std::fmt::Display) -> String {
    format!("{HOLDER_REWARD_REJECTION} {msg}")
}

/// Versement admis, à appliquer au commit-point.
pub struct HolderRewardPayoutPlan {
    asset_id: Option<String>,
    start_day: u64,
    outpoints: Vec<(String, u32)>,
    /// Verrou d'émission d'un actif custom, tenu jusqu'à `apply_diff`.
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Décimales de `asset_id` (`None` = PMS natif).
    fn holder_reward_decimals(&self, asset_id: Option<&str>) -> Result<u32, String> {
        match asset_id {
            None => Ok(crate::validations::market::PMS_NATIVE_DECIMALS),
            Some(a) => match self.resolve_asset_metadata_strict(a) {
                Ok(Some(m)) => Ok(u32::from(m.decimals)),
                Ok(None) => Err(format!("unknown asset {a}")),
                Err(e) => Err(format!("asset lookup: {e}")),
            },
        }
    }

    /// Clôture, au `ChainDay` du jour `day`, toutes les périodes finies (cf.
    /// la doc du module). Appelé sous le verrou du jour en écriture, avant la
    /// purge de l'index. N'échoue pas : une clôture impossible à calculer est
    /// inscrite vide, raison à l'appui.
    pub(super) async fn close_holder_reward_periods(
        &self,
        day: u64,
        cfg: Option<&RuntimeConfig>,
        block_id: &str,
        writes: &mut HolderRewardWrites,
    ) {
        let state = &self.holder_rewards;
        if state.ensure_available().is_err() {
            tracing::error!(target: "pms_holder_rewards", day, "holder reward state unavailable: no period closed");
            return;
        }
        let void = match cfg {
            None => Some("runtime config unavailable".to_string()),
            Some(c) if c.is_closed_loop() => Some("closed_loop launch profile".into()),
            Some(c) if !c.features.get(Feature::HolderRewards) => Some("holder_rewards switch off".into()),
            Some(c) if c.holder_rewards_corridor.is_none() => Some("no corridor governed".into()),
            Some(_) => None,
        };
        for (asset, schedule) in state.schedules() {
            let periods = schedule.periods_to_close(state.closed_until(&asset), day);
            if periods.is_empty() {
                continue;
            }
            let decimals = self.holder_reward_decimals(asset.as_deref());
            let (supply, _) = self.utxos.circulating_supply_by_asset(asset.as_deref()).await;
            // Blocages de l'actif, montants lus une fois (une clôture vide
            // n'en a pas besoin) : ce code tient le verrou du jour en écriture.
            let locks: Vec<(pms_config::HolderRewardLock, Decimal)> = if void.is_none() {
                state
                    .locks_of_asset(asset.as_deref())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|l| Decimal::from_str_exact(&l.amount).ok().map(|a| (l, a)))
                    .collect()
            } else {
                Vec::new()
            };
            for period in periods {
                let mut closure = HolderRewardClosure {
                    asset_id: asset.clone(),
                    start_day: period.start_day,
                    end_day: period.end_day,
                    rate_bps: 0,
                    budget: "0".into(),
                    total_locked: "0".into(),
                    total_due: "0".into(),
                    dues: 0,
                    void_reason: void.clone(),
                    block_id: block_id.to_string(),
                };
                let mut dues = Vec::new();
                if void.is_none() {
                    let corridor = cfg.and_then(|c| c.holder_rewards_corridor.as_ref());
                    let (rate, budget) = clamp_to_corridor(&period.policy, corridor, supply);
                    let min_lock = Decimal::from_str_exact(&period.policy.min_lock_amount).ok();
                    let eligible: Vec<(&pms_config::HolderRewardLock, Decimal)> = locks
                        .iter()
                        .map(|(l, a)| (l, *a))
                        .filter(|(l, _)| l.eligible_for(&period))
                        .filter(|(_, a)| min_lock.is_some_and(|m| *a >= m))
                        .filter(|(l, _)| !self.frozen_or_unreadable(&l.address))
                        .collect();
                    let amounts: Vec<Decimal> = eligible.iter().map(|(_, a)| *a).collect();
                    match decimals.clone().and_then(|dp| holder_reward_dues(&amounts, rate, budget, dp)) {
                        Ok((due_amounts, total)) => {
                            let mut total_due = Decimal::ZERO;
                            for ((lock, _), amount) in eligible.iter().zip(due_amounts) {
                                if amount.is_zero() {
                                    continue;
                                }
                                total_due += amount;
                                dues.push(HolderRewardDue {
                                    asset_id: asset.clone(),
                                    start_day: period.start_day,
                                    txid: lock.txid.clone(),
                                    index: lock.index,
                                    address: lock.address.clone(),
                                    amount: amount.normalize().to_string(),
                                });
                            }
                            closure.rate_bps = rate;
                            closure.budget = budget.normalize().to_string();
                            closure.total_locked = total;
                            closure.total_due = total_due.normalize().to_string();
                            closure.dues = dues.len() as u32;
                        }
                        Err(e) => closure.void_reason = Some(e),
                    }
                }
                tracing::info!(
                    target: "pms_holder_rewards",
                    asset_id = ?asset,
                    start_day = closure.start_day,
                    end_day = closure.end_day,
                    rate_bps = closure.rate_bps,
                    total_locked = %closure.total_locked,
                    total_due = %closure.total_due,
                    dues = closure.dues,
                    void = ?closure.void_reason,
                    "holder reward period closed"
                );
                state.record_closure(closure, dues, writes);
            }
        }
    }

    /// Valide un versement (cf. la doc du module). `Err` : raison du refus,
    /// préfixée `holder rewards:`. Le verrou d'émission d'un actif custom est
    /// rendu dans le plan.
    ///
    /// L'appelant tient, pour le PMS natif, le verrou des mouvements de PMS
    /// natif (`native_mint_lock`) jusqu'à l'insertion du bloc ; pour un actif
    /// custom, le verrou d'émission de l'actif est pris ici, AVANT de lire la
    /// config. Dans les deux cas la config est relue sous le verrou : une
    /// entrée en `closed_loop`, un interrupteur éteint ou un kill-switch
    /// concurrent ne laissent pas passer un versement jugé sur la config
    /// d'avant.
    pub(super) async fn admit_holder_reward_payout(
        &self,
        asset_id: &Option<String>,
        start_day: u64,
        lines: &[HolderRewardPayoutLine],
        now_ms: u64,
    ) -> Result<HolderRewardPayoutPlan, String> {
        self.holder_rewards.ensure_available()?;
        let guard = match asset_id {
            Some(a) => Some(self.lock_asset_supply(a).await),
            None => None,
        };
        let cfg = self
            .store
            .get_runtime_config()
            .map_err(|e| rej(format!("runtime config unavailable: {e}")))?;
        if cfg.is_closed_loop() {
            return Err(HOLDER_REWARD_FORBIDDEN.to_string());
        }
        if !cfg.features.get(Feature::HolderRewards) {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());
        }
        if !cfg.mint_enabled {
            return Err(HOLDER_REWARD_MINT_DISABLED.to_string());
        }
        if lines.is_empty() || lines.len() > MAX_HOLDER_REWARD_PAYOUT_LINES {
            return Err(rej(format!("{} lines, a payout carries 1..={MAX_HOLDER_REWARD_PAYOUT_LINES}", lines.len())));
        }
        let mut seen = HashSet::with_capacity(lines.len());
        for line in lines {
            if !seen.insert((line.txid.as_str(), line.index)) {
                return Err(rej(format!("duplicate line {}:{}", line.txid, line.index)));
            }
            let out = &line.output;
            if out.asset_id != *asset_id {
                return Err(rej("every line must pay the payout asset"));
            }
            if out.locked_until.is_some() || !matches!(out.spend_condition, None | Some(SpendCondition::PubKey)) {
                return Err(rej("payout outputs must be plain, unlocked outputs"));
            }
            let Some(due) = self.holder_rewards.due(asset_id, start_day, &line.txid, line.index) else {
                return Err(rej(format!("no unpaid due for {}:{} in period {start_day}", line.txid, line.index)));
            };
            // Égalité des chaînes : l'output reprend le montant canonique du dû,
            // jamais une autre écriture (`"5.000"`, `" 5"`) de la même valeur.
            if out.address != due.address || out.amount != due.amount {
                return Err(rej(format!("line {}:{} does not match its due", line.txid, line.index)));
            }
        }
        let outputs = HolderRewardPayoutLine::outputs(lines);
        if let Some(party) = self.frozen_party_among(&outputs) {
            return Err(rej(format!("recipient address is frozen: {party}")));
        }
        if let Some(a) = asset_id {
            let meta = match self.resolve_asset_metadata_strict(a) {
                Ok(Some(m)) => m,
                Ok(None) => return Err(rej(format!("unknown asset {a}"))),
                Err(e) => return Err(rej(e)),
            };
            let minted = crate::validations::mint::minted_amounts_by_custom_asset(&outputs).map_err(rej)?;
            self.check_asset_supply_cap(a, meta, &outputs, &minted, now_ms).await.map_err(rej)?;
        }
        Ok(HolderRewardPayoutPlan {
            asset_id: asset_id.clone(),
            start_day,
            outpoints: lines.iter().map(|l| (l.txid.clone(), l.index)).collect(),
            guard,
        })
    }

    /// Commit-point d'un versement admis : règle les dus atomiquement (un
    /// rejeu ou un bloc concurrent perd ici). Rend le verrou d'émission d'un
    /// actif custom, à tenir jusqu'à `apply_diff`.
    pub(super) fn commit_holder_reward_payout(
        &self,
        plan: HolderRewardPayoutPlan,
        writes: &mut HolderRewardWrites,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, String> {
        let HolderRewardPayoutPlan { asset_id, start_day, outpoints, guard } = plan;
        self.holder_rewards.claim_dues(&asset_id, start_day, &outpoints, writes)?;
        Ok(guard)
    }

    /// Lignes à verser : un lot d'au plus `max` dus d'une même période, sans
    /// destinataire gelé (ils restent dus), à partir de la période qui suit
    /// `after`. Utilisé par la tâche de versement.
    pub fn holder_reward_payable(
        &self,
        max: usize,
        after: Option<&(Option<String>, u64)>,
    ) -> Option<(Option<String>, u64, Vec<HolderRewardPayoutLine>)> {
        let dues = self.holder_rewards.payable(max.min(MAX_HOLDER_REWARD_PAYOUT_LINES), after, |d| {
            !self.frozen_or_unreadable(&d.address)
        })?;
        let (asset_id, start_day) = (dues[0].asset_id.clone(), dues[0].start_day);
        let lines = dues
            .into_iter()
            .map(|d| HolderRewardPayoutLine {
                output: TxOutput::new(d.address, d.amount, d.asset_id),
                txid: d.txid,
                index: d.index,
            })
            .collect();
        Some((asset_id, start_day, lines))
    }
}
