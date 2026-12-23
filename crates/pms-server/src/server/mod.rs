//! Serveur P2P minimal avec diffusion (gossip) de blocs.
//!
//! Objectifs pédagogiques :
//! - Montrer comment structurer un serveur réseau asynchrone avec Tokio
//! - Expliquer pourquoi on a besoin de `Send + Sync + 'static` sur l'adapter
//! - Illustrer un flux lecture/écriture par peer, plus un broadcast simple

mod blocks;
mod broadcast;
mod listener;
mod peer;
mod sync;

use crate::limits::SEEN_CAPACITY;
use crate::rate::TokenBucket;
use dashmap::DashMap;
use lru::LruCache;
use pms_interface::NetDagAdapter;
use pms_wire::WireBlock;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// Serveur P2P générique, paramétré par un `DagAdapter`.
///
/// - `adapter` : façade vers la logique DAG/persistance (have_block/persist_block)
/// - `peers`   : map (thread-safe) des pairs connectés -> channel de sortie pour unicast/broadcast
///
/// ⚠️ Contrainte importante : `A: DagAdapter + Send + Sync + 'static`
/// - `Send + Sync` : les tâches Tokio peuvent échanger/partager l'adapter en toute sécurité.
/// - `'static`     : tout ce que `tokio::spawn` capture doit vivre `'static` (arc-clonable et sans
///   emprunts temporaires). Ajouter `'static` sur `A` simplifie ces exigences.
pub struct Server {
    pub(super) adapter: Arc<dyn NetDagAdapter>,
    pub(super) peers: DashMap<SocketAddr, PeerState>,
    pub(super) pong_waiters: DashMap<SocketAddr, oneshot::Sender<()>>,
    node_id: String,                                          // ident local
    seen_invs: parking_lot::Mutex<LruCache<String, Instant>>, // LRU pour les Inv (gossip)
    pub(super) inflight_fetch: DashMap<String, Instant>,
    pub(super) orphans: DashMap<String, WireBlock>,
    parent_dependency: DashMap<String, Vec<String>>, // ParentID -> Vec<ChildID>
    pub(super) network_id: String,
    pub(super) protocol_version: u32,
    pub(super) node_wallet: Arc<pms_wallet::NodeIdentity>,
    /// Canal pour agréger les diffusions (batching)
    pub(super) broadcast_tx: mpsc::Sender<String>,
    pub(super) allowed_peer_ips: Vec<String>,
    pub(super) strict_whitelist: bool,
    /// Clés de nœud autorisées sous `closed_loop` (minuscules), cf.
    /// `P2pConfig::allowed_node_keys` et [`Server::p2p_auth_required`].
    pub(super) allowed_node_keys: Vec<String>,
    /// Le TOML attend `closed_loop` (`[launch] profile`) : l'authentification
    /// des pairs est exigée avant même que le DAG l'ait adopté (suiveur pas
    /// encore synchronisé). Posé par [`Server::expect_closed_loop`].
    expect_closed_loop: std::sync::atomic::AtomicBool,
    /// Dernière lecture du statut `closed_loop` du DAG (instant, valeur) :
    /// [`Server::p2p_auth_required`] est appelé à chaque message d'un pair non
    /// prouvé et à chaque diffusion ; relu au plus une fois par seconde.
    auth_status_cache: parking_lot::Mutex<Option<(Instant, bool)>>,
    /// Multi-ledger manager (optional). When present, P2P routes blocks
    /// to the correct ledger based on `network_id` in WireBlock metadata.
    pub(super) ledger_mgr: Option<Arc<pms_ledger::LedgerManager>>,
    /// Créneaux des connexions P2P entrantes (`max_connections`) : chaque
    /// connexion admise en tient un jusqu'à sa fin (0.38.0 B7e).
    pub(super) conn_semaphore: Arc<tokio::sync::Semaphore>,
    /// Connexions entrantes tenues par adresse IP (0.40.0) : au plus
    /// `max_connections_per_ip`, rendues avec le créneau
    /// ([`listener::InboundSlot`]).
    pub(super) inbound_per_ip: Arc<DashMap<std::net::IpAddr, usize>>,
    /// Plafond de connexions entrantes par adresse IP. Default: 8.
    pub(super) max_connections_per_ip: usize,
    /// Délai d'une écriture vers un pair (`[p2p] peer_write_timeout_ms`,
    /// 0.40.0). Default: 30 000 ms.
    pub(super) peer_write_timeout_ms: u64,
    /// Numéro de la prochaine connexion ([`PeerState::conn_id`]).
    pub(super) next_conn_id: std::sync::atomic::AtomicU64,

