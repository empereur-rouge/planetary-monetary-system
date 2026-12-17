//! Émission de PMS natif au consensus sous le profil `closed_loop`
//! (0.35.0 phase A3).
//!
//! Ces tests forgent les blocs directement et les passent au VRAI
//! `persist_block` (le chokepoint de `/submit/block` et du P2P) sur un RocksDB
//! temporaire : aucun handler HTTP, aucun gate serveur. Ils prouvent donc que la
//! règle tient même quand le Coordinator signe lui-même un bloc brut.
//!
//! Invariant visé : sous `closed_loop`,
//! `supply en circulation ≤ supply à l'entrée + Σ émissions budgétées`.
//!
//! Run : `cargo test -p pms-core --test closed_loop_emission_test -- --nocapture`

use std::str::FromStr;
use std::sync::Arc;

use pms_config::{ConfigUpdate, GovernanceTier, LaunchProfile, load_config};
use pms_core::{ConcurrentDag, CoreAdapter};
use pms_interface::NetDagAdapter;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_storage::{ClosedLoopSupplyStorage, PutResult};
use pms_testkit::{TestCoordinator, forge_signed_wire_block_for_test, sign_tx_inputs};
use pms_types::{
    Block, MintClaim, OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput,
};
use pms_utils::compute_block_id;
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::WireMeta;
use rust_decimal::Decimal;

const DAY_MS: u64 = 86_400_000;
/// Le même seed partout : `PMS_TEST_ADMIN_PUBKEY` est une variable de processus
/// partagée par les tests parallèles, elle doit valoir la même clé.
const COORD_SEED: [u8; 32] = [42u8; 32];

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

/// Période courante du couloir gouverné de ces tests (1 jour).
fn today() -> u64 {
    pms_utils::ts_ms() / DAY_MS
}

/// Moteur de test : store éphémère + DAG genesis + adapter réel. Le
/// coordinateur de test est déclaré admin de mint (override dev documenté de
/// `validate_mint_policy`).
struct Engine {
    adapter: Arc<dyn NetDagAdapter>,
    store: Arc<RocksStore>,
    meta: WireMeta,
    coord: TestCoordinator,
    tip: String,
    nonce: u64,
}

impl Engine {
    async fn new(tag: &str) -> anyhow::Result<Self> {
        let coord = TestCoordinator::with_seed(&COORD_SEED);
        // SAFETY: même valeur écrite par tous les tests du fichier.
        unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", coord.wallet.encoded_public_key()) };
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join(format!("rocks-cl-{tag}"));
        let store = Arc::new(
            RocksStore::new(
                db_path.to_string_lossy().as_ref(),
                256,
                "pms:test",
                None,
                &RocksMemoryConfig::default(),
            )
            .await?,
        );
        std::mem::forget(dir);
        let settings = load_config()?;
        let meta = WireMeta::from(&settings);
        let genesis = Block::genesis(compute_block_id);
        let tip = genesis.id.clone();
        let dag = Arc::new(ConcurrentDag::new_with_genesis(genesis));
        let adapter: Arc<dyn NetDagAdapter> = CoreAdapter::new(dag, store.clone(), 0, None);
        Ok(Self {
            adapter,
            store,
            meta,
            coord,
            tip,
            nonce: 0,
        })
    }

    /// Forge un bloc signé Coordinator au-dessus du dernier bloc accepté et le
    /// persiste. Le tip n'avance que si le bloc est inséré.
    async fn persist(&mut self, payload: PlainPayload) -> anyhow::Result<(PutResult, String)> {
        self.nonce += 1;
        let wb = forge_signed_wire_block_for_test(
            vec![self.tip.clone()],
            &self.meta,
            &self.coord.wallet,
            self.nonce,
            Some(PayloadEnvelope::Plain(payload)),
        );
        let r = self.adapter.persist_block(&wb).await?;
        if matches!(r, PutResult::Inserted) {
            self.tip = wb.id.clone();
        }
        Ok((r, wb.id))
    }

