use axum::Router;
use pms_config::{ServerConfig, TreasuryWallets, load_config};
use pms_core::ConcurrentDag;
use pms_interface::NetDagAdapter;
use pms_server::api::{AppState, build_api_router};
use pms_server::stats::Stats;
use pms_server::{Server, resolve_admin_token};
use pms_storage::DagStorage;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_types::Block;
use pms_wallet::{SignerBackend, Wallet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Helper : crée un Router complet mais utilisé en mémoire seulement.
///
/// Le token admin est dérivé de la config (env `PMS_ADMIN_TOKEN_DEV`) et la
/// liste IP est vide (toutes IP autorisées).
pub async fn make_test_app() -> anyhow::Result<axum::Router> {
    let settings = load_config()?;
    let admin_token = settings
        .auth
        .admin_api_token
        .as_deref()
        .and_then(resolve_admin_token);
    build_test_router(admin_token, vec![]).await
}

/// Variante exposant l'**allowlist IP** ET le token admin de façon explicite,
/// pour exercer la branche allowlist du middleware `require_local_or_admin`
/// (cf. `crates/pms-server/tests/ip_allowlist.rs`).
///
/// - `admin_token` : `Some(t)` → le token attendu par le middleware ; `None` →
///   aucun token configuré (toute requête tokenisée échoue).
/// - `allowed_cidrs` : CIDR/IP autorisés (ex: `["10.0.0.0/8"]`). Vide = tout permis.
///   Une entrée non parsable fait échouer la construction (fail-loud en test).
pub async fn make_test_app_with_ip_allowlist(
    admin_token: Option<String>,
    allowed_cidrs: &[&str],
) -> anyhow::Result<axum::Router> {
    let mut nets = Vec::with_capacity(allowed_cidrs.len());
    for c in allowed_cidrs {
        nets.push(
            c.parse::<ipnetwork::IpNetwork>()
                .map_err(|e| anyhow::anyhow!("invalid CIDR {c:?}: {e}"))?,
        );
    }
    build_test_router(admin_token, nets).await
}

/// Construit le router complet à partir d'un `AppState` (token admin + allowlist).
async fn build_test_router(
    admin_token: Option<String>,
    allowed_networks: Vec<ipnetwork::IpNetwork>,
) -> anyhow::Result<axum::Router> {
    let (state, _store, _meta, settings) = build_app_state(admin_token, allowed_networks).await?;
    Ok(build_api_router(state, &settings))
}

/// Router complet **+ le store**, pour les tests qui doivent muter la config
/// runtime et observer l'effet sur le routeur en vol.
///
/// Cas d'usage : `restricted_mode` (protocole 2.10). Le layer
/// `reject_when_restricted` relit la config à CHAQUE requête, et
/// `set_runtime_config` est write-through — un `apply_config_update` prend donc
/// effet immédiatement, sans attendre le TTL du cache. Le test peut ainsi
/// exercer le MÊME routeur avant et après la bascule, ce qui prouve que c'est
/// bien la config qui décide et non deux constructions différentes.
/// `admin_token` : `Some(t)` équipe le routeur d'un token opérateur, nécessaire
/// pour atteindre un handler `/admin/*` (ex. le bridge) et vérifier qu'il refuse
/// **malgré** une autorisation valide.
pub async fn make_test_app_with_store(
    admin_token: Option<String>,
) -> anyhow::Result<(axum::Router, Arc<RocksStore>)> {
    let (state, store, _meta, settings) = build_app_state(admin_token, vec![]).await?;
    Ok((build_api_router(state, &settings), store))
}

/// Expose un `AppState` complet (+ store + meta) pour tester des handlers
/// DIRECTEMENT via `State(state)` sans passer par le router HTTP. Évite que
/// chaque test de handler ré-écrive le literal `AppState` à 30 champs (cf.
/// CLAUDE.md « AppState field additions — audit de tous les call sites »).
pub async fn make_test_state() -> anyhow::Result<(AppState, Arc<RocksStore>, pms_wire::WireMeta)> {
    let (state, store, meta, _settings) = build_app_state(None, vec![]).await?;
    Ok((state, store, meta))
}

/// Cœur partagé : construit le `AppState` (store/DAG/serveur) avec un token admin
/// et une allowlist IP donnés. Retourne aussi le store, la meta réseau et les
/// settings pour les appelants qui en ont besoin. Toute la plomberie vit ici
/// pour ne PAS être dupliquée entre les helpers publics.
async fn build_app_state(
    admin_token: Option<String>,
    allowed_networks: Vec<ipnetwork::IpNetwork>,
) -> anyhow::Result<(
    AppState,
    Arc<RocksStore>,
    pms_wire::WireMeta,
    pms_config::Settings,
)> {
    let settings = load_config()?;
    let meta = pms_wire::WireMeta::from(&settings);

    // 1) RocksStore temporaire
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("rocks-security");
    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            settings.rocks.tip_limit as usize,
            &settings.rocks.prefix,
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );
    store.ensure_schema().await?;
    store.bootstrap_once_for_production()?;

    // 2) Genesis si DB vide
    if store.all_block_ids().await?.is_empty() {
        let g = Block::genesis(pms_utils::compute_block_id);
        let meta = pms_wire::WireMeta::from(&settings);
        store.persist_genesis(&g, &meta).await?;
    }

    // 3) DAG
    let dag_loaded = ConcurrentDag::bootstrap_from_store(&*store).await?;
    let dag = Arc::new(dag_loaded);

    // 4) Adapter
    let adapter: Arc<dyn NetDagAdapter> =
        pms_core::CoreAdapter::new(dag.clone(), store.clone(), 0, None);

    // 5) Wallet de node pour les tests (en mémoire, pas de fichier)
    let node_wallet =
        Wallet::from_seed(&[1u8; 32], None).expect("wallet de test ne doit pas échouer");
    let node_identity = Arc::new(pms_wallet::NodeIdentity::software(node_wallet)?);

    // 6) Serveur
    let srv = Server::new(
        adapter,
        &settings.network.network_id,
        settings.network.protocol_version,
        node_identity.clone(),
        &settings.p2p,
        None, // no multi-ledger in tests
    );

    // 7) ServerConfig minimal (ports pas utilisés ici)
    let cfg = Arc::new(ServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        api_addr: "127.0.0.1:0".into(),
        tls: settings.tls.clone(),
        api_tls_enabled: false,
        network: settings.network.clone(),
        auth: settings.auth.clone(),
    });

    let ready = Arc::new(AtomicBool::new(true));
    let stats = Arc::new(Stats::new());

    // 8) Token admin + allowlist : fournis par l'appelant (cf. helpers publics).
    //    On clone le store avant qu'il ne soit déplacé dans AppState (pour le retour).
    let store_for_return = store.clone();

    // 9) AppState
    let state = AppState {
        srv,
        _cfg: cfg,
        _ready: ready,
        stats,
        contract_store: store.clone(),
        compliance_lock: Arc::new(tokio::sync::Mutex::new(())),
        coord_shard_wallets: std::sync::Arc::new(Vec::new()),
        coord_shard_round_robin: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        store,
        admin_token,
        node_wallet: node_identity,
        settings: Arc::new(settings.clone()),
        allowed_networks,
        treasury_wallets: TreasuryWallets::empty(),
        node_registry: pms_server::node_registry::create_registry(),
        fee_pool: pms_server::fee_pool::create_fee_pool(),
        fee_pool_registry: Arc::new(pms_server::fee_pool::FeePoolRegistry::new()),
        api_key_store: pms_server::api_keys::create_api_key_store(None).unwrap(),
        ledger_mgr: None,
        ledger_id: "main".into(),
        effective_fees: Arc::new(pms_server::api_fn::tx_helpers::resolve_effective_fees(
            &settings.fees,
            None,
        )),
        activity_cache: Arc::new(pms_server::api_fn::activity::ActivityCache::new(1_000, 30)),
        tps_tracker: Arc::new(pms_economics::dynamic_fee::TpsTracker::new(60)),
        contract_event_bus: None,
        read_only: Arc::new(pms_server::read_only::ReadOnlyMode::new()),
        webhook_store: pms_server::api_fn::webhooks::WebhookStore::new(),
        emission_gate: Arc::new(pms_server::emission::EmissionGate::load(&store_for_return)),
        authority_requests: Default::default(),
    };

    Ok((state, store_for_return, meta, settings))
}

