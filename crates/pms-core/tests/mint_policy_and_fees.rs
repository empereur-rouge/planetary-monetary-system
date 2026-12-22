// crates/pms-core/tests/mint_policy_and_fees.rs

use std::sync::Arc;

use rust_decimal::Decimal;
use tempfile::tempdir;

use pms_config::{
    Address, Admin, Auth, FeePickMode, FeesSettings, HealthSettings, Limits, Network, NetworkMode,
    P2pConfig, Rocks, SecretSettings, Settings, ValidationSettings, load_config,
};
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::{WireBlock, WireMeta};

use pms_core::{
    ConcurrentDag, CoreAdapter, ValidatePolicy, tx_amounts_valid, validate_mint_policy,
};
use pms_errors::ValidationError;
use pms_interface::NetDagAdapter;
use pms_storage::{DagStorage, PutResult};
use pms_testkit::forge_signed_wire_block_for_test;
use pms_types::{Block, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput, Unlock};
use pms_utils::compute_block_id;

/// Ce test vérifie la chaîne complète "policy Mint + signature":
/// - un bloc Mint signé par un admin est accepté,
/// - le même bloc signé par un wallet non admin est rejeté par la policy.
#[tokio::test]
async fn mint_policy_enforced_on_admin_vs_non_admin() -> anyhow::Result<()> {
    // 1) DB éphémère
    let dir = tempdir()?;
    let db_path = dir.path().join("rocks-mint-policy");

    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            256,
            "pms:test:mint",
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );

    // 2) Load config and create genesis
    let settings = load_config()?;
    let meta = WireMeta::from(&settings);

    let genesis = Block::genesis(compute_block_id);
    let dag = Arc::new(ConcurrentDag::new_with_genesis(genesis.clone()));

    let adapter: Arc<dyn NetDagAdapter> = CoreAdapter::new(dag.clone(), store.clone(), 0, None);

    // 3) Wallet ADMIN
    let admin_wallet = Wallet::from_seed(&[7u8; 32], None)
        .expect("Wallet admin from_seed ne doit pas fail en test");

    unsafe {
        std::env::set_var("PMS_TEST_ADMIN_PUBKEY", admin_wallet.encoded_public_key());
    }

    let settings2 = load_config()?;
    let meta2 = WireMeta::from(&settings2);

    // 4) Prépare un payload Mint simple
    let outputs = vec![TxOutput::new(
        "dummy-address-for-test".to_string(),
        "10".to_string(),
        None,
    )];
    let mint_payload = PayloadEnvelope::Plain(PlainPayload::Mint { outputs, claim: None });

    // Parents = genesis
    let parents = vec![genesis.id.clone()];

    // 5) Bloc Mint signé par l'ADMIN → doit passer
    let wb_admin: WireBlock = forge_signed_wire_block_for_test(
        parents.clone(),
        &meta2,
        &admin_wallet,
        1,
        Some(mint_payload.clone()),
    );

    let res_admin = adapter.persist_block(&wb_admin).await?;
    assert!(
        matches!(res_admin, PutResult::Inserted | PutResult::AlreadyExists),
        "bloc Mint signé par un admin devrait être accepté, obtenu: {res_admin:?}"
    );

    // 6) Bloc Mint signé par un wallet NON ADMIN → doit être rejeté
    let non_admin_wallet = Wallet::from_seed(&[8u8; 32], None).expect("Wallet non-admin from_seed");

    let wb_non_admin: WireBlock =
        forge_signed_wire_block_for_test(parents, &meta2, &non_admin_wallet, 2, Some(mint_payload));

    let res_non_admin = adapter.persist_block(&wb_non_admin).await?;
    match res_non_admin {
        PutResult::Rejected(reason) => {
            assert!(
                reason.contains("mint") || reason.contains("UnauthorizedMint"),
                "Mint non-admin devrait être rejeté par la policy, got reason='{reason}'"
            );
        }
        other => {
            panic!("bloc Mint signé par un non-admin devrait être Rejected, obtenu: {other:?}");
        }
    }

    Ok(())
}

