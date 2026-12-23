//! Limites de transfert au consensus (0.35.0 phase A6).
//!
//! Les valeurs sont gouvernées (`pms_config::TransferLimits`) ; ce module les
//! applique dans `persist_block`, donc à TOUT bloc — y compris un bloc brut
//! soumis par `/submit/block` et un bloc reçu d'un pair. Inerte tant qu'aucune
//! limite n'est posée : rien n'est écrit ; seuls le verrou du jour (lecture,
//! non contendu) et la config en cache sont lus.
//!
//! # Ce qui est un transfert
//!
//! [`is_transfer`] classe chaque charge utile, par un `match` exhaustif sans
//! bras générique : `TxUtxo`, `MarketSettle`, `SponsorDeposit`, `BridgeLock`, et
//! tout payload chiffré dont le handler fournit le delta UTXO. Les mouvements du
//! protocole (mints, règlement et retrait de réserve, saisie, annulation) n'en
//! sont pas.
//!
//! # Qui envoie quoi
//!
//! Pour chaque actif, les **émetteurs** sont les propriétaires des UTXOs de cet
//! actif dépensés par le bloc. Une sortie de cet actif vers une identité qui
//! n'est pas l'un d'eux est un envoi à un tiers, imputé à CHACUN d'eux (cas rare
//! d'une co-dépense ; imputer à tous est le choix strict). Le rendu de monnaie,
//! les frais brûlés et les sorties vers une identité exemptée ne comptent pas.
//! C'est ce qui rend un `MarketSettle` lisible : l'acheteur envoie le prix (ses
//! UTXOs de PMS vont au vendeur), le vendeur envoie l'item.
//!
//! # Exemptions
//!
//! Hors du régime : la clé Coordinator, les adresses de frais du protocole
//! (`policy.allowed_fee_addresses`), les accepteurs inscrits et la liste
//! gouvernée `TransferLimits::exempt`. Leurs envois ne sont pas limités et ce
//! qu'on leur envoie ne compte pas.
//!
//! # État et concurrence
//!
//! La RAM est l'autorité (comme pour l'UTXO set) : jour du DAG, compteurs du jour
//! et premiers crédits récents. RocksDB sert au redémarrage et aux identités
//! sorties du cache. Les écritures partent dans le `WriteBatch` du bloc
//! ([`pms_storage::TransferLimitWrites`]).
//!
//! - Un transfert tient le verrou du jour en LECTURE et le verrou de chacune de
//!   ses identités imputées (64 verrous répartis par hachage, pris dans l'ordre)
//!   de la vérification jusqu'à l'incrément : deux transferts concurrents de la
//!   même adresse ne peuvent pas lire le même compte.
//! - Un `ChainDay` tient le verrou du jour en ÉCRITURE : aucun transfert n'est
//!   à cheval sur deux jours.
//!
//! # Limite connue
//!
//! Sous single-writer, l'ordre de persistance du Coordinator fait foi. Deux blocs
//! frères (même parent) persistés dans un ordre différent par un suiveur, de part
//! et d'autre d'un `ChainDay`, pourraient être comptés sur des jours différents ;
//! et un suiveur ne voit pas le contenu des payloads chiffrés. Même classe de
//! limite que la validation des payloads chiffrés elle-même.

use dashmap::DashMap;
use pms_config::TransferLimits;
use pms_types::TxOutput;
use pms_types::PlainPayload;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Préfixe des rejets par une LIMITE (plafond, nombre du jour, délai). Les
/// handlers HTTP le reconnaissent pour renvoyer le code stable `5040`. Une
/// panne (état illisible) refuse aussi le bloc, mais sans ce préfixe : ce
/// n'est pas une limite atteinte.
pub const TRANSFER_LIMIT_REJECTION: &str = "transfer limit:";

/// Préfixe des refus pour état des limites illisible (fail-closed).
pub const TRANSFER_LIMIT_STATE_UNAVAILABLE: &str = "transfer-limit state unavailable:";