    async fn mint(
        &mut self,
        to: &str,
        amount: &str,
        claim: Option<MintClaim>,
    ) -> anyhow::Result<(PutResult, String)> {
        self.persist(PlainPayload::Mint {
            outputs: vec![TxOutput::new(to.to_string(), amount.to_string(), None)],
            claim,
        })
        .await
    }

    async fn raw_config(&mut self, update: ConfigUpdate) -> anyhow::Result<PutResult> {
        Ok(self.persist(PlainPayload::ConfigUpdate(update)).await?.0)
    }

    async fn supply(&self) -> Decimal {
        self.adapter.circulating_supply().await.0
    }

    /// Couloir gouverné : 3 %/an (plafond 10 %, plancher 0), période d'un jour.
    /// Proposition `Constitution` annoncée il y a 46 jours, enactée maintenant.
    async fn govern_corridor_3pct_daily(&mut self) -> anyhow::Result<()> {
        let announced = pms_utils::ts_ms() - 46 * DAY_MS;
        let (r, _) = self
            .persist(PlainPayload::GovernanceProposal {
                proposal_id: "corridor-3pct".to_string(),
                update: ConfigUpdate::SetEmissionCorridor {
                    ceiling_bps: 1000,
                    floor_bps: 0,
                    target_bps: 300,
                    epoch_duration_sec: 86_400,
                },
                tier: GovernanceTier::Constitution,
                reason: "test corridor".to_string(),
                announced_at_ms: announced,
                enact_after_ms: announced + 45 * DAY_MS,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "corridor proposal: {r:?}");
        let (r, _) = self
            .persist(PlainPayload::GovernanceEnact {
                proposal_id: "corridor-3pct".to_string(),
                reason: "test".to_string(),
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "corridor enact: {r:?}");
        Ok(())
    }

    async fn enter_closed_loop(&mut self) -> anyhow::Result<()> {
        let r = self
            .raw_config(ConfigUpdate::SetLaunchProfile {
                profile: LaunchProfile::ClosedLoop,
                genesis_supply: None,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "enter closed_loop: {r:?}");
        Ok(())
    }
}

fn rejected_for(r: &PutResult, needle: &str) -> bool {
    matches!(r, PutResult::Rejected(reason) if reason.contains(needle))
}

/// Sous `closed_loop`, un mint natif sans voie, une voie faucet ou une voie
/// on-ramp sont refusés au consensus ; la supply ne bouge pas.
#[tokio::test]
async fn closed_loop_refuses_unclaimed_faucet_and_onramp_mints() -> anyhow::Result<()> {
    let mut e = Engine::new("refuse").await?;
    let addr = Wallet::from_seed(&[1u8; 32], None).unwrap().get_address("8e");
    let (r, _) = e.mint(&addr, "1000000", None).await?;
    assert!(matches!(r, PutResult::Inserted), "open profile: unclaimed mint allowed, got {r:?}");
    e.enter_closed_loop().await?;
    let before = e.supply().await;

    let (none, _) = e.mint(&addr, "10", None).await?;
    let (faucet, _) = e.mint(&addr, "10", Some(MintClaim::Faucet)).await?;
    let (onramp, _) = e.mint(&addr, "10", Some(MintClaim::OnRamp { epoch: today() })).await?;
    let after = e.supply().await;
    println!("closed_loop, no claim   → {none:?}");
    println!("closed_loop, Faucet     → {faucet:?}");
    println!("closed_loop, OnRamp     → {onramp:?}");
    println!("supply before={before} after={after}");
    assert!(rejected_for(&none, "must declare its emission claim"));
    assert!(rejected_for(&faucet, "faucet mints are not allowed"));
    assert!(rejected_for(&onramp, "fiat on-ramp mints are forbidden"));
    assert_eq!(before, d("1000000"));
    assert_eq!(after, before, "no refused mint created supply");
    Ok(())
}

/// L'émission de base est bornée par le budget de la période, calculé au
/// consensus. Golden indépendant : 1 000 000 × 3 % / 365 = 82.19178082.
#[tokio::test]
async fn closed_loop_budget_bounds_baseline_emission() -> anyhow::Result<()> {
    let mut e = Engine::new("budget").await?;
    let treasury = Wallet::from_seed(&[2u8; 32], None).unwrap().get_address("8e");
    e.mint(&treasury, "1000000", None).await?;
    e.enter_closed_loop().await?;
    e.govern_corridor_3pct_daily().await?;

    let (full, _) = e.mint(&treasury, "82.19178082", Some(MintClaim::Baseline { epoch: today() })).await?;
    let (over, _) = e.mint(&treasury, "0.00000001", Some(MintClaim::Baseline { epoch: today() })).await?;
    let st = e.store.closed_loop_supply()?;
    println!("baseline 82.19178082 → {full:?}");
    println!("baseline +0.00000001 → {over:?}");
    println!(
        "consensus state: budget={} emitted={} cap={:?} supply={}",
        st.epoch.budget,
        st.epoch.emitted,
        st.issued_cap,
        e.supply().await
    );
    assert!(matches!(full, PutResult::Inserted), "the whole period budget is mintable");
    assert!(rejected_for(&over, "emission budget exhausted at consensus"));
    assert_eq!(st.epoch.budget, d("82.19178082"));
    assert_eq!(st.issued_cap, Some(d("1000082.19178082")));
    assert_eq!(e.supply().await, d("1000082.19178082"));
    Ok(())
}

/// Un recyclage de frais ne peut rendre que ce que les frais ont détruit :
/// 10 brûlés ⇒ 10 recyclables, pas un satoshi de plus.
#[tokio::test]
async fn closed_loop_recycle_returns_only_what_fees_destroyed() -> anyhow::Result<()> {
    let mut e = Engine::new("recycle").await?;
    let alice = Wallet::from_seed(&[3u8; 32], None).unwrap();
    let alice_addr = alice.get_address("8e");
    let bob_addr = Wallet::from_seed(&[4u8; 32], None).unwrap().get_address("8e");
    let pool = Wallet::from_seed(&[5u8; 32], None).unwrap().get_address("8e");
    let (r, mint_id) = e.mint(&alice_addr, "100", None).await?;
    assert!(matches!(r, PutResult::Inserted));
    e.enter_closed_loop().await?;

    // Alice envoie 90 à Bob ; 10 sont brûlés en frais (in − out).
    let tx = Transaction {
        inputs: vec![TxInput {
            out: OutputId {
                txid: mint_id,
                index: 0,
            },
        }],
        outputs: vec![TxOutput::new(bob_addr.clone(), "90".to_string(), None)],
        fee: "10".to_string(),
        unlocks: vec![],
    };
    let signed = sign_tx_inputs(&alice, &tx, &e.meta.network_id);
    let (r, _) = e.persist(PlainPayload::TxUtxo(signed)).await?;
    println!("transfer 100 → 90 (+10 burned) → {r:?} ; supply={}", e.supply().await);
    assert!(matches!(r, PutResult::Inserted), "transfer: {r:?}");
    assert_eq!(e.supply().await, d("90"));

    let (ok, _) = e.mint(&pool, "10", Some(MintClaim::FeeRecycle)).await?;
    let (over, _) = e.mint(&pool, "0.00000001", Some(MintClaim::FeeRecycle)).await?;
    let st = e.store.closed_loop_supply()?;
    println!("recycle 10            → {ok:?}");
    println!("recycle +0.00000001   → {over:?}");
    println!("cap={:?} supply={} budget used={}", st.issued_cap, e.supply().await, st.epoch.emitted);
    assert!(matches!(ok, PutResult::Inserted));
    assert!(rejected_for(&over, "native supply cap exceeded"));
    assert_eq!(st.issued_cap, Some(d("100")), "recycling never raises the cap");
    assert_eq!(st.epoch.emitted, Decimal::ZERO, "recycling consumes no budget");
    assert_eq!(e.supply().await, d("100"));
    Ok(())
}

/// Huit recyclages lancés EN PARALLÈLE (vrais threads) pour une place de 10 :
/// un seul de 7 tient. Le verrou des mints natifs est tenu jusqu'à
/// l'application du delta UTXO, donc chaque mint lit la supply déjà augmentée
/// par le précédent.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_recycles_cannot_overfill_the_room() -> anyhow::Result<()> {
    const PARALLEL: u8 = 8;
    let mut e = Engine::new("parallel").await?;
    let alice = Wallet::from_seed(&[6u8; 32], None).unwrap();
    let alice_addr = alice.get_address("8e");
    let (_, mint_id) = e.mint(&alice_addr, "100", None).await?;
    e.enter_closed_loop().await?;
    let tx = Transaction {
        inputs: vec![TxInput {
            out: OutputId {
                txid: mint_id,
                index: 0,
            },
        }],
        outputs: vec![TxOutput::new(alice_addr.clone(), "90".to_string(), None)],
        fee: "10".to_string(),
        unlocks: vec![],
    };
    let (r, _) = e
        .persist(PlainPayload::TxUtxo(sign_tx_inputs(&alice, &tx, &e.meta.network_id)))
        .await?;
    assert!(matches!(r, PutResult::Inserted));

    // Blocs distincts sur le même parent, tous forgés d'abord, puis lâchés en
    // même temps par une barrière, chacun sur son thread.
    let barrier = Arc::new(tokio::sync::Barrier::new(PARALLEL as usize));
    let mut handles = Vec::new();
    for i in 0..PARALLEL {
        let to = Wallet::from_seed(&[20 + i; 32], None).unwrap().get_address("8e");
        let wb = forge_signed_wire_block_for_test(
            vec![e.tip.clone()],
            &e.meta,
            &e.coord.wallet,
            100 + i as u64,
            Some(PayloadEnvelope::Plain(PlainPayload::Mint {
                outputs: vec![TxOutput::new(to, "7".to_string(), None)],
                claim: Some(MintClaim::FeeRecycle),
            })),
        );
        let adapter = e.adapter.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            adapter.persist_block(&wb).await
        }));
    }
    let mut results = Vec::new();
    for h in handles {
        results.push(h.await??);
    }
    let inserted = results
        .iter()
        .filter(|r| matches!(r, PutResult::Inserted))
        .count();
    let cap_refusals = results
        .iter()
        .filter(|r| rejected_for(r, "native supply cap exceeded"))
        .count();
    println!(
        "{PARALLEL} parallel recycles of 7 (room = 10) → inserted={inserted} cap_refusals={cap_refusals} supply={}",
        e.supply().await
    );
    assert_eq!(inserted, 1, "exactly one recycle fits, got {results:?}");
    assert_eq!(cap_refusals, PARALLEL as usize - 1);
    assert_eq!(e.supply().await, d("97"));
    Ok(())
}

