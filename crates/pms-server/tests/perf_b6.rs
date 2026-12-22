//! Banc de performance reproductible (0.39.0 B6, `docs/PERF_B6.md`).
//!
//! Moteur complet en process (la sandbox : `LedgerManager`, tâches de fond,
//! HTTP réel), **profil `closed_loop`**, sur un set d'UTXOs préchargé
//! (millions d'UTXOs, adresses chaudes). Chaque scénario monte un palier de
//! débit **offert** (charge en boucle ouverte : une transaction a son heure,
//! qu'elle arrive en retard ou non), et mesure le débit **tenu**, la latence
//! depuis l'heure prévue (sans « coordinated omission »), le retard de
//! l'écriture RocksDB, le CPU et la mémoire du processus, le disque.
//!
//! Scénarios (`PERF_SCENARIO`) :
//!
//! | Scénario | Chemin | Ce qu'il mesure |
//! |---|---|---|
//! | `engine` | `persist_block` en process, blocs du Coordinator pré-forgés | Le plafond du consensus et du stockage, sans HTTP ni signature à chaud |
//! | `http` | `POST /wallet/tx/send` (le chemin du SDK), transactions pré-signées | Le chemin de production d'un wallet : HTTP, validation, chiffrement, forge et signature du bloc |
//! | `game` | `/l/eden/v1/game/settle/{prepare,}` + `POST /wallet/tx/send` | Le profil B1 : règlements de jeu par lots et transferts en parallèle |
//! | `snapshot` | `POST /admin/reserves/snapshot` + preuve | Coût du snapshot de passif (B5) sur le set préchargé |
//!
//! Paramètres (variables d'environnement, valeurs par défaut entre crochets) :
//! `PERF_UTXOS` [1000000] UTXOs de fond, `PERF_HOLDERS` [100000] détenteurs,
//! `PERF_SPENDERS` [64] adresses chaudes qui dépensent, `PERF_RATES`
//! [2000,4000,5000,10000,20000] paliers (tx/s), `PERF_SECS` [30] durée d'un
//! palier, `PERF_LANES` [256] chaînes de blocs en parallèle (`engine`),
//! `PERF_CLIENTS` [256] requêtes HTTP en vol (`http`, `game`),
//! `PERF_GAME_BATCHES` [20] lots de jeu par seconde, `PERF_GAME_PAYOUTS` [64]
//! paiements par lot, `PERF_SETTLE` [1] attendre la fin des compactions
//! RocksDB avant chaque palier (`0` : mesurer la dette de compaction),
//! `PERF_WAL_MB` [config, 1024] plafond du WAL de RocksDB (`0` : la valeur de
//! RocksDB).
//!
//! Le client de charge tourne dans le même processus que le moteur : tout
//! ce qui peut l'être (signature, sérialisation des corps, URL, en-têtes) est
//! fait **avant** la fenêtre de mesure.
//!
//! Résultats : `benchmark_results/perf_b6/<scénario>-<horodatage>.json`.
//! Lancement : `bash scripts/perf-b6.sh <scénario>` (voir le script).

mod sandbox;
use sandbox::*;

use anyhow::{Context, Result};
use pms_config::{ConfigUpdate, Feature};
use pms_storage::PutResult;
use pms_testkit::forge_signed_wire_block_for_test;
use pms_types::{OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::WireBlock;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::time::sleep;

const CONFIG_FILE: &str = "etc/config/config.perf-b6.toml";
const GENESIS: &str = "100000000000";
/// Profil de production, sans limites de transfert (elles ne sont pas l'objet
/// de la mesure : un plafond de 100 transferts par jour arrêterait le banc).
const LAUNCH_TOML: &str = r#"[launch]
profile = "closed_loop"
genesis_supply = "100000000000"
"#;
/// Valeur d'un UTXO de dépense : `signed_transfer` paie 1 et brûle 1 de frais.
const SPEND_UTXO: &str = "10";
/// Valeur d'un UTXO de fond.
const BACKGROUND_UTXO: &str = "5";
/// Outputs par transaction de précharge (le plafond du consensus est 64).
const SPLIT_OUTPUTS: usize = 63;
/// Frais d'une transaction de précharge. Au consensus, un frais natif n'est
/// borné que par `max_fee_per_tx` ; le minimum en points de base est contrôlé
/// par les handlers HTTP, que la précharge ne traverse pas. Les transferts
/// mesurés, eux, paient 1 sur 1 (bien au-dessus du minimum).
const SPLIT_FEE: Decimal = Decimal::ONE;
const GAME_ASSET: &str = "edenite";

// ═══════════════════════════════════════════════════════════════════════════
// Paramètres
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone)]
struct Params {
    utxos: usize,
    holders: usize,
    spenders: usize,
    rates: Vec<u64>,
    secs: u64,
    lanes: usize,
    clients: usize,
    game_batches: u64,
    game_payouts: usize,
    settle: bool,
    wal_mb: Option<u64>,
}

fn env_or<T: FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

impl Params {
    fn from_env() -> Self {
        let rates = std::env::var("PERF_RATES")
            .unwrap_or_else(|_| "2000,4000,5000,10000,20000".into())
            .split(',')
            .filter_map(|r| r.trim().parse().ok())
            .collect();
        Self {
            utxos: env_or("PERF_UTXOS", 1_000_000),
            holders: env_or("PERF_HOLDERS", 100_000),
            spenders: env_or("PERF_SPENDERS", 64),
            rates,
            secs: env_or("PERF_SECS", 30),
            lanes: env_or("PERF_LANES", 256),
            clients: env_or("PERF_CLIENTS", 256),
            game_batches: env_or("PERF_GAME_BATCHES", 20),
            game_payouts: env_or("PERF_GAME_PAYOUTS", 64),
            settle: env_or("PERF_SETTLE", 1u8) != 0,
            wal_mb: std::env::var("PERF_WAL_MB").ok().and_then(|v| v.trim().parse().ok()),
        }
    }

    /// UTXOs de dépense à précharger : un par transaction de tous les paliers.
    fn spend_utxos(&self) -> usize {
        self.rates.iter().map(|r| (*r * self.secs) as usize).sum::<usize>() + 1_000
    }