pub struct TestCtx {
    pub app: Router,
    pub store: Arc<RocksStore>,
    pub settings: pms_config::Settings,
    pub srv: Arc<Server>,
    pub node_wallet: Arc<Wallet>,
}

/// Version test de make_test_app qui expose les dépendances.
pub async fn make_test_ctx() -> anyhow::Result<TestCtx> {
    // 0) charge config (tip_limit, hrp, etc.)
    let settings = load_config()?; // ✅ un seul load

    // 1) RocksStore temporaire
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("rocks-fees");
    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            settings.rocks.tip_limit as usize,
            &settings.rocks.prefix,
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );
    store.ensure_schema().await?;
    store.bootstrap_once_for_production()?;

    // 2) Genesis si DB vide
    if store.all_block_ids().await?.is_empty() {
        let g = Block::genesis(pms_utils::compute_block_id);
        let meta = pms_wire::WireMeta::from(&settings);
        store.persist_genesis(&g, &meta).await?;
    }

    // 3) DAG
    let dag_loaded = ConcurrentDag::bootstrap_from_store(&*store).await?;
    let dag = Arc::new(dag_loaded);

    // 4) Adapter
    let adapter: Arc<dyn NetDagAdapter> =
        pms_core::CoreAdapter::new(dag.clone(), store.clone(), 0, None);

    // 5) Wallet node (en mémoire)
    let node_wallet = Arc::new(Wallet::from_seed(&[7u8; 32], None).unwrap());
    let node_identity = Arc::new(pms_wallet::NodeIdentity::software((*node_wallet).clone())?);
    // 6) Serveur
    let srv = Server::new(
        adapter,
        &settings.network.network_id,
        settings.network.protocol_version,
        node_identity.clone(),
        &settings.p2p,
        None,
    );

    // 7) ServerConfig minimal
    let cfg = Arc::new(ServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        api_addr: "127.0.0.1:0".into(),
        tls: settings.tls.clone(),
        api_tls_enabled: false,
        network: settings.network.clone(),
        auth: settings.auth.clone(),
    });

    let ready = Arc::new(AtomicBool::new(true));
    let stats = Arc::new(Stats::new());

    // 8) Token admin
    let admin_token = settings
        .auth
        .admin_api_token
        .as_deref()
        .and_then(resolve_admin_token);

    // 9) AppState
    let state = AppState {
        srv: srv.clone(),
        _cfg: cfg,
        _ready: ready,
        stats,
        store: store.clone(),
        admin_token,
        node_wallet: node_identity.clone(), // ✅ pour wallet_send_tx
        settings: Arc::new(settings.clone()),
        allowed_networks: vec![], // Tests: allow all IPs
        treasury_wallets: TreasuryWallets::empty(),
        node_registry: pms_server::node_registry::create_registry(),
        fee_pool: pms_server::fee_pool::create_fee_pool(),
        fee_pool_registry: Arc::new(pms_server::fee_pool::FeePoolRegistry::new()),
        api_key_store: pms_server::api_keys::create_api_key_store(None).unwrap(),
        ledger_mgr: None,
        ledger_id: "main".into(),
        effective_fees: Arc::new(pms_server::api_fn::tx_helpers::resolve_effective_fees(
            &settings.fees,
            None,
        )),
        activity_cache: Arc::new(pms_server::api_fn::activity::ActivityCache::new(1_000, 30)),
        tps_tracker: Arc::new(pms_economics::dynamic_fee::TpsTracker::new(60)),
        contract_event_bus: None,
        contract_store: store.clone(),
        compliance_lock: Arc::new(tokio::sync::Mutex::new(())),
        coord_shard_wallets: std::sync::Arc::new(Vec::new()),
        coord_shard_round_robin: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        read_only: std::sync::Arc::new(pms_server::read_only::ReadOnlyMode::new()),
        webhook_store: pms_server::api_fn::webhooks::WebhookStore::new(),
        emission_gate: Arc::new(pms_server::emission::EmissionGate::load(&store)),
        authority_requests: Default::default(),
    };

    // 10) Router
    let app = build_api_router(state, &settings);

    Ok(TestCtx {
        app,
        store,
        settings,
        srv,
        node_wallet,
    })
}

