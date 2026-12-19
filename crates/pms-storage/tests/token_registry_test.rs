// crates/pms-storage/tests/token_registry_test.rs
//
// Tests pour le registre de tokens multi-asset (RocksDB column family "token_registry").

use anyhow::Result;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_types_payload::TokenMetadata;
use std::sync::Arc;
use tempfile::{TempDir, tempdir};

struct TestStore {
    _dir: TempDir,
    pub store: Arc<RocksStore>,
}

async fn mk_store(prefix: &str) -> Result<TestStore> {
    let dir = tempdir()?;
    let path = dir
        .path()
        .join(format!("rocks-token-{}", nanoid::nanoid!(5)));
    std::fs::create_dir_all(&path)?;
    let path_str = path.to_string_lossy().to_string();
    let store = Arc::new(
        RocksStore::new(&path_str, 64, prefix, None, &RocksMemoryConfig::default()).await?,
    );
    Ok(TestStore { _dir: dir, store })
}

fn edenite_metadata() -> TokenMetadata {
    TokenMetadata {
        transfer_policy: Default::default(),
        asset_id: "edenite".into(),
        symbol: "EDEN".into(),
        name: "Edenite Token".into(),
        decimals: 8,
        max_supply: Some("1000000.00000000".into()),
        creator: "coordinator_pk_hex".into(),
        mint_authority: "coordinator_pk_hex".into(),
        demurrage_bps_per_day: None,
        collateral_address: None,
        collateral_asset_id: None,
        collateral_ratio_bps: None,
        royalty_bps: None,
        royalty_beneficiary: None,
        royalty_version: 0,
        gas_rate: None,
        gas_sponsor_mode: None,
        sponsor_limits: None,
        sponsor_version: 0,
    }
}

