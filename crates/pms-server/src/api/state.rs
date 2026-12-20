// pms-server/src/api/state — AppState, DAG size metric helpers.

use crate::api_keys::SharedApiKeyStore;
use crate::stats::Stats;
use pms_config::{ServerConfig, Settings, TreasuryWallets};
use pms_storage::ContractStorage;
use pms_storage::rocks_store::store::RocksStore;
use pms_wallet::Wallet;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Clone)]
pub struct AppState {
    pub srv: Arc<crate::Server>,
    pub _cfg: Arc<ServerConfig>,
    pub _ready: Arc<AtomicBool>,
    pub stats: Arc<Stats>,
    pub store: Arc<RocksStore>,
    /// Token admin déjà résolu (valeur réelle, pas "env:XXX").
    /// None = pas d'API admin active.
    pub admin_token: Option<String>,
    pub node_wallet: Arc<pms_wallet::NodeIdentity>,
    /// Settings for API handlers (fees, admin addresses, etc.)
    pub settings: Arc<Settings>,
    /// Parsed IP networks for admin access (from allowed_ips config)
    /// Empty = allow all with token, non-empty = whitelist mode
    pub allowed_networks: Vec<ipnetwork::IpNetwork>,
    /// Verified treasury wallet addresses (signed by coordinator)
    pub treasury_wallets: TreasuryWallets,
    /// Dynamic node registry for distributed TX processing
    pub node_registry: crate::node_registry::SharedNodeRegistry,
    /// Fee pool for accumulating fees until Milestone distribution.
    /// In multi-ledger mode, this points to the **current ledger's** pool
    /// (set by `dynamic_ledger_handler` via `fee_pool_registry`).
    pub fee_pool: crate::fee_pool::SharedFeePool,
    /// Per-ledger fee pool registry. Each ledger gets an isolated pool so
    /// that its fees are distributed on that ledger.
    pub fee_pool_registry: Arc<crate::fee_pool::FeePoolRegistry>,
    /// Multi-ledger manager (Phase 2).
    /// Quand présent, les routes /l/{ledger_id}/* sont actives.
    pub ledger_mgr: Option<Arc<pms_ledger::LedgerManager>>,
    /// Ledger ID for this request context ("main" by default).
    pub ledger_id: String,
    /// Resolved fee configuration for this ledger context.
    pub effective_fees: Arc<crate::api_fn::tx_helpers::EffectiveFees>,
    /// Store des clés API pour l'authentification des clients SDK.
    /// Protégé par un RwLock pour lectures concurrentes (middleware)
    /// et écritures exclusives (CRUD admin).
    pub api_key_store: SharedApiKeyStore,
    /// In-memory cache for activity endpoint responses.
    pub activity_cache: Arc<crate::api_fn::activity::ActivityCache>,
    /// TPS tracker for dynamic fee calculation (congestion-based multiplier).
    pub tps_tracker: Arc<pms_economics::dynamic_fee::TpsTracker>,
    /// Main EventBus, shared by every ledger. The token-burn handler emits
    /// `TokenBurnProcessed` on it (observability).
    /// `None` in test contexts that do not need it.
    pub contract_event_bus: Option<pms_event::EventBus>,
    /// Contract storage — always points to the **main** RocksDB store.
    /// Contracts are registered globally (via `POST /admin/contracts`) and stored
    /// in the main store's `contracts` CF. Per-ledger stores do NOT contain contracts.
    /// Used by `evaluate_transfer()` in `prepare_tx()` and `wallet_send_simple()`.
    pub contract_store: Arc<dyn ContractStorage>,
    /// Serialises compliance operations (freeze / unfreeze) across concurrent
    /// admin requests. Without this, two simultaneous freeze requests for the
    /// same address could both pass the `is_frozen` check before either
    /// persisted its block, producing two audit trails for the same state
    /// change (audit finding M6). Contention is negligible — these are
    /// rare admin operations — so a single global lock is fine.
    pub compliance_lock: Arc<tokio::sync::Mutex<()>>,
    /// Coordinator sub-address shards. Empty when sharding is disabled
    /// (legacy single-address behaviour, default). When non-empty, the
    /// transaction-fee output destination round-robins across the shards
    /// via `next_coord_shard_address` to bound per-address UTXO accumulation.
    /// Audit follow-up to v0.7.4 — see `pms_wallet::shard_derivation`.
    pub coord_shard_wallets: Arc<Vec<Wallet>>,
    /// Atomic round-robin counter for `next_coord_shard_address`. Wrapped
    /// with `Arc` so `AppState::clone` shares it across handlers — that
    /// keeps the round-robin truly fair under load instead of restarting
    /// from 0 on every clone.
    pub coord_shard_round_robin: Arc<std::sync::atomic::AtomicUsize>,
    /// Read-only mode flag (v0.7.23). Flipped by the resource-guard
    /// task when cgroup memory, disk, or RocksDB cross critical
    /// thresholds. While armed, the `require_writable` middleware
    /// rejects write requests with `503 read_only` and the fee
    /// distribution / inflation mint tasks pause. Reads always continue.
    /// Shared `Arc` so every cloned `AppState` sees the same flag.
    pub read_only: Arc<crate::read_only::ReadOnlyMode>,
    /// In-memory webhook subscription store (Phase 4). Subscribers are
    /// rebuilt on every restart — see `crate::api_fn::webhooks` for the
    /// rationale and the persistence roadmap.
    pub webhook_store: crate::api_fn::webhooks::WebhookStore,
    /// Shared emission budget gate (plan §3.1). Serialises every native-PMS
    /// mint on the **main** ledger (baseline inflation, on-ramp, scrip bridge,
    /// faucet) and enforces the per-period budget corridor. Always points at the
    /// **main** store's persisted counter — custom ledgers have their own
    /// economies. `Arc` so every cloned `AppState` shares the same gate (the
    /// mutex inside is the single serialization point that closes the mint
    /// TOCTOU). See `crate::emission`.
    pub emission_gate: Arc<crate::emission::EmissionGate>,
    /// Open cold-authority approval requests (0.37.0 B4e), every ledger
    /// together — served by `GET /admin/authority/requests/{id}`. `Arc` so
    /// every cloned `AppState` (per-ledger included) shares them.
    pub authority_requests: Arc<crate::api_fn::authority::AuthorityRequests>,
}

