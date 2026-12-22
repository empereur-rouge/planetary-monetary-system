use anyhow::Result;
use pms_config::LedgerDef;
use pms_ledger::LedgerManager;
use pms_storage::DagStorage;
use tempfile::tempdir;

/// Helper: crée un Settings minimal pointant vers un tempdir.
fn test_settings(db_path: &str) -> pms_config::Settings {
    pms_config::Settings {
        rocks: pms_config::Rocks {
            path: db_path.to_string(),
            prefix: "test".into(),
            tip_limit: 100,
            max_dag_blocks: 0,
            max_spent_outpoints: 0,
            max_utxos: 0,
            checkpoint_interval_secs: None,
            write_buffer_size_mb: 128,
            max_write_buffer_number: 3,
            block_cache_size_mb: 512,
            db_write_buffer_size_mb: 512,
            max_open_files: 512,
            max_total_wal_size_mb: 1024,
            auto_reindex_activity_items: false,
        },
        network: pms_config::Network {
            mode: pms_config::NetworkMode::Dev,
            network_id: "pms-test".into(),
            protocol_version: 1,
            symbol: None,
        },
        address: pms_config::Address { hrp: "8e".into() },
        admin: pms_config::Admin {
            wallet_addresses: vec![],
            signer_pubkeys: vec![],
            treasury_wallets_file: None,
        },
        client: None,
        tls: None,
        limits: pms_config::Limits {
            max_body_bytes: 1_000_000,
            request_timeout_ms: 5000,
            rate_limit_rps: 100,
            burst: 100,
            // None = héritent de la limite per-IP (ajoutés au durcissement rate-limit
            // per-clé ; ce littéral de test était resté non-compilant depuis).
            api_key_rate_rps: None,
            api_key_burst: None,
        },
        auth: pms_config::Auth {
            require_signed_submit: false,
            admin_api_token: None,
            allowed_ips: vec![],
            api_keys_file: None,
        },
        secrets: pms_config::SecretSettings {
            node_identity_key_path: ".".into(),
            node_identity_key_encrypted_path: None,
            node_secrets_encrypted_path: None,
            pkcs11: None,
            strict_key_permissions: false,
            admin_wallet_file: None,
        },
        validation: pms_config::ValidationSettings {
            min_pow_leading_zero_bits: 0,
            max_payload_bytes: 100_000,
            min_parents_after_boot: 0,
            max_parents: 8,
            require_unique_parents: false,
            forbid_self_parent: false,
            max_inputs: 10,
            max_outputs: 10,
            max_tx_bytes: 100_000,
            max_fee_per_tx: 1000,
            enforce_parent_existence: false,
            enforce_fee_recipient: false,
            allowed_fee_addresses: vec![],
            coordinator_public_key: None,
            coordinator_x25519_public_key: None,
            coordinator_tx_only: false,
            enforce_single_writer: false,
        },
        fees: pms_config::FeesSettings {
            epsilon: "0.0".into(),
            ratio: "0.0".into(),
            base_fee: "0.0".into(),
            mode: pms_config::FeePickMode::Uniform,
            seed: None,
            platform_address: None,
            platform_address_signature: None,
            platform_fee_ratio: "0.0".into(),
            fee_tiers: vec![],
            treasury_fee_percent: 35,
            coordinator_fee_percent: 65,
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: vec![],
            block_reward: "0.0".into(),
            annual_inflation_percent: 0.0,
            treasury_reward_percent: 0,
            creator_reward_percent: 0,
            burn_percent: 0,
            treasury_addresses: vec![],
            distribution_interval_sec: 600,
            sponsor_settle_interval_sec: 0,
            daily_inflation_enabled: false,
            daily_inflation_interval_sec: 86400,
            annual_ceiling_percent: 10.0,
            annual_floor_percent: 0.0,
            emission_epoch_duration_sec: 86400,
            coord_shard_count: 0,
            burn_rate_bps: 0,
            contract_deployment_fee: None,
            storage_fee_per_kb: None,
            dynamic_fee_enabled: false,
            target_tps: 100,
            max_fee_multiplier: 5.0,
            cross_ledger_fee_multiplier: 2.0,
            ledger_annual_fee_pms: None,
        },
        // Tous les champs de HealthSettings ont un default serde — un objet
        // vide produit la config permissive par défaut.
        health: serde_json::from_value(serde_json::json!({})).expect("default HealthSettings"),
        reserves: Default::default(),
        launch: Default::default(),
        features: Default::default(),
        p2p: pms_config::P2pConfig {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            max_connections: 256,
            per_peer_queue_cap: 2_000,
            max_orphans: 2_000,
            max_inflight_requests: 10_000,
            max_parent_deps: 5_000,
            max_peer_retries: 20,
            ..pms_config::P2pConfig::default()
        },
        ledgers: vec![
            LedgerDef {
                id: "main".into(),
                network_id: "pms-main".into(),
                prefix: "main".into(),
                protocol_version: 1,
                tip_limit: Some(100),
                fees: None,
                validation: None,
                owner_pubkey: None,
                owner_x25519_pubkey: None,
                symbol: None,
            },
            LedgerDef {
                id: "nft".into(),
                network_id: "pms-nft".into(),
                prefix: "nft".into(),
                protocol_version: 1,
                tip_limit: Some(50),
                fees: None,
                validation: None,
                owner_pubkey: None,
                owner_x25519_pubkey: None,
                symbol: None,
            },
        ],
    }
}