fn gold_metadata() -> TokenMetadata {
    TokenMetadata {
        transfer_policy: Default::default(),
        asset_id: "gold".into(),
        symbol: "GOLD".into(),
        name: "Gold Token".into(),
        decimals: 4,
        max_supply: None, // unlimited
        creator: "coordinator_pk_hex".into(),
        mint_authority: "coordinator_pk_hex".into(),
        demurrage_bps_per_day: None,
        collateral_address: None,
        collateral_asset_id: None,
        collateral_ratio_bps: None,
        royalty_bps: None,
        royalty_beneficiary: None,
        royalty_version: 0,
        gas_rate: None,
        gas_sponsor_mode: None,
        sponsor_limits: None,
        sponsor_version: 0,
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// register_token
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn register_token_happy_path() -> Result<()> {
    let ts = mk_store("reg:ok").await?;
    let meta = edenite_metadata();

    ts.store.register_token(&meta)?;

    let found = ts.store.get_token("edenite")?;
    assert!(found.is_some(), "token should exist after registration");

    let found = found.unwrap();
    assert_eq!(found.asset_id, "edenite");
    assert_eq!(found.symbol, "EDEN");
    assert_eq!(found.name, "Edenite Token");
    assert_eq!(found.decimals, 8);
    assert_eq!(found.max_supply, Some("1000000.00000000".into()));
    assert_eq!(found.creator, "coordinator_pk_hex");
    assert_eq!(found.mint_authority, "coordinator_pk_hex");

    Ok(())
}

#[tokio::test]
async fn register_token_duplicate_fails() -> Result<()> {
    let ts = mk_store("reg:dup").await?;
    let meta = edenite_metadata();

    ts.store.register_token(&meta)?;

    // Tenter d'enregistrer le même token doit échouer
    let result = ts.store.register_token(&meta);
    assert!(result.is_err(), "duplicate registration should fail");
    assert!(
        result.unwrap_err().to_string().contains("already exists"),
        "error should mention 'already exists'"
    );

    Ok(())
}

#[tokio::test]
async fn register_token_rejects_royalty_over_100pct() -> Result<()> {
    let ts = mk_store("reg:royalty").await?;

    // 20% royalty with an explicit beneficiary is fine.
    let mut ok_meta = edenite_metadata();
    ok_meta.asset_id = "royaltok".into();
    ok_meta.royalty_bps = Some(2000);
    ok_meta.royalty_beneficiary = Some("8e1beneficiary".into());
    ts.store.register_token(&ok_meta)?;
    let stored = ts.store.get_token("royaltok")?.expect("registered");
    println!("stored royalty: {:?}", stored.effective_royalty());
    assert_eq!(
        stored.effective_royalty(),
        Some((2000, "8e1beneficiary".to_string()))
    );

    // audit B2: royalty_bps > 0 without an explicit beneficiary is REJECTED
    // (would otherwise default to the creator = pubkey hex, not an address).
    let mut no_ben = edenite_metadata();
    no_ben.asset_id = "royalnoben".into();
    no_ben.royalty_bps = Some(2000);
    let err = ts.store.register_token(&no_ben).unwrap_err().to_string();
    println!("bps>0 without beneficiary rejected: {err}");
    assert!(
        err.contains("royalty_beneficiary is required"),
        "got: {err}"
    );

    // > 10000 bps must be rejected at the registry.
    let mut bad = edenite_metadata();
    bad.asset_id = "royalbad".into();
    bad.royalty_bps = Some(10_001);
    bad.royalty_beneficiary = Some("8e1beneficiary".into());
    let err = ts.store.register_token(&bad).unwrap_err().to_string();
    println!("royalty 10001 bps rejected: {err}");
    assert!(err.contains("royalty_bps"), "got: {err}");

    // Explicit-but-empty beneficiary is rejected.
    let mut blank = edenite_metadata();
    blank.asset_id = "royalblank".into();
    blank.royalty_bps = Some(500);
    blank.royalty_beneficiary = Some("  ".into());
    let err = ts.store.register_token(&blank).unwrap_err().to_string();
    println!("blank beneficiary rejected: {err}");
    assert!(err.contains("royalty_beneficiary"), "got: {err}");

    Ok(())
}

#[tokio::test]
async fn register_multiple_tokens() -> Result<()> {
    let ts = mk_store("reg:multi").await?;

    ts.store.register_token(&edenite_metadata())?;
    ts.store.register_token(&gold_metadata())?;

    let eden = ts.store.get_token("edenite")?;
    let gold = ts.store.get_token("gold")?;

    assert!(eden.is_some());
    assert!(gold.is_some());
    assert_eq!(eden.unwrap().symbol, "EDEN");
    assert_eq!(gold.unwrap().symbol, "GOLD");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// get_token
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn get_token_not_found() -> Result<()> {
    let ts = mk_store("get:nf").await?;

    let result = ts.store.get_token("nonexistent")?;
    assert!(result.is_none(), "unknown token should return None");

    Ok(())
}

#[tokio::test]
async fn get_token_returns_correct_metadata() -> Result<()> {
    let ts = mk_store("get:ok").await?;

    ts.store.register_token(&gold_metadata())?;

    let gold = ts.store.get_token("gold")?.unwrap();
    assert_eq!(gold.decimals, 4);
    assert_eq!(gold.max_supply, None);

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// list_tokens
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn list_tokens_empty() -> Result<()> {
    let ts = mk_store("list:e").await?;

    let tokens = ts.store.list_tokens()?;
    assert!(tokens.is_empty(), "empty registry should return empty list");

    Ok(())
}

#[tokio::test]
async fn list_tokens_returns_all() -> Result<()> {
    let ts = mk_store("list:all").await?;

    ts.store.register_token(&edenite_metadata())?;
    ts.store.register_token(&gold_metadata())?;

    let tokens = ts.store.list_tokens()?;
    assert_eq!(tokens.len(), 2);

    let ids: Vec<&str> = tokens.iter().map(|t| t.asset_id.as_str()).collect();
    assert!(ids.contains(&"edenite"));
    assert!(ids.contains(&"gold"));

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Sérialisation / Rétrocompatibilité
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn token_metadata_serialization_roundtrip() -> Result<()> {
    let meta = edenite_metadata();
    let json = serde_json::to_string(&meta)?;
    let back: TokenMetadata = serde_json::from_str(&json)?;
    assert_eq!(meta, back);

    Ok(())
}

#[tokio::test]
async fn token_metadata_without_max_supply() -> Result<()> {
    let meta = gold_metadata();
    let json = serde_json::to_string(&meta)?;

    // max_supply should be skipped when None
    assert!(
        !json.contains("max_supply"),
        "None max_supply should be skipped in JSON"
    );

    let back: TokenMetadata = serde_json::from_str(&json)?;
    assert_eq!(back.max_supply, None);

    Ok(())
}

/// Le cache de politique de sponsorisation (2.9) DOIT être invalidé par tous les
/// écrivains du registre. Un cache périmé sur ce chemin, c'est facturer selon une
/// politique que l'émetteur a déjà changée — ou continuer à sponsoriser un token
/// dont il vient de couper la sponsorisation.
#[tokio::test]
async fn asset_policy_cache_is_invalidated_by_every_registry_writer() {
    use pms_types_payload::GasSponsorMode;

    let ts = mk_store("pms:cache").await.expect("store");
    let store = &ts.store;

    let mut meta = edenite_metadata();
    meta.asset_id = "cachetok".into();
    meta.gas_sponsor_mode = Some(GasSponsorMode::Required);
    meta.gas_rate = Some("0.0004".into());
    store.register_token(&meta).expect("register");

    // 1re lecture : peuple le cache.
    let p1 = store
        .resolve_asset_policy("cachetok")
        .unwrap()
        .expect("policy");
    println!(
        "après register : mode={:?} gas_rate={:?}",
        p1.mode, p1.gas_rate
    );
    assert_eq!(p1.mode, GasSponsorMode::Required);
    assert_eq!(
        p1.gas_rate,
        Some(rust_decimal::Decimal::from_str_exact("0.0004").unwrap())
    );

    // 2e lecture : doit venir du cache et donner le MÊME Arc (preuve du hit).
    let p2 = store.resolve_asset_policy("cachetok").unwrap().unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&p1, &p2),
        "la 2e lecture doit être un hit de cache"
    );

    // L'émetteur coupe la sponsorisation via `put_token`.
    meta.gas_sponsor_mode = Some(GasSponsorMode::Disabled);
    meta.gas_rate = None;
    store.put_token(&meta).expect("put_token");

    let p3 = store.resolve_asset_policy("cachetok").unwrap().unwrap();
    println!(
        "après put_token : mode={:?} gas_rate={:?}",
        p3.mode, p3.gas_rate
    );
    assert_eq!(
        p3.mode,
        GasSponsorMode::Disabled,
        "le cache DOIT avoir été invalidé"
    );
    assert!(p3.gas_rate.is_none());
    assert!(
        !std::sync::Arc::ptr_eq(&p1, &p3),
        "nouvelle entrée, pas l'ancienne"
    );

    // Un asset inconnu n'est pas mis en cache négativement : créé après coup, il
    // doit devenir visible immédiatement.
    assert!(store.resolve_asset_policy("latecomer").unwrap().is_none());
    let mut late = edenite_metadata();
    late.asset_id = "latecomer".into();
    late.gas_sponsor_mode = Some(GasSponsorMode::Preferred);
    store.register_token(&late).expect("register late");
    let p4 = store
        .resolve_asset_policy("latecomer")
        .unwrap()
        .expect("visible immédiatement");
    println!("asset créé après un miss : mode={:?}", p4.mode);
    assert_eq!(p4.mode, GasSponsorMode::Preferred);
}