impl AppState {
    /// Le réseau tourne-t-il en **mode restreint** (boucle fermée, protocole 2.10) ?
    ///
    /// Source unique de vérité pour les handlers : `get_runtime_config` est caché
    /// (TTL 500 ms), donc l'appel coûte une lecture de cache et non un accès
    /// RocksDB. Une config illisible retombe sur `unwrap_or_default()` ⇒ mode
    /// **ouvert** : on ferme la boucle sur une décision de gouvernance, jamais
    /// sur une erreur de lecture transitoire.
    ///
    /// Existe pour que la lecture ne soit pas recopiée dans chaque handler —
    /// une copie manuscrite oubliée rouvrirait silencieusement une surface.
    pub fn is_restricted(&self) -> bool {
        use pms_storage::ConfigStorage;
        self.store
            .get_runtime_config()
            .unwrap_or_default()
            .restricted_mode
    }

    /// L'état du ledger `ledger_id` : celui-ci, ou (depuis `main`) un ledger
    /// custom du gestionnaire ; `404/3040` sinon.
    pub fn ledger_state(&self, ledger_id: &str) -> Result<AppState, crate::api_error::ApiError> {
        if ledger_id == self.ledger_id {
            return Ok(self.clone());
        }
        self.ledger_mgr
            .as_ref()
            .and_then(|m| m.get(ledger_id))
            .map(|instance| self.for_ledger(&instance))
            .ok_or(crate::api_error::ApiError::NotFound {
                kind: "ledger",
                id: ledger_id.to_string(),
            })
    }

    /// Copie de cet état ciblant le ledger `instance` : adapter, store, id,
    /// pool de frais et frais effectifs de ce ledger. Le reste (wallet du nœud,
    /// gestionnaire de ledgers, stores partagés) est commun. Source unique du
    /// routage `/l/{id}/*` et des actions du Coordinator sur un ledger custom.
    pub fn for_ledger(&self, instance: &pms_ledger::LedgerInstance) -> AppState {
        let mut ledger_state = self.clone();
        ledger_state.srv = crate::Server::api_only(
            instance.adapter.clone(),
            &instance.def.network_id,
            instance.def.protocol_version,
            self.node_wallet.clone(),
            Some(self.srv.broadcast_sender()),
        );
        ledger_state.store = instance.store.clone();
        ledger_state.ledger_id = instance.id.clone();
        ledger_state.fee_pool = self.fee_pool_registry.get_or_create(&instance.id);
        ledger_state.effective_fees = Arc::new(crate::api_fn::tx_helpers::resolve_effective_fees(
            &self.settings.fees,
            instance.def.fees.as_ref(),
        ));
        ledger_state
    }

    /// Config runtime du ledger **main** : le profil de lancement et les
    /// interrupteurs sont des propriétés du réseau, pas d'un ledger custom
    /// (sur `/l/{id}/*`, `self.store` est le store de ce ledger).
    pub(crate) fn main_runtime_config(&self) -> anyhow::Result<pms_config::RuntimeConfig> {
        use pms_storage::ConfigStorage;
        if self.ledger_id == pms_config::MAIN_LEDGER_ID {
            return self.store.get_runtime_config();
        }
        let main = self
            .ledger_mgr
            .as_ref()
            .and_then(|m| m.get(pms_config::MAIN_LEDGER_ID))
            .ok_or_else(|| anyhow::anyhow!("main ledger unavailable"))?;
        main.store.get_runtime_config()
    }

