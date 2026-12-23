//! Sandbox de production en processus, partagé par les tests d'intégration
//! de `pms-server` (`dag_sandbox.rs`, `closed_loop_profile.rs`).
//!
//! Démarre un moteur PMS complet dans le processus de test : `LedgerManager`
//! (RocksDB multi-préfixe dans un dossier temporaire), `CoreAdapter`,
//! `Server`, `AppState` construit comme en production, tâches de fond
//! (distribution des frais, règlement des réserves, alignement des ledgers,
//! jour du DAG), écouteur de contrats, et le vrai routeur axum sur un port TCP
//! aléatoire.
//!
//! ```text
//!   boot_sandbox() → Sandbox
//!   ├─ LedgerManager::bootstrap()    // Multi-prefix RocksDB (main)
//!   ├─ CoreAdapter (from main instance)
//!   ├─ Server::new(adapter, ledger_mgr)
//!   ├─ AppState (full production-like)
//!   ├─ spawn_fee_distributor_task()   // 2s interval
//!   ├─ activity cache invalidation loop (EventBus)
//!   └─ axum::serve on random port
//! ```
//!
//! Inclus par `mod sandbox;` : un sous-dossier de `tests/` n'est pas une cible
//! de test à lui seul.

#![allow(dead_code)]

use anyhow::{Context, Result};
use pms_config::{ServerConfig, TreasuryWallets, load_config};
use pms_server::api::{
    AppState, build_api_router, spawn_chain_day_task,
    spawn_fee_distributor_task, spawn_ledger_profile_sync_task, spawn_sponsor_settlement_task,
};
use pms_server::stats::Stats;
use pms_server::{Server, resolve_admin_token};
use pms_testkit::forge_signed_wire_block_for_test;
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::WireMeta;
use reqwest::Client;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::time::sleep;

// ============================================================================
// SANDBOX STRUCT
// ============================================================================

/// Production-like PMS engine running in-process.
///
/// Holds the server handle, HTTP client, admin wallet, and helper methods
/// for creating ledgers, minting, sending transactions, and querying balances.
/// Drop-safe: the tempdir is kept alive for the lifetime of the sandbox.
pub struct Sandbox {
    pub base_url: String,
    pub client: Client,
    pub admin_wallet: Wallet,
    pub admin_addr: String,
    pub admin_token: String,
    #[allow(dead_code)]
    pub network_id: String,
    /// Wire metadata (network_id + protocol_version) for hand-forging blocks
    /// submitted via `/submit/block` in adversarial tests. Populated at boot
    /// from the running config so forged blocks match the engine's expectations.
    #[allow(dead_code)]
    pub wire_meta: WireMeta,
    /// Kept alive so RocksDB data directory persists for the test duration.
    pub _tmp: tempfile::TempDir,
    /// Server task handle — aborted on drop.
    pub _server_handle: tokio::task::JoinHandle<()>,
    /// P2P server handle (multi-engine cluster mode only). `None` when the
    /// sandbox was booted via `boot_sandbox()` (single engine, no P2P).
    pub _p2p_handle: Option<tokio::task::JoinHandle<()>>,
    /// Reference to the underlying `Server` so multi-engine tests can
    /// invoke `connect_to_peer` and `get_p2p_peers`. `None` for the
    /// single-engine path.
    pub server_arc: Option<Arc<Server>>,
    /// P2P bind address (`127.0.0.1:<port>`). `None` for single-engine.
    pub p2p_addr: Option<String>,
    /// Cluster index (0 = coordinator, ≥1 = follower). `None` for single-engine.
    pub cluster_idx: Option<usize>,
    /// L'`AppState` du ledger main, pour appeler en direct une fonction du
    /// moteur que seul le démarrage ou une tâche de fond invoque
    /// (ex. `launch_guard::enforce_launch_profile`).
    pub state: AppState,
}

impl Sandbox {
    // ── HTTP helpers ──────────────────────────────────────────────────

