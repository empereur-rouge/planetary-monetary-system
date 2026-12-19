//! Tests d'intégration pour le ContractStorage (RocksDB).
//!
//! Vérifie le CRUD et le filtrage des contrats sur une DB éphémère.

use anyhow::Result;
use std::sync::Arc;
use tempfile::tempdir;

use pms_storage::ContractStorage;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_types_contract::*;

async fn mk_store(prefix: &str) -> Result<(tempfile::TempDir, Arc<RocksStore>)> {
    let dir = tempdir()?;
    let path = dir
        .path()
        .join(format!("rocks-contract-{}", nanoid::nanoid!(6)));
    std::fs::create_dir_all(&path)?;
    let path_str = path.to_string_lossy().to_string();
    let store = Arc::new(
        RocksStore::new(&path_str, 64, prefix, None, &RocksMemoryConfig::default()).await?,
    );
    // Run migrations to create all CFs including "contracts"
    store.ensure_schema().await?;
    Ok((dir, store))
}

/// Contrat hérité (`OnNftBurn` → `AccumulateRefund`, action retirée en 0.36.0) :
/// le CRUD doit continuer à le stocker et le relire tel quel.
fn make_contract(id: &str, name: &str, scope: ContractScope, nft_type: Option<&str>) -> Contract {
    Contract {
        contract_id: id.into(),
        name: name.into(),
        scope,
        trigger: ContractTrigger::OnNftBurn {
            nft_type: nft_type.map(String::from),
        },
        actions: vec![ContractAction::AccumulateRefund {
            asset_id: None,
            formula: MintFormula::FixedRate {
                rate_numerator: 1,
                rate_denominator: 10,
            },
        }],
        enabled: true,
        version: 1,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// CRUD Tests
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_put_and_get_contract() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:pg:{}", nanoid::nanoid!(6))).await?;

    let c = make_contract("c1", "cube-burn", ContractScope::Global, Some("cube"));
    store.put_contract(&c)?;

    let got = store.get_contract("c1")?;
    println!("get_contract('c1'): {:?}", got);
    assert!(got.is_some());

    let got = got.unwrap();
    assert_eq!(got.contract_id, "c1");
    assert_eq!(got.name, "cube-burn");
    assert!(got.enabled);
    assert_eq!(got.version, 1);
    println!(
        "put_and_get: OK — contract_id={}, name={}",
        got.contract_id, got.name
    );
    Ok(())
}

#[tokio::test]
async fn test_get_nonexistent_returns_none() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:ne:{}", nanoid::nanoid!(6))).await?;

    let got = store.get_contract("nonexistent")?;
    println!("get_contract('nonexistent'): {:?}", got);
    assert!(got.is_none());
    println!("nonexistent returns None: OK");
    Ok(())
}

#[tokio::test]
async fn test_list_contracts() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:ls:{}", nanoid::nanoid!(6))).await?;

    // Empty initially
    let list = store.list_contracts()?;
    println!("list_contracts (empty): {:?}", list);
    assert!(list.is_empty());

    // Add 3 contracts
    store.put_contract(&make_contract(
        "c1",
        "cube-burn",
        ContractScope::Global,
        Some("cube"),
    ))?;
    store.put_contract(&make_contract(
        "c2",
        "ticket-rebate",
        ContractScope::Global,
        Some("ticket"),
    ))?;
    store.put_contract(&make_contract(
        "c3",
        "main-only",
        ContractScope::Ledger(vec!["main".into()]),
        None,
    ))?;

    let list = store.list_contracts()?;
    println!("list_contracts (3): {} contracts", list.len());
    for c in &list {
        println!("  - {} ({})", c.name, c.contract_id);
    }
    assert_eq!(list.len(), 3);
    println!("list_contracts: OK");
    Ok(())
}

#[tokio::test]
async fn test_put_overwrites_existing() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:ow:{}", nanoid::nanoid!(6))).await?;

    let c1 = make_contract("c1", "cube-burn-v1", ContractScope::Global, Some("cube"));
    store.put_contract(&c1)?;

    // Overwrite with new version
    let mut c1v2 = c1.clone();
    c1v2.name = "cube-burn-v2".into();
    c1v2.version = 2;
    store.put_contract(&c1v2)?;

    let got = store.get_contract("c1")?.unwrap();
    println!(
        "After overwrite: name={}, version={}",
        got.name, got.version
    );
    assert_eq!(got.name, "cube-burn-v2");
    assert_eq!(got.version, 2);
    println!("put_overwrites: OK");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Toggle (set_enabled) Tests
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_set_enabled_toggle() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:tog:{}", nanoid::nanoid!(6))).await?;

    let c = make_contract("c1", "cube-burn", ContractScope::Global, Some("cube"));
    store.put_contract(&c)?;

    // Initially enabled
    let got = store.get_contract("c1")?.unwrap();
    assert!(got.enabled);
    println!("Before toggle: enabled={}", got.enabled);

    // Disable
    store.set_enabled("c1", false)?;
    let got = store.get_contract("c1")?.unwrap();
    assert!(!got.enabled);
    println!("After disable: enabled={}", got.enabled);

    // Re-enable
    store.set_enabled("c1", true)?;
    let got = store.get_contract("c1")?.unwrap();
    assert!(got.enabled);
    println!("After re-enable: enabled={}", got.enabled);
    println!("set_enabled toggle: OK");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// find_transfer_contracts Tests (filtrage asset / scope / enabled sur RocksDB)