    /// Profil de lancement du réseau. **Fail-closed** : une config illisible
    /// vaut `closed_loop` (le profil le plus restrictif).
    pub fn launch_profile(&self) -> pms_config::LaunchProfile {
        self.main_runtime_config()
            .map(|c| c.launch_profile)
            .unwrap_or(pms_config::LaunchProfile::ClosedLoop)
    }

    /// Refuse (`3073` sous `closed_loop`, `3074` sinon) si l'interrupteur est
    /// éteint. **Fail-closed** : une config illisible vaut « éteint, interdit ».
    pub fn require_feature(
        &self,
        feature: pms_config::Feature,
    ) -> Result<(), crate::api_error::ApiError> {
        use crate::api_error::ApiError;
        let Ok(cfg) = self.main_runtime_config() else {
            return Err(ApiError::FeatureForbidden {
                feature: feature.as_str(),
            });
        };
        if cfg.features.get(feature) {
            return Ok(());
        }
        Err(match cfg.launch_profile {
            pms_config::LaunchProfile::ClosedLoop => ApiError::FeatureForbidden {
                feature: feature.as_str(),
            },
            pms_config::LaunchProfile::Open => ApiError::FeatureDisabled {
                feature: feature.as_str(),
            },
        })
    }

    /// Pré-vérification **sans écriture** de la règle d'émission `closed_loop`
    /// du consensus pour un mint natif de `amount` en voie `claim` : la MÊME
    /// fonction que le consensus (`pms_core::net_adapter::closed_loop_admit`),
    /// sur une copie de l'état du ledger de ce store (le consensus de ce ledger
    /// lit la même config). `Ok` hors `closed_loop`. À appeler avant une
    /// opération irréversible qui précède le mint (le burn d'une conversion).
    pub async fn closed_loop_admits(
        &self,
        claim: pms_types::MintClaim,
        amount: rust_decimal::Decimal,
    ) -> Result<(), String> {
        use pms_storage::{ClosedLoopSupplyStorage, ConfigStorage};
        let cfg = self
            .store
            .get_runtime_config()
            .map_err(|e| format!("runtime config unavailable: {e}"))?;
        if !cfg.is_closed_loop() {
            return Ok(());
        }
        let (circulating, _) = self.srv.adapter_arc().circulating_supply().await;
        let mut st = self
            .store
            .closed_loop_supply()
            .map_err(|e| format!("closed_loop state unavailable: {e}"))?;
        pms_core::net_adapter::closed_loop_admit(
            &mut st,
            Some(claim),
            &cfg,
            &self.settings.fees,
            amount,
            circulating,
            pms_utils::ts_ms(),
        )
    }

    /// Adresse de trésorerie : wallets signés d'abord, puis
    /// `fees.treasury_addresses`, sinon l'adresse du nœud.
    pub fn treasury_address(&self) -> String {
        self.treasury_wallets
            .list
            .first()
            .cloned()
            .or_else(|| self.settings.fees.treasury_addresses.first().cloned())
            .unwrap_or_else(|| self.node_wallet.get_address("8e"))
    }

    /// Clé Coordinator en vigueur ([`effective_coordinator_pk`]). `None` en
    /// dev sans clé configurée.
    pub fn coordinator_public_key(&self) -> Option<String> {
        effective_coordinator_pk(&*self.srv.adapter_arc(), &self.settings)
    }

    /// `pk` est-elle la clé Coordinator en vigueur ? Comparaison insensible à
    /// la casse, comme le consensus (`require_coordinator`). En dev, sans clé
    /// configurée, toute clé l'est.
    pub fn is_coordinator_key(&self, pk: &str) -> bool {
        self.coordinator_public_key()
            .is_none_or(|k| k.eq_ignore_ascii_case(pk))
    }

    /// Ce nœud est-il le Coordinator (le seul qui forge les blocs de fond) ?
    /// Compare à la clé **en vigueur** : après une rotation, le nœud qui porte
    /// la nouvelle clé l'est, l'ancien non.
    pub fn is_coordinator(&self) -> bool {
        self.is_coordinator_key(self.node_wallet.public_key_hex())
    }