    // ── Configurable P2P limits (from [p2p] TOML, v0.5.9) ─────────────
    /// Maximum concurrent inbound P2P connections. Default: 256.
    pub(super) max_connections: usize,
    /// Per-peer outbound queue capacity. Default: 2 000.
    pub(super) per_peer_queue_cap: usize,
    /// Maximum orphan blocks in memory. Default: 2 000.
    pub(super) max_orphans: usize,
    /// Maximum in-flight GetBlock requests. Default: 10 000.
    pub(super) max_inflight_requests: usize,
    /// Maximum parent→children dependency entries. Default: 5 000.
    pub(super) max_parent_deps: usize,
}

#[derive(Debug)]
pub(super) struct PeerState {
    /// Numéro de la connexion : la fin d'une connexion ne retire de `peers`
    /// que sa propre entrée, pas celle d'une connexion plus récente vers la
    /// même adresse.
    pub(super) conn_id: u64,
    /// File de sortie vers ce pair (pre-serialized JSON lines)
    pub(super) tx: mpsc::Sender<Arc<str>>,
    /// Seau à jetons par pair pour limiter le débit (anti-flood)
    pub(super) bucket: TokenBucket,
    /// Compteur d’erreurs de parsing JSON successives
    pub(super) parse_errors: u32,
    /// True if peer connected to us (inbound), false if we connected to them (outbound)
    pub(super) is_inbound: bool,
    /// Poignée de main terminée. Avant, le pair ne reçoit AUCUNE diffusion
    /// (0.35.0 A5b : une socket muette recevait les blocs jusqu'au timeout).
    pub(super) handshaked: bool,
    /// Le pair a prouvé détenir une clé de `allowed_node_keys` (`HelloAuth`).
    pub(super) authenticated: bool,
}

impl PeerState {
    /// Ce pair doit-il recevoir les diffusions de blocs ?
    pub(super) fn receives_broadcasts(&self, auth_required: bool) -> bool {
        self.handshaked && (self.authenticated || !auth_required)
    }
}