/// Nombre de verrous par identité.
const STRIPES: usize = 64;

/// Jours conservés en RAM au-delà du délai d'adresse neuve, pour les premiers
/// crédits (au-delà, une lecture RocksDB les retrouve).
const FIRST_SEEN_RAM_SLACK_DAYS: u64 = 2;

/// La charge utile est-elle un transfert soumis aux limites ? Exhaustif, sans
/// bras générique : une nouvelle variante doit être classée ici.
pub fn is_transfer(p: &PlainPayload) -> bool {
    match p {
        PlainPayload::TxUtxo(_)
        | PlainPayload::MarketSettle { .. }
        | PlainPayload::SponsorDeposit { .. }
        | PlainPayload::BridgeLock { .. } => true,
        PlainPayload::AcceptorUpdate { .. }
        | PlainPayload::AssetTransferPolicySet { .. }
        | PlainPayload::BridgeMint { .. }
        | PlainPayload::ChainDay { .. }
        // Émission sous budget (0.36.0 B1), pas un transfert entre détenteurs.
        | PlainPayload::GameSettle { .. }
        | PlainPayload::ConfigUpdate(_)
        | PlainPayload::ContractRegister(_)
        | PlainPayload::ContractUpdate { .. }
        | PlainPayload::CoordinatorKeyRotate { .. }
        | PlainPayload::CustodialMint { .. }
        | PlainPayload::EncryptedReward { .. }
        | PlainPayload::Freeze { .. }
        | PlainPayload::Genesis
        | PlainPayload::GovernanceCancel { .. }
        | PlainPayload::GovernanceEnact { .. }
        | PlainPayload::GovernanceProposal { .. }
        // Inscrit une politique, ne déplace rien (0.40.0 B3).
        | PlainPayload::HolderRewardPolicySet { .. }
        // Émission de récompenses dues (0.40.0 B3d), pas un transfert.
        | PlainPayload::HolderRewardPayout { .. }
        | PlainPayload::LedgerOwnershipTransfer { .. }
        | PlainPayload::Milestone { .. }
        | PlainPayload::Mint { .. }
        | PlainPayload::Nft(_)
        | PlainPayload::ReserveSnapshot { .. }
        | PlainPayload::Reverse { .. }
        | PlainPayload::Reward { .. }
        | PlainPayload::RoyaltyUpdate { .. }
        | PlainPayload::Seize { .. }
        | PlainPayload::SftClassCreate(_)
        | PlainPayload::SponsorAllowlistUpdate { .. }
        | PlainPayload::SponsorPolicyUpdate { .. }
        | PlainPayload::SponsorSettle { .. }
        | PlainPayload::SponsorWithdraw { .. }
        | PlainPayload::TokenBurn { .. }
        | PlainPayload::TokenCreate(_)
        | PlainPayload::Unfreeze { .. } => false,
    }
}

/// Ce qu'un bloc fait sortir de chaque émetteur, par actif : `(identité,
/// actif)` → montant envoyé à des tiers non exemptés.
pub type Outflows = BTreeMap<(String, Option<String>), Decimal>;