/// Bootstrap 2 ledgers, verify they each have their own DAG, store, UTXOs.
#[tokio::test]
async fn bootstrap_two_ledgers_isolated() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("multi-ledger-test");
    std::fs::create_dir_all(&db_path)?;

    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;

    // Both ledgers created
    assert_eq!(mgr.len(), 2);
    assert!(mgr.get("main").is_some());
    assert!(mgr.get("nft").is_some());

    let main = mgr.get("main").unwrap();
    let nft = mgr.get("nft").unwrap();

    // Each has exactly 1 block (genesis)
    assert_eq!(main.dag.len(), 1, "main ledger should have genesis");
    assert_eq!(nft.dag.len(), 1, "nft ledger should have genesis");

    // Store block IDs are independent
    let main_ids = main.store.all_block_ids().await?;
    let nft_ids = nft.store.all_block_ids().await?;
    assert_eq!(main_ids.len(), 1);
    assert_eq!(nft_ids.len(), 1);

    // Genesis IDs should be identical (same algorithm, same params)
    assert_eq!(main_ids[0], nft_ids[0], "genesis IDs should match");

    // Adapters are distinct
    let main_tips = main.adapter.top_tips(10).await?;
    let nft_tips = nft.adapter.top_tips(10).await?;
    assert_eq!(main_tips.len(), 1);
    assert_eq!(nft_tips.len(), 1);

    Ok(())
}

/// Lookup by network_id works.
#[tokio::test]
async fn lookup_by_network_id() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("network-id-test");
    std::fs::create_dir_all(&db_path)?;

    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;

    let found = mgr.get_by_network_id("pms-nft");
    assert!(found.is_some());
    assert_eq!(found.unwrap().id, "nft");

    let not_found = mgr.get_by_network_id("unknown");
    assert!(not_found.is_none());

    Ok(())
}

/// Default ledger falls back correctly.
#[tokio::test]
async fn default_ledger_is_main() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("default-ledger-test");
    std::fs::create_dir_all(&db_path)?;

    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;

    let default = mgr.default_ledger();
    assert!(default.is_some());
    assert_eq!(default.unwrap().id, "main");

    Ok(())
}

/// Dynamic ledger creation at runtime.
#[tokio::test]
async fn add_ledger_dynamically() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("dynamic-ledger-test");
    std::fs::create_dir_all(&db_path)?;

    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;
    assert_eq!(mgr.len(), 2);

    // Dynamically add a third ledger
    let new_def = LedgerDef {
        id: "sidechain".into(),
        network_id: "pms-side".into(),
        prefix: "side".into(),
        protocol_version: 1,
        tip_limit: Some(32),
        fees: None,
        validation: None,
        owner_pubkey: None,
        owner_x25519_pubkey: None,
        symbol: None,
    };

    let instance = mgr.add_ledger(new_def).await?;
    assert_eq!(instance.id, "sidechain");
    assert_eq!(instance.dag.len(), 1, "new ledger should have genesis");
    assert_eq!(mgr.len(), 3);

    // Should be findable by ID and network_id
    assert!(mgr.get("sidechain").is_some());
    assert!(mgr.get_by_network_id("pms-side").is_some());

    // Duplicate should fail
    let dup = mgr
        .add_ledger(LedgerDef {
            id: "sidechain".into(),
            network_id: "pms-side2".into(),
            prefix: "side2".into(),
            protocol_version: 1,
            tip_limit: None,
            fees: None,
            validation: None,
            owner_pubkey: None,
            owner_x25519_pubkey: None,
            symbol: None,
        })
        .await;
    assert!(dup.is_err(), "duplicate ledger id should be rejected");

    Ok(())
}