impl Server {
    /// Construit un serveur autour d'un adapter.
    /// On retourne un `Arc<Self>` car on a besoin de cloner le serveur dans les tâches spawnées.
    pub fn new(
        adapter: Arc<dyn NetDagAdapter>,
        network_id: impl Into<String>,
        protocol_version: u32,
        node_wallet: Arc<pms_wallet::NodeIdentity>,
        p2p_config: &pms_config::P2pConfig,
        ledger_mgr: Option<Arc<pms_ledger::LedgerManager>>,
    ) -> Arc<Self> {
        let node_id = node_wallet.encoded_public_key();

        // Canal avec buffer pour les IDs à diffuser
        let (broadcast_tx, broadcast_rx) = mpsc::channel(10000);

        let max_connections = p2p_config.max_connections;
        let this = Arc::new(Self {
            adapter,
            peers: DashMap::new(),
            pong_waiters: DashMap::new(),
            node_id: node_id.clone(),
            seen_invs: parking_lot::Mutex::new(LruCache::new(SEEN_CAPACITY.try_into().unwrap())),
            inflight_fetch: DashMap::new(),
            orphans: DashMap::new(),
            parent_dependency: DashMap::new(),
            network_id: network_id.into(),
            protocol_version,
            node_wallet,
            broadcast_tx,
            allowed_peer_ips: p2p_config.allowed_peer_ips.clone(),
            strict_whitelist: p2p_config.strict_whitelist,
            allowed_node_keys: normalize_node_keys(&p2p_config.allowed_node_keys),
            expect_closed_loop: std::sync::atomic::AtomicBool::new(false),
            auth_status_cache: parking_lot::Mutex::new(None),
            ledger_mgr,
            conn_semaphore: Arc::new(tokio::sync::Semaphore::new(max_connections)),
            inbound_per_ip: Arc::new(DashMap::new()),
            max_connections_per_ip: p2p_config.max_connections_per_ip,
            peer_write_timeout_ms: p2p_config.peer_write_timeout_ms,
            max_connections,
            next_conn_id: std::sync::atomic::AtomicU64::new(0),
            per_peer_queue_cap: p2p_config.per_peer_queue_cap,
            max_orphans: p2p_config.max_orphans,
            max_inflight_requests: p2p_config.max_inflight_requests,
            max_parent_deps: p2p_config.max_parent_deps,
        });

        // Lancement du worker d'agrégation
        this.clone().spawn_broadcast_worker(broadcast_rx);

        this
    }

    /// Crée un Server "API-only" sans broadcast worker ni P2P.
    /// Utilisé pour les routes per-ledger dans le multi-ledger,
    /// où seul l'adapter est nécessaire (pas le réseau P2P).
    ///
    /// Si `shared_broadcast_tx` est fourni, les appels `enqueue_broadcast()`
    /// seront routés vers le worker du serveur principal (P2P).
    pub fn api_only(
        adapter: Arc<dyn NetDagAdapter>,
        network_id: impl Into<String>,
        protocol_version: u32,
        node_wallet: Arc<pms_wallet::NodeIdentity>,
        shared_broadcast_tx: Option<mpsc::Sender<String>>,
    ) -> Arc<Self> {
        let node_id = node_wallet.encoded_public_key();
        let broadcast_tx = shared_broadcast_tx.unwrap_or_else(|| {
            // Canal dummy (jamais consommé — pas de broadcast worker)
            let (tx, _rx) = mpsc::channel(1);
            tx
        });

        let defaults = pms_config::P2pConfig::default();
        Arc::new(Self {
            adapter,
            peers: DashMap::new(),
            pong_waiters: DashMap::new(),
            node_id,
            seen_invs: parking_lot::Mutex::new(LruCache::new(SEEN_CAPACITY.try_into().unwrap())),
            inflight_fetch: DashMap::new(),
            orphans: DashMap::new(),
            parent_dependency: DashMap::new(),
            network_id: network_id.into(),
            protocol_version,
            node_wallet,
            broadcast_tx,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            expect_closed_loop: std::sync::atomic::AtomicBool::new(false),
            auth_status_cache: parking_lot::Mutex::new(None),
            ledger_mgr: None,
            conn_semaphore: Arc::new(tokio::sync::Semaphore::new(defaults.max_connections)),
            inbound_per_ip: Arc::new(DashMap::new()),
            max_connections_per_ip: defaults.max_connections_per_ip,
            peer_write_timeout_ms: defaults.peer_write_timeout_ms,
            max_connections: defaults.max_connections,
            next_conn_id: std::sync::atomic::AtomicU64::new(0),
            per_peer_queue_cap: defaults.per_peer_queue_cap,
            max_orphans: defaults.max_orphans,
            max_inflight_requests: defaults.max_inflight_requests,
            max_parent_deps: defaults.max_parent_deps,
        })
        // NOTE: pas de spawn_broadcast_worker ici — API-only
    }

    /// Returns a clone of the broadcast channel sender.
    /// Used by per-ledger API-only servers to share the main server's broadcast worker.
    pub fn broadcast_sender(&self) -> mpsc::Sender<String> {
        self.broadcast_tx.clone()
    }

