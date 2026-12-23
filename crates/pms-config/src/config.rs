use serde::{Deserialize, Serialize};

use crate::runtime::FeeTier;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("{0}")]
    Any(#[from] anyhow::Error),
    #[error("config: {0}")]
    Cfg(#[from] config::ConfigError),
}

fn default_true() -> bool {
    true
}

fn default_tip_limit() -> usize {
    200
}

fn default_max_dag_blocks() -> usize {
    50_000
}

fn default_max_spent_outpoints() -> usize {
    500_000
}

fn default_max_utxos() -> usize {
    2_000_000
}

fn default_write_buffer_size_mb() -> usize {
    16
}

fn default_max_write_buffer_number() -> i32 {
    3
}

fn default_block_cache_size_mb() -> usize {
    512
}

fn default_db_write_buffer_size_mb() -> usize {
    512
}

fn default_max_open_files() -> i32 {
    512
}

fn default_max_total_wal_size_mb() -> u64 {
    1024
}

/// Intervalle entre deux checkpoints RocksDB quand
/// `[rocks] checkpoint_interval_secs` est absent : 24 heures.
pub const DEFAULT_CHECKPOINT_INTERVAL_SECS: u64 = 24 * 3600;

#[derive(Debug, Clone, Deserialize)]
pub struct Rocks {
    pub path: String,
    #[serde(default)]
    pub prefix: String, // ex: "testnet" | "mainnet"
    #[serde(default = "default_tip_limit")]
    pub tip_limit: usize,
    /// Maximum number of blocks kept in the in-memory DAG (ConcurrentDag).
    /// Older blocks are pruned to bound RAM usage. 0 = unlimited.
    /// Default: 50 000 (~50 MB RAM).
    #[serde(default = "default_max_dag_blocks")]
    pub max_dag_blocks: usize,
    /// Maximum spent outpoints tracked in RAM for double-spend detection.
    /// 0 = unlimited. Default: 500 000.
    #[serde(default = "default_max_spent_outpoints")]
    pub max_spent_outpoints: usize,
    /// Maximum UTXOs kept in the in-memory LRU cache (ShardedUtxoSet).
    /// On cache miss, falls back to RocksDB. 0 = unlimited (all UTXOs in RAM).
    /// Default: 2 000 000 (~64 MB RAM with CompactOutput ~32 bytes).
    #[serde(default = "default_max_utxos")]
    pub max_utxos: usize,
    /// Intervalle entre chaque backup (checkpoint) en secondes, pour la base
    /// partagée de tous les ledgers. Absent : [`DEFAULT_CHECKPOINT_INTERVAL_SECS`].
    /// Les checkpoints vont sur le même volume que la base ; la rétention est
    /// fixée par le moteur de stockage (3 derniers).
    #[serde(default)]
    pub checkpoint_interval_secs: Option<u64>,

    /// Auto-backfill missing `activity_items` in background on startup.
    /// Processes blocks that have `addr_activity` entries but no pre-computed
    /// `activity_items`, ensuring 100% fast-path coverage for history queries.
    /// Idempotent and safe for production. Default: true.
    #[serde(default = "default_true")]
    pub auto_reindex_activity_items: bool,

    // ── RocksDB memory tuning ──────────────────────────────────────────
    /// Write buffer (memtable) size per column family, in MB.
    /// Each CF can hold up to `max_write_buffer_number` memtables of this size.
    /// CRITICAL: Total memtable RAM = num_CFs × max_write_buffer_number × this value.
    /// With 2 ledgers (67 CFs), 16 MB × 3 = 3.2 GiB max; 32 MB × 3 = 6.4 GiB (OOM risk).
    /// Default: 16 MB (safe for multi-ledger on 16 GB VPS).
    #[serde(default = "default_write_buffer_size_mb")]
    pub write_buffer_size_mb: usize,

    /// Maximum number of write buffers (memtables) kept in memory per CF.
    /// Higher values absorb write bursts but increase memory. Default: 3.
    #[serde(default = "default_max_write_buffer_number")]
    pub max_write_buffer_number: i32,

    /// Shared LRU block cache size in MB, shared across ALL column families.
    /// Holds data blocks, index blocks, and filter blocks.
    /// With Direct I/O (v0.5.21), this is the ONLY read cache.
    /// Default: 512 MB. Scale with available RAM after memtable budget.
    #[serde(default = "default_block_cache_size_mb")]
    pub block_cache_size_mb: usize,

    /// Global memtable memory budget in MB (`db_write_buffer_size`).
    /// Caps the TOTAL memory used by ALL memtables across ALL column families.
    /// Critical for multi-ledger setups where N ledgers × 33 CFs can spike.
    /// 0 = disabled (each CF manages independently — can OOM with many CFs).
    /// Recommended: 512 MB for 8 GB VPS with multiple ledgers.
    /// Default: 512 MB.
    #[serde(default = "default_db_write_buffer_size_mb")]
    pub db_write_buffer_size_mb: usize,

    /// Maximum number of open file descriptors RocksDB may use.
    /// Each SSTable consumes one FD. With 66+ CFs and deep LSM trees,
    /// RocksDB can easily exceed the OS ulimit (typically 1024 on Linux).
    /// -1 = unlimited (RocksDB default, dangerous on VPS).
    /// Recommended: 512 for 8 GB VPS. Default: 512.
    #[serde(default = "default_max_open_files")]
    pub max_open_files: i32,

    /// Plafond du journal d'écriture (WAL) de RocksDB, en MB
    /// (`max_total_wal_size`). Au-delà, RocksDB force le flush des familles de
    /// colonnes qui retiennent le plus vieux fichier de WAL.
    ///
    /// Défaut : 1024. `0` = la valeur de RocksDB : 4 × la somme des
    /// memtables de toutes les familles (`num_CFs × max_write_buffer_number ×
    /// write_buffer_size_mb × 4`), soit ≈ 8,6 GB sur le testnet (67 CFs ×
    /// 16 MB × 2 × 4). Mesuré en 0.39.0 B6 : sans plafond, 20 Gio de WAL
    /// sous charge (reprise après arrêt rallongée d'autant) ; à 1024,
    /// ≤ 750 Mio, débit inchangé (`docs/PERF_B6.md`).
    #[serde(default = "default_max_total_wal_size_mb")]
    pub max_total_wal_size_mb: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Network {
    pub mode: NetworkMode,     // "dev" | "testnet" | "mainnet"
    pub network_id: String,    // "pms-dev" | "pms-main"
    pub protocol_version: u32, // 1
    /// Native token symbol (default: "PMS")
    #[serde(default)]
    pub symbol: Option<String>,
}

/// The Public Key of the Coordinator (Master Node) for Mainnet.
/// Blocks signed by this key are treated as Milestones/Checkpoints.
pub const COORDINATOR_PUBLIC_KEY_MAINNET: &str =
    "036ed4d5ad1c927fe972ef9728ac1888d237af57a488b6cbe50228fac442b5ae6b";

/// The Public Key of the Coordinator for Testnet.
pub const COORDINATOR_PUBLIC_KEY_TESTNET: &str =
    "02115e0941c01a05f6d6dfc6aa9204e20d0d1af9d3231c25728034d9278bf7187f";

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    Dev,
    Testnet,
    Mainnet,
}

impl NetworkMode {
    pub fn is_prod(&self) -> bool {
        matches!(self, NetworkMode::Mainnet)
    }
    pub fn is_non_prod(&self) -> bool {
        !self.is_prod()
    }
    /// Returns the hardcoded coordinator public key for this network mode.
    /// Returns `None` for Dev mode (no coordinator enforcement).
    pub fn coordinator_public_key(&self) -> Option<&'static str> {
        match self {
            NetworkMode::Mainnet => Some(COORDINATOR_PUBLIC_KEY_MAINNET),
            NetworkMode::Testnet => Some(COORDINATOR_PUBLIC_KEY_TESTNET),
            NetworkMode::Dev => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Address {
    pub hrp: String, // ex: "8e"
}

#[derive(Debug, Clone, Deserialize)]
pub struct Admin {
    #[serde(default)]
    pub wallet_addresses: Vec<String>, // liste Bech32m (obsolète, voir treasury_wallets_file)
    /// Liste des clés publiques ECDSA hex autorisées à signer les blocs de mint.
    /// Si vide → en dev on bypass le check, en prod tu pourras le rendre obligatoire.
    #[serde(default)]
    pub signer_pubkeys: Vec<String>,
    /// Chemin vers le fichier JSON des wallets Treasury signés par le Coordinator
    #[serde(default)]
    pub treasury_wallets_file: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Client {
    pub bind_addr: String, // p2p listener
    pub api_addr: String,  // API interne (derrière proxy en prod)
    #[serde(default)]
    pub allow_insecure_tls: bool, // true en dev/testnet, false en mainnet
    #[serde(default)]
    pub internal_api_addr: Option<String>, // Internal API for Gateway (ex: "0.0.0.0:3000")
    /// Controls whether the HTTP API (port 8080) uses TLS.
    /// When `false`, the API serves plain HTTP even if `[tls]` is configured.
    /// P2P always uses its own TLS from `[tls]` section independently.
    /// Default: `true` (backward compatible — API uses TLS if `[tls]` is present).
    /// Set to `false` when the engine runs behind a gateway on an internal Docker network.
    #[serde(default = "default_true")]
    pub api_tls_enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TlsConfig {
    pub cert_pem: String,       // chemin cert
    pub key_pem: String,        // chemin clé (PKCS#8 ou EC SEC1)
    pub ca_pem: Option<String>, // chemin CA root (pour client P2P)
    #[serde(default)]
    pub whitelist_fp256: Vec<String>, // empreintes SHA-256 autorisées (optionnel)
}

// ── P2P limit defaults ──────────────────────────────────────────────────

fn default_max_connections() -> usize {
    256
}
fn default_max_connections_per_ip() -> usize {
    8
}
fn default_peer_write_timeout_ms() -> u64 {
    30_000
}
fn default_per_peer_queue_cap() -> usize {
    2_000
}
fn default_max_orphans() -> usize {
    2_000
}
fn default_max_inflight_requests() -> usize {
    10_000
}
fn default_max_parent_deps() -> usize {
    5_000
}
fn default_max_peer_retries() -> u32 {
    20
}

/// P2P network configuration.
///
/// Includes connectivity settings (`known_peers`, `allowed_peer_ips`) and
/// resource limits that control memory usage and scaling behaviour.
/// All limit fields have safe defaults tuned for an 8 GB VPS.
/// Increase them for vertical scaling (more RAM) or horizontal scaling (more peers).
#[derive(Debug, Clone, Deserialize)]
pub struct P2pConfig {
    #[serde(default)]
    pub known_peers: String,
    pub bind_addr: Option<String>,
    #[serde(default)]
    pub allowed_peer_ips: Vec<String>,
    #[serde(default)]
    pub strict_whitelist: bool,
    /// Clés publiques de nœud (secp256k1 SEC1 hex, celles que chaque nœud
    /// annonce comme `node_id`) autorisées à se connecter en P2P **sous le
    /// profil `closed_loop`** (0.35.0 A5b). Le pair doit PROUVER qu'il détient
    /// la clé (`NetMsg::HelloAuth`, défi signé). Sous `closed_loop`, une liste
    /// vide refuse tout pair (fail-closed) : un nœud isolé ne sert aucun bloc.
    /// Sans effet en profil `open`.
    #[serde(default)]
    pub allowed_node_keys: Vec<String>,

    // ── Scaling limits (configurable since v0.5.9) ─────────────────────
    /// Maximum concurrent inbound P2P peer connections.
    /// Each connection uses ~2 tokio tasks + a per-peer queue.
    /// Increase for horizontal scaling (more peers). Default: 256.
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,

    /// Maximum concurrent inbound P2P connections from one IP address
    /// (0.40.0): a single host cannot take every `max_connections` slot.
    /// Counted with `max_connections`, held until the connection ends.
    /// Default: 8.
    #[serde(default = "default_max_connections_per_ip")]
    pub max_connections_per_ip: usize,

    /// Delay given to one write towards a peer, in ms (0.40.0). A peer that
    /// stops reading blocks our writes; past this delay the connection ends
    /// and gives its slot back. Long enough for a 10 MiB message on a slow
    /// link. Default: 30 000.
    #[serde(default = "default_peer_write_timeout_ms")]
    pub peer_write_timeout_ms: u64,

    /// Per-peer outbound message queue capacity.
    /// Slow peers that exceed this limit will have messages dropped.
    /// Increase for vertical scaling (more RAM). Default: 2 000.
    #[serde(default = "default_per_peer_queue_cap")]
    pub per_peer_queue_cap: usize,

    /// Maximum orphan blocks held in memory waiting for missing parents.
    /// Higher values improve sync speed at the cost of RAM.
    /// Default: 2 000 (~2 MB).
    #[serde(default = "default_max_orphans")]
    pub max_orphans: usize,

    /// Maximum in-flight GetBlock requests tracked concurrently.
    /// Prevents unbounded memory growth from unanswered requests.
    /// Default: 10 000.
    #[serde(default = "default_max_inflight_requests")]
    pub max_inflight_requests: usize,

    /// Maximum parent→children dependency entries for orphan resolution.
    /// Limits memory used by the orphan dependency tracker.
    /// Default: 5 000.
    #[serde(default = "default_max_parent_deps")]
    pub max_parent_deps: usize,

    /// Maximum connection retry attempts per known peer at startup.
    /// Uses exponential backoff (5s → 60s cap). After max retries, gives up.
    /// Increase if peers are slow to boot. Default: 20.
    #[serde(default = "default_max_peer_retries")]
    pub max_peer_retries: u32,
}

impl Default for P2pConfig {
    /// Délègue aux mêmes fonctions que les `#[serde(default = ...)]` pour que
    /// `P2pConfig::default()` soit IDENTIQUE à une config chargée sans bloc
    /// `[p2p]`. Le `Default` DÉRIVÉ mettait `max_connections` et
    /// `per_peer_queue_cap` à 0 → le listener rejetait toute connexion (0 permis
    /// sémaphore → "eof before hello") et `mpsc::channel(0)` paniquait. En prod
    /// les valeurs venaient toujours du défaut serde, mais tout code construisant
    /// `P2pConfig::default()` en mémoire (tests, Server API-only) tombait dans le
    /// footgun.
    fn default() -> Self {
        Self {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: Vec::new(),
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            max_connections: default_max_connections(),
            max_connections_per_ip: default_max_connections_per_ip(),
            peer_write_timeout_ms: default_peer_write_timeout_ms(),
            per_peer_queue_cap: default_per_peer_queue_cap(),
            max_orphans: default_max_orphans(),
            max_inflight_requests: default_max_inflight_requests(),
            max_parent_deps: default_max_parent_deps(),
            max_peer_retries: default_max_peer_retries(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Limits {
    pub max_body_bytes: usize,   // 262144
    pub request_timeout_ms: u64, // 4000
    pub rate_limit_rps: u32,     // 20
    pub burst: u32,              // 40
    /// Quota par API-key (v0.30.3) sur les routes write API-key-gated : borne le
    /// débit d'écriture d'UNE clé, indépendamment de l'IP. Complète le rate
    /// limit per-IP (qui, lui, ne stoppe pas une clé valide abusée depuis
    /// plusieurs IPs). **Optionnel — défaut = la limite per-IP** (`rate_limit_rps`
    /// / `burst`) : là où l'IP est desserré (bench, e2e), le per-key l'est aussi
    /// (pas de bottleneck des benchs) ; là où l'IP est resserré (prod 1000/2000),
    /// le per-key l'est aussi. Surcharger seulement pour un plafond per-key
    /// distinct du per-IP.
    #[serde(default)]
    pub api_key_rate_rps: Option<u32>,
    #[serde(default)]
    pub api_key_burst: Option<u32>,
}

impl Limits {
    /// Plafond per-API-key effectif (rps, burst) : la surcharge explicite, sinon
    /// la limite per-IP. Voir [`Limits::api_key_rate_rps`].
    ///
    /// ⚠️ **Couplage opérateur** : sans surcharge, augmenter `rate_limit_rps`
    /// (capacité) relève AUSSI le plafond per-key (contrôle sécurité). Pour
    /// desserrer le per-IP sans affaiblir la défense « une clé sur N IPs »,
    /// poser `api_key_rate_rps`/`api_key_burst` explicitement.
    pub fn effective_api_key_limits(&self) -> (u32, u32) {
        (
            self.api_key_rate_rps.unwrap_or(self.rate_limit_rps),
            self.api_key_burst.unwrap_or(self.burst),
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Auth {
    #[serde(default)]
    pub require_signed_submit: bool,
    /// Valeur "env:VAR_NAME" supportée
    pub admin_api_token: Option<String>,
    /// Liste des IPs/CIDR autorisées pour les routes admin (/metrics, /admin/*)
    /// Vide = autorise tout (dev), rempli = whitelist stricte (prod)
    /// Ex: ["192.168.1.0/24", "10.0.0.5/32"]
    #[serde(default)]
    pub allowed_ips: Vec<String>,
    /// Chemin vers le fichier JSON des clés API SDK.
    /// Si None → pas de vérification API key (mode dev, backward-compatible).
    /// Ex: "etc/pms/api-keys.json"
    #[serde(default)]
    pub api_keys_file: Option<String>,
}

/// Preuve de réserves ancrée (protocole 2.6) — section `[reserves]`,
/// optionnelle. Désactivée par défaut : l'opérateur opte explicitement
/// pour la production périodique de blocs `ReserveSnapshot`.
#[derive(Deserialize, Clone, Debug)]
pub struct ReservesSettings {
    /// Active la tâche périodique de snapshot des réserves.
    #[serde(default)]
    pub enabled: bool,
    /// Intervalle entre deux snapshots (secondes). Défaut : 3600 (1 h).
    #[serde(default = "default_reserves_interval_secs")]
    pub interval_secs: u64,
    /// Preuve de passif (0.39.0 B5) : chaque snapshot porte aussi l'engagement
    /// signé d'un arbre de Merkle à somme par actif, et écrit le fichier de
    /// snapshot qui sert les preuves d'inclusion. Défaut : `true`.
    #[serde(default = "default_true_liabilities")]
    pub liabilities: bool,
    /// Nombre de fichiers de snapshot de passif gardés sur disque (le plus
    /// récent sert les preuves, les autres restent pour l'audit). Défaut : 3,
    /// minimum 1.
    #[serde(default = "default_liabilities_retain")]
    pub liabilities_retain: usize,
}

fn default_reserves_interval_secs() -> u64 {
    3600
}

fn default_true_liabilities() -> bool {
    true
}

fn default_liabilities_retain() -> usize {
    3
}

impl Default for ReservesSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: default_reserves_interval_secs(),
            liabilities: default_true_liabilities(),
            liabilities_retain: default_liabilities_retain(),
        }
    }
}

/// `/healthz` thresholds. Defaults are deliberately permissive so a
/// dev box doesn't flap. Tighten in production: a healthy coordinator
/// emits a block at least every few seconds, and you want disk-free
/// alerts long before the FS fills up.
#[derive(Deserialize, Clone, Debug)]
pub struct HealthSettings {
    /// `/healthz` returns `degraded` when the most recent block is older
    /// than this. `0` disables the check. Default: `300` (5 min) — large
    /// enough not to flap on dev / quiet testnet, but still surfaces a
    /// coordinator that has stopped persisting on a busy network.
    #[serde(default = "default_max_last_block_age_seconds")]
    pub max_last_block_age_seconds: u64,
    /// `/healthz` returns `degraded` if the persist channel queue is at
    /// or above this fraction (0.0 – 1.0) of its capacity. Saturation
    /// means the persist pipeline is back-pressuring callers (cf. C2
    /// fix in v0.7.2). Default: `0.8`.
    #[serde(default = "default_persist_queue_high_water")]
    pub persist_queue_high_water: f64,
    /// `/healthz` returns `degraded` when the filesystem holding the
    /// RocksDB directory has less free space than this percentage.
    /// Default: `10.0` (i.e. flag at 10% free).
    #[serde(default = "default_min_disk_free_percent")]
    pub min_disk_free_percent: f64,
    /// Retention window (in days) for the activity index CFs
    /// (`addr_activity`, `addr_type_activity`, `activity_items`).
    /// When set, a background task purges entries older than this
    /// every 24 hours. `None` = unlimited (default; keeps the
    /// pre-0.7.4 behaviour for existing deployments). Compliance log
    /// is **not** auto-purged — operator-only via
    /// `POST /admin/purge-compliance-log`. Audit follow-up to v0.7.4.
    #[serde(default)]
    pub activity_retention_days: Option<u64>,

    /// Auto UTXO consolidation interval, in seconds. When set to a
    /// positive value, a background task triggers
    /// `/admin/consolidate-utxos` periodically on the coordinator's
    /// master address — bounds the per-address UTXO accumulation that
    /// fee receipts produce on a busy network. Coordinator sub-address
    /// sharding (audit follow-up, `[fees].coord_shard_count`) already
    /// caps per-shard accumulation to `1/N` of the total fee flow, so
    /// many deployments don't need this. `None` (default) = disabled.
    /// Recommended value when enabled: `600` (10 min).
    #[serde(default)]
    pub auto_consolidate_interval_secs: Option<u64>,

    /// Minimum number of UTXOs at the coordinator master address
    /// before the auto-consolidation task fires a self-transfer.
    /// Below this threshold the periodic check is a no-op (saves a
    /// block per cycle when the engine is idle). Default: `200` —
    /// small enough that consolidation happens every ~3 hours under
    /// the EDN-clicker prod profile, large enough that idle engines
    /// don't churn no-op blocks.
    #[serde(default = "default_auto_consolidate_min_utxos")]
    pub auto_consolidate_min_utxos: usize,

    /// Resource-guard task (v0.7.23). When `true`, a background task
    /// watches cgroup memory, free disk, and RocksDB write-stall
    /// signals every 5s; when any crosses its critical threshold the
    /// engine flips into read-only mode (writes return 503) until the
    /// pressure clears. Reads always continue. Default: `true`.
    /// Disable only for benchmarks where you want to measure raw OOM
    /// behaviour, or in tests where the watcher would interfere.
    #[serde(default = "default_read_only_guard_enabled")]
    pub read_only_guard_enabled: bool,

    /// cgroup memory percent (used / max) at which the engine flips
    /// into read-only mode. Hysteresis: arm at or above this; disarm
    /// at or below `memory_low_watermark_pct`. Default: `90.0` — gives
    /// ~10% headroom before the cgroup OOM killer fires (we want a
    /// 503 to clients, not a SIGKILL that loses the persist queue).
    #[serde(default = "default_memory_high_watermark_pct")]
    pub memory_high_watermark_pct: f64,

    /// cgroup memory percent (used / max) at which the engine exits
    /// read-only mode. Must be < `memory_high_watermark_pct` to give
    /// compaction time to free pages before re-allowing writes.
    /// Default: `75.0`.
    #[serde(default = "default_memory_low_watermark_pct")]
    pub memory_low_watermark_pct: f64,

    /// Free-disk percent below which the engine flips into read-only
    /// mode. Distinct from `min_disk_free_percent` (the `/healthz`
    /// "degraded" threshold) — read-only kicks in lower so a slow-
    /// leaking disk first surfaces as a healthz warning, then gates
    /// writes when truly critical. Default: `5.0`.
    #[serde(default = "default_disk_critical_free_percent")]
    pub disk_critical_free_percent: f64,

    /// L0 file count at or above which the engine flips into read-
    /// only mode (proxy for "compaction can't keep up; admitting more
    /// writes will only deepen the stall"). Tune below the RocksDB
    /// hard stop at `level0_stop_writes_trigger` (120 by default in
    /// `apply_db_tuning`) so we degrade gracefully before RocksDB
    /// itself blocks producers. Default: `100`.
    #[serde(default = "default_rocksdb_l0_critical_files")]
    pub rocksdb_l0_critical_files: u64,

    /// Minimum time (in seconds) the engine stays armed in read-only
    /// mode after an auto arm before it can auto-disarm, regardless
    /// of how quickly memory / disk / RocksDB pressure clears.
    /// Anti-flap (v0.7.26): without this, a memtable burst that
    /// crosses the high watermark for 10 s then drops 30 s later
    /// when the flush completes would loop the engine in/out of
    /// read-only every ~1-2 minutes — observed on testnet
    /// 2026-05-01. The DISARM_TICKS hysteresis (30 s under low
    /// watermark) alone isn't enough because RocksDB legitimately
    /// frees ~2 GiB on every memtable flush. Default: `60` s.
    /// Manual arms via `POST /admin/read-only/arm` are NOT subject
    /// to this — they release immediately on operator disarm.
    #[serde(default = "default_read_only_min_arm_duration_secs")]
    pub read_only_min_arm_duration_secs: u64,

    /// Persist channel depth, as a fraction of capacity, at which the
    /// engine flips into read-only mode (v0.7.27). When the producer
    /// side starts to saturate the bounded `persist_tx` mpsc channel
    /// (default capacity 2 000 blocks), `send().await` blocks waiting
    /// for the consumer to drain a slot — observed up to 21 s on
    /// testnet 2026-05-01 during a simulator burst. A 21-second
    /// blocking send is far worse for clients than a fast 503: arming
    /// read-only at e.g. 80 % depth shifts the failure mode from
    /// "client waits indefinitely until timeout" to "503 read_only,
    /// retry in 30 s" — clean, machine-readable, SDK-handleable.
    /// Default: `0.8` (80 % of capacity).
    #[serde(default = "default_persist_queue_critical_pct")]
    pub persist_queue_critical_pct: f64,
}

fn default_auto_consolidate_min_utxos() -> usize {
    200
}

impl Default for HealthSettings {
    fn default() -> Self {
        Self {
            max_last_block_age_seconds: default_max_last_block_age_seconds(),
            persist_queue_high_water: default_persist_queue_high_water(),
            min_disk_free_percent: default_min_disk_free_percent(),
            activity_retention_days: None,
            auto_consolidate_interval_secs: None,
            auto_consolidate_min_utxos: default_auto_consolidate_min_utxos(),
            read_only_guard_enabled: default_read_only_guard_enabled(),
            memory_high_watermark_pct: default_memory_high_watermark_pct(),
            memory_low_watermark_pct: default_memory_low_watermark_pct(),
            disk_critical_free_percent: default_disk_critical_free_percent(),
            rocksdb_l0_critical_files: default_rocksdb_l0_critical_files(),
            read_only_min_arm_duration_secs: default_read_only_min_arm_duration_secs(),
            persist_queue_critical_pct: default_persist_queue_critical_pct(),
        }
    }
}

fn default_max_last_block_age_seconds() -> u64 {
    300
}
fn default_persist_queue_high_water() -> f64 {
    0.8
}
fn default_min_disk_free_percent() -> f64 {
    10.0
}
fn default_read_only_guard_enabled() -> bool {
    true
}
fn default_memory_high_watermark_pct() -> f64 {
    90.0
}
fn default_memory_low_watermark_pct() -> f64 {
    75.0
}
fn default_disk_critical_free_percent() -> f64 {
    5.0
}
fn default_rocksdb_l0_critical_files() -> u64 {
    100
}
fn default_read_only_min_arm_duration_secs() -> u64 {
    60
}
fn default_persist_queue_critical_pct() -> f64 {
    0.8
}

/// `[secrets]` — where the node identity (Coordinator) key lives.
///
/// The boot policy that reads these fields is `pms_server::node_identity`
/// (B4b, `docs/KEY_CUSTODY.md` §7.1). Every field defaults to empty/`false`,
/// exactly what serde gives an absent field, so the derived `Default` agrees
/// with deserialization.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct SecretSettings {
    /// Plain-text key (64 hex chars or 32 raw bytes). Empty = none. Refused on
    /// mainnet, where only the encrypted envelope is accepted.
    #[serde(default)]
    pub node_identity_key_path: String,
    /// **Ignored since 0.37.0.** Used to point at `coordinator.json`, which
    /// `/v1/supply` deserialized (private key included) on every request to
    /// read an address. The admin address now comes from
    /// `[admin].wallet_addresses`. Kept so existing configs still parse.
    #[serde(default)]
    pub admin_wallet_file: Option<String>,
    /// AES-256-GCM + Argon2id envelope produced by `tools-cli
    /// encrypt-coordinator-key` / `gen-coordinator --sealed`. When set it MUST
    /// exist (no fallback to the plain-text key). Its passphrase comes from the
    /// file named by `PMS_COORDINATOR_KEY_PASSPHRASE_FILE` (mainnet: the only
    /// accepted source) or, outside mainnet, from `PMS_COORDINATOR_KEY_PASSPHRASE`.
    #[serde(default)]
    pub node_identity_key_encrypted_path: Option<String>,
    /// If true, boot aborts when a key or passphrase file has group/world
    /// permissions (`mode & 0o077 != 0`). Always enforced on mainnet; outside
    /// mainnet `false` only warns.
    #[serde(default)]
    pub strict_key_permissions: bool,
    /// Node secrets envelope (B4c, `tools-cli export-node-secrets`): the X25519
    /// key and the coordinator shard seeds, sealed apart from the signing key
    /// with the same passphrase. Empty = derived from the software key (v1).
    #[serde(default)]
    pub node_secrets_encrypted_path: Option<String>,
    /// Signing key held in a PKCS#11 token (B4d) instead of an envelope. The
    /// user PIN is read from the file named by `PMS_PKCS11_PIN_FILE`; the node
    /// secrets file is then mandatory (nothing can derive them from a token).
    /// Needs an engine built with `--features pkcs11`.
    #[serde(default)]
    pub pkcs11: Option<Pkcs11Settings>,
}

/// `[secrets.pkcs11]` — where the node's PKCS#11 key lives.
#[derive(Deserialize, Clone, Debug)]
pub struct Pkcs11Settings {
    /// PKCS#11 module (`.so`) path, e.g. `/usr/lib/softhsm/libsofthsm2.so`.
    pub module_path: String,
    /// Label of the token.
    pub token_label: String,
    /// Label of the key pair (private + public objects).
    pub key_label: String,
}

impl SecretSettings {
    /// Configured plain-text key path; an empty string means none.
    pub fn plain_key_path(&self) -> Option<&str> {
        Some(self.node_identity_key_path.as_str()).filter(|p| !p.is_empty())
    }

    /// Configured node-secrets envelope path; empty means none.
    pub fn node_secrets_path(&self) -> Option<&str> {
        self.node_secrets_encrypted_path
            .as_deref()
            .filter(|p| !p.is_empty())
    }

    /// Configured encrypted envelope path; empty means none.
    pub fn encrypted_key_path(&self) -> Option<&str> {
        self.node_identity_key_encrypted_path
            .as_deref()
            .filter(|p| !p.is_empty())
    }

    /// The part of the key policy the config alone decides (B4b,
    /// `docs/KEY_CUSTODY.md` §7.1): on mainnet an envelope must be configured.
    /// Single owner of the rule, called by `Settings::validate` and by the
    /// boot policy `pms_server::node_identity` (which adds the checks that
    /// need the filesystem and the environment).
    pub fn config_violation(&self, mode: &NetworkMode) -> Option<String> {
        if self.pkcs11.is_some() && (self.encrypted_key_path().is_some() || self.plain_key_path().is_some()) {
            return Some(
                "[secrets]: configure exactly one signing key — [secrets.pkcs11] OR a key file, not both"
                    .to_string(),
            );
        }
        if self.pkcs11.is_some() && self.node_secrets_path().is_none() {
            return Some(
                "[secrets.pkcs11] needs [secrets].node_secrets_encrypted_path: nothing can derive \
                 the X25519 key and shard seeds from a token (tools-cli export-node-secrets \
                 before pkcs11-import, or pkcs11-keygen)"
                    .to_string(),
            );
        }
        (mode.is_prod() && self.encrypted_key_path().is_none() && self.pkcs11.is_none()).then(|| {
            "mainnet refuses a plain-text node key: set \
             [secrets].node_identity_key_encrypted_path (tools-cli \
             encrypt-coordinator-key / gen-coordinator --sealed) and \
             PMS_COORDINATOR_KEY_PASSPHRASE_FILE, or [secrets.pkcs11]"
                .to_string()
        })
    }
}

/// Runtime configuration passed to the P2P server and API server.
///
/// `tls` controls P2P TLS. `api_tls_enabled` controls whether the HTTP API
/// also uses TLS (from the same `[tls]` section). When `api_tls_enabled` is
/// `false`, the API serves plain HTTP even if `[tls]` is configured — useful
/// when the engine runs behind a gateway on an internal Docker network.
#[derive(Clone)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub api_addr: String, // ex "127.0.0.1:8080"
    pub tls: Option<TlsConfig>,
    /// When `false`, API serves plain HTTP regardless of `[tls]`.
    /// P2P TLS is unaffected. Default: `true`.
    pub api_tls_enabled: bool,
    pub network: Network,
    pub auth: Auth,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ValidationSettings {
    /// bits de difficulté PoW (nombre de bits à zéro en tête du hash)
    pub min_pow_leading_zero_bits: u8,
    pub max_payload_bytes: usize,
    pub min_parents_after_boot: usize,
    pub max_parents: usize,
    pub require_unique_parents: bool,
    pub forbid_self_parent: bool,
    pub max_inputs: usize,
    pub max_outputs: usize,
    pub max_tx_bytes: usize,
    pub max_fee_per_tx: usize,
    pub enforce_parent_existence: bool,
    pub enforce_fee_recipient: bool,
    #[serde(default)]
    pub allowed_fee_addresses: Vec<String>,
    pub coordinator_public_key: Option<String>, // Pour Dev/Testnet custom
    pub coordinator_x25519_public_key: Option<String>, // Clé chiffrement du Coordinator
    #[serde(default)]
    pub coordinator_tx_only: bool, // If true, node rejects non-privileged TXs

    // ═══════════════════════════════════════════════════════════════════════
    // Single Writer Mode (Private DAG)
    // ═══════════════════════════════════════════════════════════════════════
    /// En mode Single Writer, seul le Coordinator peut créer des blocs.
    /// - Tous les blocs doivent être signés par `coordinator_public_key`.
    /// - La chaîne est linéaire (1 parent par bloc, sauf genesis).
    /// - Désactive la logique multi-writer (orphelins, conflits, k-depth finality).
    ///
    /// Défaut: true (activé) - pour le mode Private DAG centralisé.
    /// Mettre à false uniquement si vous voulez activer le mode multi-writer.
    #[serde(default = "default_enforce_single_writer")]
    pub enforce_single_writer: bool,
}

// ═══════════════════════════════════════════════════════════════════════
// Fee Distribution N-Way
// ═══════════════════════════════════════════════════════════════════════

/// Un bénéficiaire dans le split N-way des fees.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeeBeneficiary {
    /// Rôle du bénéficiaire (ex: "coordinator", "treasury", "client", "partner")
    pub role: String,
    /// Part en basis points (0-10000 = 0-100%). Ex: 5000 = 50%, 3333 = 33.33%
    pub percent_bps: u16,
    /// Adresse pour recevoir la part. None = résolu au runtime
    /// ("coordinator" → node_wallet, "treasury" → random parmi treasury_addresses)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// Configuration N-way pour la distribution des fees.
/// Les basis points doivent totaliser 10000 (100%).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeeDistributionConfig {
    pub beneficiaries: Vec<FeeBeneficiary>,
}

impl Default for FeeDistributionConfig {
    fn default() -> Self {
        Self {
            beneficiaries: vec![
                FeeBeneficiary {
                    role: "coordinator".into(),
                    percent_bps: 6500,
                    address: None,
                },
                FeeBeneficiary {
                    role: "treasury".into(),
                    percent_bps: 3500,
                    address: None,
                },
            ],
        }
    }
}

impl FeeDistributionConfig {
    /// Constructeur pour un split 2-way coordinator/treasury.
    /// Les valeurs sont en basis points (ex: 6500 = 65%, 3500 = 35%).
    pub fn new(coordinator_bps: u16, treasury_bps: u16) -> Self {
        Self {
            beneficiaries: vec![
                FeeBeneficiary {
                    role: "coordinator".into(),
                    percent_bps: coordinator_bps,
                    address: None,
                },
                FeeBeneficiary {
                    role: "treasury".into(),
                    percent_bps: treasury_bps,
                    address: None,
                },
            ],
        }
    }

    /// Valide que les basis points totalisent 10000 (100%).
    pub fn validate(&self) -> Result<(), String> {
        let total: u32 = self
            .beneficiaries
            .iter()
            .map(|b| b.percent_bps as u32)
            .sum();
        if total != 10000 {
            return Err(format!(
                "Fee basis points must sum to 10000 (100%), got {}",
                total
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FeesSettings {
    pub epsilon: String, // "0.001"
    #[serde(default = "default_fee_ratio")]
    pub ratio: String, // "0.035"
    #[serde(default = "default_base_fee")]
    pub base_fee: String, // "0.0"
    pub mode: FeePickMode,
    pub seed: Option<u64>,
    pub platform_address: Option<String>,
    pub platform_address_signature: Option<String>,
    #[serde(default = "default_platform_fee_ratio")]
    pub platform_fee_ratio: String, // ex: "0.02" pour 2%

    /// Barème de fees par paliers. Si non vide, remplace ratio pour le calcul.
    #[serde(default)]
    pub fee_tiers: Vec<crate::FeeTier>,

    /// Adresses des wallets de la trésorerie pour recevoir les frais (taxe).
    #[serde(default)]
    pub treasury_addresses: Vec<String>,

    // ═══════════════════════════════════════════════════════════════════════
    // Fee Distribution (Coordinator + Treasury)
    // ═══════════════════════════════════════════════════════════════════════
    /// Percentage of fees going to treasury wallets. Default: 35%
    #[serde(default = "default_treasury_fee_percent")]
    pub treasury_fee_percent: u8,
    /// Percentage of fees going to coordinator. Default: 65%
    #[serde(default = "default_coordinator_fee_percent")]
    pub coordinator_fee_percent: u8,

    /// Distribution N-way des fees. Si None, utilise coordinator_fee_percent + treasury_fee_percent.
    #[serde(default)]
    pub fee_distribution: Option<FeeDistributionConfig>,

    // ═══════════════════════════════════════════════════════════════════════
    // Mint / Token / NFT Fees
    // ═══════════════════════════════════════════════════════════════════════
    /// Frais fixe sur le minting de tokens custom. Default: None (pas de mint fee)
    #[serde(default)]
    pub mint_fee_base: Option<String>,
    /// Ratio sur le montant minté. Default: None
    #[serde(default)]
    pub mint_fee_ratio: Option<String>,
    /// Fee one-time pour la création de token. Default: None
    #[serde(default)]
    pub token_creation_fee: Option<String>,
    /// Fee sur le mint de NFT. Default: None
    #[serde(default)]
    pub nft_mint_fee: Option<String>,
    /// Types de NFT exemptés de fee (ex: ["cube", "reward"])
    #[serde(default)]
    pub nft_fee_exempt_types: Vec<String>,

    // ═══════════════════════════════════════════════════════════════════════
    // Block Rewards (Inflation)
    // ═══════════════════════════════════════════════════════════════════════
    /// Base reward per block (e.g., "0.1" PMS). Set to "0" to disable.
    #[serde(default = "default_block_reward")]
    pub block_reward: String,
    /// Annual inflation rate percentage. Default: 3.0%
    #[serde(default = "default_annual_inflation_percent")]
    pub annual_inflation_percent: f64,
    /// Percentage of block reward to treasury. Default: 20%
    #[serde(default = "default_treasury_reward_percent")]
    pub treasury_reward_percent: u8,
    /// Percentage of block reward to block creator. Default: 70%
    #[serde(default = "default_creator_reward_percent")]
    pub creator_reward_percent: u8,
    /// Percentage of block reward to burn (deflationary pressure). Default: 10%
    #[serde(default = "default_burn_percent")]
    pub burn_percent: u8,

    // ═══════════════════════════════════════════════════════════════════════
    // Economics — Fee Burn, Gas Pool, Dynamic Fees, Storage Fees
    // ═══════════════════════════════════════════════════════════════════════
    /// Percentage of tx fees permanently burned (basis points). 3000 = 30%. Default: 0 (disabled).
    #[serde(default)]
    pub burn_rate_bps: u32,
    /// Fee for deploying/registering a smart contract. Default: None.
    #[serde(default)]
    pub contract_deployment_fee: Option<String>,
    /// Storage fee per KB of payload data. Default: None (disabled).
    #[serde(default)]
    pub storage_fee_per_kb: Option<String>,
    /// Enable congestion-based dynamic fee multiplier. Default: false.
    #[serde(default)]
    pub dynamic_fee_enabled: bool,
    /// Target TPS for dynamic fee calculation. Fees increase above this. Default: 100.
    #[serde(default = "default_target_tps")]
    pub target_tps: u32,
    /// Maximum fee multiplier under congestion. Default: 5.0.
    #[serde(default = "default_max_fee_multiplier")]
    pub max_fee_multiplier: f64,
    /// Fee multiplier for cross-ledger bridge transfers. Default: 2.0.
    #[serde(default = "default_cross_ledger_fee_multiplier")]
    pub cross_ledger_fee_multiplier: f64,
    /// Annual subscription fee (PMS) for custom ledgers. Default: None.
    #[serde(default)]
    pub ledger_annual_fee_pms: Option<String>,

    // ═══════════════════════════════════════════════════════════════════════
    // Automated Distribution
    // ═══════════════════════════════════════════════════════════════════════
    /// Interval in seconds for automated fee distribution. Default: 600 (10 minutes).
    #[serde(default = "default_distribution_interval_sec")]
    pub distribution_interval_sec: u64,
    /// Intervalle (s) du règlement des réserves de sponsorisation (protocole
    /// 2.9). `0` = désactivé. Chaque tour brûle, en un bloc par asset, la dette
    /// de gaz accumulée par ses utilisateurs — sans quoi la comptabilité du pool
    /// s'éloignerait du solde on-chain de sa réserve (invariant I1).
    #[serde(default = "default_sponsor_settle_interval_sec")]
    pub sponsor_settle_interval_sec: u64,

    // ═══════════════════════════════════════════════════════════════════════
    // Scheduled Inflation Mint
    // ═══════════════════════════════════════════════════════════════════════
    /// Enable daily scheduled inflation mint. Default: false.
    #[serde(default)]
    pub daily_inflation_enabled: bool,
    /// Interval in seconds for scheduled inflation mint. Default: 86400 (24h).
    #[serde(default = "default_daily_inflation_interval_sec")]
    pub daily_inflation_interval_sec: u64,

    // ═══════════════════════════════════════════════════════════════════════
    // Emission Budget — couloir d'émission gouverné (plan §2.3, §3.1)
    //
    // Le budget par période = supply_ref × clamp(annual_inflation_percent,
    // floor, ceiling) × (epoch_duration / 1 an). Toutes les voies de mint de
    // PMS natif sur le ledger main puisent dans CE budget (gate d'émission,
    // crates/pms-server/src/emission/). `annual_inflation_percent` (ci-dessus)
    // sert de taux cible ; les deux champs suivants bornent le couloir DUR :
    // même si le taux cible est poussé au-delà, le budget est plafonné au
    // ceiling. C'est la matérialisation en code de « règle inviolable » du
    // plan §2.1. Le ceiling reste boot-only (pas de hot-swap) tant que la
    // gouvernance timelock n'existe pas (plan §4 / option 3).
    // ═══════════════════════════════════════════════════════════════════════
    /// Plafond DUR du couloir d'émission (% / an). Borne supérieure du taux
    /// effectif, quelle que soit la config. Default: 10.0% (plan §2.3).
    #[serde(default = "default_annual_ceiling_percent")]
    pub annual_ceiling_percent: f64,
    /// Plancher anti-asphyxie du couloir d'émission (% / an). Borne inférieure
    /// du taux effectif. Default: 0.0 (pas de plancher actif en Phase 1).
    #[serde(default)]
    pub annual_floor_percent: f64,
    /// Durée d'une période d'émission (epoch) en secondes. Le budget est
    /// recalculé une fois par epoch (supply figée au début). Default: 86400 (1j).
    #[serde(default = "default_emission_epoch_duration_sec")]
    pub emission_epoch_duration_sec: u64,

    // ═══════════════════════════════════════════════════════════════════════
    // Coordinator address sharding (audit follow-up to v0.7.4 — UTXO
    // accumulation bottleneck). When > 0, transaction fee outputs are
    // round-robin'd across N derived sub-addresses instead of landing on
    // a single coordinator address. Each shard's per-address index stays
    // bounded which keeps `apply_diff` write throughput flat under
    // sustained load (the test_tps_degradation_profile measurement
    // showed admin_addr accumulating ~17K UTXOs/s; with N=32 each shard
    // sees ~530/s, well within healthy DashMap rehash tolerance).
    //
    // 0 (default) preserves the legacy single-address behaviour for
    // existing deployments; valid values are {0} ∪ [2, 256]. The shard
    // wallets are HKDF-derived from `node_wallet`'s private key at boot
    // (see `pms_wallet::shard_derivation`).
    // ═══════════════════════════════════════════════════════════════════════
    #[serde(default)]
    pub coord_shard_count: u32,
}

fn default_fee_ratio() -> String {
    "0.035".to_string()
}
fn default_base_fee() -> String {
    "0.0000001".to_string()
}
fn default_platform_fee_ratio() -> String {
    "0.45".to_string()
}
fn default_sponsor_settle_interval_sec() -> u64 {
    // Même ordre de grandeur que la distribution des frais : assez fréquent pour
    // que la dette ne s'accumule pas, assez espacé pour amortir le coût d'un
    // bloc par asset actif.
    600
}

fn default_distribution_interval_sec() -> u64 {
    600
}
fn default_daily_inflation_interval_sec() -> u64 {
    86400 // 24 hours
}

// Emission budget corridor defaults (plan §2.3)
fn default_annual_ceiling_percent() -> f64 {
    10.0 // hard ceiling: 10%/an (plan §2.3 — "plafond d'urgence")
}
fn default_emission_epoch_duration_sec() -> u64 {
    86400 // 1 jour — aligné sur daily_inflation_interval_sec mainnet
}

// Fee distribution defaults (coordinator + treasury = 100%)
fn default_treasury_fee_percent() -> u8 {
    35
}
fn default_coordinator_fee_percent() -> u8 {
    65
}

// Block reward defaults
fn default_block_reward() -> String {
    "0.1".to_string()
}
fn default_annual_inflation_percent() -> f64 {
    3.0
}
fn default_treasury_reward_percent() -> u8 {
    20
}
fn default_creator_reward_percent() -> u8 {
    70
}
fn default_burn_percent() -> u8 {
    10
}

// Single Writer Mode default (Private DAG)
fn default_enforce_single_writer() -> bool {
    true // Par défaut, seul le Coordinator peut écrire des blocs
}

// Economics defaults
fn default_target_tps() -> u32 {
    100
}
fn default_max_fee_multiplier() -> f64 {
    5.0
}
fn default_cross_ledger_fee_multiplier() -> f64 {
    2.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeePickMode {
    Uniform,
    RoundRobin,
}

// ═══════════════════════════════════════════════════════════════════════
// Multi-Ledger Configuration
// ═══════════════════════════════════════════════════════════════════════

/// Configuration d'un ledger individuel.
/// Chaque ledger a son propre prefix RocksDB, network_id, et éventuellement
/// des settings de validation/fees spécifiques.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerDef {
    /// Identifiant unique du ledger (ex: "main", "nft", "client-acme")
    pub id: String,
    /// Network ID pour le protocole P2P (ex: "pms-main", "pms-nft")
    pub network_id: String,
    /// Prefix RocksDB pour isoler les données (ex: "pms:main", "nft")
    pub prefix: String,
    /// Version du protocole P2P
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    /// Tip limit override (sinon hérite du global)
    #[serde(default)]
    pub tip_limit: Option<usize>,
    /// Fee settings override pour ce ledger
    #[serde(default)]
    pub fees: Option<LedgerFeesOverride>,
    /// Validation settings override pour ce ledger
    #[serde(default)]
    pub validation: Option<LedgerValidationOverride>,
    /// Clé publique (Ed25519) du propriétaire du ledger.
    /// None = admin-owned (ex: "main"), Some = custom ledger avec owner.
    #[serde(default)]
    pub owner_pubkey: Option<String>,
    /// Clé publique X25519 du propriétaire (pour chiffrement).
    /// Utilisée pour chiffrer les blocs de transfert d'ownership dans le DAG.
    #[serde(default)]
    pub owner_x25519_pubkey: Option<String>,
    /// Native token symbol for this ledger (default: "PMS")
    #[serde(default)]
    pub symbol: Option<String>,
}

/// Overrides de fees pour un ledger spécifique.
/// Chaque champ à `None` hérite de la config globale `FeesSettings`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerFeesOverride {
    pub ratio: Option<String>,
    pub base_fee: Option<String>,
    pub platform_fee_ratio: Option<String>,
    pub block_reward: Option<String>,
    #[serde(default)]
    pub fee_tiers: Vec<FeeTier>,
    #[serde(default)]
    pub mint_fee_base: Option<String>,
    #[serde(default)]
    pub mint_fee_ratio: Option<String>,
    #[serde(default)]
    pub token_creation_fee: Option<String>,
    #[serde(default)]
    pub nft_mint_fee: Option<String>,
    #[serde(default)]
    pub nft_fee_exempt_types: Vec<String>,
    #[serde(default)]
    pub fee_distribution: Option<FeeDistributionConfig>,
    #[serde(default)]
    pub treasury_fee_percent: Option<u8>,
    #[serde(default)]
    pub coordinator_fee_percent: Option<u8>,

    // Economics overrides
    #[serde(default)]
    pub burn_rate_bps: Option<u32>,
    #[serde(default)]
    pub contract_deployment_fee: Option<String>,
    #[serde(default)]
    pub storage_fee_per_kb: Option<String>,
}

/// Overrides de validation pour un ledger spécifique.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerValidationOverride {
    pub max_inputs: Option<usize>,
    pub max_outputs: Option<usize>,
    pub max_tx_bytes: Option<usize>,
    pub enforce_single_writer: Option<bool>,
}

fn default_protocol_version() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_fees_override_deserializes_with_all_new_fields() {
        let json = serde_json::json!({
            "ratio": "0.01",
            "base_fee": "0.5",
            "platform_fee_ratio": "0.10",
            "block_reward": "0.2",
            "mint_fee_base": "2.0",
            "mint_fee_ratio": "0.03",
            "token_creation_fee": "200",
            "nft_mint_fee": "1.0",
            "nft_fee_exempt_types": ["cube", "reward"],
            "treasury_fee_percent": 20,
            "coordinator_fee_percent": 80,
            "fee_tiers": [
                { "up_to": "100", "ratio": "0.03" },
                { "ratio": "0.01" }
            ]
        });

        let ov: LedgerFeesOverride = serde_json::from_value(json).expect("should parse");
        assert_eq!(ov.ratio, Some("0.01".into()));
        assert_eq!(ov.mint_fee_base, Some("2.0".into()));
        assert_eq!(ov.token_creation_fee, Some("200".into()));
        assert_eq!(ov.nft_mint_fee, Some("1.0".into()));
        assert_eq!(ov.nft_fee_exempt_types, vec!["cube", "reward"]);
        assert_eq!(ov.fee_tiers.len(), 2);
        assert_eq!(ov.treasury_fee_percent, Some(20));
        assert_eq!(ov.coordinator_fee_percent, Some(80));
    }

    #[test]
    fn ledger_fees_override_backward_compat_minimal() {
        // Old JSON with only original fields → new fields default
        let json = serde_json::json!({
            "ratio": "0.01",
            "base_fee": "0.5"
        });

        let ov: LedgerFeesOverride = serde_json::from_value(json).expect("should parse");
        assert_eq!(ov.ratio, Some("0.01".into()));
        assert_eq!(ov.base_fee, Some("0.5".into()));
        // New fields should all be default/None/empty
        assert!(ov.mint_fee_base.is_none());
        assert!(ov.mint_fee_ratio.is_none());
        assert!(ov.token_creation_fee.is_none());
        assert!(ov.nft_mint_fee.is_none());
        assert!(ov.nft_fee_exempt_types.is_empty());
        assert!(ov.fee_tiers.is_empty());
        assert!(ov.fee_distribution.is_none());
        assert!(ov.treasury_fee_percent.is_none());
        assert!(ov.coordinator_fee_percent.is_none());
    }

    #[test]
    fn fee_distribution_config_roundtrip() {
        let config = FeeDistributionConfig::new(7000, 3000);
        assert!(config.validate().is_ok());
        assert_eq!(config.beneficiaries.len(), 2);
        assert_eq!(config.beneficiaries[0].role, "coordinator");
        assert_eq!(config.beneficiaries[0].percent_bps, 7000);
        assert_eq!(config.beneficiaries[1].role, "treasury");
        assert_eq!(config.beneficiaries[1].percent_bps, 3000);
    }
}