/// Le kill-switch `mint_enabled = false` refuse toute voie budgétée au
/// consensus, dans tous les profils ; un recyclage de frais n'est pas une
/// émission et reste permis.
#[tokio::test]
async fn kill_switch_refuses_budgeted_mints_at_consensus() -> anyhow::Result<()> {
    let mut e = Engine::new("kill").await?;
    let addr = Wallet::from_seed(&[9u8; 32], None).unwrap().get_address("8e");
    e.mint(&addr, "1000", None).await?;
    let r = e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?;
    assert!(matches!(r, PutResult::Inserted));

    let (open_baseline, _) = e.mint(&addr, "1", Some(MintClaim::Baseline { epoch: today() })).await?;
    let (open_conversion, _) = e.mint(&addr, "1", Some(MintClaim::TokenConversion { epoch: today() })).await?;
    let (open_recycle, _) = e.mint(&addr, "1", Some(MintClaim::FeeRecycle)).await?;
    println!("open + mint disabled: Baseline → {open_baseline:?}");
    println!("open + mint disabled: TokenConversion → {open_conversion:?}");
    println!("open + mint disabled: FeeRecycle → {open_recycle:?}");
    assert!(rejected_for(&open_baseline, "mint_enabled=false"));
    assert!(rejected_for(&open_conversion, "mint_enabled=false"));
    assert!(matches!(open_recycle, PutResult::Inserted), "recycling is not issuance");

    e.enter_closed_loop().await?;
    let (closed_baseline, _) = e.mint(&addr, "1", Some(MintClaim::Baseline { epoch: today() })).await?;
    println!("closed_loop + mint disabled: Baseline → {closed_baseline:?}");
    assert!(rejected_for(&closed_baseline, "mint_enabled=false"));
    Ok(())
}

