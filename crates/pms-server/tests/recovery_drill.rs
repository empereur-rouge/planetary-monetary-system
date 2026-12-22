//! Exercice de restauration (B4b, `docs/KEY_CUSTODY.md` §8,
//! `documentation/runbooks/key-custody.md`).
//!
//! Ce qu'il prouve, sur le vrai moteur de la sandbox :
//!
//! 1. un checkpoint pris par la VRAIE fonction de production
//!    (`RocksStore::create_checkpoint`, celle de la tâche de checkpoint) et
//!    recopié dans un dossier **vide** contient exactement l'état du moteur :
//!    même `state_root` (le calcul de `ReserveSnapshot`), mêmes totaux, même
//!    nombre d'UTXOs et de blocs ;
//! 2. un moteur neuf démarré sur ce dossier, avec la clé du nœud rechargée
//!    depuis son **enveloppe chiffrée** par la vraie politique de démarrage,
//!    sert les mêmes soldes, se reconnaît Coordinator et **accepte et
//!    persiste un nouveau bloc** signé par la clé rechargée.
//!
//! Lancement :
//! `cargo test --release -p pms-server --test recovery_drill -- --ignored --nocapture`

mod sandbox;
use sandbox::*;

use anyhow::{Context, Result};
use pms_server::api_fn::reserves::compute_reserves;
use pms_storage::DagStorage;
use pms_storage::rocks_store::store::RocksStore;
use pms_wallet::Wallet;
use pms_wallet::node_key::{seal_wallet_to_file, write_private_file};
use rust_decimal::Decimal;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

const CONFIG_FILE: &str = "etc/config/config.recovery-drill-sandbox.toml";