/// Calcule les envois à des tiers d'un bloc (cf. doc du module). Pure :
/// `ident` normalise une adresse en identité, `is_exempt` dit si une identité
/// est hors régime.
///
/// `Err` si un montant de sortie est illisible.
pub fn outflows<'a>(
    spent: impl IntoIterator<Item = &'a TxOutput>,
    created: impl IntoIterator<Item = &'a TxOutput>,
    ident: impl Fn(&str) -> String,
    is_exempt: impl Fn(&str) -> bool,
) -> Result<Outflows, String> {
    let mut senders: BTreeMap<Option<&str>, BTreeSet<String>> = BTreeMap::new();
    for o in spent {
        senders
            .entry(o.asset_id.as_deref())
            .or_default()
            .insert(ident(&o.address));
    }
    let mut out = Outflows::new();
    for o in created {
        let Some(from) = senders.get(&o.asset_id.as_deref()) else {
            continue; // aucun émetteur de cet actif : rien n'est « envoyé »
        };
        let to = ident(&o.address);
        if from.contains(&to) || is_exempt(&to) {
            continue; // rendu de monnaie, ou destinataire hors régime
        }
        let amount = Decimal::from_str_exact(o.amount.trim())
            .map_err(|_| format!("{TRANSFER_LIMIT_STATE_UNAVAILABLE} unreadable output amount"))?;
        for sender in from.iter().filter(|s| !is_exempt(s)) {
            let slot = out
                .entry((sender.clone(), o.asset_id.clone()))
                .or_insert(Decimal::ZERO);
            *slot = slot
                .checked_add(amount)
                .ok_or_else(|| format!("{TRANSFER_LIMIT_STATE_UNAVAILABLE} amount overflow"))?;
        }
    }
    Ok(out)
}

/// État RAM des limites de transfert d'un ledger (cf. doc du module).
#[derive(Debug)]
pub struct TransferLimitState {
    /// Jour courant du DAG (dernier `ChainDay` appliqué).
    chain_day: AtomicU64,
    /// Lecture : un transfert en cours. Écriture : un `ChainDay`.
    day_lock: Arc<tokio::sync::RwLock<()>>,
    /// Verrous par identité (répartis par hachage).
    stripes: Vec<Arc<tokio::sync::Mutex<()>>>,
    /// `identité` → `(jour, transferts ce jour-là)`.
    counters: DashMap<String, (u64, u32)>,
    /// Jour dont `counters` est COMPLET : celui du dernier `ChainDay` appliqué
    /// par ce processus (tous ses transferts y sont passés). Une identité
    /// absente vaut alors 0 sans lecture RocksDB. `u64::MAX` après un
    /// redémarrage : RocksDB fait foi jusqu'au prochain `ChainDay`.
    counters_complete_day: AtomicU64,
    /// `identité` → jour de premier crédit (récents seulement).
    first_seen: DashMap<String, u64>,
    /// Exemptions normalisées, par version de config.
    exempt_cache: parking_lot::RwLock<Option<(String, Arc<HashSet<String>>)>>,
}

/// Verrou du jour en lecture, pris par TOUT bloc qui déplace des UTXOs, avant
/// de lire la config de ses limites et tenu jusqu'après son `apply_diff` : un
/// `ChainDay` ou l'instantané d'activation du délai (verrou en écriture) voit
/// donc chaque bloc soit entièrement avant, soit entièrement après lui.
pub struct DayShare(tokio::sync::OwnedRwLockReadGuard<()>);

/// Verrous tenus par un bloc de la vérification à l'application de ses
/// limites. Les relâcher avant l'incrément rouvrirait la course.
pub struct LimitGuards {
    _day: DayShare,
    _stripes: Vec<tokio::sync::OwnedMutexGuard<()>>,
}

/// Verrou d'écriture du jour, tenu par un `ChainDay` jusqu'à son application.
pub struct DayGuard {
    _day: tokio::sync::OwnedRwLockWriteGuard<()>,
}

/// Ce qu'un bloc admis doit appliquer à son commit-point. Tient les verrous :
/// le relâcher (drop) APRÈS l'`apply_diff` du bloc.
pub struct LimitPlan {
    /// Jour du DAG sous lequel le bloc est compté.
    pub day: u64,
    /// `(identité, nombre de transferts après ce bloc)`.
    pub increments: Vec<(String, u32)>,
    /// Identités créditées pour la première fois par ce bloc.
    pub credits: Vec<String>,
    _guards: LimitGuards,
}