    fn json(&self) -> Value {
        json!({
            "utxos": self.utxos, "holders": self.holders, "spenders": self.spenders,
            "rates": self.rates, "secs": self.secs, "lanes": self.lanes, "clients": self.clients,
            "game_batches_per_sec": self.game_batches, "game_payouts_per_batch": self.game_payouts,
            "settle": self.settle,
        })
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Mesures : CPU, mémoire, métriques du moteur, RocksDB
// ═══════════════════════════════════════════════════════════════════════════

/// CPU cumulé du processus (utilisateur + système), en secondes, à la
/// microseconde (`getrusage`).
fn cpu_secs() -> f64 {
    // SAFETY: `getrusage` remplit la struct passée ; RUSAGE_SELF est valide.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    if rc != 0 {
        return 0.0;
    }
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

/// RSS courant du processus (MiB), lu par `ps` (macOS et Linux). Hors des
/// fenêtres de mesure seulement : c'est un sous-processus.
fn rss_mib() -> f64 {
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
        .map(|kib| kib / 1024.0)
        .unwrap_or(0.0)
}

/// Un relevé du registre Prometheus par défaut, dans le format texte que
/// scrape la production (`/metrics/all`), rendu UNE fois.
struct Scrape(String);

impl Scrape {
    fn now() -> Self {
        Scrape(pms_server::metrics::render())
    }

    /// Somme des séries `name` (toutes, ou celles qui portent
    /// `label="value"`).
    fn sum(&self, name: &str, label: Option<(&str, &str)>) -> f64 {
        let needle = label.map(|(k, v)| format!("{k}=\"{v}\""));
        self.0
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter(|l| {
                l.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('{'))
            })
            .filter(|l| needle.as_ref().is_none_or(|n| l.contains(n.as_str())))
            .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
            .sum()
    }
}

const STAGES: &[&str] = &["parents", "utxo_val", "dag_val", "utxo_ram", "dag_insert", "send"];

#[derive(Clone, Copy, Default)]
struct EngineCounters {
    blocks: f64,
    consumer_blocks: f64,
    tx: f64,
    balance_updates: f64,
    back_pressure: f64,
    stall_secs: f64,
    stages: [f64; 6],
}

fn engine_counters() -> EngineCounters {
    let m = Scrape::now();
    let mut stages = [0.0; 6];
    for (i, s) in STAGES.iter().enumerate() {
        stages[i] = m.sum("pms_persist_stage_us_total", Some(("stage", s)));
    }
    EngineCounters {
        blocks: m.sum("pms_persist_blocks_total", None),
        consumer_blocks: m.sum("pms_persist_consumer_blocks_total", None),
        tx: m.sum("pms_tx_total", None),
        balance_updates: m.sum("pms_balance_updates_total", None),
        back_pressure: m.sum("pms_persist_back_pressure_events_total", None),
        stall_secs: m.sum("pms_persist_stall_seconds_total", None),
        stages,
    }
}

/// Relevé avant / après un palier.
#[derive(Clone, Copy)]
struct Sample {
    cpu: f64,
    rss: f64,
    c: EngineCounters,
}

/// Compteurs d'abord, CPU en dernier (avant) / en premier (après) : le rendu
/// du registre reste hors de la mesure CPU des deux côtés.
fn sample_before() -> Sample {
    let (rss, c) = (rss_mib(), engine_counters());
    Sample { cpu: cpu_secs(), rss, c }
}

fn sample_after() -> Sample {
    let cpu = cpu_secs();
    Sample { cpu, rss: rss_mib(), c: engine_counters() }
}

/// Attend que l'écriture RocksDB de fond ait rattrapé le RAM (≤ `max`), par
/// lecture directe des deux compteurs.
async fn wait_drained(max: Duration) -> u64 {
    use pms_core::metrics::{PERSIST_BLOCKS_TOTAL, PERSIST_CONSUMER_BLOCKS};
    let t = Instant::now();
    while t.elapsed() < max && PERSIST_CONSUMER_BLOCKS.get() < PERSIST_BLOCKS_TOTAL.get() {
        sleep(Duration::from_millis(50)).await;
    }
    t.elapsed().as_millis() as u64
}

/// Propriété entière de RocksDB, de niveau base.
fn rocks_int(sb: &Sandbox, prop: &str) -> u64 {
    sb.state.store.db.property_int_value(prop).ok().flatten().unwrap_or(0)
}

/// Attend que RocksDB n'ait plus ni compaction ni flush en cours (trois
/// lectures nulles d'affilée, à 500 ms), au plus `max`. Un palier mesuré
/// pendant la compaction d'une précharge mesurerait la dette de compaction,
/// pas le régime établi.
async fn wait_compactions(sb: &Sandbox, max: Duration) -> u64 {
    let t = Instant::now();
    let mut quiet = 0;
    while t.elapsed() < max && quiet < 3 {
        let busy = rocks_int(sb, "rocksdb.num-running-compactions")
            + rocks_int(sb, "rocksdb.num-running-flushes");
        quiet = if busy == 0 { quiet + 1 } else { 0 };
        sleep(Duration::from_millis(500)).await;
    }
    t.elapsed().as_millis() as u64
}

fn rocks_dir(sb: &Sandbox) -> std::path::PathBuf {
    std::path::PathBuf::from(&sb.state.settings.rocks.path)
}

/// Taille sur disque d'un dossier (MiB), récursive.
fn dir_mib(path: &std::path::Path) -> f64 {
    fn walk(p: &std::path::Path) -> u64 {
        std::fs::read_dir(p)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| match e.metadata() {
                        Ok(m) if m.is_dir() => walk(&e.path()),
                        Ok(m) => m.len(),
                        Err(_) => 0,
                    })
                    .sum()
            })
            .unwrap_or(0)
    }
    walk(path) as f64 / (1024.0 * 1024.0)
}

/// Taille (MiB) des fichiers RocksDB par sorte : `sst` (données), `log`
/// (journal d'écriture), autres.
fn disk_by_kind(path: &std::path::Path) -> Value {
    let mut sizes: std::collections::BTreeMap<String, f64> = Default::default();
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.filter_map(Result::ok) {
            let kind = e
                .path()
                .extension()
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| "other".into());
            let len = e.metadata().map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0);
            *sizes.entry(kind).or_default() += len;
        }
    }
    Value::Object(sizes.into_iter().map(|(k, v)| (k, json!(v.round()))).collect())
}

/// Percentile d'un échantillon trié (µs).
fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

// ═══════════════════════════════════════════════════════════════════════════
// Charge en boucle ouverte
// ═══════════════════════════════════════════════════════════════════════════

/// Fenêtre d'un palier : la transaction `k` est due à `t0 + k / débit` ; seules
/// les réussites avant `end` comptent dans le débit tenu ; rien ne part après
/// `deadline`.
#[derive(Clone, Copy)]
struct Window {
    t0: Instant,
    end: Instant,
    deadline: Instant,
}

impl Window {
    fn new(secs: u64) -> Self {
        let t0 = Instant::now() + Duration::from_millis(200);
        let end = t0 + Duration::from_secs(secs);
        Self { t0, end, deadline: end + Duration::from_secs(secs.max(30)) }
    }