fn opts() -> SandboxOptions {
    SandboxOptions {
        config_file: Some(CONFIG_FILE),
        ..Default::default()
    }
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir(dst).with_context(|| format!("mkdir {}", dst.display()))?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// Attend que la file de persistance du moteur soit vide (le checkpoint ne
/// voit que ce qui est écrit sur disque).
async fn drain(sb: &Sandbox) {
    for _ in 0..200 {
        match sb.state.srv.adapter_arc().persist_queue_depth() {
            Some((0, _)) | None => return,
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    panic!("persist queue never drained");
}

/// Empreinte de l'état disque : `(state_root, totaux, utxos, blocs)`.
async fn fingerprint(
    store: Arc<RocksStore>,
) -> Result<(String, Vec<(Option<String>, String)>, u64, u64)> {
    let blocks = store.block_count().await?;
    let r = compute_reserves(store, false).await.map_err(anyhow::Error::msg)?;
    Ok((r.state_root, r.total_supply, r.utxo_count, blocks))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn a_checkpoint_restored_into_an_empty_folder_restarts_the_same_ledger() -> Result<()> {
    // ── 1. Moteur en service, avec de l'état ─────────────────────────────
    let a = boot_sandbox_with(opts()).await?;
    let bob = Wallet::generate();
    let bob_addr = bob.get_address("8e");
    a.faucet_mint(None, &a.admin_addr, "100").await?;
    a.faucet_mint(None, &bob_addr, "7.5").await?;
    a.send_simple(None, &a.admin_wallet.private_key_b64, &bob_addr, "2.25")
        .await?;
    a.send_simple(None, &bob.private_key_b64, &a.admin_addr, "1")
        .await?;
    a.distribute_fees().await?;
    drain(&a).await;

    // Arrêt des écritures (route opérateur réelle) : le checkpoint est pris
    // sur un état figé, comme le recommande le runbook.
    let (st, body) = a.admin_post("/admin/read-only/arm", json!({})).await;
    println!("arm read-only → {st} {body}");
    assert!(st.is_success(), "arm: {st} {body}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    drain(&a).await;

    let bal_admin = a.get_balance("main", &a.admin_addr).await?;
    let bal_bob = a.get_balance("main", &bob_addr).await?;
    println!("live: admin={bal_admin} bob={bal_bob}");
    // bob a reçu 7.5 + 2.25 et envoyé 1 (+ ses frais) : strictement entre 8 et 8.75.
    assert!(
        bal_bob > Decimal::from(8) && bal_bob < Decimal::from_str("8.75")?,
        "bob balance {bal_bob}"
    );

    // `/v1/supply` lit l'adresse admin dans `[admin].wallet_addresses` (B4b) :
    // avant, il désérialisait `admin_wallet_file` et renvoyait toujours 0.
    let supply = a.get_supply("main", None).await?;
    println!("supply admin_balance={}", supply["admin_balance"]);
    assert_eq!(
        Decimal::from_str(supply["admin_balance"].as_str().unwrap_or("x"))?,
        bal_admin
    );

    let live_before = fingerprint(a.state.store.clone()).await?;
    let backups = tempfile::tempdir()?;
    a.state
        .store
        .create_checkpoint(backups.path().to_str().unwrap())
        .context("create_checkpoint")?;
    let live_after = fingerprint(a.state.store.clone()).await?;
    println!(
        "live state_root={} utxos={} blocks={}",
        live_before.0, live_before.2, live_before.3
    );
    println!("live totals={:?}", live_before.1);
    assert_eq!(
        live_before, live_after,
        "writes happened around the checkpoint"
    );
    assert!(
        live_before.2 >= 4,
        "expected real state, got {} UTXOs",
        live_before.2
    );

    // ── 2. Restauration dans un dossier vide ────────────────────────────
    let cp: PathBuf = std::fs::read_dir(backups.path())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("rocks-"))
        })
        .context("no rocks-* checkpoint directory")?;
    let restore_root = tempfile::tempdir()?;
    let restored = restore_root.path().join("rocks");
    assert!(!restored.exists());
    copy_dir(&cp, &restored)?;
    println!("checkpoint {} → {}", cp.display(), restored.display());

    let sec = restore_root.path().join("secondary");
    let restored_store = Arc::new(
        RocksStore::open_secondary(
            restored.to_str().unwrap(),
            sec.to_str().unwrap(),
            a.state.settings.rocks.tip_limit,
            a.state.settings.rocks.prefix.clone(),
        )
        .await?,
    );
    let restored_fp = fingerprint(restored_store.clone()).await?;
    println!(
        "restored state_root={} utxos={} blocks={}",
        restored_fp.0, restored_fp.2, restored_fp.3
    );
    assert_eq!(
        restored_fp, live_before,
        "restored state differs from the live one"
    );
    drop(restored_store);

    // ── 3. Moteur neuf sur la copie, clé rechargée depuis l'enveloppe ───
    let keys = tempfile::tempdir()?;
    let envelope = keys.path().join("node.key.enc");
    let pass_file = keys.path().join("passphrase");
    const PASS: &str = "drill passphrase, long enough";
    seal_wallet_to_file(&a.admin_wallet, PASS, envelope.to_str().unwrap())?;
    write_private_file(pass_file.to_str().unwrap(), format!("{PASS}\n").as_bytes())?;

    let b = boot_sandbox_with(SandboxOptions {
        rocks_path: Some(restored.clone()),
        node_key_envelope: Some(NodeKeyEnvelope {
            path: envelope,
            passphrase_file: pass_file,
        }),
        ..opts()
    })
    .await?;

    let b_admin = b.get_balance("main", &b.admin_addr).await?;
    let b_bob = b.get_balance("main", &bob_addr).await?;
    println!("restored engine: admin={b_admin} bob={b_bob}");
    assert_eq!(b_admin, bal_admin);
    assert_eq!(b_bob, bal_bob);
    let (st, info) = b.admin_get("/v1/coordinator/info").await;
    println!(
        "restored /v1/coordinator/info → {st} is_coordinator={}",
        info["is_coordinator"]
    );
    assert!(st.is_success());
    assert_eq!(info["is_coordinator"], json!(true));

    // Le moteur restauré écrit : un nouveau bloc signé par la clé rechargée.
    let blocks_before = b.state.store.block_count().await?;
    let mint = b.faucet_mint(None, &bob_addr, "3").await?;
    drain(&b).await;
    let blocks_after = b.state.store.block_count().await?;
    let b_bob2 = b.get_balance("main", &bob_addr).await?;
    println!("new block {mint}: blocks {blocks_before} → {blocks_after}, bob {b_bob} → {b_bob2}");
    assert!(
        blocks_after > blocks_before,
        "no block persisted after restore"
    );
    assert_eq!(b_bob2, b_bob + Decimal::from(3));
    let wb = b
        .state
        .srv
        .adapter_arc()
        .get_block(&mint)
        .await?
        .context("new block not found")?;
    println!("new block signer = {}…", &wb.signer_pk_hex[..24]);
    assert!(
        wb.signer_pk_hex
            .eq_ignore_ascii_case(&a.admin_wallet.public_key_hex)
    );
    Ok(())
}