impl LimitPlan {
    /// Plan vide : aucune limite ne s'applique, seul le verrou du jour est tenu.
    pub fn guard_only(day: DayShare) -> Self {
        Self {
            day: 0,
            increments: Vec::new(),
            credits: Vec::new(),
            _guards: LimitGuards {
                _day: day,
                _stripes: Vec::new(),
            },
        }
    }
}

impl TransferLimitState {
    /// État initial ; `chain_day` vient de RocksDB (0 si aucun `ChainDay`).
    pub fn new(chain_day: u64) -> Self {
        Self {
            chain_day: AtomicU64::new(chain_day),
            day_lock: Arc::new(tokio::sync::RwLock::new(())),
            stripes: (0..STRIPES)
                .map(|_| Arc::new(tokio::sync::Mutex::new(())))
                .collect(),
            counters: DashMap::new(),
            counters_complete_day: AtomicU64::new(u64::MAX),
            first_seen: DashMap::new(),
            exempt_cache: parking_lot::RwLock::new(None),
        }
    }

    /// Jour courant du DAG.
    pub fn chain_day(&self) -> u64 {
        self.chain_day.load(Ordering::Acquire)
    }

    /// Prend le verrou du jour en lecture (cf. [`DayShare`]).
    pub async fn share_day(&self) -> DayShare {
        DayShare(self.day_lock.clone().read_owned().await)
    }

    /// Prend le verrou du jour en lecture, puis ceux des identités `ids`
    /// (raccourci des tests unitaires).
    #[cfg(test)]
    pub async fn lock(&self, ids: impl Iterator<Item = &String>) -> LimitGuards {
        let day = self.share_day().await;
        self.lock_ids(day, ids).await
    }

    /// Ajoute au verrou du jour ceux des identités `ids`, dans un ordre fixe
    /// (pas d'interblocage entre deux blocs).
    pub async fn lock_ids(&self, day: DayShare, ids: impl Iterator<Item = &String>) -> LimitGuards {
        let mut idx: Vec<usize> = ids.map(|id| stripe_of(id)).collect();
        idx.sort_unstable();
        idx.dedup();
        let mut stripes = Vec::with_capacity(idx.len());
        for i in idx {
            stripes.push(self.stripes[i].clone().lock_owned().await);
        }
        LimitGuards {
            _day: day,
            _stripes: stripes,
        }
    }

    /// Prend le verrou du jour en écriture (bloc `ChainDay`).
    pub async fn lock_day(&self) -> DayGuard {
        DayGuard {
            _day: self.day_lock.clone().write_owned().await,
        }
    }

    /// Transferts déjà émis par `id` au jour `day` : RAM, sinon RocksDB.
    /// L'appelant tient le verrou de `id`.
    pub fn count(
        &self,
        id: &str,
        day: u64,
        store: &dyn pms_storage::TransferLimitStorage,
    ) -> Result<u32, String> {
        if let Some(entry) = self.counters.get(id)
            && entry.0 == day
        {
            return Ok(entry.1);
        }
        if self.counters_complete_day.load(Ordering::Acquire) == day {
            return Ok(0);
        }
        store
            .transfer_count(day, id)
            .map_err(|e| format!("{TRANSFER_LIMIT_STATE_UNAVAILABLE} counter: {e}"))
    }

    /// Jour de premier crédit de `id` : RAM, sinon RocksDB.
    pub fn first_seen(
        &self,
        id: &str,
        store: &dyn pms_storage::TransferLimitStorage,
    ) -> Result<Option<u64>, String> {
        if let Some(d) = self.first_seen.get(id) {
            return Ok(Some(*d));
        }
        store
            .first_seen_day(id)
            .map_err(|e| format!("{TRANSFER_LIMIT_STATE_UNAVAILABLE} first credit: {e}"))
    }