/// Entrer en `closed_loop` fige le plafond à la supply en circulation à cet
/// instant ; les payloads qui créent du PMS natif hors budget (`Reward`,
/// `Milestone` distribuant le pool aux nœuds) sont refusés, un `Milestone`
/// ordinaire passe.
#[tokio::test]
async fn closed_loop_freezes_the_cap_and_refuses_unbudgeted_payloads() -> anyhow::Result<()> {
    let mut e = Engine::new("freeze").await?;
    let addr = Wallet::from_seed(&[10u8; 32], None).unwrap().get_address("8e");
    e.mint(&addr, "4242", None).await?;
    e.enter_closed_loop().await?;
    let st = e.store.closed_loop_supply()?;
    println!("cap at entry = {:?} (supply {})", st.issued_cap, e.supply().await);
    assert_eq!(st.issued_cap, Some(d("4242")));

    let (reward, _) = e
        .persist(PlainPayload::Reward {
            fee_outputs: vec![],
            reward_outputs: vec![TxOutput::new(addr.clone(), "1000".to_string(), None)],
            burned: "0".to_string(),
            tx_block_id: String::new(),
        })
        .await?;
    let (milestone_pay, _) = e
        .persist(PlainPayload::Milestone {
            approved: vec![],
            distribute_node_rewards: true,
        })
        .await?;
    let (milestone, _) = e
        .persist(PlainPayload::Milestone {
            approved: vec![],
            distribute_node_rewards: false,
        })
        .await?;
    println!("Reward                          → {reward:?}");
    println!("Milestone(distribute=true)      → {milestone_pay:?}");
    println!("Milestone(distribute=false)     → {milestone:?}");
    assert!(rejected_for(&reward, "closed_loop: Reward creates native PMS"));
    assert!(rejected_for(&milestone_pay, "node-reward distribution"));
    assert!(matches!(milestone, PutResult::Inserted), "an ordinary milestone is fine");
    assert_eq!(e.supply().await, d("4242"));
    Ok(())
}