/// Test unitaire ciblé : une TxUtxo avec des frais > max_fee_per_tx
/// doit être rejetée par tx_amounts_valid.
#[test]
fn tx_utxo_with_fee_above_policy_is_rejected() {
    let mut policy = ValidatePolicy::default();
    policy.max_fee_per_tx = Decimal::from_str_exact("1.0").unwrap();

    let tx = Transaction {
        inputs: Vec::<TxInput>::new(),
        outputs: Vec::<TxOutput>::new(),
        fee: "2.0".to_string(),
        unlocks: Vec::<Unlock>::new(),
    };

    let res = tx_amounts_valid(&tx, &policy);

    match res {
        Err(ValidationError::FeeTooHigh { fee, max }) => {
            assert_eq!(
                Decimal::from_str_exact(&fee).unwrap(),
                Decimal::from_str_exact("2.0").unwrap()
            );
            assert_eq!(
                Decimal::from_str_exact(&max).unwrap(),
                Decimal::from_str_exact("1.0").unwrap()
            );
        }
        other => {
            panic!("Tx avec fee trop haute devrait être FeeTooHigh, obtenu: {other:?}");
        }
    }
}

/// Variante positive: frais dans la limite → OK.
#[test]
fn tx_utxo_with_fee_within_policy_is_accepted() {
    let mut policy = ValidatePolicy::default();
    policy.max_fee_per_tx = Decimal::from_str_exact("1.0").unwrap();

    let tx = Transaction {
        inputs: Vec::<TxInput>::new(),
        outputs: Vec::<TxOutput>::new(),
        fee: "0.5".to_string(),
        unlocks: Vec::<Unlock>::new(),
    };

    let res = tx_amounts_valid(&tx, &policy);
    assert!(
        res.is_ok(),
        "Fee <= max_fee_per_tx devrait passer, obtenu: {res:?}"
    );
}

#[tokio::test]
async fn dev_mode_mint_signed_by_admin_is_accepted() -> anyhow::Result<()> {
    // 1) DB éphémère
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("rocks-mint-dev-ok");

    let store = Arc::new(
        RocksStore::new(
            db_path.to_string_lossy().as_ref(),
            256,
            "pms:test:mint-dev",
            None,
            &RocksMemoryConfig::default(),
        )
        .await?,
    );

    // 2) Bootstrap DAG
    let settings = load_config()?;
    assert!(matches!(settings.network.mode, NetworkMode::Dev));

    let meta = WireMeta::from(&settings);
    let genesis = Block::genesis(compute_block_id);
    let dag = Arc::new(ConcurrentDag::new_with_genesis(genesis.clone()));
    let adapter: Arc<dyn NetDagAdapter> = CoreAdapter::new(dag.clone(), store.clone(), 0, None);

    // 3) Wallet ADMIN de test
    let admin_wallet = Wallet::from_seed(&[7u8; 32], None)
        .expect("Wallet admin from_seed ne doit pas fail en test");

    unsafe {
        std::env::set_var("PMS_TEST_ADMIN_PUBKEY", admin_wallet.encoded_public_key());
    }

    // 4) Prépare un payload Mint simple
    let outputs = vec![TxOutput::new(
        "dummy-address-for-test".to_string(),
        "10".to_string(),
        None,
    )];
    let mint_payload = PayloadEnvelope::Plain(PlainPayload::Mint { outputs, claim: None });

    // Parents = genesis
    let parents = vec![genesis.id.clone()];

    // 5) Bloc Mint signé par l'ADMIN → doit passer
    let wb_admin: WireBlock =
        forge_signed_wire_block_for_test(parents, &meta, &admin_wallet, 1, Some(mint_payload));

    let res_admin = adapter.persist_block(&wb_admin).await?;
    assert!(
        matches!(res_admin, PutResult::Inserted | PutResult::AlreadyExists),
        "bloc Mint signé par un admin en Dev devrait être accepté, obtenu: {res_admin:?}"
    );

    // Nettoyage de la variable d'env
    unsafe {
        std::env::remove_var("PMS_TEST_ADMIN_PUBKEY");
    }

    Ok(())
}