    /// Vérifie les limites pour les envois `flows` au jour `day`, sous `guards`
    /// (verrou du jour + identités imputées). `credits` : identités créditées
    /// pour la première fois par ce bloc (cf. [`Self::is_new`]). `Ok(plan)` =
    /// admis ; l'appelant appliquera `plan` au commit-point.
    pub fn admit(
        &self,
        limits: &TransferLimits,
        flows: &Outflows,
        credits: Vec<String>,
        guards: LimitGuards,
        store: &dyn pms_storage::TransferLimitStorage,
    ) -> Result<LimitPlan, String> {
        let day = self.chain_day();
        let mut charged: BTreeSet<&String> = BTreeSet::new();
        for ((id, asset), amount) in flows {
            if amount.is_zero() {
                continue;
            }
            if let Some(cap) = limits.cap_for(asset.as_deref())
                && *amount > cap
            {
                return Err(format!(
                    "{TRANSFER_LIMIT_REJECTION} per-transfer cap exceeded ({} {amount} > {cap})",
                    asset.as_deref().unwrap_or("native")
                ));
            }
            charged.insert(id);
        }
        let cooldown = u64::from(limits.cooldown_days());
        let mut increments = Vec::with_capacity(charged.len());
        for id in charged {
            if cooldown > 0
                && let Some(first) = self.first_seen(id, store)?
                && day < first.saturating_add(cooldown)
            {
                return Err(format!(
                    "{TRANSFER_LIMIT_REJECTION} new address cooldown (credited on day {first}, \
                     may send from day {})",
                    first.saturating_add(cooldown)
                ));
            }
            let used = self.count(id, day, store)?;
            if let Some(max) = limits.max_transfers_per_day
                && used >= max
            {
                return Err(format!(
                    "{TRANSFER_LIMIT_REJECTION} daily transfer count reached ({used}/{max})"
                ));
            }
            increments.push((id.clone(), used.saturating_add(1)));
        }
        Ok(LimitPlan {
            day,
            increments,
            credits,
            _guards: guards,
        })
    }

    /// Applique un plan admis en RAM (compteurs, premiers crédits) et renvoie
    /// ce qu'il faut écrire : `(compteurs, premiers crédits)`. Les verrous du
    /// plan restent tenus : l'appelant le relâche après son `apply_diff`.
    pub fn apply(&self, plan: &mut LimitPlan) -> (Vec<(String, u64, u32)>, Vec<(String, u64)>) {
        let day = plan.day;
        let counters = plan
            .increments
            .drain(..)
            .map(|(id, count)| {
                self.counters.insert(id.clone(), (day, count));
                (id, day, count)
            })
            .collect();
        let credits = plan
            .credits
            .drain(..)
            .filter_map(|id| self.record_credit(id, day))
            .collect();
        (counters, credits)
    }

    /// `id` n'a-t-il jamais été crédité (aucune trace en RAM ni dans RocksDB) ?
    /// Lecture seule : appelée AVANT les claims UTXO du bloc, où un refus
    /// (RocksDB illisible) est encore propre. Une identité sans trace qui
    /// DÉPENSE n'est pas neuve : elle détenait des fonds avant l'activation du
    /// délai, et l'instantané d'activation l'aurait notée (cf.
    /// [`Self::mark_established`]) — sauf stockage illisible.
    pub fn is_new(&self, id: &str, store: &dyn pms_storage::TransferLimitStorage) -> Result<bool, String> {
        Ok(self.first_seen(id, store)?.is_none())
    }

    /// Instantané d'activation du délai d'adresse neuve : note chaque identité
    /// `ids` (les porteurs à cet instant) comme ancienne (jour 0) si elle n'a
    /// pas déjà de trace. Appelé sous le verrou du jour en ÉCRITURE : aucun bloc
    /// n'est à cheval. Renvoie les entrées à écrire. Une trace illisible vaut
    /// « absente » : l'identité est notée ancienne (jamais bloquée à tort).
    pub fn mark_established(
        &self,
        ids: impl IntoIterator<Item = String>,
        store: &dyn pms_storage::TransferLimitStorage,
    ) -> Vec<(String, u64)> {
        ids.into_iter()
            .filter(|id| !matches!(self.first_seen(id, store), Ok(Some(_))))
            .filter_map(|id| self.record_credit(id, 0))
            .collect()
    }

