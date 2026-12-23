//! État RAM des récompenses aux détenteurs d'un ledger (0.40.0 B3c).
//!
//! **La RAM fait autorité** (modèle B1, `game_settlement`) : l'écriture d'un
//! bloc est asynchrone (file de persistance), donc RocksDB peut être en retard
//! sur la RAM. Chaque mutation est portée en valeur absolue par le
//! [`HolderRewardWrites`] du bloc qui la cause, et l'état entier est rechargé
//! de RocksDB à la construction de l'adapter.
//!
//! Deux tables :
//!
//! - **calendriers** des politiques, par actif ([`HolderRewardSchedule`]) ;
//! - **index des blocages** ([`HolderRewardLock`]) : tout output créé avec
//!   `locked_until` et sans condition de dépense (ou `PubKey`), dans tout
//!   actif. Le crochet est l'application du delta UTXO au commit-point de
//!   `persist_block` ([`HolderRewardState::note_delta`]), la même pour les
//!   payloads clairs et chiffrés ; il tourne sous le verrou du jour en lecture
//!   que tient tout bloc qui déplace des UTXOs, donc le jour de création est
//!   stable. Un `ChainDay` retire les entrées qui ne peuvent plus compter
//!   ([`HolderRewardLock::outlives`]).
//!
//! **Fail-closed.** Si le rechargement échoue, l'état est marqué indisponible :
//! toute inscription, clôture ou versement est refusé, l'index n'est plus tenu.

use dashmap::DashMap;
use pms_config::{HolderRewardLock, HolderRewardSchedule};
use pms_storage::{HolderRewardStorage, HolderRewardWrites};
use pms_types::{OutputId, SpendCondition, TxOutput};
use rust_decimal::Decimal;

/// Raison d'un refus pour état indisponible.
const UNAVAILABLE: &str = "holder rewards: state unavailable (reload failed at boot)";

/// État RAM des récompenses (cf. la doc du module).
pub struct HolderRewardState {
    available: bool,
    schedules: DashMap<Option<String>, HolderRewardSchedule>,
    /// `txid` → blocages indexés de ce bloc, triés par index (accès sans
    /// allocation par `&str`, puis recherche dichotomique).
    locks: DashMap<String, Vec<HolderRewardLock>>,
}

impl Default for HolderRewardState {
    /// État vide et disponible (moteur neuf, tests).
    fn default() -> Self {
        Self {
            available: true,
            schedules: DashMap::new(),
            locks: DashMap::new(),
        }
    }
}

/// `true` si `out` est un blocage que l'index retient.
fn is_indexed_lock(out: &TxOutput) -> bool {
    out.locked_until.is_some() && matches!(out.spend_condition, None | Some(SpendCondition::PubKey))
}

impl HolderRewardState {
    /// Recharge l'état de `store`. Illisible ⇒ état indisponible (fail-closed),
    /// journalisé.
    pub fn load<S: HolderRewardStorage + ?Sized>(store: &S) -> Self {
        let state = Self::default();
        let loaded = store.holder_reward_schedules().and_then(|schedules| {
            let locks = store.holder_reward_locks()?;
            Ok((schedules, locks))
        });
        match loaded {
            Ok((schedules, locks)) => {
                for (asset, schedule) in schedules {
                    state.schedules.insert(asset, schedule);
                }
                let n = locks.len();
                for lock in locks {
                    state.locks.entry(lock.txid.clone()).or_default().push(lock);
                }
                for mut entries in state.locks.iter_mut() {
                    entries.sort_by_key(|l| l.index);
                }
                if n > 0 || !state.schedules.is_empty() {
                    tracing::info!(
                        target: "pms_holder_rewards",
                        schedules = state.schedules.len(),
                        locks = n,
                        "holder reward state reloaded"
                    );
                }
                state
            }
            Err(e) => {
                tracing::error!(target: "pms_holder_rewards", "holder reward state unreadable at boot: {e}");
                Self { available: false, ..state }
            }
        }
    }

