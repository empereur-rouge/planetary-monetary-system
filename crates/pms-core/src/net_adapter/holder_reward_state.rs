//! État RAM des récompenses aux détenteurs d'un ledger (0.40.0 B3c).
//!
//! **La RAM fait autorité** (modèle B1, `game_settlement`) : l'écriture d'un
//! bloc est asynchrone (file de persistance), donc RocksDB peut être en retard
//! sur la RAM. Chaque mutation est portée en valeur absolue par le
//! [`HolderRewardWrites`] du bloc qui la cause, et l'état entier est rechargé
//! de RocksDB à la construction de l'adapter.
//!
//! Les tables :
//!
//! - **calendriers** des politiques, par actif ([`HolderRewardSchedule`]) ;
//! - **clôtures** des périodes ([`HolderRewardClosure`], vides comprises :
//!   la dernière d'un actif dit jusqu'où il est clôturé) et les **dus** non réglés ([`HolderRewardDue`], B3d) :
//!   un `ChainDay` les crée, un `HolderRewardPayout` les règle (anti-rejeu :
//!   un dû réglé n'existe plus) ;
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

use std::collections::{BTreeMap, BTreeSet, HashMap};

use dashmap::DashMap;
use pms_config::{HolderRewardClosure, HolderRewardDue, HolderRewardLock, HolderRewardSchedule};
use pms_storage::{HolderRewardStorage, HolderRewardWrites, is_indexed_lock};
use pms_types::{OutputId, TxOutput};
use rust_decimal::Decimal;

/// Raison d'un refus pour état indisponible.
const UNAVAILABLE: &str = "holder rewards: state unavailable (reload failed at boot)";

/// Clé d'un dû : `(actif, début de période, txid, index)`, triée.
type DueKey = (Option<String>, u64, String, u32);

fn due_key(d: &HolderRewardDue) -> DueKey {
    (d.asset_id.clone(), d.start_day, d.txid.clone(), d.index)
}

/// Dus non réglés, triés, et leur index par identité du destinataire (la
/// lecture d'une adresse ne parcourt pas tous les dus sous le verrou que le
/// consensus prend aussi).
#[derive(Default)]
struct Dues {
    by_key: BTreeMap<DueKey, HolderRewardDue>,
    by_owner: HashMap<String, BTreeSet<DueKey>>,
}

impl Dues {
    fn insert(&mut self, due: HolderRewardDue) {
        let k = due_key(&due);
        self.by_owner
            .entry(pms_types::address_identity(&due.address))
            .or_default()
            .insert(k.clone());
        self.by_key.insert(k, due);
    }

    fn remove(&mut self, k: &DueKey) {
        if let Some(due) = self.by_key.remove(k) {
            let owner = pms_types::address_identity(&due.address);
            if let Some(set) = self.by_owner.get_mut(&owner) {
                set.remove(k);
                if set.is_empty() {
                    self.by_owner.remove(&owner);
                }
            }
        }
    }

    /// Dus de `asset_id`, dans l'ordre des clés.
    fn of_asset<'a>(&'a self, asset_id: &'a Option<String>) -> impl Iterator<Item = &'a HolderRewardDue> + 'a {
        self.by_key
            .range((asset_id.clone(), 0, String::new(), 0)..)
            .take_while(move |(k, _)| &k.0 == asset_id)
            .map(|(_, d)| d)
    }
}

/// État RAM des récompenses (cf. la doc du module).
pub struct HolderRewardState {
    available: bool,
    schedules: DashMap<Option<String>, HolderRewardSchedule>,
    /// `txid` → blocages indexés de ce bloc, triés par index (accès sans
    /// allocation par `&str`, puis recherche dichotomique).
    locks: DashMap<String, Vec<HolderRewardLock>>,
    /// Identité du propriétaire → ses blocages `(txid, index)` : la lecture
    /// d'une adresse ne parcourt pas l'index entier.
    lock_owners: DashMap<String, BTreeSet<(String, u32)>>,
    /// Clôtures, par `(actif, début de période)`.
    closures: parking_lot::Mutex<BTreeMap<(Option<String>, u64), HolderRewardClosure>>,
    /// Dus non réglés.
    dues: parking_lot::Mutex<Dues>,
}

impl Default for HolderRewardState {
    /// État vide et disponible (moteur neuf, tests).
    fn default() -> Self {
        Self {
            available: true,
            schedules: DashMap::new(),
            locks: DashMap::new(),
            lock_owners: DashMap::new(),
            closures: Default::default(),
            dues: Default::default(),
        }
    }
}