    pub fn adapter_arc(&self) -> Arc<dyn NetDagAdapter> {
        self.adapter.clone()
    }

    pub fn ledger_manager(&self) -> Option<Arc<pms_ledger::LedgerManager>> {
        self.ledger_mgr.clone()
    }

    // ── Multi-ledger P2P helpers ────────────────────────────────────

    /// Returns the adapter for a specific `network_id` (from ledger manager),
    /// falling back to the default adapter if no match or no ledger manager.
    pub(super) fn adapter_for_network(&self, network_id: &str) -> Arc<dyn NetDagAdapter> {
        if let Some(mgr) = &self.ledger_mgr {
            if let Some(l) = mgr.get_by_network_id(network_id) {
                return l.adapter.clone();
            }
        }
        self.adapter.clone()
    }

    /// Returns all adapters (one per ledger). Falls back to just the default
    /// adapter if no ledger manager is configured.
    pub(super) fn all_adapters(&self) -> Vec<Arc<dyn NetDagAdapter>> {
        if let Some(mgr) = &self.ledger_mgr {
            mgr.list_all()
                .into_iter()
                .map(|l| l.adapter.clone())
                .collect()
        } else {
            vec![self.adapter.clone()]
        }
    }

    /// Checks if any ledger has this block.
    pub(super) async fn have_block_any(&self, id: &str) -> bool {
        for a in self.all_adapters() {
            if a.have_block(id).await {
                return true;
            }
        }
        false
    }

    /// Gets a block from any ledger.
    pub(super) async fn get_block_any(&self, id: &str) -> Option<WireBlock> {
        for a in self.all_adapters() {
            if let Ok(Some(wb)) = a.get_block(id).await {
                return Some(wb);
            }
        }
        None
    }

    /// Gets blocks by IDs, searching across all ledgers.
    pub(super) async fn get_blocks_any(&self, ids: &[String]) -> Vec<WireBlock> {
        if self.ledger_mgr.is_none() {
            return self
                .adapter
                .get_blocks_by_ids(ids)
                .await
                .unwrap_or_default();
        }
        let mut result = Vec::new();
        for a in self.all_adapters() {
            if let Ok(blocks) = a.get_blocks_by_ids(ids).await {
                result.extend(blocks);
            }
        }
        result
    }

    /// Aggregates tips from all ledgers.
    pub(super) async fn all_tips(&self, limit: usize) -> Vec<String> {
        if self.ledger_mgr.is_none() {
            return self.adapter.top_tips(limit).await.unwrap_or_default();
        }
        let mut all = Vec::new();
        for a in self.all_adapters() {
            if let Ok(tips) = a.top_tips(limit).await {
                all.extend(tips);
            }
        }
        all
    }

    /// Ajoute un ID de bloc à la file de diffusion.
    /// Il sera groupé avec d'autres IDs pour optimiser le réseau.
    pub async fn enqueue_broadcast(&self, id: String) {
        if let Err(e) = self.broadcast_tx.send(id).await {
            tracing::warn!("enqueue_broadcast: channel send failed: {}", e);
        }
    }

    pub fn node_identity_wallet(&self) -> Arc<pms_wallet::NodeIdentity> {
        self.node_wallet.clone()
    }

    /// Retourne la liste des adresses des pairs P2P connectés
    pub fn get_p2p_peers(&self) -> Vec<String> {
        self.peers.iter().map(|p| p.key().to_string()).collect()
    }