/// Une seconde livraison du MÊME bloc de mint, en parallèle de la première
/// (re-gossip + soumission directe), ne consomme pas le budget deux fois.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplicate_delivery_is_counted_once() -> anyhow::Result<()> {
    let mut e = Engine::new("dup").await?;
    let treasury = Wallet::from_seed(&[13u8; 32], None).unwrap().get_address("8e");
    e.mint(&treasury, "1000000", None).await?;
    e.enter_closed_loop().await?;
    e.govern_corridor_3pct_daily().await?;
    let wb = forge_signed_wire_block_for_test(
        vec![e.tip.clone()],
        &e.meta,
        &e.coord.wallet,
        900,
        Some(PayloadEnvelope::Plain(PlainPayload::Mint {
            outputs: vec![TxOutput::new(treasury.clone(), "50".to_string(), None)],
            claim: Some(MintClaim::Baseline { epoch: today() }),
        })),
    );
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let (adapter, wb, barrier) = (e.adapter.clone(), wb.clone(), barrier.clone());
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            adapter.persist_block(&wb).await
        }));
    }
    let mut results = Vec::new();
    for h in handles {
        results.push(h.await??);
    }
    let st = e.store.closed_loop_supply()?;
    println!("same Baseline 50 delivered twice → {results:?} ; emitted={} supply={}", st.epoch.emitted, e.supply().await);
    assert_eq!(results.iter().filter(|r| matches!(r, PutResult::Inserted)).count(), 1);
    assert!(results.iter().any(|r| matches!(r, PutResult::AlreadyExists)));
    assert_eq!(st.epoch.emitted, d("50"), "budget consumed once");
    assert_eq!(st.issued_cap, Some(d("1000050")));
    Ok(())
}