impl HolderRewardState {
    /// Recharge l'état de `store`. Illisible ⇒ état indisponible (fail-closed),
    /// journalisé.
    pub fn load<S: HolderRewardStorage + ?Sized>(store: &S) -> Self {
        let state = Self::default();
        match store.ensure_holder_reward_index() {
            Ok(Some(n)) => tracing::info!(target: "pms_holder_rewards", locks = n, "holder reward lock index filled from the UTXO set"),
            Ok(None) => {}
            Err(e) => {
                tracing::error!(target: "pms_holder_rewards", "holder reward lock index could not be completed: {e}");
                return Self { available: false, ..state };
            }
        }
        let loaded = store.holder_reward_schedules().and_then(|schedules| {
            let locks = store.holder_reward_locks()?;
            let rest = (store.holder_reward_closures()?, store.holder_reward_dues()?);
            Ok((schedules, locks, rest))
        });
        match loaded {
            Ok((schedules, locks, (closures, dues))) => {
                {
                    let mut c = state.closures.lock();
                    for closure in closures {
                        c.insert((closure.asset_id.clone(), closure.start_day), closure);
                    }
                }
                {
                    let mut d = state.dues.lock();
                    for due in dues {
                        d.insert(due);
                    }
                }
                for (asset, schedule) in schedules {
                    state.schedules.insert(asset, schedule);
                }
                let n = locks.len();
                for lock in locks {
                    state.index_owner(&lock);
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

    /// Inscrit `lock` dans l'index par propriétaire.
    fn index_owner(&self, lock: &HolderRewardLock) {
        self.lock_owners
            .entry(pms_types::address_identity(&lock.address))
            .or_default()
            .insert((lock.txid.clone(), lock.index));
    }

    /// Retire `lock` de l'index par propriétaire.
    fn unindex_owner(&self, lock: &HolderRewardLock) {
        let owner = pms_types::address_identity(&lock.address);
        let empty = self.lock_owners.get_mut(&owner).is_some_and(|mut set| {
            set.remove(&(lock.txid.clone(), lock.index));
            set.is_empty()
        });
        if empty {
            self.lock_owners.remove_if(&owner, |_, set| set.is_empty());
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
                    && let Some(lock) = entries.get_mut(i).filter(|l| l.spent_day.is_none())
                {
                    lock.spent_day = Some(day);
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
                spent_day: None,
            };
            // Les outputs d'un bloc arrivent par index croissant : le vecteur
            // reste trié.
            self.index_owner(&lock);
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
                    self.unindex_owner(l);
                    removed += 1;
                }
                keep
            });
            !entries.is_empty()
        });
        removed
    }

    /// Tous les calendriers (clôture au `ChainDay`).
    pub fn schedules(&self) -> Vec<(Option<String>, HolderRewardSchedule)> {
        self.schedules.iter().map(|e| (e.key().clone(), e.value().clone())).collect()
    }

    /// Fin de la dernière période clôturée de `asset_id` (0 si aucune) : la
    /// dernière clôture de l'actif, toute période étant clôturée, même vide.
    pub fn closed_until(&self, asset_id: &Option<String>) -> u64 {
        self.closures
            .lock()
            .range((asset_id.clone(), 0)..=(asset_id.clone(), u64::MAX))
            .next_back()
            .map_or(0, |(_, c)| c.end_day)
    }

    /// Inscrit la clôture d'une période et ses dus (RAM + `writes`).
    pub fn record_closure(&self, closure: HolderRewardClosure, dues: Vec<HolderRewardDue>, writes: &mut HolderRewardWrites) {
        {
            let mut d = self.dues.lock();
            for due in &dues {
                d.insert(due.clone());
            }
        }
        writes.dues.extend(dues);
        self.closures
            .lock()
            .insert((closure.asset_id.clone(), closure.start_day), closure.clone());
        writes.closures.push(closure);
    }

    /// Le dû de `(asset_id, start_day, txid, index)`, s'il n'est pas réglé.
    pub fn due(&self, asset_id: &Option<String>, start_day: u64, txid: &str, index: u32) -> Option<HolderRewardDue> {
        self.dues
            .lock()
            .by_key
            .get(&(asset_id.clone(), start_day, txid.to_string(), index))
            .cloned()
    }

    /// Règle **atomiquement** les dus `outpoints` de `(asset_id, start_day)` :
    /// tous présents, ou aucun réglé. Un dû déjà réglé (bloc concurrent, rejeu)
    /// fait refuser le bloc.
    pub fn claim_dues(
        &self,
        asset_id: &Option<String>,
        start_day: u64,
        outpoints: &[(String, u32)],
        writes: &mut HolderRewardWrites,
    ) -> Result<(), String> {
        let mut d = self.dues.lock();
        let keys: Vec<DueKey> = outpoints
            .iter()
            .map(|(t, i)| (asset_id.clone(), start_day, t.clone(), *i))
            .collect();
        if let Some(k) = keys.iter().find(|k| !d.by_key.contains_key(*k)) {
            return Err(format!("holder rewards: due already paid or unknown: {}:{}", k.2, k.3));
        }
        for k in keys {
            d.remove(&k);
            writes.dues_paid.push((k.1, k.2, k.3));
        }
        Ok(())
    }