#[test]
fn mint_policy_rejects_non_admin_in_mainnet() {
    // Faux settings "mainnet" minimal pour la policy
    let settings = Settings {
        rocks: Rocks {
            path: "/var/lib/pms/rocks".to_string(),
            prefix: "pms:main".to_string(),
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
        network: Network {
            mode: NetworkMode::Mainnet,
            network_id: "pms-main".into(),
            protocol_version: 1,
            symbol: None,
        },
        address: Address { hrp: "8e".into() },
        admin: Admin {
            wallet_addresses: vec![],
            signer_pubkeys: vec!["04deadbeef".into()],
            treasury_wallets_file: None,
        },
        client: None,
        tls: None,
        limits: Limits {
            max_body_bytes: 0,
            request_timeout_ms: 0,
            rate_limit_rps: 0,
            burst: 0,
            api_key_rate_rps: None,
            api_key_burst: None,
        },
        auth: Auth {
            require_signed_submit: true,
            admin_api_token: None,
            allowed_ips: vec![],
            api_keys_file: None,
        },
        secrets: SecretSettings {
            node_identity_key_path: "".to_string(),
            node_identity_key_encrypted_path: None,
            node_secrets_encrypted_path: None,
            pkcs11: None,
            strict_key_permissions: false,
            admin_wallet_file: None,
        },
        validation: ValidationSettings {
            min_pow_leading_zero_bits: 0,
            max_payload_bytes: 0,
            min_parents_after_boot: 0,
            max_parents: 0,
            require_unique_parents: false,
            forbid_self_parent: false,
            max_inputs: 0,
            max_outputs: 0,
            max_tx_bytes: 0,
            max_fee_per_tx: 0,
            enforce_parent_existence: false,
            enforce_fee_recipient: false,
            allowed_fee_addresses: vec![],
            coordinator_public_key: None,
            coordinator_x25519_public_key: None,
            coordinator_tx_only: false,
            enforce_single_writer: false, // Tests need multi-writer flexibility
        },
        fees: FeesSettings {
            epsilon: "0.001".to_string(),
            ratio: "0.035".to_string(),
            base_fee: "0.0".to_string(),
            mode: FeePickMode::Uniform,
            seed: None,
            platform_address: None,
            platform_address_signature: None,
            platform_fee_ratio: "0.45".to_string(),
            fee_tiers: vec![],
            treasury_addresses: vec![],
            distribution_interval_sec: 600,
            sponsor_settle_interval_sec: 0,
            // Fee distribution fields
            treasury_fee_percent: 35,
            coordinator_fee_percent: 65,
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: vec![],
            block_reward: "0.1".to_string(),
            annual_inflation_percent: 2.0,
            creator_reward_percent: 70,
            treasury_reward_percent: 20,
            burn_percent: 10,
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
        p2p: P2pConfig {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            max_connections: 256,
            per_peer_queue_cap: 2_000,
            max_orphans: 2_000,
            max_inflight_requests: 10_000,
            max_parent_deps: 5_000,
            max_peer_retries: 20,
        },
        ledgers: vec![],
        health: HealthSettings::default(),
        reserves: Default::default(),
        launch: Default::default(),
        features: Default::default(),
    };

    // WireBlock signé par un "non-admin"
    let wb = WireBlock {
        id: "dummy-id".into(),
        parents: vec![],
        payload_json: None,
        nonce: 0,
        network_id: settings.network.network_id.clone(),
        protocol_version: settings.network.protocol_version as u16,
        signer_pk_hex: "04cafebabe".into(),
        signature_hex: "dummy".into(),
        metadata: None,
    };

    let outputs = vec![TxOutput::new("any", "1", None)];

    let res = validate_mint_policy(&outputs, &wb, &settings, 1_000_000);
    match res {
        Err(ValidationError::UnauthorizedMint { .. }) => { /* OK */ }
        other => panic!("Mint non-admin en Mainnet devrait être UnauthorizedMint, got: {other:?}"),
    }
}

/// Testnet with empty signer_pubkeys must reject mint (not bypass).
#[test]
fn mint_policy_rejects_empty_signer_pubkeys_in_testnet() {
    let settings = Settings {
        rocks: Rocks {
            path: "/tmp/rocks-test".to_string(),
            prefix: "pms:test".to_string(),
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
        network: Network {
            mode: NetworkMode::Testnet,
            network_id: "pms-testnet-v1".into(),
            protocol_version: 1,
            symbol: None,
        },
        address: Address { hrp: "8e".into() },
        admin: Admin {
            wallet_addresses: vec![],
            signer_pubkeys: vec![], // empty — must be rejected
            treasury_wallets_file: None,
        },
        client: None,
        tls: None,
        limits: Limits {
            max_body_bytes: 0,
            request_timeout_ms: 0,
            rate_limit_rps: 0,
            burst: 0,
            api_key_rate_rps: None,
            api_key_burst: None,
        },
        auth: Auth {
            require_signed_submit: true,
            admin_api_token: None,
            allowed_ips: vec![],
            api_keys_file: None,
        },
        secrets: SecretSettings {
            node_identity_key_path: "".to_string(),
            node_identity_key_encrypted_path: None,
            node_secrets_encrypted_path: None,
            pkcs11: None,
            strict_key_permissions: false,
            admin_wallet_file: None,
        },
        validation: ValidationSettings {
            min_pow_leading_zero_bits: 0,
            max_payload_bytes: 0,
            min_parents_after_boot: 0,
            max_parents: 0,
            require_unique_parents: false,
            forbid_self_parent: false,
            max_inputs: 0,
            max_outputs: 0,
            max_tx_bytes: 0,
            max_fee_per_tx: 0,
            enforce_parent_existence: false,
            enforce_fee_recipient: false,
            allowed_fee_addresses: vec![],
            coordinator_public_key: None,
            coordinator_x25519_public_key: None,
            coordinator_tx_only: false,
            enforce_single_writer: false,
        },
        fees: FeesSettings {
            epsilon: "0.001".to_string(),
            ratio: "0.035".to_string(),
            base_fee: "0.0".to_string(),
            mode: FeePickMode::Uniform,
            seed: None,
            platform_address: None,
            platform_address_signature: None,
            platform_fee_ratio: "0.45".to_string(),
            fee_tiers: vec![],
            treasury_addresses: vec![],
            distribution_interval_sec: 600,
            sponsor_settle_interval_sec: 0,
            treasury_fee_percent: 35,
            coordinator_fee_percent: 65,
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: vec![],
            block_reward: "0.1".to_string(),
            annual_inflation_percent: 2.0,
            creator_reward_percent: 70,
            treasury_reward_percent: 20,
            burn_percent: 10,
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
        p2p: P2pConfig {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            max_connections: 256,
            per_peer_queue_cap: 2_000,
            max_orphans: 2_000,
            max_inflight_requests: 10_000,
            max_parent_deps: 5_000,
            max_peer_retries: 20,
        },
        ledgers: vec![],
        health: HealthSettings::default(),
        reserves: Default::default(),
        launch: Default::default(),
        features: Default::default(),
    };

    let wb = WireBlock {
        id: "testnet-block".into(),
        parents: vec![],
        payload_json: None,
        nonce: 0,
        network_id: settings.network.network_id.clone(),
        protocol_version: settings.network.protocol_version as u16,
        signer_pk_hex: "04aabbccdd".into(),
        signature_hex: "dummy".into(),
        metadata: None,
    };

    let outputs = vec![TxOutput::new("any", "1", None)];

    let res = validate_mint_policy(&outputs, &wb, &settings, 1_000_000);
    match res {
        Err(ValidationError::UnauthorizedMint { signer_pk_hex, .. }) => {
            assert!(
                signer_pk_hex.contains("signer_pubkeys is empty"),
                "error should mention empty signer_pubkeys, got: {signer_pk_hex}"
            );
        }
        other => {
            panic!("Empty signer_pubkeys in Testnet should be UnauthorizedMint, got: {other:?}")
        }
    }
}

/// Mainnet with empty signer_pubkeys must also reject mint.
#[test]
fn mint_policy_rejects_empty_signer_pubkeys_in_mainnet() {
    let settings = Settings {
        rocks: Rocks {
            path: "/tmp/rocks-test".to_string(),
            prefix: "pms:main".to_string(),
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
        network: Network {
            mode: NetworkMode::Mainnet,
            network_id: "pms-main".into(),
            protocol_version: 1,
            symbol: None,
        },
        address: Address { hrp: "8e".into() },
        admin: Admin {
            wallet_addresses: vec![],
            signer_pubkeys: vec![], // empty — must be rejected
            treasury_wallets_file: None,
        },
        client: None,
        tls: None,
        limits: Limits {
            max_body_bytes: 0,
            request_timeout_ms: 0,
            rate_limit_rps: 0,
            burst: 0,
            api_key_rate_rps: None,
            api_key_burst: None,
        },
        auth: Auth {
            require_signed_submit: true,
            admin_api_token: None,
            allowed_ips: vec![],
            api_keys_file: None,
        },
        secrets: SecretSettings {
            node_identity_key_path: "".to_string(),
            node_identity_key_encrypted_path: None,
            node_secrets_encrypted_path: None,
            pkcs11: None,
            strict_key_permissions: false,
            admin_wallet_file: None,
        },
        validation: ValidationSettings {
            min_pow_leading_zero_bits: 0,
            max_payload_bytes: 0,
            min_parents_after_boot: 0,
            max_parents: 0,
            require_unique_parents: false,
            forbid_self_parent: false,
            max_inputs: 0,
            max_outputs: 0,
            max_tx_bytes: 0,
            max_fee_per_tx: 0,
            enforce_parent_existence: false,
            enforce_fee_recipient: false,
            allowed_fee_addresses: vec![],
            coordinator_public_key: None,
            coordinator_x25519_public_key: None,
            coordinator_tx_only: false,
            enforce_single_writer: false,
        },
        fees: FeesSettings {
            epsilon: "0.001".to_string(),
            ratio: "0.035".to_string(),
            base_fee: "0.0".to_string(),
            mode: FeePickMode::Uniform,
            seed: None,
            platform_address: None,
            platform_address_signature: None,
            platform_fee_ratio: "0.45".to_string(),
            fee_tiers: vec![],
            treasury_addresses: vec![],
            distribution_interval_sec: 600,
            sponsor_settle_interval_sec: 0,
            treasury_fee_percent: 35,
            coordinator_fee_percent: 65,
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: vec![],
            block_reward: "0.1".to_string(),
            annual_inflation_percent: 2.0,
            creator_reward_percent: 70,
            treasury_reward_percent: 20,
            burn_percent: 10,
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
        p2p: P2pConfig {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            max_connections: 256,
            per_peer_queue_cap: 2_000,
            max_orphans: 2_000,
            max_inflight_requests: 10_000,
            max_parent_deps: 5_000,
            max_peer_retries: 20,
        },
        ledgers: vec![],
        health: HealthSettings::default(),
        reserves: Default::default(),
        launch: Default::default(),
        features: Default::default(),
    };

    let wb = WireBlock {
        id: "mainnet-block".into(),
        parents: vec![],
        payload_json: None,
        nonce: 0,
        network_id: settings.network.network_id.clone(),
        protocol_version: settings.network.protocol_version as u16,
        signer_pk_hex: "04aabbccdd".into(),
        signature_hex: "dummy".into(),
        metadata: None,
    };

    let outputs = vec![TxOutput::new("any", "1", None)];

    let res = validate_mint_policy(&outputs, &wb, &settings, 1_000_000);
    match res {
        Err(ValidationError::UnauthorizedMint { signer_pk_hex, .. }) => {
            assert!(
                signer_pk_hex.contains("signer_pubkeys is empty"),
                "error should mention empty signer_pubkeys, got: {signer_pk_hex}"
            );
        }
        other => {
            panic!("Empty signer_pubkeys in Mainnet should be UnauthorizedMint, got: {other:?}")
        }
    }
}

/// Dev mode with empty signer_pubkeys should still bypass (allow mint).
#[test]
fn mint_policy_allows_empty_signer_pubkeys_in_dev() {
    let settings = Settings {
        rocks: Rocks {
            path: "/tmp/rocks-test".to_string(),
            prefix: "pms:dev".to_string(),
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
        network: Network {
            mode: NetworkMode::Dev,
            network_id: "pms-dev".into(),
            protocol_version: 1,
            symbol: None,
        },
        address: Address { hrp: "8e".into() },
        admin: Admin {
            wallet_addresses: vec![],
            signer_pubkeys: vec![], // empty — allowed in Dev
            treasury_wallets_file: None,
        },
        client: None,
        tls: None,
        limits: Limits {
            max_body_bytes: 0,
            request_timeout_ms: 0,
            rate_limit_rps: 0,
            burst: 0,
            api_key_rate_rps: None,
            api_key_burst: None,
        },
        auth: Auth {
            require_signed_submit: false,
            admin_api_token: None,
            allowed_ips: vec![],
            api_keys_file: None,
        },
        secrets: SecretSettings {
            node_identity_key_path: "".to_string(),
            node_identity_key_encrypted_path: None,
            node_secrets_encrypted_path: None,
            pkcs11: None,
            strict_key_permissions: false,
            admin_wallet_file: None,
        },
        validation: ValidationSettings {
            min_pow_leading_zero_bits: 0,
            max_payload_bytes: 0,
            min_parents_after_boot: 0,
            max_parents: 0,
            require_unique_parents: false,
            forbid_self_parent: false,
            max_inputs: 0,
            max_outputs: 0,
            max_tx_bytes: 0,
            max_fee_per_tx: 0,
            enforce_parent_existence: false,
            enforce_fee_recipient: false,
            allowed_fee_addresses: vec![],
            coordinator_public_key: None,
            coordinator_x25519_public_key: None,
            coordinator_tx_only: false,
            enforce_single_writer: false,
        },
        fees: FeesSettings {
            epsilon: "0.001".to_string(),
            ratio: "0.035".to_string(),
            base_fee: "0.0".to_string(),
            mode: FeePickMode::Uniform,
            seed: None,
            platform_address: None,
            platform_address_signature: None,
            platform_fee_ratio: "0.45".to_string(),
            fee_tiers: vec![],
            treasury_addresses: vec![],
            distribution_interval_sec: 600,
            sponsor_settle_interval_sec: 0,
            treasury_fee_percent: 35,
            coordinator_fee_percent: 65,
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: vec![],
            block_reward: "0.1".to_string(),
            annual_inflation_percent: 2.0,
            creator_reward_percent: 70,
            treasury_reward_percent: 20,
            burn_percent: 10,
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
        p2p: P2pConfig {
            known_peers: String::new(),
            bind_addr: None,
            allowed_peer_ips: vec![],
            strict_whitelist: false,
            allowed_node_keys: Vec::new(),
            max_connections: 256,
            per_peer_queue_cap: 2_000,
            max_orphans: 2_000,
            max_inflight_requests: 10_000,
            max_parent_deps: 5_000,
            max_peer_retries: 20,
        },
        ledgers: vec![],
        health: HealthSettings::default(),
        reserves: Default::default(),
        launch: Default::default(),
        features: Default::default(),
    };

    let wb = WireBlock {
        id: "dev-block".into(),
        parents: vec![],
        payload_json: None,
        nonce: 0,
        network_id: settings.network.network_id.clone(),
        protocol_version: settings.network.protocol_version as u16,
        signer_pk_hex: "04anything".into(),
        signature_hex: "dummy".into(),
        metadata: None,
    };

    let outputs = vec![TxOutput::new("any", "1", None)];

    let res = validate_mint_policy(&outputs, &wb, &settings, 1_000_000);
    assert!(
        res.is_ok(),
        "Empty signer_pubkeys in Dev should bypass and allow mint, got: {res:?}"
    );
}