/// Version of make_test_ctx that allows configuring admin wallet addresses and signers.
/// This is needed for fee-related tests where admin addresses must be pre-configured.
/// Coordinator fee-output sharding is disabled (delegates to the sharded variant
/// with `coord_shard_count = 0`).
pub async fn make_test_ctx_with_admin(
    admin_wallet_addresses: Vec<String>,
    admin_signer_pubkeys: Vec<String>,
) -> anyhow::Result<TestCtx> {
    make_test_ctx_with_admin_sharded(admin_wallet_addresses, admin_signer_pubkeys, 0).await
}

/// Like [`make_test_ctx_with_admin`] but also configures the coordinator
/// fee-output shard count. When `coord_shard_count > 0`, the same number of
/// coordinator shard wallets is derived from `node_wallet` (exactly like
/// production `serve.rs`), so tests can exercise the sharded fee-recipient path
/// where `prepare_tx` sends the fee output to a shard address.
pub async fn make_test_ctx_with_admin_sharded(
    admin_wallet_addresses: Vec<String>,
    admin_signer_pubkeys: Vec<String>,
    coord_shard_count: u32,
) -> anyhow::Result<TestCtx> {
    build_admin_ctx(admin_wallet_addresses, admin_signer_pubkeys, coord_shard_count, |_, _| {}).await
}