    /// Dus non réglés, dans l'ordre `(actif, période, outpoint)`, filtrés par
    /// `keep`, à partir de la période qui suit `after` ; au plus `max` d'une
    /// même période à la fois (une période par versement).
    pub fn payable(
        &self,
        max: usize,
        after: Option<&(Option<String>, u64)>,
        keep: impl Fn(&HolderRewardDue) -> bool,
    ) -> Option<Vec<HolderRewardDue>> {
        let d = self.dues.lock();
        let from: DueKey = match after {
            Some((asset, start)) => (asset.clone(), start.saturating_add(1), String::new(), 0),
            None => (None, 0, String::new(), 0),
        };
        let mut out: Vec<HolderRewardDue> = Vec::new();
        for due in d.by_key.range(from..).map(|(_, v)| v).filter(|due| keep(due)) {
            if let Some(first) = out.first()
                && (first.asset_id != due.asset_id || first.start_day != due.start_day)
            {
                break;
            }
            out.push(due.clone());
            if out.len() >= max {
                break;
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Dus non réglés de `asset_id` si donné (`Some(None)` = natif), de
    /// l'identité de `address` si donnée (formes hex et bech32m d'une même clé
    /// confondues).
    pub fn dues_of(&self, asset_id: Option<Option<&str>>, address: Option<&str>) -> Result<Vec<HolderRewardDue>, String> {
        self.ensure_available()?;
        let d = self.dues.lock();
        let asset_ok = |due: &HolderRewardDue| asset_id.is_none_or(|a| due.asset_id.as_deref() == a);
        Ok(match address {
            Some(a) => d
                .by_owner
                .get(&pms_types::address_identity(a))
                .into_iter()
                .flatten()
                .filter_map(|k| d.by_key.get(k))
                .filter(|due| asset_ok(due))
                .cloned()
                .collect(),
            None => match asset_id {
                Some(a) => d.of_asset(&a.map(str::to_string)).cloned().collect(),
                None => d.by_key.values().cloned().collect(),
            },
        })
    }

    /// Nombre et total des dus non réglés de `asset_id` (`None` = natif), sans
    /// copie.
    pub fn outstanding_of(&self, asset_id: Option<&str>) -> Result<(usize, Decimal), String> {
        self.ensure_available()?;
        let d = self.dues.lock();
        let asset = asset_id.map(str::to_string);
        Ok(d.of_asset(&asset).fold((0, Decimal::ZERO), |(n, t), due| {
            (n + 1, t + Decimal::from_str_exact(&due.amount).unwrap_or(Decimal::ZERO))
        }))
    }

    /// Blocages indexés retenus par `keep`.
    fn locks_where(&self, keep: impl Fn(&HolderRewardLock) -> bool) -> Result<Vec<HolderRewardLock>, String> {
        self.ensure_available()?;
        let mut out = Vec::new();
        for e in self.locks.iter() {
            out.extend(e.value().iter().filter(|l| keep(l)).cloned());
        }
        Ok(out)
    }

    /// Blocages indexés de l'identité de `address`, tous actifs.
    pub fn locks_of_address(&self, address: &str) -> Result<Vec<HolderRewardLock>, String> {
        self.ensure_available()?;
        let keys: Vec<(String, u32)> = self
            .lock_owners
            .get(&pms_types::address_identity(address))
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        Ok(keys
            .into_iter()
            .filter_map(|(txid, index)| {
                let entries = self.locks.get(txid.as_str())?;
                entries.iter().find(|l| l.index == index).cloned()
            })
            .collect())
    }

    /// Clôtures de `asset_id`, de la plus récente à la plus ancienne, au plus `max`.
    pub fn closures_of(&self, asset_id: &Option<String>, max: usize) -> Vec<HolderRewardClosure> {
        self.closures
            .lock()
            .range((asset_id.clone(), 0)..=(asset_id.clone(), u64::MAX))
            .rev()
            .take(max)
            .map(|(_, c)| c.clone())
            .collect()
    }

    /// Blocages indexés de `asset_id` (`None` = PMS natif).
    pub fn locks_of_asset(&self, asset_id: Option<&str>) -> Result<Vec<HolderRewardLock>, String> {
        self.locks_where(|l| l.asset_id.as_deref() == asset_id)
    }
}