    /// Pick the next coordinator-side address that should receive a
    /// transaction-fee output. Returns the appropriate shard address
    /// when sharding is configured, otherwise falls back to the legacy
    /// `settings.admin.wallet_addresses` / `treasury_addresses` chain
    /// the handlers used pre-sharding.
    ///
    /// `hrp` is the bech32 HRP for this network (e.g. "8e" for testnet
    /// — the same value the handlers already pass to `get_address`).
    pub fn next_coord_shard_address(&self, hrp: &str) -> Option<String> {
        if self.coord_shard_wallets.is_empty() {
            // Legacy: caller falls back to settings.admin / treasury list.
            return None;
        }
        // Wrapping is intentional — `AtomicUsize::fetch_add` is atomic
        // and `n` is bounded by config validation (≤ 256), so the modulo
        // is cheap. Relaxed ordering is enough; we don't need a happens-
        // before relation across shards, just monotonic counter progress.
        let idx = self
            .coord_shard_round_robin
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            % self.coord_shard_wallets.len();
        Some(self.coord_shard_wallets[idx].get_address(hrp))
    }

    /// Resolve the coordinator-side address for a transaction-fee output,
    /// applying sharding first and falling back to the legacy
    /// `admin.wallet_addresses` / `treasury_addresses` chain if sharding
    /// is disabled. Returns `None` only when none of the three sources
    /// is configured (caller should HTTP 500).
    pub fn fee_recipient_address(&self) -> Option<String> {
        let hrp = &self.settings.address.hrp;
        if let Some(s) = self.next_coord_shard_address(hrp) {
            return Some(s);
        }
        self.settings
            .admin
            .wallet_addresses
            .first()
            .cloned()
            .or_else(|| self.settings.fees.treasury_addresses.first().cloned())
    }

    /// The set of ALL coordinator-side addresses that may legitimately receive a
    /// transaction-fee output — the union of every source
    /// [`fee_recipient_address`](Self::fee_recipient_address) can select from:
    /// coordinator shards, admin wallets, and treasury addresses.
    ///
    /// `prepare_tx` picks exactly ONE of these per transaction, and with
    /// sharding the choice is round-robin (non-deterministic across calls).
    /// `wallet_send_tx` must therefore recognise the fee output sent to ANY of
    /// them — otherwise a fee paid to a *shard* address (which is not in
    /// `admin.wallet_addresses` / `treasury_addresses`) is mistaken for a
    /// taxable transfer and the tx is wrongly rejected with "insufficient fees".
    ///
    /// Addresses are lowercased for case-insensitive membership tests.
    pub fn fee_recipient_addresses(&self) -> std::collections::HashSet<String> {
        let hrp = &self.settings.address.hrp;
        let mut set = std::collections::HashSet::new();
        for w in self.coord_shard_wallets.iter() {
            set.insert(w.get_address(hrp).to_ascii_lowercase());
        }
        for a in &self.settings.admin.wallet_addresses {
            set.insert(a.to_ascii_lowercase());
        }
        for a in &self.settings.fees.treasury_addresses {
            set.insert(a.to_ascii_lowercase());
        }
        set
    }
}

/// Sync the PMS_BLOCKS_TOTAL gauge with the actual in-memory DAG size for the default ledger.
pub(super) fn sync_dag_size_metric(st: &AppState) {
    sync_dag_size_metric_for(st, &st.ledger_id);
}

/// Sync PMS_BLOCKS_TOTAL for a specific ledger.
pub(super) fn sync_dag_size_metric_for(st: &AppState, ledger_id: &str) {
    if let Some(ref mgr) = st.ledger_mgr {
        if let Some(instance) = mgr.get(ledger_id) {
            crate::metrics::PMS_BLOCKS_TOTAL
                .with_label_values(&[ledger_id])
                .set(instance.dag.len() as i64);
        }
    }
}

/// Sync PMS_BLOCKS_TOTAL for all ledgers.
pub(super) fn sync_all_dag_size_metrics(st: &AppState) {
    if let Some(ref mgr) = st.ledger_mgr {
        for instance in mgr.list_all() {
            crate::metrics::PMS_BLOCKS_TOTAL
                .with_label_values(&[&instance.id])
                .set(instance.dag.len() as i64);
        }
    }
}

/// Clé Coordinator **en vigueur** : celle que le consensus du ledger principal
/// reconnaît après les rotations (`NetDagAdapter::current_coordinator_pk`),
/// sinon la clé du TOML (adapters de test sans historique). Seul endroit qui
/// énonce cette règle : `AppState::coordinator_public_key` et la vérification
/// de la trésorerie au démarrage (`serve.rs`, avant que l'`AppState` existe)
/// l'appellent.
pub fn effective_coordinator_pk(
    adapter: &dyn pms_interface::NetDagAdapter,
    settings: &Settings,
) -> Option<String> {
    adapter
        .current_coordinator_pk()
        .or_else(|| settings.validation.coordinator_public_key.clone())
}