/// Comme [`make_test_ctx_with_admin`], avec `tweak` appliqué aux `Settings`
/// de l'API, la clé du nœud (seed `[7; 32]`) en main (0.38.0 B7f). Ex. :
/// déclarer le nœud Coordinator (`validation.coordinator_public_key`, requis
/// par la création de token), relever le limiteur HTTP pour un test de
/// propriétés. La policy du consensus reste celle de la config chargée.
pub async fn make_test_ctx_with_settings(
    admin_signer_pubkeys: Vec<String>,
    tweak: impl FnOnce(&mut pms_config::Settings, &Wallet),
) -> anyhow::Result<TestCtx> {
    build_admin_ctx(vec![], admin_signer_pubkeys, 0, tweak).await
}

async fn build_admin_ctx(
    admin_wallet_addresses: Vec<String>,
    admin_signer_pubkeys: Vec<String>,
    coord_shard_count: u32,
    tweak: impl FnOnce(&mut pms_config::Settings, &Wallet),
) -> anyhow::Result<TestCtx> {
    // 0) charge config (tip_limit, hrp, etc.)
    let mut settings = load_config()?;

    // Override admin wallet addresses and signer pubkeys
    settings.admin.wallet_addresses = admin_wallet_addresses;
    settings.admin.signer_pubkeys = admin_signer_pubkeys;
    // Coordinator fee-output sharding (0 = disabled → legacy admin/treasury chain).
    settings.fees.coord_shard_count = coord_shard_count;

    // 1) RocksStore temporaire
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("rocks-fees-admin");
    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            settings.rocks.tip_limit as usize,
            &settings.rocks.prefix,
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );
    store.ensure_schema().await?;
    store.bootstrap_once_for_production()?;

    // 2) Genesis si DB vide
    if store.all_block_ids().await?.is_empty() {
        let g = Block::genesis(pms_utils::compute_block_id);
        let meta = pms_wire::WireMeta::from(&settings);
        store.persist_genesis(&g, &meta).await?;
    }

    // 3) DAG
    let dag_loaded = ConcurrentDag::bootstrap_from_store(&*store).await?;
    let dag = Arc::new(dag_loaded);

    // 4) Adapter
    let adapter: Arc<dyn NetDagAdapter> =
        pms_core::CoreAdapter::new(dag.clone(), store.clone(), 0, None);

    // 5) Wallet node (en mémoire) - use same seed as make_test_ctx
    let node_wallet = Arc::new(Wallet::from_seed(&[7u8; 32], None).unwrap());
    tweak(&mut settings, &node_wallet);
    let node_identity = Arc::new(pms_wallet::NodeIdentity::software((*node_wallet).clone())?);

    // Coordinator shard wallets from the node secrets, exactly like
    // production (`serve.rs`); empty when `[fees].coord_shard_count = 0`.
    let coord_shard_wallets: Vec<Wallet> =
        node_identity.coord_shards(settings.fees.coord_shard_count)?;

    // 6) Serveur
    let srv = Server::new(
        adapter,
        &settings.network.network_id,
        settings.network.protocol_version,
        node_identity.clone(),
        &settings.p2p,
        None,
    );

    // 7) ServerConfig minimal
    let cfg = Arc::new(ServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        api_addr: "127.0.0.1:0".into(),
        tls: settings.tls.clone(),
        api_tls_enabled: false,
        network: settings.network.clone(),
        auth: settings.auth.clone(),
    });

    let ready = Arc::new(AtomicBool::new(true));
    let stats = Arc::new(Stats::new());

    // 8) Token admin
    let admin_token = settings
        .auth
        .admin_api_token
        .as_deref()
        .and_then(resolve_admin_token);

    // 9) AppState
    let state = AppState {
        srv: srv.clone(),
        _cfg: cfg,
        _ready: ready,
        stats,
        store: store.clone(),
        admin_token,
        node_wallet: node_identity.clone(),
        settings: Arc::new(settings.clone()),
        allowed_networks: vec![], // Tests: allow all IPs
        treasury_wallets: TreasuryWallets::empty(),
        node_registry: pms_server::node_registry::create_registry(),
        fee_pool: pms_server::fee_pool::create_fee_pool(),
        fee_pool_registry: Arc::new(pms_server::fee_pool::FeePoolRegistry::new()),
        api_key_store: pms_server::api_keys::create_api_key_store(None).unwrap(),
        ledger_mgr: None,
        ledger_id: "main".into(),
        effective_fees: Arc::new(pms_server::api_fn::tx_helpers::resolve_effective_fees(
            &settings.fees,
            None,
        )),
        activity_cache: Arc::new(pms_server::api_fn::activity::ActivityCache::new(1_000, 30)),
        tps_tracker: Arc::new(pms_economics::dynamic_fee::TpsTracker::new(60)),
        contract_event_bus: None,
        contract_store: store.clone(),
        compliance_lock: Arc::new(tokio::sync::Mutex::new(())),
        coord_shard_wallets: std::sync::Arc::new(coord_shard_wallets),
        coord_shard_round_robin: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        read_only: std::sync::Arc::new(pms_server::read_only::ReadOnlyMode::new()),
        webhook_store: pms_server::api_fn::webhooks::WebhookStore::new(),
        emission_gate: Arc::new(pms_server::emission::EmissionGate::load(&store)),
        authority_requests: Default::default(),
    };

    // 10) Router
    let app = build_api_router(state, &settings);

    Ok(TestCtx {
        app,
        store,
        settings,
        srv,
        node_wallet,
    })
}