/// list_ids and list_all return all ledgers.
#[tokio::test]
async fn list_operations() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("list-ops-test");
    std::fs::create_dir_all(&db_path)?;

    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;

    let ids = mgr.list_ids();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"main".to_string()));
    assert!(ids.contains(&"nft".to_string()));

    let all = mgr.list_all();
    assert_eq!(all.len(), 2);

    assert!(!mgr.is_empty());

    Ok(())
}

/// `[rocks] checkpoint_interval_secs` atteint le store de chaque ledger —
/// au démarrage ET pour un ledger ajouté ensuite (0.35.0 A7). Avant, la clé
/// n'était lue nulle part : `LedgerInstance::bootstrap` passait `None`, et
/// l'engine faisait un checkpoint toutes les 24 h quel que soit le TOML
/// (`config.{mainnet,testnet}.toml` déclarent 3600).
#[tokio::test]
async fn checkpoint_interval_from_settings_reaches_every_store() -> Result<()> {
    use std::time::Duration;

    // Valeur déclarée : 1 h.
    let dir = tempdir()?;
    let db_path = dir.path().join("checkpoint-interval-set");
    std::fs::create_dir_all(&db_path)?;
    let mut settings = test_settings(db_path.to_str().unwrap());
    settings.rocks.checkpoint_interval_secs = Some(3600);
    let mgr = LedgerManager::bootstrap(&settings).await?;
    let added = mgr
        .add_ledger(LedgerDef {
            id: "later".into(),
            network_id: "pms-later".into(),
            prefix: "later".into(),
            protocol_version: 1,
            tip_limit: None,
            fees: None,
            validation: None,
            owner_pubkey: None,
            owner_x25519_pubkey: None,
            symbol: None,
        })
        .await?;
    for id in ["main", "nft"] {
        let got = mgr.get(id).expect(id).store.checkpoint_interval;
        println!("[checkpoint] declared 3600 s -> ledger {id}: {got:?}");
        assert_eq!(got, Duration::from_secs(3600), "ledger {id}");
    }
    println!("[checkpoint] declared 3600 s -> ledger later (added): {:?}", added.store.checkpoint_interval);
    assert_eq!(added.store.checkpoint_interval, Duration::from_secs(3600));

    // Clé absente : 24 h (valeur golden, indépendante de la constante).
    let dir2 = tempdir()?;
    let db_path2 = dir2.path().join("checkpoint-interval-unset");
    std::fs::create_dir_all(&db_path2)?;
    let mgr2 = LedgerManager::bootstrap(&test_settings(db_path2.to_str().unwrap())).await?;
    let got = mgr2.get("main").expect("main").store.checkpoint_interval;
    println!("[checkpoint] key absent -> ledger main: {got:?}");
    assert_eq!(got, Duration::from_secs(86_400));
    Ok(())
}

/// 0.38.0 B7c (F2) — a ledger whose freezes cannot be read does NOT start.
/// Before, `load_frozen_cache` failing only logged a warning: the node ran with
/// an empty (or partial) set of freezes, and every frozen address could move
/// funds. A key that is not UTF-8 in `compliance_frozen` makes the load fail.
#[tokio::test]
async fn a_ledger_with_unreadable_freezes_refuses_to_start() -> Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join("frozen-cache-test");
    std::fs::create_dir_all(&db_path)?;
    let settings = test_settings(db_path.to_str().unwrap());
    let mgr = LedgerManager::bootstrap(&settings).await?;
    let main = mgr.get("main").unwrap();
    main.store
        .db
        .put_cf(&main.store.cf("compliance_frozen"), [0xff, 0xfe, 0x00], b"{}")?;
    println!("corrupted compliance_frozen of 'main'");
    // The ledger booted again on the same shared database (the path of every
    // restart): reopening the directory itself is locked by this process.
    let reopened = pms_ledger::LedgerInstance::bootstrap(
        main.store.db.clone(),
        main.def.clone(),
        settings.rocks.tip_limit,
        settings.rocks.max_dag_blocks,
        settings.rocks.max_spent_outpoints,
        settings.rocks.max_utxos,
        None,
    )
    .await;
    let msg = match &reopened {
        Ok(_) => "started".to_string(),
        Err(e) => format!("{e:#}"),
    };
    println!("bootstrap with unreadable freezes → {msg}");
    assert!(reopened.is_err(), "must refuse to start");
    assert!(msg.contains("refusing to start without its freezes"), "{msg}");
    Ok(())
}