    /// `Err` si l'état est indisponible.
    pub fn ensure_available(&self) -> Result<(), String> {
        if self.available { Ok(()) } else { Err(UNAVAILABLE.to_string()) }
    }

    /// Calendrier de `asset_id` (`None` = PMS natif), vide s'il n'existe pas.
    pub fn schedule(&self, asset_id: Option<&str>) -> Result<HolderRewardSchedule, String> {
        self.stored_schedule(asset_id).map(Option::unwrap_or_default)
    }

    /// Calendrier stocké en RAM, s'il existe (lecture des routes).
    pub fn stored_schedule(&self, asset_id: Option<&str>) -> Result<Option<HolderRewardSchedule>, String> {
        self.ensure_available()?;
        Ok(self.schedules.get(&asset_id.map(str::to_string)).map(|s| s.clone()))
    }

    /// Écrit le calendrier de `asset_id` en RAM et dans `writes` (commit-point).
    pub fn set_schedule(&self, asset_id: Option<String>, schedule: HolderRewardSchedule, writes: &mut HolderRewardWrites) {
        self.schedules.insert(asset_id.clone(), schedule.clone());
        writes.schedules.push((asset_id, schedule));
    }

    /// Crochet de l'index au commit-point d'un bloc : indexe les blocages
    /// créés, marque dépensés les blocages consommés. `day` est le jour du
    /// DAG courant (stable : le bloc tient le verrou du jour en lecture).
    pub fn note_delta(
        &self,
        spends: &[OutputId],
        creates: &[(OutputId, TxOutput)],
        day: u64,
        writes: &mut HolderRewardWrites,
    ) {
        if !self.available {
            return;
        }
        if !self.locks.is_empty() {
            for op in spends {
                if let Some(mut entries) = self.locks.get_mut(op.txid.as_str())
                    && let Ok(i) = entries.binary_search_by_key(&op.index, |l| l.index)
                    && let Some(lock) = entries.get_mut(i).filter(|l| !l.spent)
                {
                    lock.spent = true;
                    writes.locks.push(lock.clone());
                }
            }
        }
        for (op, out) in creates.iter().filter(|(_, o)| is_indexed_lock(o)) {
            let Ok(amount) = Decimal::from_str_exact(out.amount.trim()) else {
                continue; // forme déjà refusée par le consensus
            };
            let lock = HolderRewardLock {
                txid: op.txid.clone(),
                index: op.index,
                asset_id: out.asset_id.clone(),
                address: out.address.clone(),
                amount: amount.normalize().to_string(),
                locked_until: out.locked_until.unwrap_or_default(),
                created_day: day,
                spent: false,
            };
            // Les outputs d'un bloc arrivent par index croissant : le vecteur
            // reste trié.
            self.locks.entry(op.txid.clone()).or_default().push(lock.clone());
            writes.locks.push(lock);
        }
    }

    /// Retire de l'index, au `ChainDay` du jour `day` (après ses clôtures),
    /// les entrées qui ne peuvent plus compter pour aucune période ouverte.
    /// Renvoie le nombre d'entrées retirées.
    pub fn purge(&self, day: u64, writes: &mut HolderRewardWrites) -> usize {
        if !self.available {
            return 0;
        }
        let mut removed = 0;
        self.locks.retain(|_, entries| {
            entries.retain(|l| {
                let keep = l.outlives(day);
                if !keep {
                    writes.locks_removed.push((l.txid.clone(), l.index));
                    removed += 1;
                }
                keep
            });
            !entries.is_empty()
        });
        removed
    }

    /// Blocages indexés de `asset_id` (`None` = PMS natif).
    pub fn locks_of_asset(&self, asset_id: Option<&str>) -> Result<Vec<HolderRewardLock>, String> {
        self.ensure_available()?;
        let mut out = Vec::new();
        for e in self.locks.iter() {
            out.extend(e.value().iter().filter(|l| l.asset_id.as_deref() == asset_id).cloned());
        }
        Ok(out)
    }
}