    fn due(&self, k: usize, rate: u64) -> Instant {
        self.t0 + Duration::from_secs_f64(k as f64 / rate as f64)
    }
}

/// Issue d'une opération.
enum Outcome {
    Ok,
    /// Refus du moteur (verdict de consensus, statut HTTP non 2xx).
    Rejected(String),
    /// Échec de transport ou interne.
    Error(String),
}

/// Ce qu'un travailleur a observé.
#[derive(Default)]
struct Tally {
    lat_us: Vec<u64>,
    ok: usize,
    in_window: usize,
    rejected: usize,
    errors: usize,
    first_refusal: Option<String>,
}

impl Tally {
    fn with_capacity(n: usize) -> Self {
        Self { lat_us: Vec::with_capacity(n), ..Default::default() }
    }

    /// Note l'issue d'une opération due à `due`. Seul le premier message de
    /// refus est gardé ; l'appelant peut donc ne construire que celui-là
    /// ([`Self::has_refusal`]).
    fn record(&mut self, due: Instant, w: &Window, outcome: Outcome) {
        match outcome {
            Outcome::Ok => {
                self.ok += 1;
                if Instant::now() <= w.end {
                    self.in_window += 1;
                }
            }
            Outcome::Rejected(r) => {
                self.rejected += 1;
                self.first_refusal.get_or_insert(r);
            }
            Outcome::Error(e) => {
                self.errors += 1;
                self.first_refusal.get_or_insert(e);
            }
        }
        self.lat_us.push(due.elapsed().as_micros() as u64);
    }

    /// `true` quand le prochain refus n'a plus besoin de son message.
    fn has_refusal(&self) -> bool {
        self.first_refusal.is_some()
    }
}

/// Résultat d'un palier.
#[derive(Debug, Default)]
struct Step {
    offered_tps: u64,
    planned: usize,
    completed_in_window: usize,
    completed: usize,
    rejected: usize,
    errors: usize,
    first_refusal: Option<String>,
    lat_us: Vec<u64>,
    drain_ms: u64,
}

impl Step {
    fn new(offered_tps: u64, planned: usize) -> Self {
        Self { offered_tps, planned, ..Default::default() }
    }

    fn absorb(&mut self, t: Tally) {
        self.lat_us.extend(t.lat_us);
        self.completed += t.ok;
        self.completed_in_window += t.in_window;
        self.rejected += t.rejected;
        self.errors += t.errors;
        if self.first_refusal.is_none() {
            self.first_refusal = t.first_refusal;
        }
    }

    fn close(&mut self, w: &Window) {
        self.drain_ms = Instant::now().saturating_duration_since(w.end).as_millis() as u64;
    }

    fn report(&mut self, secs: u64, before: &Sample, after: &Sample, extra: Value) -> Value {
        self.lat_us.sort_unstable();
        let (c0, c1) = (&before.c, &after.c);
        let blocks = (c1.blocks - c0.blocks).max(1.0);
        let stage_us: serde_json::Map<String, Value> = STAGES
            .iter()
            .enumerate()
            .map(|(i, s)| (s.to_string(), json!(((c1.stages[i] - c0.stages[i]) / blocks).round())))
            .collect();
        let achieved = self.completed_in_window as f64 / secs as f64;
        let cpu = after.cpu - before.cpu;
        json!({
            "offered_tps": self.offered_tps,
            "planned": self.planned,
            "achieved_tps": achieved.round(),
            "achieved_ratio": (achieved / self.offered_tps as f64 * 1000.0).round() / 1000.0,
            "completed": self.completed,
            "rejected": self.rejected,
            "errors": self.errors,
            "first_refusal": self.first_refusal,
            "latency_ms": {
                "p50": pct(&self.lat_us, 0.50) as f64 / 1000.0,
                "p99": pct(&self.lat_us, 0.99) as f64 / 1000.0,
                "max": self.lat_us.last().copied().unwrap_or(0) as f64 / 1000.0,
            },
            "drain_after_window_ms": self.drain_ms,
            // Loi de Little : requêtes en vol = débit × latence. Proche du
            // nombre de chaînes / clients, le palier est borné par la
            // concurrence du banc, pas par le moteur.
            "inflight_littles_law": (achieved * pct(&self.lat_us, 0.50) as f64 / 1e6 * 10.0).round() / 10.0,
            "engine": {
                "blocks": c1.blocks - c0.blocks,
                "tx": c1.tx - c0.tx,
                "balance_updates": c1.balance_updates - c0.balance_updates,
                "balance_updates_per_sec": ((c1.balance_updates - c0.balance_updates) / secs as f64).round(),
                "rocksdb_lag_blocks_at_end": c1.blocks - c1.consumer_blocks,
                "back_pressure_events": c1.back_pressure - c0.back_pressure,
                "persist_stall_secs": c1.stall_secs - c0.stall_secs,
                "stage_us_per_block": stage_us,
            },
            "process": {
                "cpu_secs": cpu,
                "cpu_cores_busy": (cpu / secs as f64 * 100.0).round() / 100.0,
                "cpu_us_per_tx": if self.completed > 0 { (cpu * 1e6 / self.completed as f64).round() } else { 0.0 },
                "rss_mib": after.rss.round(),
            },
            "extra": extra,
        })
    }
}

/// Une ligne de résumé lisible.
fn print_step(scenario: &str, s: &Value) {
    println!(
        "[{scenario}] offered {:>6} tx/s → achieved {:>6} ({:>5.1}%) | p50 {:>8.2} ms p99 {:>8.2} ms | rejected {} errors {} | rocksdb lag {} | {:.2} cores, {} µs CPU/tx, RSS {} MiB",
        s["offered_tps"],
        s["achieved_tps"],
        s["achieved_ratio"].as_f64().unwrap_or(0.0) * 100.0,
        s["latency_ms"]["p50"].as_f64().unwrap_or(0.0),
        s["latency_ms"]["p99"].as_f64().unwrap_or(0.0),
        s["rejected"],
        s["errors"],
        s["engine"]["rocksdb_lag_blocks_at_end"],
        s["process"]["cpu_cores_busy"].as_f64().unwrap_or(0.0),
        s["process"]["cpu_us_per_tx"],
        s["process"]["rss_mib"],
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// Précharge
// ═══════════════════════════════════════════════════════════════════════════

struct World {
    sb: Sandbox,
    params: Params,
    spenders: Vec<Wallet>,
    holders: Vec<String>,
    /// UTXOs de dépense non encore consommés : `(spender, outpoint)`.
    spend: Vec<(usize, OutputId)>,
    /// Dernier bloc de précharge (parent des premières chaînes).
    tip: String,
    nonce: Arc<AtomicU64>,
    preload: Value,
    /// Clé API de l'application wallet (scope `*`), envoyée sur chaque
    /// requête comme en production.
    app_key: String,
}

fn wallet(tag: u8, i: usize) -> Wallet {
    let mut seed = [0u8; 32];
    seed[0] = tag;
    seed[1..9].copy_from_slice(&(i as u64).to_be_bytes());
    Wallet::from_seed(&seed, None).expect("seeded wallet")
}

/// Transaction de `owner` sur `inputs`, signée sur le réseau.
fn signed(owner: &Wallet, inputs: Vec<OutputId>, outputs: Vec<TxOutput>, fee: Decimal, network_id: &str) -> Transaction {
    let tx = Transaction {
        inputs: inputs.into_iter().map(|out| TxInput { out }).collect(),
        outputs,
        fee: fee.to_string(),
        unlocks: vec![],
    };
    pms_testkit::sign_tx_inputs(owner, &tx, network_id)
}

/// Bloc `TxUtxo` signé par le Coordinator au-dessus de `parents`.
fn forge(meta: &pms_wire::WireMeta, coord: &Wallet, nonce: &AtomicU64, parents: Vec<String>, tx: Transaction) -> WireBlock {
    forge_signed_wire_block_for_test(
        parents,
        meta,
        coord,
        nonce.fetch_add(1, Ordering::Relaxed),
        Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx))),
    )
}