    /// Sous le profil `closed_loop`, tout pair doit prouver une clé de
    /// `allowed_node_keys` avant de recevoir ou demander un bloc (0.35.0 A5b).
    /// Lu sur le ledger de l'adapter du serveur (le main) ; une config
    /// illisible vaut `closed_loop` (fail-closed).
    pub(super) fn p2p_auth_required(&self) -> bool {
        if self.expect_closed_loop.load(std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        let mut cache = self.auth_status_cache.lock();
        if let Some((at, v)) = *cache {
            if at.elapsed() < AUTH_STATUS_TTL {
                return v;
            }
        }
        // Illisible ⇒ exigé (fail-closed).
        let v = self.adapter.closed_loop_status().unwrap_or(true);
        *cache = Some((Instant::now(), v));
        v
    }

    /// Déclare que le TOML attend `closed_loop` : le P2P exige alors la preuve
    /// des pairs dès le démarrage, quel que soit l'état du DAG. À appeler avant
    /// `run` (`bin/main.rs`).
    pub fn expect_closed_loop(&self, expected: bool) {
        self.expect_closed_loop
            .store(expected, std::sync::atomic::Ordering::Relaxed);
    }

    /// `node_key` figure-t-elle dans `allowed_node_keys` (casse ignorée) ?
    pub(super) fn node_key_allowed(&self, node_key: &str) -> bool {
        let k = node_key.trim().to_ascii_lowercase();
        self.allowed_node_keys.iter().any(|a| *a == k)
    }

    /// La liste blanche refuse-t-elle `addr` (`strict_whitelist` activé et
    /// IP hors `allowed_peer_ips`) ? Seule règle, partagée par l'admission
    /// entrante (TCP et TLS) et `dial` (0.38.0 B7e).
    pub(super) fn whitelist_refuses(&self, addr: &SocketAddr) -> bool {
        self.strict_whitelist && !self.is_peer_allowed(addr)
    }

    pub(super) fn is_peer_allowed(&self, addr: &SocketAddr) -> bool {
        if self.allowed_peer_ips.is_empty() {
            return true;
        }
        let ip_str = addr.ip().to_string();
        self.allowed_peer_ips
            .iter()
            .any(|allowed| allowed == &ip_str || allowed == "*")
    }
}

/// Durée de validité de la lecture du statut `closed_loop` côté P2P : un
/// passage en boucle fermée s'applique aux pairs au plus 1 s plus tard.
const AUTH_STATUS_TTL: std::time::Duration = std::time::Duration::from_secs(1);

/// Clés de nœud normalisées (minuscules, sans espaces, vides retirées).
fn normalize_node_keys(keys: &[String]) -> Vec<String> {
    keys.iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect()
}

/// Message que signe un nœud pour prouver détenir la clé `node_id` qu'il
/// annonce (`NetMsg::HelloAuth`, 0.35.0 A5b). Lie le réseau, le défi (`nonce`
/// du `Hello` envoyé par le VÉRIFIEUR, frais à chaque connexion), la clé
/// prouvée ET le vérifieur : une preuve ne se rejoue ni sur une autre
/// connexion, ni sur un autre réseau, ni auprès d'un autre nœud.
///
/// # Examples
///
/// ```
/// use pms_server::server::p2p_auth_message;
/// let a = p2p_auth_message("pms-testnet-v1", 7, "04ab", "04cd");
/// assert_ne!(a, p2p_auth_message("pms-testnet-v1", 8, "04ab", "04cd"), "the challenge is bound");
/// assert_ne!(a, p2p_auth_message("pms-testnet-v1", 7, "04ab", "04ef"), "the verifier is bound");
/// assert_eq!(a.len(), 64);
/// ```
pub fn p2p_auth_message(
    network_id: &str,
    challenge_nonce: u64,
    prover_id: &str,
    verifier_id: &str,
) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"PMS_P2P_AUTH_v1|");
    h.update(network_id.as_bytes());
    h.update(b"|");
    h.update(challenge_nonce.to_le_bytes());
    h.update(b"|");
    h.update(prover_id.trim().to_ascii_lowercase().as_bytes());
    h.update(b"|");
    h.update(verifier_id.trim().to_ascii_lowercase().as_bytes());
    hex::encode(h.finalize())
}