// ═══════════════════════════════════════════════════════════════════════════

/// Contrat de frais de transfert (5 %) déclenché par `OnTransfer { asset }`.
fn make_fee_contract(id: &str, name: &str, scope: ContractScope, asset: Option<&str>) -> Contract {
    Contract {
        contract_id: id.into(),
        name: name.into(),
        scope,
        trigger: ContractTrigger::OnTransfer {
            asset_id: asset.map(String::from),
        },
        actions: vec![ContractAction::TransferFee {
            formula: TransferFeeFormula::PercentageBps { rate_bps: 500 },
            splits: vec![TransferFeeSplit {
                address: "pms1creator".into(),
                share_bps: 10_000,
            }],
        }],
        enabled: true,
        version: 1,
    }
}

fn ids(contracts: &[Contract]) -> Vec<String> {
    let mut v: Vec<String> = contracts.iter().map(|c| c.contract_id.clone()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn test_find_transfer_by_asset() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:fta:{}", nanoid::nanoid!(6))).await?;
    store.put_contract(&make_fee_contract("c1", "edn-fee", ContractScope::Global, Some("edenite")))?;
    store.put_contract(&make_fee_contract("c2", "usdx-fee", ContractScope::Global, Some("usdx")))?;
    // Un contrat hérité sur un autre trigger ne doit jamais remonter.
    store.put_contract(&make_contract("c3", "cube-burn", ContractScope::Global, Some("cube")))?;

    let edn = store.find_transfer_contracts(Some("edenite"), "main")?;
    let usdx = store.find_transfer_contracts(Some("usdx"), "main")?;
    let pms = store.find_transfer_contracts(None, "main")?;
    println!("find(edenite)={:?} find(usdx)={:?} find(PMS)={:?}", ids(&edn), ids(&usdx), ids(&pms));
    assert_eq!(ids(&edn), vec!["c1"]);
    assert_eq!(ids(&usdx), vec!["c2"]);
    assert!(pms.is_empty(), "an asset-filtered contract must not match a PMS transfer");
    Ok(())
}

#[tokio::test]
async fn test_find_transfer_respects_scope() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:fts:{}", nanoid::nanoid!(6))).await?;
    store.put_contract(&make_fee_contract("c1", "global", ContractScope::Global, None))?;
    store.put_contract(&make_fee_contract(
        "c2",
        "main-only",
        ContractScope::Ledger(vec!["main".into()]),
        None,
    ))?;
    store.put_contract(&make_fee_contract(
        "c3",
        "eden-only",
        ContractScope::Ledger(vec!["eden".into()]),
        None,
    ))?;

    let main = store.find_transfer_contracts(None, "main")?;
    let eden = store.find_transfer_contracts(None, "eden")?;
    let other = store.find_transfer_contracts(None, "other")?;
    println!("main={:?} eden={:?} other={:?}", ids(&main), ids(&eden), ids(&other));
    assert_eq!(ids(&main), vec!["c1", "c2"]);
    assert_eq!(ids(&eden), vec!["c1", "c3"]);
    assert_eq!(ids(&other), vec!["c1"]);
    Ok(())
}

#[tokio::test]
async fn test_find_transfer_ignores_disabled() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:ftd:{}", nanoid::nanoid!(6))).await?;
    store.put_contract(&make_fee_contract("c1", "fee", ContractScope::Global, None))?;
    let before = store.find_transfer_contracts(Some("edenite"), "main")?;
    store.set_enabled("c1", false)?;
    let after = store.find_transfer_contracts(Some("edenite"), "main")?;
    println!("before disable={:?} after={:?}", ids(&before), ids(&after));
    assert_eq!(ids(&before), vec!["c1"]);
    assert!(after.is_empty());
    Ok(())
}

#[tokio::test]
async fn test_find_transfer_wildcard_asset() -> Result<()> {
    let (_dir, store) = mk_store(&format!("ct:ftw:{}", nanoid::nanoid!(6))).await?;
    store.put_contract(&make_fee_contract("c1", "any-asset-fee", ContractScope::Global, None))?;

    let r1 = store.find_transfer_contracts(Some("edenite"), "main")?;
    let r2 = store.find_transfer_contracts(Some("usdx"), "main")?;
    let r3 = store.find_transfer_contracts(None, "main")?;
    println!("wildcard: edenite={:?} usdx={:?} PMS={:?}", ids(&r1), ids(&r2), ids(&r3));
    assert_eq!(ids(&r1), vec!["c1"]);
    assert_eq!(ids(&r2), vec!["c1"]);
    assert_eq!(ids(&r3), vec!["c1"]);
    Ok(())
}