/// Démarre le réseau `closed_loop` et précharge les UTXOs : la trésorerie
/// (wallet de l'opérateur, qui reçoit la genèse) éclate son solde par
/// transactions de 63 outputs, en `lanes` chaînes parallèles. Crée enfin la
/// clé API de l'application wallet, que le client de la sandbox envoie
/// ensuite sur chaque requête (un magasin de clés non vide ferme les routes
/// à clé aux requêtes sans en-tête).
async fn build_world(params: Params) -> Result<World> {
    let mut sb = boot_sandbox_with(SandboxOptions {
        launch_toml: Some(LAUNCH_TOML.to_string()),
        config_file: Some(CONFIG_FILE),
        treasury_is_admin: true,
        max_total_wal_size_mb: params.wal_mb,
        ..Default::default()
    })
    .await?;
    let t_start = Instant::now();
    let cpu0 = cpu_secs();
    let spenders: Vec<Wallet> = (0..params.spenders).map(|i| wallet(0xB6, i)).collect();
    let holders: Vec<String> = (0..params.holders.max(1))
        .map(|i| wallet(0xB7, i).get_address("8e"))
        .collect();
    println!(
        "[preload] {} spenders (hot addresses), {} holders generated in {:.1}s",
        spenders.len(),
        holders.len(),
        t_start.elapsed().as_secs_f64()
    );

    let treasury = sb.admin_wallet.clone();
    let treasury_addr = treasury.get_address("8e");
    let genesis = sb
        .get_utxo_refs("main", &treasury_addr)
        .await?
        .into_iter()
        .find(|(_, a, v)| a.is_none() && *v >= Decimal::from_str(GENESIS).unwrap())
        .context("genesis UTXO of the treasury")?;
    println!("[preload] genesis UTXO {}:{} = {}", &genesis.0.txid[..16], genesis.0.index, genesis.2);

    // Plan : chaque output est (adresse, montant, spender éventuel).
    let spend_n = params.spend_utxos();
    let mut plan: Vec<(String, &'static str, Option<usize>)> = Vec::with_capacity(spend_n + params.utxos);
    for k in 0..spend_n {
        let s = k % spenders.len();
        plan.push((spenders[s].get_address("8e"), SPEND_UTXO, Some(s)));
    }
    for k in 0..params.utxos {
        plan.push((holders[k % holders.len()].clone(), BACKGROUND_UTXO, None));
    }
    let lanes = params.lanes.clamp(1, 64);
    let chunks: Vec<Vec<(String, &'static str, Option<usize>)>> = {
        let per_lane = plan.len().div_ceil(lanes);
        let mut it = plan.into_iter();
        (0..lanes).map(|_| it.by_ref().take(per_lane).collect()).collect()
    };
    let batch_sum = |batch: &[(String, &'static str, Option<usize>)]| -> Decimal {
        batch.iter().map(|(_, a, _)| Decimal::from_str(a).unwrap()).sum()
    };

    // 1. La trésorerie finance une adresse de précharge par chaîne.
    let lane_wallets: Vec<Wallet> = (0..lanes).map(|i| wallet(0xB8, i)).collect();
    let lane_need: Vec<Decimal> = chunks
        .iter()
        .map(|c| {
            c.chunks(SPLIT_OUTPUTS).map(|b| batch_sum(b) + SPLIT_FEE).sum::<Decimal>() + Decimal::ONE
        })
        .collect();
    let adapter = sb.state.srv.adapter_arc();
    let meta = sb.wire_meta.clone();
    let coord = treasury.clone();
    let nonce = Arc::new(AtomicU64::new(1_000_000));
    let (mut cur, mut cur_value, mut tip) = (genesis.0.clone(), genesis.2, genesis.0.txid.clone());
    let mut lane_inputs: Vec<(OutputId, Decimal)> = Vec::with_capacity(lanes);
    for (g, needs) in lane_need.chunks(SPLIT_OUTPUTS).enumerate() {
        let mut outputs: Vec<TxOutput> = needs
            .iter()
            .enumerate()
            .map(|(j, n)| TxOutput::new(lane_wallets[g * SPLIT_OUTPUTS + j].get_address("8e"), n.to_string(), None))
            .collect();
        let change = cur_value - needs.iter().sum::<Decimal>() - SPLIT_FEE;
        outputs.push(TxOutput::new(treasury_addr.clone(), change.to_string(), None));
        let tx = signed(&treasury, vec![cur.clone()], outputs, SPLIT_FEE, &meta.network_id);
        let wb = forge(&meta, &coord, &nonce, vec![tip.clone()], tx);
        let r = adapter.persist_block(&wb).await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "lane funding: {r:?}");
        for (j, n) in needs.iter().enumerate() {
            lane_inputs.push((OutputId { txid: wb.id.clone(), index: j as u32 }, *n));
        }
        cur = OutputId { txid: wb.id.clone(), index: needs.len() as u32 };
        cur_value = change;
        tip = wb.id;
    }

    // 2. Chaque chaîne éclate son solde, 63 outputs par transaction.
    let tasks: Vec<_> = chunks
        .into_iter()
        .zip(lane_inputs)
        .zip(lane_wallets)
        .map(|((chunk, (input, value)), owner)| {
            let (adapter, meta, coord, nonce, parent) =
                (adapter.clone(), meta.clone(), coord.clone(), nonce.clone(), tip.clone());
            tokio::spawn(async move {
                let owner_addr = owner.get_address("8e");
                let (mut cur, mut value, mut parent) = (input, value, parent);
                let mut created: Vec<(usize, OutputId)> = Vec::new();
                for batch in chunk.chunks(SPLIT_OUTPUTS) {
                    let mut outputs: Vec<TxOutput> = batch
                        .iter()
                        .map(|(a, amt, _)| TxOutput::new(a.clone(), amt.to_string(), None))
                        .collect();
                    let change = value
                        - batch.iter().map(|(_, a, _)| Decimal::from_str(a).unwrap()).sum::<Decimal>()
                        - SPLIT_FEE;
                    outputs.push(TxOutput::new(owner_addr.clone(), change.to_string(), None));
                    let tx = signed(&owner, vec![cur.clone()], outputs, SPLIT_FEE, &meta.network_id);
                    let wb = forge(&meta, &coord, &nonce, vec![parent.clone()], tx);
                    let r = adapter.persist_block(&wb).await?;
                    anyhow::ensure!(matches!(r, PutResult::Inserted), "split: {r:?}");
                    for (j, (_, _, s)) in batch.iter().enumerate() {
                        if let Some(s) = s {
                            created.push((*s, OutputId { txid: wb.id.clone(), index: j as u32 }));
                        }
                    }
                    cur = OutputId { txid: wb.id.clone(), index: batch.len() as u32 };
                    value = change;
                    parent = wb.id;
                }
                Ok::<_, anyhow::Error>((created, parent))
            })
        })
        .collect();
    let mut spend = Vec::with_capacity(spend_n);
    let mut last = tip.clone();
    for t in tasks {
        let (created, p) = t.await??;
        spend.extend(created);
        last = p;
    }
    let drain_ms = wait_drained(Duration::from_secs(600)).await;
    let cpu1 = cpu_secs();
    let rss = rss_mib();
    let secs = t_start.elapsed().as_secs_f64();
    let total = spend.len() + params.utxos;
    let db = dir_mib(&rocks_dir(&sb));
    println!(
        "[preload] {} UTXOs ({} to spend on {} hot addresses, {} background on {} holders) in {:.1}s ({:.0} UTXO/s), RocksDB drained in {} ms, RSS {:.0} MiB, DB {:.0} MiB",
        total,
        spend.len(),
        spenders.len(),
        params.utxos,
        holders.len(),
        secs,
        total as f64 / secs,
        drain_ms,
        rss,
        db
    );
    let preload = json!({
        "utxos": total, "spend_utxos": spend.len(), "background_utxos": params.utxos,
        "secs": secs, "cpu_secs": cpu1 - cpu0, "rss_mib": rss.round(), "rocksdb_mib": db.round(),
    });
    // Dépense dans l'ordre de création, mélangée entre adresses chaudes.
    spend.sort_by_key(|(s, o)| (o.index, *s));
    let app_key = sb.create_api_key("perf-wallet-app", &["*"]).await?;
    sb.use_api_key(&app_key)?;
    Ok(World { sb, params, spenders, holders, spend, tip: last, nonce, preload, app_key })
}

/// Prend `n` UTXOs de dépense (les plus anciens d'abord).
fn take_spend(w: &mut World, n: usize) -> Result<Vec<(usize, OutputId)>> {
    anyhow::ensure!(w.spend.len() >= n, "not enough preloaded UTXOs: {} < {n}", w.spend.len());
    Ok(w.spend.drain(..n).collect())
}

/// Signe à l'avance un transfert par UTXO de dépense (10) : 1 à un
/// détenteur, 1 de frais brûlé, 8 rendus à l'adresse chaude. L'ordre est
/// celui de `utxos`.
fn presign(w: &World, utxos: &[(usize, OutputId)]) -> Vec<Transaction> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let chunk = utxos.len().div_ceil(threads).max(1);
    let net = &w.sb.wire_meta.network_id;
    std::thread::scope(|s| {
        let handles: Vec<_> = utxos
            .chunks(chunk)
            .enumerate()
            .map(|(c, part)| {
                s.spawn(move || {
                    part.iter()
                        .enumerate()
                        .map(|(j, (sp, o))| {
                            let to = &w.holders[((c * chunk + j) * 7919) % w.holders.len()];
                            pms_testkit::signed_transfer(&w.spenders[*sp], o, SPEND_UTXO, to, "1", net)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("sign thread")).collect()
    })
}

// ═══════════════════════════════════════════════════════════════════════════
// Scénario engine : persist_block en process
// ═══════════════════════════════════════════════════════════════════════════

async fn run_engine_step(w: &mut World, rate: u64) -> Result<Value> {
    let secs = w.params.secs;
    let n = (rate * secs) as usize;
    let lanes = w.params.lanes.max(1);
    let utxos = take_spend(w, n)?;

    // Pré-forge : chaîne `l` = transactions k ≡ l (mod lanes), dans l'ordre.
    let t_forge = Instant::now();
    let mut by_lane: Vec<Vec<(usize, Transaction)>> = (0..lanes).map(|_| Vec::new()).collect();
    for (k, tx) in presign(w, &utxos).into_iter().enumerate() {
        by_lane[k % lanes].push((k, tx));
    }
    let (meta, coord, nonce, tip) = (&w.sb.wire_meta, &w.sb.admin_wallet, &*w.nonce, &w.tip);
    let lanes_blocks: Vec<Vec<(usize, WireBlock)>> = std::thread::scope(|s| {
        let handles: Vec<_> = by_lane
            .into_iter()
            .map(|lane| {
                s.spawn(move || {
                    let mut parent = tip.clone();
                    lane.into_iter()
                        .map(|(k, tx)| {
                            let wb = forge(meta, coord, nonce, vec![parent.clone()], tx);
                            parent = wb.id.clone();
                            (k, wb)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("forge thread")).collect()
    });
    println!("[engine] {n} blocks pre-forged on {lanes} lanes in {:.1}s", t_forge.elapsed().as_secs_f64());

    let adapter = w.sb.state.srv.adapter_arc();
    let before = sample_before();
    let win = Window::new(secs);
    let handles: Vec<_> = lanes_blocks
        .into_iter()
        .map(|lane| {
            let adapter = adapter.clone();
            tokio::spawn(async move {
                let mut t = Tally::with_capacity(lane.len());
                let mut tip = None;
                for (k, wb) in lane {
                    if Instant::now() > win.deadline {
                        break;
                    }
                    let due = win.due(k, rate);
                    tokio::time::sleep_until(due.into()).await;
                    let outcome = match adapter.persist_block(&wb).await {
                        Ok(PutResult::Inserted) => {
                            tip = Some(wb.id);
                            Outcome::Ok
                        }
                        // Le message d'un refus n'est construit que pour le premier.
                        Ok(_) if t.has_refusal() => Outcome::Rejected(String::new()),
                        Ok(r) => Outcome::Rejected(format!("{r:?}")),
                        Err(e) => Outcome::Error(e.to_string()),
                    };
                    t.record(due, &win, outcome);
                }
                (t, tip)
            })
        })
        .collect();
    let mut step = Step::new(rate, n);
    for h in handles {
        let (t, tip) = h.await?;
        step.absorb(t);
        if let Some(tip) = tip {
            w.tip = tip;
        }
    }
    step.close(&win);
    let after = sample_after();
    let rocks_drain_ms = wait_drained(Duration::from_secs(120)).await;
    Ok(step.report(secs, &before, &after, json!({ "rocksdb_drain_ms_after_step": rocks_drain_ms })))
}

// ═══════════════════════════════════════════════════════════════════════════
// Scénario http : POST /wallet/tx/send
// ═══════════════════════════════════════════════════════════════════════════

/// Envoie `bodies` (JSON déjà sérialisé) sur `path`, chacun à son heure,
/// `clients` en vol au plus, avec la clé API `key`.
async fn run_http_load(base: &str, path: &str, key: &str, rate: u64, secs: u64, clients: usize, bodies: Vec<Vec<u8>>) -> Step {
    let planned = bodies.len();
    let bodies = Arc::new(bodies);
    let next = Arc::new(AtomicUsize::new(0));
    let url = reqwest::Url::parse(&format!("{base}{path}")).expect("url");
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("X-API-Key", reqwest::header::HeaderValue::from_str(key).expect("api key header"));
    headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .pool_max_idle_per_host(clients)
        .timeout(Duration::from_secs(60))
        .build()
        .expect("http client");
    let win = Window::new(secs);
    let handles: Vec<_> = (0..clients)
        .map(|_| {
            let (bodies, next, client, url) = (bodies.clone(), next.clone(), client.clone(), url.clone());
            tokio::spawn(async move {
                let mut t = Tally::with_capacity(planned / clients + 1);
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= bodies.len() || Instant::now() > win.deadline {
                        break;
                    }
                    let due = win.due(k, rate);
                    tokio::time::sleep_until(due.into()).await;
                    let outcome = match client.post(url.clone()).body(bodies[k].clone()).send().await {
                        Ok(r) if r.status().is_success() => Outcome::Ok,
                        Ok(_) if t.has_refusal() => Outcome::Rejected(String::new()),
                        Ok(r) => {
                            let st = r.status();
                            let text = r.text().await.unwrap_or_default();
                            Outcome::Rejected(format!("{st} {}", &text[..text.len().min(200)]))
                        }
                        Err(e) => Outcome::Error(e.to_string()),
                    };
                    t.record(due, &win, outcome);
                }
                t
            })
        })
        .collect();
    let mut step = Step::new(rate, planned);
    for h in handles {
        step.absorb(h.await.expect("http worker"));
    }
    step.close(&win);
    step
}

/// Corps de `/wallet/tx/send` pour `n` transferts pré-signés, sérialisés.
fn transfer_bodies(w: &mut World, n: usize) -> Result<Vec<Vec<u8>>> {
    let utxos = take_spend(w, n)?;
    presign(w, &utxos)
        .into_iter()
        .map(|tx| Ok(serde_json::to_vec(&json!({ "tx": tx, "recipients_xpk": [] }))?))
        .collect()
}

async fn run_http_step(w: &mut World, rate: u64) -> Result<Value> {
    let secs = w.params.secs;
    let bodies = transfer_bodies(w, (rate * secs) as usize)?;
    let before = sample_before();
    let mut step = run_http_load(&w.sb.base_url, "/wallet/tx/send", &w.app_key, rate, secs, w.params.clients, bodies).await;
    let after = sample_after();
    let rocks_drain_ms = wait_drained(Duration::from_secs(120)).await;
    Ok(step.report(secs, &before, &after, json!({ "rocksdb_drain_ms_after_step": rocks_drain_ms })))
}

// ═══════════════════════════════════════════════════════════════════════════
// Scénario game : règlements de jeu + transferts (profil B1)
// ═══════════════════════════════════════════════════════════════════════════

/// Ledger `eden` (closed_loop), jeton `edenite`, interrupteur et politique
/// (budget assez large pour ne pas être l'objet de la mesure), jour du DAG.
/// Rend la clé du service et la clé API d'`edenite-pms` (scope `/v1/game`).
async fn arm_game(w: &World) -> Result<(Wallet, String)> {
    let sb = &w.sb;
    sb.create_ledger("eden", "eden-net", "eden", "EDN").await?;
    anyhow::ensure!(wait_ledger_closed(sb, "eden").await == "closed_loop", "eden not closed_loop");
    let (st, b) = sb
        .admin_post_ledger(
            "eden",
            "/admin/tokens/create",
            json!({ "asset_id": GAME_ASSET, "symbol": "EDN", "name": "Edenite", "decimals": 8, "max_supply": "1000000000000" }),
        )
        .await;
    anyhow::ensure!(st.is_success(), "token create: {st} {b}");
    let service = wallet(0xB9, 0);
    govern_on(sb, "eden", "perf-game-switch", ConfigUpdate::SetFeature { feature: Feature::GameSettlement, enabled: true }).await?;
    govern_on(
        sb,
        "eden",
        "perf-game-policy",
        ConfigUpdate::SetGamePolicy {
            asset_id: GAME_ASSET.into(),
            policy: Some(pms_config::GamePolicy {
                service_keys: [service.public_key_hex.clone()].into_iter().collect(),
                daily_budget: "1000000000".into(),
                max_per_output: "1000".into(),
                max_outputs_per_batch: w.params.game_payouts.min(64) as u32,
                max_per_wallet_per_day: "1000000000".into(),
            }),
        },
    )
    .await?;
    let today = pms_config::utc_day(pms_utils::ts_ms());
    let (st, r) = submit_raw_plain_on(sb, Some("eden"), PlainPayload::ChainDay { day: today }).await?;
    anyhow::ensure!(st.is_success(), "chain day: {st} {r}");
    sleep(Duration::from_millis(300)).await;
    let game_key = sb.create_api_key("perf-edenite-pms", &["/v1/game"]).await?;
    Ok((service, game_key))
}

/// Un lot : `prepare` puis `settle`, comme `edenite-pms`.
async fn settle_batch(client: &reqwest::Client, base: &str, service: &Wallet, batch_id: &str, payouts: &Value) -> Outcome {
    let res: Result<Outcome, reqwest::Error> = async {
        let r = client
            .post(format!("{base}/l/eden/v1/game/settle/prepare"))
            .json(&json!({ "asset_id": GAME_ASSET, "batch_id": batch_id, "payouts": payouts }))
            .send()
            .await?;
        let st = r.status();
        let prep: Value = r.json().await?;
        if !st.is_success() {
            return Ok(Outcome::Rejected(format!("prepare {st} {prep}")));
        }
        let sig = match service.sign(prep["message_hex"].as_str().unwrap_or_default()) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::Error(format!("sign {e:?}"))),
        };
        let r = client
            .post(format!("{base}/l/eden/v1/game/settle"))
            .json(&json!({ "asset_id": GAME_ASSET, "batch_id": batch_id, "day": prep["day"], "payouts": payouts,
                           "service_pubkey_hex": service.public_key_hex, "service_signature_b64": sig }))
            .send()
            .await?;
        let st = r.status();
        Ok(if st.is_success() {
            Outcome::Ok
        } else {
            Outcome::Rejected(format!("settle {st} {}", r.text().await.unwrap_or_default()))
        })
    }
    .await;
    res.unwrap_or_else(|e| Outcome::Error(e.to_string()))
}

/// Lots de jeu à leur heure.
async fn run_settlements(w: &World, game_key: &str, service: &Wallet, players: Arc<Vec<String>>, tag: usize) -> Step {
    let (batches, payouts, secs) = (w.params.game_batches, w.params.game_payouts, w.params.secs);
    let n = (batches * secs) as usize;
    let next = Arc::new(AtomicUsize::new(0));
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("X-API-Key", reqwest::header::HeaderValue::from_str(game_key).expect("game key header"));
    let client = reqwest::Client::builder().default_headers(headers).build().expect("http client");
    let win = Window::new(secs);
    let handles: Vec<_> = (0..(batches as usize * 2).clamp(4, 64))
        .map(|_| {
            let (next, client, players, service) = (next.clone(), client.clone(), players.clone(), service.clone());
            let base = w.sb.base_url.clone();
            tokio::spawn(async move {
                let mut t = Tally::default();
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= n || Instant::now() > win.deadline {
                        break;
                    }
                    let payout = Value::Array(
                        (0..payouts)
                            .map(|j| json!({ "address": players[(k * payouts + j) % players.len()], "amount": "0.00171" }))
                            .collect(),
                    );
                    let due = win.due(k, batches);
                    tokio::time::sleep_until(due.into()).await;
                    let outcome = settle_batch(&client, &base, &service, &format!("perf-{tag}-{k}"), &payout).await;
                    t.record(due, &win, outcome);
                }
                t
            })
        })
        .collect();
    let mut step = Step::new(batches, n);
    for h in handles {
        step.absorb(h.await.expect("settle worker"));
    }
    step.close(&win);
    step
}

async fn run_game_step(w: &mut World, service: &Wallet, game_key: &str, players: Arc<Vec<String>>, rate: u64, tag: usize) -> Result<Value> {
    let secs = w.params.secs;
    let bodies = transfer_bodies(w, (rate * secs) as usize)?;
    let before = sample_before();
    let (mut transfers, mut settle) = tokio::join!(
        run_http_load(&w.sb.base_url, "/wallet/tx/send", &w.app_key, rate, secs, w.params.clients, bodies),
        run_settlements(w, game_key, service, players, tag)
    );
    let after = sample_after();
    let rocks_drain_ms = wait_drained(Duration::from_secs(120)).await;
    settle.lat_us.sort_unstable();
    let settled = settle.completed_in_window as f64 / secs as f64;
    let mut v = transfers.report(
        secs,
        &before,
        &after,
        json!({ "rocksdb_drain_ms_after_step": rocks_drain_ms, "settlements": {
            "offered_batches_per_sec": settle.offered_tps,
            "achieved_batches_per_sec": settled.round(),
            "payouts_per_batch": w.params.game_payouts,
            "payouts_per_sec": (settled * w.params.game_payouts as f64).round(),
            "latency_ms": {
                "p50": pct(&settle.lat_us, 0.50) as f64 / 1000.0,
                "p99": pct(&settle.lat_us, 0.99) as f64 / 1000.0,
                "max": settle.lat_us.last().copied().unwrap_or(0) as f64 / 1000.0,
            },
            "rejected": settle.rejected, "errors": settle.errors, "first_refusal": settle.first_refusal,
        } }),
    );
    v["scenario_note"] = json!("achieved_tps = wallet transfers; engine.balance_updates counts both transfers and game payouts");
    Ok(v)
}

// ═══════════════════════════════════════════════════════════════════════════
// Scénario snapshot : coût de la preuve de passif (B5)
// ═══════════════════════════════════════════════════════════════════════════

async fn run_snapshot(w: &World) -> Result<Value> {
    let sb = &w.sb;
    let rss0 = rss_mib();
    let t = Instant::now();
    let (st, snap) = sb.admin_post("/admin/reserves/snapshot", json!({})).await;
    let snapshot_ms = t.elapsed().as_millis() as u64;
    anyhow::ensure!(st.is_success(), "snapshot: {st} {snap}");
    let rss1 = rss_mib();
    let block_id = snap["block_id"].as_str().context("block_id")?.to_string();
    let leaves: u64 = snap["liabilities"]["assets"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x["leaf_count"].as_u64()).sum())
        .unwrap_or(0);
    let dir = pms_server::api_fn::liabilities::liabilities_dir(&sb.state.store);
    let file = pms_server::api_fn::liabilities::snapshot_path(&dir, &block_id);
    let file_mib = std::fs::metadata(&file)?.len() as f64 / (1024.0 * 1024.0);

    // Rechargement à froid (ce que fait le moteur après un redémarrage).
    let t = Instant::now();
    let loaded = pms_liabilities::LiabilitySnapshot::read_jsonl(std::io::BufReader::new(std::fs::File::open(&file)?))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let cold_load_ms = t.elapsed().as_millis() as u64;
    drop(loaded);

    // Preuves à chaud, par HTTP (lecture de l'opérateur).
    let mut lat = Vec::new();
    for i in 0..200 {
        let addr = &w.holders[(i * 104_729) % w.holders.len()];
        let t = Instant::now();
        let (st, b) = sb.admin_get(&format!("/v1/wallet/{addr}/liabilities/proof")).await;
        lat.push(t.elapsed().as_micros() as u64);
        anyhow::ensure!(st.is_success(), "proof: {st} {b}");
    }
    lat.sort_unstable();
    let out = json!({
        "utxos": w.preload["utxos"], "leaves": leaves,
        "snapshot_ms": snapshot_ms, "rss_before_mib": rss0.round(), "rss_after_mib": rss1.round(),
        "file_mib": (file_mib * 10.0).round() / 10.0, "cold_load_ms": cold_load_ms,
        "proof_http_ms": { "p50": pct(&lat, 0.5) as f64 / 1000.0, "p99": pct(&lat, 0.99) as f64 / 1000.0 },
    });
    println!("[snapshot] {out}");
    Ok(out)
}

// ═══════════════════════════════════════════════════════════════════════════
// Rapport et test
// ═══════════════════════════════════════════════════════════════════════════

/// Écrit le rapport JSON du scénario.
fn save(scenario: &str, w: &World, steps: &[Value], extra: Value) -> Result<std::path::PathBuf> {
    let dir = get_workspace_root().join("benchmark_results").join("perf_b6");
    std::fs::create_dir_all(&dir)?;
    let ts = chrono::Local::now();
    let path = dir.join(format!("{scenario}-{}.json", ts.format("%Y%m%d_%H%M%S")));
    let machine = std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | "))
        .unwrap_or_default();
    let rocks = &w.sb.state.settings.rocks;
    let report = json!({
        "scenario": scenario,
        "timestamp": ts.to_rfc3339(),
        "software_version": env!("CARGO_PKG_VERSION"),
        "machine": machine,
        "profile": "closed_loop",
        "params": w.params.json(),
        "rocks": {
            "write_buffer_size_mb": rocks.write_buffer_size_mb,
            "max_write_buffer_number": rocks.max_write_buffer_number,
            "db_write_buffer_size_mb": rocks.db_write_buffer_size_mb,
            "block_cache_size_mb": rocks.block_cache_size_mb,
            "max_total_wal_size_mb": rocks.max_total_wal_size_mb,
        },
        "preload": w.preload,
        "steps": steps,
        "extra": extra,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&report)?)?;
    println!("[{scenario}] report written to {}", path.display());
    Ok(path)
}

/// Attente de fin de compaction avant un palier, sauf `PERF_SETTLE=0` (qui
/// mesure alors la dette de compaction laissée par la précharge).
async fn settle(w: &World) -> u64 {
    if !w.params.settle {
        return 0;
    }
    let ms = wait_compactions(&w.sb, Duration::from_secs(900)).await;
    println!("[settle] RocksDB idle after {ms} ms");
    ms
}

/// Espace disque consommé par un palier, mesuré après la fin des compactions
/// (la taille d'un RocksDB en pleine compaction ne dit rien).
async fn add_disk(w: &World, s: &mut Value, db_before: f64) {
    wait_compactions(&w.sb, Duration::from_secs(900)).await;
    let dir = rocks_dir(&w.sb);
    let after = dir_mib(&dir);
    let completed = s["completed"].as_f64().unwrap_or(0.0).max(1.0);
    s["rocksdb_mib_after"] = json!(after.round());
    s["disk_bytes_per_tx"] = json!(((after - db_before) * 1024.0 * 1024.0 / completed).round());
    s["rocksdb_mib_by_kind"] = disk_by_kind(&dir);
    println!(
        "[disk] RocksDB {:.0} → {:.0} MiB, {} bytes/tx, by file kind {}",
        db_before, after, s["disk_bytes_per_tx"], s["rocksdb_mib_by_kind"]
    );
}

/// Le banc (un scénario par lancement, choisi par `PERF_SCENARIO`).
#[tokio::test(flavor = "multi_thread", worker_threads = 12)]
#[ignore]
async fn perf_b6() -> Result<()> {
    let params = Params::from_env();
    let scenario = std::env::var("PERF_SCENARIO").unwrap_or_else(|_| "engine".into());
    anyhow::ensure!(
        ["engine", "http", "game", "snapshot"].contains(&scenario.as_str()),
        "unknown PERF_SCENARIO {scenario}"
    );
    println!("[perf_b6] scenario={scenario} params={}", params.json());
    let mut w = build_world(params).await?;

    if scenario == "snapshot" {
        settle(&w).await;
        let extra = run_snapshot(&w).await?;
        save(&scenario, &w, &[], extra)?;
        return Ok(());
    }

    let game = if scenario == "game" {
        let (service, key) = arm_game(&w).await?;
        let players: Arc<Vec<String>> = Arc::new(w.holders.iter().take(10_000).cloned().collect());
        Some((service, key, players))
    } else {
        None
    };
    let mut steps = Vec::new();
    for (i, rate) in w.params.rates.clone().into_iter().enumerate() {
        let settle_ms = settle(&w).await;
        let db0 = dir_mib(&rocks_dir(&w.sb));
        let mut s = match (&scenario[..], &game) {
            ("engine", _) => run_engine_step(&mut w, rate).await?,
            ("http", _) => run_http_step(&mut w, rate).await?,
            (_, Some((service, key, players))) => run_game_step(&mut w, service, key, players.clone(), rate, i).await?,
            _ => unreachable!("scenario checked above"),
        };
        s["rocksdb_settle_ms_before"] = json!(settle_ms);
        add_disk(&w, &mut s, db0).await;
        print_step(&scenario, &s);
        if game.is_some() {
            println!("[game]   settlements: {}", s["extra"]["settlements"]);
        }
        steps.push(s);
    }
    let path = save(&scenario, &w, &steps, json!({}))?;
    // Le banc échoue si un palier a refusé des transactions honnêtes : un
    // plafond se lit sur le débit tenu, pas sur des refus.
    for s in &steps {
        anyhow::ensure!(
            s["rejected"].as_u64() == Some(0),
            "step {} refused honest transactions: {} (report {})",
            s["offered_tps"],
            s["first_refusal"],
            path.display()
        );
        let settle = &s["extra"]["settlements"];
        anyhow::ensure!(
            settle.is_null() || settle["rejected"].as_u64() == Some(0),
            "step {} refused honest game batches: {} (report {})",
            s["offered_tps"],
            settle["first_refusal"],
            path.display()
        );
    }
    Ok(())
}

#[test]
fn window_schedules_and_tally_counts_in_window() {
    let w = Window::new(1);
    assert_eq!(w.due(0, 1000), w.t0);
    assert_eq!(w.due(500, 1000), w.t0 + Duration::from_millis(500));
    let mut t = Tally::default();
    t.record(Instant::now(), &w, Outcome::Ok);
    t.record(Instant::now(), &w, Outcome::Rejected("first".into()));
    assert!(t.has_refusal());
    t.record(Instant::now(), &w, Outcome::Rejected("second".into()));
    let mut s = Step::new(1000, 3);
    s.absorb(t);
    println!("step after 1 ok + 2 refusals: completed={} in_window={} rejected={} first={:?}", s.completed, s.completed_in_window, s.rejected, s.first_refusal);
    assert_eq!((s.completed, s.completed_in_window, s.rejected), (1, 1, 2));
    assert_eq!(s.first_refusal.as_deref(), Some("first"));
    assert_eq!(pct(&[1, 2, 3, 4], 0.5), 3);
}