    /// Enregistre un premier crédit au jour `recorded`. `entry` : si un bloc
    /// concurrent l'a déjà enregistré, rien n'est écrit. Renvoie l'entrée à
    /// écrire.
    pub fn record_credit(&self, id: String, recorded: u64) -> Option<(String, u64)> {
        match self.first_seen.entry(id) {
            dashmap::Entry::Occupied(_) => None,
            dashmap::Entry::Vacant(v) => {
                let id = v.key().clone();
                v.insert(recorded);
                Some((id, recorded))
            }
        }
    }

    /// Fait passer le DAG au jour `day` (bloc `ChainDay` admis, sous
    /// [`DayGuard`]) et purge la RAM des jours révolus.
    pub fn advance_day(&self, day: u64, cooldown_days: u32) {
        self.chain_day.store(day, Ordering::Release);
        self.counters.retain(|_, (d, _)| *d >= day);
        self.counters_complete_day.store(day, Ordering::Release);
        let keep = u64::from(cooldown_days).saturating_add(FIRST_SEEN_RAM_SLACK_DAYS);
        self.first_seen
            .retain(|_, first| *first != 0 && first.saturating_add(keep) >= day);
    }

    /// Exemptions normalisées pour la config `key` (calculées une fois par
    /// version de config).
    pub fn exempt_set(
        &self,
        key: &str,
        build: impl FnOnce() -> HashSet<String>,
    ) -> Arc<HashSet<String>> {
        if let Some((k, set)) = self.exempt_cache.read().as_ref()
            && k == key
        {
            return set.clone();
        }
        let set = Arc::new(build());
        *self.exempt_cache.write() = Some((key.to_string(), set.clone()));
        set
    }
}