    /// POST with admin Bearer token to a global endpoint.
    pub async fn admin_post(&self, path: &str, body: Value) -> (reqwest::StatusCode, Value) {
        let resp = self
            .client
            .post(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.admin_token)
            .json(&body)
            .send()
            .await
            .expect("HTTP POST failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// POST with admin Bearer token to a per-ledger endpoint.
    pub async fn admin_post_ledger(
        &self,
        ledger_id: &str,
        path: &str,
        body: Value,
    ) -> (reqwest::StatusCode, Value) {
        let url = format!("{}/l/{}{}", self.base_url, ledger_id, path);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.admin_token)
            .json(&body)
            .send()
            .await
            .expect("HTTP POST (ledger) failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// POST without auth (public endpoint), optionally on a ledger.
    pub async fn post(
        &self,
        ledger_id: Option<&str>,
        path: &str,
        body: Value,
    ) -> (reqwest::StatusCode, Value) {
        let url = match ledger_id {
            Some(lid) => format!("{}/l/{}{}", self.base_url, lid, path),
            None => format!("{}{}", self.base_url, path),
        };
        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .expect("HTTP POST failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// POST (public, on a specific ledger path).
    pub async fn post_ledger(
        &self,
        ledger_id: &str,
        path: &str,
        body: Value,
    ) -> (reqwest::StatusCode, Value) {
        self.post(Some(ledger_id), path, body).await
    }

    /// GET with admin Bearer token.
    #[allow(dead_code)]
    pub async fn admin_get(&self, path: &str) -> (reqwest::StatusCode, Value) {
        let resp = self
            .client
            .get(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.admin_token)
            .send()
            .await
            .expect("HTTP GET failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// DELETE with admin Bearer token.
    #[allow(dead_code)]
    pub async fn admin_delete(&self, path: &str) -> (reqwest::StatusCode, Value) {
        let resp = self
            .client
            .delete(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.admin_token)
            .send()
            .await
            .expect("HTTP DELETE failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// GET on a public (unauthenticated) endpoint.
    #[allow(dead_code)]
    pub async fn public_get(&self, path: &str) -> (reqwest::StatusCode, Value) {
        let resp = self
            .client
            .get(format!("{}{}", self.base_url, path))
            .send()
            .await
            .expect("HTTP GET failed");
        let status = resp.status();
        let json = resp.json::<Value>().await.unwrap_or(json!({}));
        (status, json)
    }

    /// Crée une clé API (`POST /admin/api-keys`, token opérateur) et rend la
    /// clé en clair. Attention : un magasin de clés non vide ferme les routes
    /// à clé aux requêtes sans en-tête ; voir [`Self::use_api_key`].
    #[allow(dead_code)]
    pub async fn create_api_key(&self, label: &str, scopes: &[&str]) -> Result<String> {
        let (st, body) = self
            .admin_post("/admin/api-keys", json!({ "label": label, "scopes": scopes }))
            .await;
        anyhow::ensure!(st == reqwest::StatusCode::CREATED, "api key {label}: {st} {body}");
        Ok(body["key"].as_str().context("api key in response")?.to_string())
    }

    /// Fait envoyer `X-API-Key: key` à chaque requête du client HTTP de la
    /// sandbox, comme une application déployée. Nécessaire dès que le store de
    /// clés n'est plus vide : en mode Dev, seul un store VIDE laisse passer les
    /// routes à clé sans en-tête.
    pub fn use_api_key(&mut self, key: &str) -> Result<()> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("X-API-Key", reqwest::header::HeaderValue::from_str(key)?);
        self.client = sandbox_client(headers)?;
        Ok(())
    }

    // ── High-level operations ────────────────────────────────────────

    /// Create a custom ledger (eden) via the admin API.
    pub async fn create_ledger(
        &self,
        id: &str,
        network_id: &str,
        prefix: &str,
        symbol: &str,
    ) -> Result<Value> {
        let (status, body) = self
            .admin_post(
                "/admin/ledgers/create",
                json!({
                    "id": id,
                    "network_id": network_id,
                    "prefix": prefix,
                    "symbol": symbol,
                }),
            )
            .await;
        println!("   Create ledger '{}': {} — {:?}", id, status, body);
        anyhow::ensure!(
            status.is_success(),
            "Failed to create ledger '{}': {} — {}",
            id,
            status,
            body
        );
        Ok(body)
    }

    /// Deposit PMS into a ledger's gas pool.
    /// Attend que la tâche de règlement des réserves ait soldé la dette d'un
    /// asset (intervalle 2s en sandbox). Renvoie le `settled` observé.
    ///
    /// On sollicite la VRAIE tâche de fond plutôt qu'une fonction interne : elle
    /// porte le garde `read_only` qu'un appel direct court-circuiterait, et
    /// c'est elle qui tournera en production.
    pub async fn await_settlement(&self, asset_id: &str, expected: Decimal) -> Result<Decimal> {
        for _ in 0..40 {
            sleep(Duration::from_millis(250)).await;
            let (_, pool) = self
                .admin_get(&format!("/v1/sponsor/pool/{asset_id}"))
                .await;
            let settled: Decimal = pool["settled"].as_str().unwrap_or("0").parse()?;
            if settled >= expected {
                return Ok(settled);
            }
        }
        anyhow::bail!("le règlement de {asset_id} n'a pas atteint {expected} en 10s")
    }

    /// No-op depuis le protocole 2.9 : le gas pool per-ledger a été retiré.
    /// Conservé pour que les tests qui l'appelaient restent lisibles — ils
    /// n'avaient besoin QUE de ne pas être bloqués par lui, et ils ne le sont
    /// plus. Le gaz se facture désormais par asset, sur une réserve adossée.
    pub async fn deposit_gas_pool(&self, _ledger_id: &str, _amount: &str) -> Result<()> {
        Ok(())
    }

    /// Faucet mint PMS on a specific ledger (or main if None).
    pub async fn faucet_mint(&self, ledger_id: Option<&str>, to: &str, amount: &str) -> Result<String> {
        let body = json!({ "to": to, "amount": amount });
        let (status, resp) = match ledger_id {
            Some(lid) => self.admin_post_ledger(lid, "/admin/faucet", body).await,
            None => self.admin_post("/admin/faucet", body).await,
        };
        let label = ledger_id.unwrap_or("main");
        println!(
            "   Faucet mint {} PMS on '{}' to {}...: {} — {:?}",
            amount,
            label,
            &to[..20.min(to.len())],
            status,
            resp
        );
        anyhow::ensure!(
            status.is_success(),
            "Faucet mint failed on '{}': {} — {}",
            label,
            status,
            resp
        );
        Ok(resp["block_id"].as_str().unwrap_or("unknown").to_string())
    }

    /// Send PMS via wallet/send-simple on a specific ledger.
    pub async fn send_simple(
        &self,
        ledger_id: Option<&str>,
        private_key_b64: &str,
        to: &str,
        amount: &str,
    ) -> Result<Value> {
        let body = json!({
            "private_key_b64": private_key_b64,
            "to": to,
            "amount": amount,
        });
        let (status, resp) = self.post(ledger_id, "/v1/wallet/send-simple", body).await;
        anyhow::ensure!(
            status.is_success(),
            "send-simple failed: {} — {}",
            status,
            resp
        );
        Ok(resp)
    }

    /// Trigger manual fee distribution.
    pub async fn distribute_fees(&self) -> Result<Value> {
        let (status, body) = self.admin_post("/admin/distribute_fees", json!({})).await;
        println!("   Distribute fees: {} — {:?}", status, body);
        anyhow::ensure!(
            status.is_success(),
            "Fee distribution failed: {} — {}",
            status,
            body
        );
        Ok(body)
    }

    /// Query PMS balance for an address on a given ledger.
    pub async fn get_balance(&self, ledger_id: &str, address: &str) -> Result<Decimal> {
        let body = json!({
            "address": address,
            "ledger_id": ledger_id,
        });
        // Token opérateur : sous `closed_loop`, un solde ne se lit plus sans
        // preuve du propriétaire (A5) ; ce helper contrôle les soldes.
        let (status, resp) = self.admin_post("/v1/balance", body).await;
        anyhow::ensure!(
            status.is_success(),
            "Balance query failed: {} — {}",
            status,
            resp
        );
        let balance_str = resp["balance"].as_str().unwrap_or("0");
        Ok(Decimal::from_str(balance_str).unwrap_or(Decimal::ZERO))
    }
}

/// Le client HTTP de la sandbox, avec `headers` envoyés sur chaque requête.
pub fn sandbox_client(headers: reqwest::header::HeaderMap) -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(20)
        .pool_idle_timeout(Duration::from_secs(30))
        .default_headers(headers)
        .build()?)
}

// ============================================================================
// WORKSPACE ROOT HELPER
// ============================================================================

/// Find workspace root via CARGO_MANIFEST_DIR (two levels up from crate dir).
pub fn get_workspace_root() -> PathBuf {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let crate_dir = std::path::Path::new(&manifest_dir);
    crate_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("Failed to find workspace root")
        .to_path_buf()
}

/// Upsert a `[fees]` key in a generated TOML config string: strip any existing
/// line for `key`, then re-insert `key = value_toml` right after the `[fees]`
/// header. `value_toml` is the already-formatted RHS (e.g. `8` or `"1"`).
pub fn upsert_fees_key(config: String, key: &str, value_toml: &str) -> String {
    let mut out = String::new();
    for line in config.lines() {
        if line.trim_start().starts_with(key) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.replace("[fees]", &format!("[fees]\n{key} = {value_toml}"))
}

// ============================================================================
// BOOT SANDBOX
// ============================================================================

/// Boots a production-like PMS engine in-process.
///
/// - Multi-prefix RocksDB in a temp directory
/// - LedgerManager with "main" ledger
/// - Full AppState with fee pool registry, contract event bus
/// - Fee distribution task (2s interval for fast testing)
/// - Activity cache invalidation wired on the main EventBus
/// - Axum server on a random port (HTTP, no TLS)
pub async fn boot_sandbox() -> Result<Sandbox> {
    boot_sandbox_with(SandboxOptions::default()).await
}

/// Variantes de démarrage de la sandbox.
///
/// `PMS_CONFIG` est une variable de PROCESSUS, relue par `CoreAdapter::new` :
/// tous les tests d'un même binaire doivent donc démarrer avec les MÊMES
/// options (un fichier de config par binaire, cf. `config_file`).
#[derive(Debug, Clone, Default)]
pub struct SandboxOptions {
    /// Remplace la section `[launch]` (et ses sous-tables `[launch.*]`) de
    /// `config.local.toml` par ce texte TOML. `None` = section d'origine
    /// (`profile = "open"`).
    pub launch_toml: Option<String>,
    /// Fichier de config généré, relatif à la racine du workspace (git-ignoré).
    /// `None` = `etc/config/config.bench.toml`.
    pub config_file: Option<&'static str>,
    /// Démarre aussi le listener P2P sur un port libre, avec ces clés de nœud
    /// dans `[p2p] allowed_node_keys`. `None` = pas de P2P.
    pub p2p_allowed_node_keys: Option<Vec<String>>,
    /// `[fees] treasury_addresses = [<adresse de l'admin>]` : la trésorerie
    /// (qui reçoit la genèse `closed_loop`, les saisies, sa part de frais) est
    /// le wallet de l'opérateur de la sandbox, dont le test détient la clé. Sans
    /// cela, elle est l'adresse fixe de `config.local.toml`.
    pub treasury_is_admin: bool,
    /// Ouvre CETTE base RocksDB au lieu d'une base neuve en dossier temporaire
    /// (exercice de restauration, B4b : un checkpoint recopié dans un dossier
    /// vide). `None` = base neuve.
    pub rocks_path: Option<PathBuf>,
    /// Plafond du WAL de RocksDB (`[rocks] max_total_wal_size_mb`, 0.39.0
    /// B6), quand le test le fait varier ; `None` = la config.
    pub max_total_wal_size_mb: Option<u64>,
    /// Charge la clé du nœud depuis cette enveloppe chiffrée par la VRAIE
    /// politique de démarrage (`pms_server::node_identity::load_node_identity_with`)
    /// au lieu de reprendre le wallet admin en mémoire. La clé doit être celle
    /// de l'admin (Coordinator de la sandbox) : le démarrage le vérifie.
    pub node_key_envelope: Option<NodeKeyEnvelope>,
}

/// Enveloppe chiffrée de la clé du nœud et fichier de sa passphrase.
#[derive(Debug, Clone)]
pub struct NodeKeyEnvelope {
    /// Enveloppe `tools-cli encrypt-coordinator-key` / `seal_wallet_to_file`.
    pub path: PathBuf,
    /// Fichier lu comme `PMS_COORDINATOR_KEY_PASSPHRASE_FILE`.
    pub passphrase_file: PathBuf,
}

/// Retire de `config` la table `[launch]` et ses sous-tables `[launch.*]`,
/// puis ajoute `launch_toml` à la fin.
pub fn replace_launch_section(config: &str, launch_toml: &str) -> String {
    let mut out = String::new();
    let mut in_launch = false;
    for line in config.lines() {
        let t = line.trim_start();
        if t.starts_with('[') {
            in_launch = t.starts_with("[launch]") || t.starts_with("[launch.");
        }
        if !in_launch {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push('\n');
    out.push_str(launch_toml);
    out.push('\n');
    out
}

/// [`boot_sandbox`] avec des [`SandboxOptions`].
///
/// Comme `serve_api`, la vraie garde de démarrage
/// (`launch_guard::enforce_launch_profile`) s'exécute AVANT les tâches de fond
/// et avant de servir HTTP : avec `[launch] profile = "closed_loop"`, c'est elle
/// qui écrit l'entrée en boucle, la genèse et `[launch.limits]` au DAG. Avec le
/// `[launch] profile = "open"` d'origine, elle ne forge rien.
pub async fn boot_sandbox_with(opts: SandboxOptions) -> Result<Sandbox> {
    let root = get_workspace_root();

    // ── 1. Set CWD to workspace root (relative config paths) ─────────
    std::env::set_current_dir(&root).expect("Failed to set CWD to workspace root");

    // ── 2. Load admin wallet FIRST (needed for coordinator key in config) ──
    let admin_wallet_path = root.join("etc/pms/admin-wallet.json");
    anyhow::ensure!(
        admin_wallet_path.exists(),
        "Admin wallet not found: {:?}",
        admin_wallet_path
    );
    let admin_wallet = Wallet::load_from_file(admin_wallet_path.to_string_lossy().as_ref())
        .map_err(|e| anyhow::anyhow!("Failed to load admin wallet: {}", e))?;
    let admin_addr = admin_wallet.get_address("8e");
    let admin_pk = admin_wallet.encoded_public_key();

    // ── 3. Generate sandbox config (Dev mode, fast fee distribution) ──
    // IMPORTANT: CoreAdapter::new() calls load_config() internally, so the
    // config file must contain the correct coordinator_public_key BEFORE
    // LedgerManager::bootstrap creates the CoreAdapter.
    let config_src = std::fs::read_to_string(root.join("etc/config/config.local.toml"))
        .context("Failed to read config.local.toml")?;

    let config_bench: String = config_src
        .lines()
        .map(|l| {
            let trimmed = l.trim_start();
            // Replace coordinator keys with admin wallet's key
            if trimmed.starts_with("coordinator_public_key")
                && !trimmed.starts_with("coordinator_public_key_")
            {
                return format!("coordinator_public_key = \"{}\"", admin_pk);
            }
            if trimmed.starts_with("coordinator_x25519_public_key") {
                return format!(
                    "coordinator_x25519_public_key = \"{}\"",
                    admin_wallet.x25519_pub_hex()
                );
            }
            // Switch network mode from testnet to dev
            if trimmed.starts_with("mode") && trimmed.contains("testnet") {
                return l.replace("testnet", "dev");
            }
            // Fix prefix: dev mode requires "pms:dev"
            if trimmed.starts_with("prefix") && trimmed.contains("pms:test") {
                return l.replace("pms:test", "pms:dev");
            }
            // Disable single-writer enforcement
            if trimmed.starts_with("enforce_single_writer") {
                return l.replace("true", "false");
            }
            l.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");

    // Ensure enforce_single_writer is set even if not in the original config
    let config_bench = if !config_bench.contains("enforce_single_writer") {
        config_bench.replace(
            "[validation]",
            "[validation]\nenforce_single_writer = false",
        )
    } else {
        config_bench
    };

    // Ensure coordinator key is in the config even if not in original file
    let config_bench = if !config_bench.contains("coordinator_public_key") {
        config_bench.replace(
            "[validation]",
            &format!("[validation]\ncoordinator_public_key = \"{}\"", admin_pk),
        )
    } else {
        config_bench
    };

    // Règlement des réserves de sponsorisation (2.9) : 2s au lieu de 600s, pour
    // que les tests observent le burn différé sans attendre 10 minutes.
    let config_bench = config_bench.replace("[fees]", "[fees]\nsponsor_settle_interval_sec = 2");

    // Add fast fee distribution interval (2s instead of 600s default)
    let config_bench = if config_bench.contains("distribution_interval_sec") {
        // Replace existing value
        let mut result = String::new();
        for line in config_bench.lines() {
            if line.trim_start().starts_with("distribution_interval_sec") {
                result.push_str("distribution_interval_sec = 2\n");
            } else {
                result.push_str(line);
                result.push('\n');
            }
        }
        result
    } else {
        // Append after [fees] section
        config_bench.replace("[fees]", "[fees]\ndistribution_interval_sec = 2")
    };

    // Inject `[fees]` tunables that individual tests request via env vars,
    // without polluting the other sandbox tests. `upsert_fees_key` strips any
    // existing line for the key and re-inserts it under the `[fees]` header.
    // - PMS_TEST_COORD_SHARD_COUNT: enables coordinator sub-address sharding.
    // - PMS_TEST_MINT_FEE_BASE: charges a flat token-mint fee — exercises the
    //   one live coord-shard consumer (`admin_mint_token` → `fee_recipient_address()`),
    //   used by `test_coord_shard_routing_distributes_fees`.
    let config_bench = match std::env::var("PMS_TEST_COORD_SHARD_COUNT")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    {
        Some(n) if n > 0 => upsert_fees_key(config_bench, "coord_shard_count", &n.to_string()),
        _ => config_bench,
    };
    let config_bench = match std::env::var("PMS_TEST_MINT_FEE_BASE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(v) => upsert_fees_key(config_bench, "mint_fee_base", &format!("\"{v}\"")),
        None => config_bench,
    };

    let config_bench = if opts.treasury_is_admin {
        upsert_fees_key(config_bench, "treasury_addresses", &format!("[\"{admin_addr}\"]"))
    } else {
        config_bench
    };
    let config_bench = match &opts.launch_toml {
        Some(launch) => replace_launch_section(&config_bench, launch),
        None => config_bench,
    };

    let bench_config_path = root.join(opts.config_file.unwrap_or("etc/config/config.bench.toml"));
    std::fs::write(&bench_config_path, &config_bench).context("Failed to write bench config")?;

    unsafe {
        std::env::set_var("PMS_CONFIG", bench_config_path.to_string_lossy().as_ref());
    }
    if std::env::var("PMS_ADMIN_TOKEN").is_err() {
        unsafe { std::env::set_var("PMS_ADMIN_TOKEN", "sandbox_test") };
    }

    // ── 4. Load config ───────────────────────────────────────────────
    let mut settings = load_config()?;
    let network_id = settings.network.network_id.clone();

    // Register admin as authorized minter/signer + coordinator
    settings.admin.signer_pubkeys = vec![admin_pk.clone()];
    settings.admin.wallet_addresses = vec![admin_addr.clone()];
    settings.validation.coordinator_public_key = Some(admin_pk.clone());
    let p2p_addr = match &opts.p2p_allowed_node_keys {
        Some(keys) => {
            let port = tokio::net::TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
            let addr = format!("127.0.0.1:{port}");
            settings.p2p.allowed_node_keys = keys.clone();
            settings.p2p.bind_addr = Some(addr.clone());
            Some(addr)
        }
        None => None,
    };

    // ── 4. Create RocksDB in tempdir (or reopen a restored one) ──────
    let tmp = tempfile::tempdir()?;
    let db_path = opts
        .rocks_path
        .clone()
        .unwrap_or_else(|| tmp.path().join("sandbox-rocks"));

    // Override rocks.path BEFORE LedgerManager::bootstrap reads it
    settings.rocks.path = db_path.to_string_lossy().into();
    if let Some(mb) = opts.max_total_wal_size_mb {
        settings.rocks.max_total_wal_size_mb = mb;
    }

    // ── 5. Bootstrap LedgerManager (multi-prefix, creates "main") ────
    let mgr = pms_ledger::LedgerManager::bootstrap(&settings)
        .await
        .context("LedgerManager::bootstrap failed")?;

    let main_instance = mgr
        .default_ledger()
        .context("No default (main) ledger after bootstrap")?;

    let store = main_instance.store.clone();
    let adapter = main_instance.adapter.clone();

    // ── 6. Node wallet (signs blocks, receives coordinator fees) ─────
    let node_wallet = match &opts.node_key_envelope {
        None => Arc::new(pms_wallet::NodeIdentity::software(admin_wallet.clone())?),
        Some(env) => {
            let secrets = pms_config::SecretSettings {
                node_identity_key_encrypted_path: Some(env.path.to_string_lossy().into()),
                strict_key_permissions: true,
                ..Default::default()
            };
            let pass_file = env.passphrase_file.to_string_lossy().to_string();
            let (wallet, source) = pms_server::node_identity::load_node_identity_with(
                &secrets,
                &settings.network.mode,
                settings.validation.coordinator_public_key.as_deref(),
                settings.validation.coordinator_x25519_public_key.as_deref(),
                &|k| (k == pms_wallet::node_key::PASSPHRASE_FILE_ENV).then(|| pass_file.clone()),
            )?;
            anyhow::ensure!(
                wallet.encoded_public_key() == admin_pk,
                "sealed node key is not the sandbox Coordinator key"
            );
            eprintln!("[sandbox] node key loaded from {source}");
            Arc::new(wallet)
        }
    };

    // ── 7. Server (with LedgerManager for /l/{id} routes) ────────────
    let mgr = Arc::new(mgr);
    let srv = Server::new(
        adapter,
        &settings.network.network_id,
        settings.network.protocol_version,
        node_wallet.clone(),
        &settings.p2p,
        Some(mgr.clone()),
    );
    // Comme `bin/main.rs` : le TOML qui attend `closed_loop` suffit à exiger
    // la preuve de clé des pairs (A5b).
    srv.expect_closed_loop(settings.launch.profile == Some(pms_config::LaunchProfile::ClosedLoop));
    let p2p_handle = p2p_addr.clone().map(|addr| {
        let srv_listen = srv.clone();
        tokio::spawn(async move {
            if let Err(e) = srv_listen.listen(&addr).await {
                eprintln!("   SANDBOX P2P listener exited: {e}");
            }
        })
    });

    // ── 8. Resolve admin token ───────────────────────────────────────
    let admin_token = settings
        .auth
        .admin_api_token
        .as_deref()
        .and_then(resolve_admin_token)
        .unwrap_or_else(|| "sandbox_test".to_string());

    // ── 9. Fee pool registry + EventBus ──────────────────────────────
    let fee_pool_registry = Arc::new(pms_server::fee_pool::FeePoolRegistry::new());
    let main_fee_pool = fee_pool_registry.get_or_create("main");
    let main_store_for_contracts: Arc<dyn pms_storage::ContractStorage> = store.clone();
    let main_event_bus = srv.adapter_arc().event_bus();

    // Coordinator shard wallets — same logic as api/serve.rs but in
    // the in-process sandbox boot path. When [fees].coord_shard_count
    // = 0 (default), the vec stays empty and fee handlers fall back
    // to admin.wallet_addresses[0].
    // Comme serve.rs (B4c) : depuis les secrets du nœud ; vide si le compte vaut 0.
    let coord_shard_wallets: Vec<pms_wallet::Wallet> =
        node_wallet.coord_shards(settings.fees.coord_shard_count)?;

    let cfg = Arc::new(ServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        api_addr: "127.0.0.1:0".into(),
        tls: settings.tls.clone(),
        api_tls_enabled: false,
        network: settings.network.clone(),
        auth: settings.auth.clone(),
    });

    // ── 10. Build AppState (mirrors api.rs production construction) ───
    let state = AppState {
        srv,
        _cfg: cfg,
        _ready: Arc::new(AtomicBool::new(true)),
        stats: Arc::new(Stats::new()),
        store: store.clone(),
        admin_token: Some(admin_token.clone()),
        node_wallet: node_wallet.clone(),
        settings: Arc::new(settings.clone()),
        allowed_networks: vec![],
        treasury_wallets: TreasuryWallets::empty(),
        node_registry: pms_server::node_registry::create_registry(),
        fee_pool: main_fee_pool,
        fee_pool_registry,
        api_key_store: pms_server::api_keys::create_api_key_store(None)
            .expect("empty api key store must work"),
        ledger_mgr: Some(mgr),
        ledger_id: "main".into(),
        effective_fees: Arc::new(pms_server::api_fn::tx_helpers::resolve_effective_fees(
            &settings.fees,
            None,
        )),
        activity_cache: Arc::new(pms_server::api_fn::activity::ActivityCache::new(1_000, 30)),
        tps_tracker: Arc::new(pms_economics::dynamic_fee::TpsTracker::new(60)),
        contract_event_bus: main_event_bus.clone(),
        contract_store: main_store_for_contracts,
        compliance_lock: Arc::new(tokio::sync::Mutex::new(())),
        coord_shard_wallets: std::sync::Arc::new(coord_shard_wallets),
        coord_shard_round_robin: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        read_only: std::sync::Arc::new(pms_server::read_only::ReadOnlyMode::new()),
        webhook_store: pms_server::api_fn::webhooks::WebhookStore::new(),
        emission_gate: Arc::new(pms_server::emission::EmissionGate::load(&store)),
        authority_requests: Default::default(),
    };

    // ── 10b. Garde du profil de lancement — même appel, même place que
    // `serve_api` (avant les tâches de fond et avant de servir HTTP).
    pms_server::api::launch_guard::enforce_launch_profile(&state, &settings)
        .await
        .context("launch guard refused to start")?;

    // ── 11. Spawn fee distributor task (2s interval) ─────────────────
    spawn_fee_distributor_task(state.clone());
    spawn_sponsor_settlement_task(state.clone());
    spawn_ledger_profile_sync_task(state.clone());
    spawn_chain_day_task(state.clone());
    // Versement des récompenses aux détenteurs (0.40.0 B3e), comme en prod.
    pms_server::api::spawn_holder_reward_payout_task(state.clone());

    // ── 12. Activity cache invalidation on the main EventBus ─────────
    if let Some(bus) = main_event_bus {
        // Invalidation du cache d'activité (cf. `run_cache_invalidation_loop`).
        // Sans elle, la 2e requête d'activité sur une adresse renvoie la réponse
        // figée de la 1re pendant 30 s — un bloc correctement indexé reste
        // invisible. C'est exactement ce que reproduisait
        // `test_sponsor_movements_appear_in_activity`.
        tokio::spawn(pms_server::api_fn::activity::run_cache_invalidation_loop(
            state.activity_cache.clone(),
            bus.subscribe(),
        ));
    }

    // ── 13. Build router + bind to random port ───────────────────────
    let app = build_api_router(state.clone(), &settings);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base_url = format!("http://{}", addr);

    let server_handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        {
            eprintln!("   SANDBOX SERVER ERROR: {}", e);
        }
    });

    // Give the server a moment to start
    sleep(Duration::from_millis(200)).await;

    if server_handle.is_finished() {
        anyhow::bail!("Sandbox server exited immediately — check for panics");
    }

    // ── 14. Wait for API readiness ───────────────────────────────────
    let client = sandbox_client(reqwest::header::HeaderMap::new())?;

    println!("   Waiting for API readiness...");
    let mut ready = false;
    for i in 0..60 {
        match client.get(format!("{}/livez", base_url)).send().await {
            Ok(resp) if resp.status().is_success() => {
                ready = true;
                break;
            }
            Ok(resp) => {
                if i % 10 == 0 {
                    println!("   /livez returned {} (attempt {}/60)", resp.status(), i);
                }
            }
            Err(e) => {
                if i % 10 == 0 {
                    println!("   Waiting... ({}/60): {}", i, e);
                }
            }
        }
        if server_handle.is_finished() {
            anyhow::bail!("Sandbox server crashed while waiting for readiness");
        }
        sleep(Duration::from_millis(200)).await;
    }
    anyhow::ensure!(ready, "Sandbox server not ready after 12s");

    println!("╔═══════════════════════════════════════════════════════════╗");
    println!("║  PMS DAG Sandbox — Production Simulation                 ║");
    println!("╚═══════════════════════════════════════════════════════════╝");
    println!("   Server:     {}", base_url);
    println!("   Network:    {} (dev mode)", network_id);
    println!(
        "   Admin:      {}...{}",
        &admin_addr[..12],
        &admin_addr[admin_addr.len() - 8..]
    );
    println!("   Fee dist:   every 2s");
    println!();

    Ok(Sandbox {
        state,
        base_url,
        client,
        admin_wallet,
        admin_addr,
        admin_token,
        wire_meta: WireMeta::from(&settings),
        network_id,
        _tmp: tmp,
        _server_handle: server_handle,
        _p2p_handle: p2p_handle,
        server_arc: None,
        p2p_addr,
        cluster_idx: None,
    })
}

impl Sandbox {
    /// Query all UTXOs for an address on a given ledger.
    /// Returns (asset_id, amount) pairs for inspection.
    pub async fn get_utxos(
        &self,
        ledger_id: &str,
        address: &str,
    ) -> Result<Vec<(Option<String>, Decimal)>> {
        let url = match ledger_id {
            "main" => format!("{}/v1/wallet/{}/utxos", self.base_url, address),
            lid => format!("{}/l/{}/v1/wallet/{}/utxos", self.base_url, lid, address),
        };
        // Token opérateur : sous `closed_loop`, les UTXOs d'une adresse ne se
        // lisent plus sans preuve du propriétaire (A5). Ces helpers servent au
        // contrôle des soldes, pas à tester l'accès.
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.admin_token)
            .send()
            .await
            .context("GET utxos failed")?;
        let status = resp.status();
        let json: Value = resp.json().await.unwrap_or(json!({}));
        anyhow::ensure!(
            status.is_success(),
            "UTXOs query failed: {} — {}",
            status,
            json
        );

        let utxos = json["utxos"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|u| {
                        let asset_id = u["asset_id"].as_str().map(|s| s.to_string());
                        let amount = u["amount"]
                            .as_str()
                            .and_then(|s| Decimal::from_str(s).ok())
                            .unwrap_or(Decimal::ZERO);
                        (asset_id, amount)
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(utxos)
    }

    /// Sum UTXOs for a specific asset_id on a ledger.
    pub async fn get_asset_balance(
        &self,
        ledger_id: &str,
        address: &str,
        asset_id: Option<&str>,
    ) -> Result<Decimal> {
        let utxos = self.get_utxos(ledger_id, address).await?;
        let total: Decimal = utxos
            .iter()
            .filter(|(aid, _)| aid.as_deref() == asset_id)
            .map(|(_, amount)| *amount)
            .sum();
        Ok(total)
    }

    /// Register a smart contract via POST /admin/contracts.
    pub async fn register_contract(&self, body: Value) -> Result<String> {
        let (status, resp) = self.admin_post("/admin/contracts", body).await;
        println!("   Register contract: {} — {:?}", status, resp);
        anyhow::ensure!(
            status.is_success(),
            "Contract registration failed: {} — {}",
            status,
            resp
        );
        Ok(resp["contract_id"]
            .as_str()
            .unwrap_or("unknown")
            .to_string())
    }

    /// Create the custom token `asset_id` (8 decimals, no `max_supply`) on
    /// `ledger_id` if it does not exist yet, then mint `amount` of it to `to`
    /// (`/l/{id}/admin/tokens/create` then `/admin/tokens/mint`).
    pub async fn create_and_mint_token(
        &self,
        ledger_id: &str,
        asset_id: &str,
        symbol: &str,
        to: &str,
        amount: &str,
    ) -> Result<()> {
        let (status, resp) = self
            .admin_post_ledger(
                ledger_id,
                "/admin/tokens/create",
                json!({ "asset_id": asset_id, "symbol": symbol, "name": symbol, "decimals": 8 }),
            )
            .await;
        println!("   Create {asset_id} on '{ledger_id}': {status} — {resp:?}");
        anyhow::ensure!(
            status.is_success() || status == reqwest::StatusCode::CONFLICT,
            "{asset_id} create failed: {status} — {resp}"
        );
        let (status, resp) = self
            .admin_post_ledger(
                ledger_id,
                "/admin/tokens/mint",
                json!({ "asset_id": asset_id, "to": to, "amount": amount }),
            )
            .await;
        println!("   Mint {amount} {symbol} → {to}: {status} — {resp:?}");
        anyhow::ensure!(status.is_success(), "{asset_id} mint failed: {status} — {resp}");
        Ok(())
    }

    /// [`Self::create_and_mint_token`] for the game token `edenite` (EDN).
    /// Since 0.36.0 a cube burn credits nothing; tests that need EDN in a
    /// wallet fund it this way.
    pub async fn mint_edenite(&self, ledger_id: &str, to: &str, amount: &str) -> Result<()> {
        self.create_and_mint_token(ledger_id, "edenite", "EDN", to, amount)
            .await
    }

    /// Mint an NFT on a ledger via POST /l/{id}/admin/nft/mint.
    pub async fn mint_nft(
        &self,
        ledger_id: &str,
        token_id: &str,
        owner_address: &str,
        owner_x25519_pubkey: &str,
        metadata: Value,
    ) -> Result<String> {
        let body = json!({
            "token_id": token_id,
            "owner_address": owner_address,
            "owner_x25519_pubkey": owner_x25519_pubkey,
            "metadata": metadata,
        });
        let (status, resp) = self
            .admin_post_ledger(ledger_id, "/admin/nft/mint", body)
            .await;
        anyhow::ensure!(
            status.is_success(),
            "NFT mint failed: {} — {}",
            status,
            resp
        );
        Ok(resp["block_id"].as_str().unwrap_or("unknown").to_string())
    }

    /// Burn an NFT on a ledger via POST /l/{id}/v1/nft/burn-simple.
    pub async fn burn_nft_simple(
        &self,
        ledger_id: &str,
        private_key_b64: &str,
        token_id: &str,
    ) -> Result<String> {
        let body = json!({
            "private_key_b64": private_key_b64,
            "token_id": token_id,
        });
        let (status, resp) = self
            .post_ledger(ledger_id, "/v1/nft/burn-simple", body)
            .await;
        anyhow::ensure!(
            status.is_success(),
            "NFT burn failed: {} — {}",
            status,
            resp
        );
        Ok(resp["block_id"].as_str().unwrap_or("unknown").to_string())
    }

    /// Query the supply endpoint for a ledger, optionally for a specific asset.
    pub async fn get_supply(&self, ledger_id: &str, asset_id: Option<&str>) -> Result<Value> {
        let url = match ledger_id {
            "main" => match asset_id {
                Some(a) => format!("{}/v1/supply?asset_id={}", self.base_url, a),
                None => format!("{}/v1/supply", self.base_url),
            },
            lid => match asset_id {
                Some(a) => format!("{}/l/{}/v1/supply?asset_id={}", self.base_url, lid, a),
                None => format!("{}/l/{}/v1/supply", self.base_url, lid),
            },
        };
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.admin_token) // lecture gardée sous closed_loop (A5)
            .send()
            .await
            .context("GET supply failed")?;
        let status = resp.status();
        let json: Value = resp.json().await.unwrap_or(json!({}));
        anyhow::ensure!(
            status.is_success(),
            "Supply query failed: {} — {}",
            status,
            json
        );
        Ok(json)
    }

    /// Send a token (with asset_id) via wallet/send-simple on a ledger.
    pub async fn send_asset(
        &self,
        ledger_id: &str,
        private_key_b64: &str,
        to: &str,
        amount: &str,
        asset_id: &str,
    ) -> Result<Value> {
        let body = json!({
            "private_key_b64": private_key_b64,
            "to": to,
            "amount": amount,
            "asset_id": asset_id,
        });
        let (status, resp) = self
            .post_ledger(ledger_id, "/v1/wallet/send-simple", body)
            .await;
        anyhow::ensure!(
            status.is_success(),
            "send_asset failed: {} — {}",
            status,
            resp
        );
        Ok(resp)
    }
}

impl Sandbox {
    /// Fetch UTXO refs `(OutputId, asset_id, amount)` for hand-building txs in
    /// adversarial settlement tests. Parses `txId`/`outIdx` from the utxos endpoint.
    pub async fn get_utxo_refs(
        &self,
        ledger_id: &str,
        address: &str,
    ) -> Result<Vec<(pms_types::OutputId, Option<String>, Decimal)>> {
        let url = match ledger_id {
            "main" => format!("{}/v1/wallet/{}/utxos", self.base_url, address),
            lid => format!("{}/l/{}/v1/wallet/{}/utxos", self.base_url, lid, address),
        };
        // Token opérateur : sous `closed_loop`, les UTXOs d'une adresse ne se
        // lisent plus sans preuve du propriétaire (A5). Ces helpers servent au
        // contrôle des soldes, pas à tester l'accès.
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.admin_token)
            .send()
            .await
            .context("GET utxos failed")?;
        let json: Value = resp.json().await.unwrap_or(json!({}));
        let refs = json["utxos"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|u| {
                        let txid = u["txId"].as_str()?.to_string();
                        let index = u["outIdx"].as_u64()? as u32;
                        let asset_id = u["asset_id"].as_str().map(|s| s.to_string());
                        let amount = u["amount"]
                            .as_str()
                            .and_then(|s| Decimal::from_str(s).ok())?;
                        Some((pms_types::OutputId { txid, index }, asset_id, amount))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(refs)
    }

    /// Activity-feed `activity_type` labels for an address (proves the RocksDB
    /// activity index recorded a block — GAP1 audit-trail check).
    pub async fn activity_types(&self, address: &str) -> Result<Vec<String>> {
        let url = format!("{}/v1/wallet/{}/activity", self.base_url, address);
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .context("GET activity failed")?;
        let json: Value = resp.json().await.unwrap_or(json!({}));
        Ok(json["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|it| it["activity_type"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Fil d'activité d'une adresse sur le ledger `ledger_id` (`"main"` ou un
    /// ledger custom), lu avec le token opérateur — comme `get_utxos` : sous
    /// `closed_loop`, ces helpers contrôlent ce qui est indexé, pas l'accès.
    pub async fn activity_items_on(&self, ledger_id: &str, address: &str) -> Result<Vec<Value>> {
        let url = match ledger_id {
            "main" => format!("{}/v1/wallet/{}/activity", self.base_url, address),
            lid => format!("{}/l/{}/v1/wallet/{}/activity", self.base_url, lid, address),
        };
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.admin_token)
            .send()
            .await
            .context("GET activity failed")?;
        let status = resp.status();
        let json: Value = resp.json().await.unwrap_or(json!({}));
        anyhow::ensure!(status.is_success(), "activity query failed: {status} — {json}");
        Ok(json["items"].as_array().cloned().unwrap_or_default())
    }

    /// Current DAG tips (parents for a hand-forged block).
    pub async fn tips(&self) -> Result<Vec<String>> {
        self.tips_on(None).await
    }

    /// Tips du ledger `ledger` (`None` = main).
    pub async fn tips_on(&self, ledger: Option<&str>) -> Result<Vec<String>> {
        // Token opérateur : `/v1/dag/tips` exige une clé sous `closed_loop` (A5).
        let (st, body) = match ledger {
            Some(lid) => self.admin_post_ledger(lid, "/v1/dag/tips", json!({ "limit": 1 })).await,
            None => self.admin_post("/v1/dag/tips", json!({ "limit": 1 })).await,
        };
        anyhow::ensure!(st.is_success(), "tips failed: {st} {body}");
        Ok(body
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// POST un bloc déjà forgé sur `/submit/block` — le chemin sans handler
    /// métier, même chokepoint que le P2P. Renvoie `(statut, raison)` : l'endpoint
    /// répond en texte brut.
    pub async fn submit_wire_block(
        &self,
        ledger: Option<&str>,
        wb: &pms_wire::WireBlock,
    ) -> Result<(reqwest::StatusCode, String)> {
        let url = match ledger {
            Some(lid) => format!("{}/l/{lid}/submit/block", self.base_url),
            None => format!("{}/submit/block", self.base_url),
        };
        let resp = self
            .client
            .post(url)
            .json(wb)
            .send()
            .await
            .context("submit/block")?;
        let status = resp.status();
        Ok((status, resp.text().await.unwrap_or_default()))
    }
}

/// Soumet un `ConfigUpdate` brut signé Coordinator via `/submit/block`.
pub async fn submit_raw_config_update(
    sandbox: &Sandbox,
    update: pms_config::ConfigUpdate,
) -> Result<(reqwest::StatusCode, String)> {
    submit_raw_plain(sandbox, pms_types::PlainPayload::ConfigUpdate(update)).await
}

/// Forge un bloc brut `payload` signé par le Coordinator (la clé la plus
/// privilégiée) et le soumet par `/submit/block` : le chemin qui ne passe par
/// aucun handler, seulement par le consensus.
pub async fn submit_raw_plain(
    sandbox: &Sandbox,
    payload: pms_types::PlainPayload,
) -> Result<(reqwest::StatusCode, String)> {
    submit_raw_plain_on(sandbox, None, payload).await
}

/// [`submit_raw_plain`] sur le ledger `ledger` (`None` = main), au-dessus de
/// ses tips. L'endpoint attend le `network_id` du nœud.
/// Proposition de gouvernance (palier `Policy`) **antidatée de 16 jours** sur
/// `ledger` : son préavis de 15 jours est écoulé (raccourci de test du
/// timelock ; le bloc est signé par le Coordinator).
pub async fn propose_due_on(
    sb: &Sandbox,
    ledger: &str,
    id: &str,
    update: pms_config::ConfigUpdate,
) -> Result<()> {
    propose_tier_due_on(sb, ledger, id, update, pms_config::GovernanceTier::Policy).await
}

/// [`propose_due_on`] puis son application immédiate (desserrage gouverné en test).
pub async fn govern_on(sb: &Sandbox, ledger: &str, id: &str, update: pms_config::ConfigUpdate) -> Result<()> {
    govern_tier_on(sb, ledger, id, update, pms_config::GovernanceTier::Policy).await
}

/// Proposition au palier `tier`, antidatée de la durée du palier plus un jour :
/// le préavis d'un desserrage est écoulé.
pub async fn propose_tier_due_on(
    sb: &Sandbox,
    ledger: &str,
    id: &str,
    update: pms_config::ConfigUpdate,
    tier: pms_config::GovernanceTier,
) -> Result<()> {
    let announced = pms_utils::ts_ms() - tier.default_duration_ms() - pms_config::DAY_MS;
    let (st, r) = submit_raw_plain_on(
        sb,
        Some(ledger),
        pms_types::PlainPayload::GovernanceProposal {
            proposal_id: id.into(),
            update,
            tier,
            reason: "sandbox".into(),
            announced_at_ms: announced,
            enact_after_ms: announced + tier.default_duration_ms(),
            authorization: None,
        },
    )
    .await?;
    anyhow::ensure!(st.is_success(), "{id} proposal: {st} {r}");
    Ok(())
}

/// [`propose_tier_due_on`] puis l'enact — pour un changement de palier
/// `Constitution` (45 jours), comme les récompenses aux détenteurs (0.40.0 B3).
pub async fn govern_tier_on(
    sb: &Sandbox,
    ledger: &str,
    id: &str,
    update: pms_config::ConfigUpdate,
    tier: pms_config::GovernanceTier,
) -> Result<()> {
    propose_tier_due_on(sb, ledger, id, update, tier).await?;
    let (st, r) = submit_raw_plain_on(
        sb,
        Some(ledger),
        pms_types::PlainPayload::GovernanceEnact { proposal_id: id.into(), reason: "sandbox".into() },
    )
    .await?;
    anyhow::ensure!(st.is_success(), "{id} enact: {st} {r}");
    Ok(())
}

pub async fn submit_raw_plain_on(
    sandbox: &Sandbox,
    ledger: Option<&str>,
    payload: pms_types::PlainPayload,
) -> Result<(reqwest::StatusCode, String)> {
    let (st, text, _) =
        submit_plain_signed_by(sandbox, ledger, &sandbox.admin_wallet, payload).await?;
    Ok((st, text))
}

/// Forge un bloc clair signé par `signer` (le Coordinator, ou n'importe quelle
/// clé — le consensus juge) au-dessus des tips de `ledger` et le soumet à
/// `/submit/block`. Renvoie `(statut, raison, id du bloc)`.
pub async fn submit_plain_signed_by(
    sandbox: &Sandbox,
    ledger: Option<&str>,
    signer: &Wallet,
    payload: pms_types::PlainPayload,
) -> Result<(reqwest::StatusCode, String, String)> {
    let wb = forge_signed_wire_block_for_test(
        sandbox.tips_on(ledger).await?,
        &sandbox.wire_meta,
        signer,
        0,
        Some(pms_types::PayloadEnvelope::Plain(payload)),
    );
    let (st, text) = sandbox.submit_wire_block(ledger, &wb).await?;
    Ok((st, text, wb.id))
}

/// Preuve du propriétaire d'une lecture gardée (en-têtes
/// `X-PMS-Owner-{Pubkey,Ts,Sig}`), signée sur `method`, `path` TEL QU'ENVOYÉ et
/// le corps — cf. `read_gate::owner_read_signing_message`. À usage unique.
pub struct OwnerProof {
    /// Clé publique du propriétaire.
    pub pubkey: String,
    /// Horodatage signé (ms).
    pub ts: i64,
    /// Signature.
    pub sig: String,
}

impl OwnerProof {
    /// Signe la requête `method path` de corps `body` avec `signer`.
    pub fn sign(sandbox: &Sandbox, signer: &Wallet, method: &str, path: &str, body: &[u8]) -> Self {
        let ts = pms_utils::ts_ms() as i64;
        let msg = pms_server::api::read_gate::owner_read_signing_message(
            &sandbox.state.settings.network.network_id,
            method,
            path,
            body,
            &signer.public_key_hex,
            ts,
        );
        Self {
            pubkey: signer.public_key_hex.clone(),
            ts,
            sig: signer.sign(&msg).expect("sign owner proof"),
        }
    }

    /// Ajoute les trois en-têtes à `rb`.
    pub fn apply(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        rb.header("X-PMS-Owner-Pubkey", &self.pubkey)
            .header("X-PMS-Owner-Ts", self.ts.to_string())
            .header("X-PMS-Owner-Sig", &self.sig)
    }
}

/// Fait entrer le réseau en `closed_loop` (resserrage instantané, par
/// `/admin/config`, donc par la voie de gouvernance).
pub async fn enter_closed_loop(sandbox: &Sandbox) -> Result<()> {
    let (s, b) = sandbox
        .admin_post("/admin/config", json!({ "SetLaunchProfile": { "profile": "closed_loop" } }))
        .await;
    anyhow::ensure!(s.is_success(), "enter closed_loop: {s} {b}");
    sleep(Duration::from_millis(200)).await;
    Ok(())
}

pub async fn native_supply(sandbox: &Sandbox) -> Result<Decimal> {
    let s = sandbox.get_supply("main", None).await?;
    Ok(Decimal::from_str(s["circulating_supply"].as_str().unwrap_or("0")).unwrap_or(Decimal::ZERO))
}

/// Profil de lancement lu sur `/l/{ledger}/v1/config` (la config de CE ledger).
pub async fn ledger_launch_profile(sandbox: &Sandbox, ledger: &str) -> String {
    // `/v1/config` exige une clé sous `closed_loop` (A5) : lecture opérateur.
    let (_, body) = sandbox.admin_get(&format!("/l/{ledger}/v1/config")).await;
    body["launch_profile"].as_str().unwrap_or("?").to_string()
}

/// Attend (≤ 5 s) que `ledger` soit en `closed_loop` : l'alignement est fait par
/// la tâche du Coordinator, réveillée par l'événement du consensus.
pub async fn wait_ledger_closed(sandbox: &Sandbox, ledger: &str) -> String {
    let mut profile = String::new();
    for _ in 0..50 {
        profile = ledger_launch_profile(sandbox, ledger).await;
        if profile == "closed_loop" {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    profile
}