/// Un mint SANS voie ne contourne pas le kill-switch : en profil ouvert, avec
/// `mint_enabled = false`, il est refusé comme une émission.
#[tokio::test]
async fn unclaimed_mint_does_not_bypass_the_kill_switch() -> anyhow::Result<()> {
    let mut e = Engine::new("kill-none").await?;
    let addr = Wallet::from_seed(&[14u8; 32], None).unwrap().get_address("8e");
    let r = e.raw_config(ConfigUpdate::SetMintEnabled { enabled: false }).await?;
    assert!(matches!(r, PutResult::Inserted));
    let (r, _) = e.mint(&addr, "1000", None).await?;
    println!("open + mint disabled: Mint without claim → {r:?}");
    assert!(rejected_for(&r, "mint_enabled=false"));
    assert_eq!(e.supply().await, Decimal::ZERO);
    Ok(())
}

/// Une émission déclarant une période déjà close est refusée ; la période
/// courante passe.
#[tokio::test]
async fn closed_period_is_refused() -> anyhow::Result<()> {
    let mut e = Engine::new("period").await?;
    let treasury = Wallet::from_seed(&[15u8; 32], None).unwrap().get_address("8e");
    e.mint(&treasury, "1000000", None).await?;
    e.enter_closed_loop().await?;
    e.govern_corridor_3pct_daily().await?;
    let (now, _) = e.mint(&treasury, "1", Some(MintClaim::Baseline { epoch: today() })).await?;
    let (past, _) = e
        .mint(&treasury, "1", Some(MintClaim::Baseline { epoch: today() - 1 }))
        .await?;
    let (future, _) = e
        .mint(&treasury, "1", Some(MintClaim::Baseline { epoch: today() + 2 }))
        .await?;
    println!("period today → {now:?}");
    println!("period yesterday → {past:?}");
    println!("period +2 days → {future:?}");
    assert!(matches!(now, PutResult::Inserted));
    assert!(rejected_for(&past, "is already closed"));
    assert!(rejected_for(&future, "is in the future"));
    Ok(())
}

/// Sans `[launch] genesis_supply` dans la config, une voie `Genesis` est
/// refusée au consensus (le TOML de dev n'en déclare pas).
#[tokio::test]
async fn genesis_without_declaration_is_refused() -> anyhow::Result<()> {
    let mut e = Engine::new("genesis").await?;
    let treasury = Wallet::from_seed(&[16u8; 32], None).unwrap().get_address("8e");
    e.enter_closed_loop().await?;
    let (r, _) = e.mint(&treasury, "1000000", Some(MintClaim::Genesis)).await?;
    println!("closed_loop, Genesis without genesis_supply → {r:?}");
    assert!(rejected_for(&r, "no [launch] genesis_supply declared"));
    assert_eq!(e.supply().await, Decimal::ZERO);
    Ok(())
}

/// La genèse est celle du réseau : sous `closed_loop`, même avec une
/// `genesis_supply` déclarée par un `SetLaunchProfile` brut (resserrage, donc
/// instantané), un ledger custom ne peut pas minter de genèse. Le même bloc
/// passe sur le ledger main. L'adapter connaît son ledger par `set_ledger_id`
/// (appelé par `LedgerInstance::bootstrap`).
#[tokio::test]
async fn genesis_is_refused_outside_the_main_ledger() -> anyhow::Result<()> {
    let treasury = Wallet::from_seed(&[17u8; 32], None).unwrap().get_address("8e");
    for ledger in ["eden", "main"] {
        let mut e = Engine::new(&format!("genesis-{ledger}")).await?;
        e.adapter.set_ledger_id(ledger.to_string());
        let r = e
            .raw_config(ConfigUpdate::SetLaunchProfile {
                profile: LaunchProfile::ClosedLoop,
                genesis_supply: Some("1000".to_string()),
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "{ledger}: enter closed_loop: {r:?}");
        let (r, _) = e.mint(&treasury, "1000", Some(MintClaim::Genesis)).await?;
        let supply = e.supply().await;
        println!("[{ledger}] closed_loop + genesis_supply=1000, Genesis mint 1000 → {r:?} ; supply = {supply}");
        if ledger == "main" {
            assert!(matches!(r, PutResult::Inserted), "main: {r:?}");
            assert_eq!(supply, d("1000"));
        } else {
            assert!(
                rejected_for(&r, "the genesis allocation happens on the main ledger only"),
                "{ledger}: {r:?}"
            );
            assert_eq!(supply, Decimal::ZERO);
        }
    }
    Ok(())
}