fn stripe_of(id: &str) -> usize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    (h.finish() as usize) % STRIPES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(addr: &str, amount: &str, asset: Option<&str>) -> TxOutput {
        TxOutput::new(addr.to_string(), amount.to_string(), asset.map(str::to_string))
    }
    fn id(a: &str) -> String {
        a.to_string()
    }

    #[test]
    fn outflows_ignore_change_and_exempt_and_split_by_asset() {
        // alice dépense 100 PMS : 30 à bob, 1 à l'adresse de frais, 69 de rendu.
        let spent = [out("alice", "100", None)];
        let created = [
            out("bob", "30", None),
            out("fees", "1", None),
            out("alice", "69", None),
        ];
        let f = outflows(&spent, &created, id, |i| i == "fees").unwrap();
        println!("simple payment → {f:?}");
        assert_eq!(f.len(), 1);
        assert_eq!(f[&("alice".into(), None)], Decimal::from(30));
    }

    #[test]
    fn market_settle_charges_buyer_for_price_and_seller_for_item() {
        // Le vendeur apporte l'item, l'acheteur 100 PMS ; 95 au vendeur, 5 de
        // royalty au créateur, l'item à l'acheteur.
        let spent = [out("seller", "1", Some("studio:sword")), out("buyer", "100", None)];
        let created = [
            out("buyer", "1", Some("studio:sword")),
            out("seller", "95", None),
            out("creator", "5", None),
        ];
        let f = outflows(&spent, &created, id, |_| false).unwrap();
        println!("market settle → {f:?}");
        assert_eq!(f[&("buyer".into(), None)], Decimal::from(100));
        assert_eq!(f[&("seller".into(), Some("studio:sword".into()))], Decimal::from(1));
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn exempt_sender_and_co_spend() {
        let spent = [out("treasury", "50", None)];
        let created = [out("user", "50", None)];
        assert!(outflows(&spent, &created, id, |i| i == "treasury").unwrap().is_empty());
        // Co-dépense : chacun est imputé du total (choix strict).
        let spent = [out("a", "10", None), out("b", "10", None)];
        let created = [out("c", "20", None)];
        let f = outflows(&spent, &created, id, |_| false).unwrap();
        println!("co-spend → {f:?}");
        assert_eq!(f[&("a".into(), None)], Decimal::from(20));
        assert_eq!(f[&("b".into(), None)], Decimal::from(20));
        assert!(outflows(&spent, &[out("c", "x", None)], id, |_| false).is_err());
    }

    /// Store vide pour les tests purs (aucune entrée persistée).
    struct Empty;
    impl pms_storage::TransferLimitStorage for Empty {
        fn chain_day(&self) -> anyhow::Result<u64> {
            Ok(0)
        }
        fn transfer_count(&self, _: u64, _: &str) -> anyhow::Result<u32> {
            Ok(0)
        }
        fn first_seen_day(&self, _: &str) -> anyhow::Result<Option<u64>> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn admit_enforces_cap_count_and_cooldown_then_day_resets() {
        let st = TransferLimitState::new(100);
        let limits = TransferLimits {
            max_native_per_transfer: Some("50".into()),
            max_transfers_per_day: Some(2),
            new_address_cooldown_days: Some(1),
            ..TransferLimits::default()
        };
        let flow = |amount: i64| {
            let mut f = Outflows::new();
            f.insert(("alice".into(), None), Decimal::from(amount));
            f
        };
        let alice = "alice".to_string();
        // alice est créditée pour la première fois au jour 100.
        assert_eq!(st.is_new("alice", &Empty), Ok(true));
        assert_eq!(st.record_credit("alice".into(), 100), Some(("alice".into(), 100)));
        assert_eq!(st.record_credit("alice".into(), 100), None, "recorded once");
        assert_eq!(st.is_new("alice", &Empty), Ok(false), "now known");
        let e = st
            .admit(&limits, &flow(10), vec![], st.lock([&alice].into_iter()).await, &Empty)
            .err()
            .unwrap();
        println!("day 100, new address → {e}");
        assert!(e.contains("new address cooldown"));
        st.advance_day(101, 1);
        let e = st
            .admit(&limits, &flow(51), vec![], st.lock([&alice].into_iter()).await, &Empty)
            .err()
            .unwrap();
        println!("day 101, 51 > cap 50 → {e}");
        assert!(e.contains("per-transfer cap exceeded"));
        for n in 1..=2 {
            let mut plan = st
                .admit(&limits, &flow(50), vec![], st.lock([&alice].into_iter()).await, &Empty)
                .unwrap();
            let (w, _) = st.apply(&mut plan);
            println!("day 101, transfer {n} → writes {w:?}");
            assert_eq!(w, vec![("alice".into(), 101, n)]);
        }
        let e = st
            .admit(&limits, &flow(1), vec![], st.lock([&alice].into_iter()).await, &Empty)
            .err()
            .unwrap();
        println!("day 101, third transfer → {e}");
        assert!(e.contains("daily transfer count reached (2/2)"));
        st.advance_day(102, 1);
        let mut plan = st
            .admit(&limits, &flow(1), vec!["carol".into()], st.lock([&alice].into_iter()).await, &Empty)
            .unwrap();
        let (counters, credits) = st.apply(&mut plan);
        drop(plan);
        println!("day 102 → counters {counters:?}, first credits {credits:?}");
        assert_eq!(counters, vec![("alice".into(), 102, 1)], "count resets on a new day");
        assert_eq!(credits, vec![("carol".into(), 102)]);
        // Instantané d'activation : les porteurs sans trace sont anciens (jour 0),
        // ceux qui en ont une la gardent.
        let snap = st.mark_established(["old".to_string(), "carol".to_string()], &Empty);
        println!("activation snapshot → {snap:?}");
        assert_eq!(snap, vec![("old".into(), 0)]);
    }
}
