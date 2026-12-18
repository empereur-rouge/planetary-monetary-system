//! Limites de transfert au consensus (0.35.0 phase A6).
//!
//! Les blocs sont forgés et signés par le Coordinator de test puis passés au
//! VRAI `persist_block` (le point de passage de `/submit/block` et du P2P) sur
//! un RocksDB temporaire : aucun handler HTTP. Chaque rejet est vérifié par sa
//! RAISON et par l'état inchangé (solde, compteur).
//!
//! Run : `cargo test -p pms-core --test transfer_limits_test -- --nocapture --test-threads=4`

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use pms_config::{ConfigUpdate, TransferLimits, load_config};
use pms_core::validations::ownership::address_identity;
use pms_core::{ConcurrentDag, CoreAdapter};
use pms_interface::NetDagAdapter;
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_storage::{PutResult, TransferLimitStorage};
use pms_testkit::{TestCoordinator, forge_signed_wire_block_for_test, sign_tx_inputs};
use pms_types::{Block, OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput};
use pms_types::EncryptedPayload;
use pms_utils::compute_block_id;
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::WireMeta;
use rust_decimal::Decimal;

const COORD_SEED: [u8; 32] = [42u8; 32];

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn today() -> u64 {
    pms_config::utc_day(pms_utils::ts_ms())
}

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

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
        Self::build(tag, false).await
    }

    /// Variante où la clé Coordinator est déclarée dans la policy, comme en
    /// testnet / mainnet (en dev, aucune clé n'est configurée).
    async fn with_declared_coordinator(tag: &str) -> anyhow::Result<Self> {
        Self::build(tag, true).await
    }

    async fn build(tag: &str, declare_coordinator: bool) -> anyhow::Result<Self> {
        let coord = TestCoordinator::with_seed(&COORD_SEED);
        // SAFETY: même valeur écrite par tous les tests du fichier.
        unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", coord.wallet.encoded_public_key()) };
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join(format!("rocks-tl-{tag}"));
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
        let adapter: Arc<dyn NetDagAdapter> = if declare_coordinator {
            let mut policy = pms_core::ValidatePolicy::from_global_config();
            policy.coordinator_public_key = Some(coord.wallet.encoded_public_key());
            CoreAdapter::new_with_policy(dag, store.clone(), policy, 0, None)
        } else {
            CoreAdapter::new(dag, store.clone(), 0, None)
        };
        Ok(Self {
            adapter,
            store,
            meta,
            coord,
            tip,
            nonce: 0,
        })
    }

    fn wire(&mut self, payload: PayloadEnvelope) -> pms_wire::WireBlock {
        self.nonce += 1;
        forge_signed_wire_block_for_test(
            vec![self.tip.clone()],
            &self.meta,
            &self.coord.wallet,
            self.nonce,
            Some(payload),
        )
    }

    async fn persist(&mut self, payload: PlainPayload) -> anyhow::Result<(PutResult, String)> {
        let wb = self.wire(PayloadEnvelope::Plain(payload));
        let r = self.adapter.persist_block(&wb).await?;
        if matches!(r, PutResult::Inserted) {
            self.tip = wb.id.clone();
        }
        Ok((r, wb.id))
    }

    /// Mint (profil `open`, sans voie) de `amounts` vers `to`, un output chacun.
    async fn mint(&mut self, to: &str, amounts: &[&str]) -> anyhow::Result<Vec<OutputId>> {
        let (r, id) = self
            .persist(PlainPayload::Mint {
                outputs: amounts
                    .iter()
                    .map(|a| TxOutput::new(to.to_string(), a.to_string(), None))
                    .collect(),
                claim: None,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "mint: {r:?}");
        Ok((0..amounts.len() as u32)
            .map(|index| OutputId {
                txid: id.clone(),
                index,
            })
            .collect())
    }

    async fn set_limits(&mut self, limits: TransferLimits) -> anyhow::Result<PutResult> {
        Ok(self
            .persist(PlainPayload::ConfigUpdate(ConfigUpdate::SetTransferLimits { limits }))
            .await?
            .0)
    }

    async fn chain_day(&mut self, day: u64) -> anyhow::Result<PutResult> {
        Ok(self.persist(PlainPayload::ChainDay { day }).await?.0)
    }

    /// `from` dépense `input` (valeur `input_amount`) : `amount` à `to`, 1 de
    /// frais brûlé, le reste rendu à `from`.
    fn transfer(
        &self,
        from: &Wallet,
        input: &OutputId,
        input_amount: &str,
        to: &str,
        amount: &str,
    ) -> Transaction {
        let change = d(input_amount) - d(amount) - Decimal::ONE;
        let mut outputs = vec![TxOutput::new(to.to_string(), amount.to_string(), None)];
        if change > Decimal::ZERO {
            outputs.push(TxOutput::new(from.get_address("8e"), change.to_string(), None));
        }
        let tx = Transaction {
            inputs: vec![TxInput { out: input.clone() }],
            outputs,
            fee: "1".to_string(),
            unlocks: vec![],
        };
        sign_tx_inputs(from, &tx, &self.meta.network_id)
    }

    async fn send(
        &mut self,
        from: &Wallet,
        input: &OutputId,
        input_amount: &str,
        to: &str,
        amount: &str,
    ) -> anyhow::Result<(PutResult, String)> {
        let tx = self.transfer(from, input, input_amount, to, amount);
        self.persist(PlainPayload::TxUtxo(tx)).await
    }

    async fn balance(&self, addr: &str) -> Decimal {
        self.adapter.balance_by_address(addr).await
    }

    /// Attend que l'écriture de fond ait rendu `check` vrai dans RocksDB.
    async fn wait_store(&self, label: &str, check: impl Fn(&RocksStore) -> bool) {
        for _ in 0..100 {
            if check(&self.store) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("RocksDB never reflected: {label}");
    }
}

fn rejected_for(r: &PutResult, needle: &str) -> bool {
    matches!(r, PutResult::Rejected(reason) if reason.starts_with("transfer limit:") && reason.contains(needle))
}

/// Plafond par transfert : 150 > 100 refusé, rien ne bouge ; 100 passe ; le
/// rendu de monnaie et les frais ne comptent pas. Relever le plafond par un
/// bloc brut est refusé (desserrage).
#[tokio::test]
async fn per_transfer_cap_is_enforced_at_consensus() -> anyhow::Result<()> {
    let mut e = Engine::new("cap").await?;
    let alice = wallet(1);
    let (alice_a, bob_a) = (alice.get_address("8e"), wallet(2).get_address("8e"));
    let utxos = e.mint(&alice_a, &["1000", "1000"]).await?;
    let r = e
        .set_limits(TransferLimits {
            max_native_per_transfer: Some("100".into()),
            ..TransferLimits::default()
        })
        .await?;
    println!("raw SetTransferLimits(cap 100) from no limits → {r:?}");
    assert!(matches!(r, PutResult::Inserted), "setting a first limit is instant");

    let (over, _) = e.send(&alice, &utxos[0], "1000", &bob_a, "150").await?;
    println!("alice → bob 150 → {over:?}");
    println!("balances: alice={} bob={}", e.balance(&alice_a).await, e.balance(&bob_a).await);
    assert!(rejected_for(&over, "per-transfer cap exceeded (native 150 > 100)"));
    assert_eq!(e.balance(&alice_a).await, d("2000"), "refused transfer moved nothing");
    assert_eq!(e.balance(&bob_a).await, Decimal::ZERO);

    let (ok, _) = e.send(&alice, &utxos[0], "1000", &bob_a, "100").await?;
    println!("alice → bob 100 (+899 change, 1 fee) → {ok:?}");
    assert!(matches!(ok, PutResult::Inserted), "exactly the cap passes: {ok:?}");
    assert_eq!(e.balance(&bob_a).await, d("100"));
    assert_eq!(e.balance(&alice_a).await, d("1899"));

    let raise = e
        .set_limits(TransferLimits {
            max_native_per_transfer: Some("1000".into()),
            ..TransferLimits::default()
        })
        .await?;
    println!("raw SetTransferLimits(cap 1000) → {raise:?}");
    assert!(
        matches!(&raise, PutResult::Rejected(r) if r.contains("raw ConfigUpdate must tighten")),
        "raising a limit with a raw block must be refused: {raise:?}"
    );
    let (still, _) = e.send(&alice, &utxos[1], "1000", &bob_a, "150").await?;
    assert!(rejected_for(&still, "per-transfer cap exceeded"));
    Ok(())
}

/// Le compte journalier suit le jour ÉCRIT dans le DAG : deux transferts, le
/// troisième refusé ; un `ChainDay` qui recule, qui se répète ou qui est en
/// avance sur l'horloge est refusé ; le jour suivant remet le compte à zéro.
/// L'état est persisté dans le `WriteBatch` du bloc.
#[tokio::test]
async fn daily_count_follows_the_chain_day() -> anyhow::Result<()> {
    let mut e = Engine::new("daily").await?;
    let alice = wallet(3);
    let (alice_a, bob_a) = (alice.get_address("8e"), wallet(4).get_address("8e"));
    let utxos = e.mint(&alice_a, &["10", "10", "10", "10"]).await?;
    let yesterday = today() - 1;
    assert!(matches!(e.chain_day(yesterday).await?, PutResult::Inserted));
    let r = e
        .set_limits(TransferLimits {
            max_transfers_per_day: Some(2),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    for (n, u) in utxos[..2].iter().enumerate() {
        let (r, _) = e.send(&alice, u, "10", &bob_a, "5").await?;
        println!("day {yesterday}: transfer {} → {r:?}", n + 1);
        assert!(matches!(r, PutResult::Inserted), "{r:?}");
    }
    let (third, _) = e.send(&alice, &utxos[2], "10", &bob_a, "5").await?;
    println!("day {yesterday}: transfer 3 → {third:?}");
    assert!(rejected_for(&third, "daily transfer count reached (2/2)"));
    assert_eq!(e.balance(&bob_a).await, d("10"), "only two transfers landed");

    let again = e.chain_day(yesterday).await?;
    let back = e.chain_day(yesterday - 1).await?;
    let future = e.chain_day(today() + 2).await?;
    println!("ChainDay same → {again:?}\nChainDay back → {back:?}\nChainDay +2 → {future:?}");
    assert!(matches!(&again, PutResult::Rejected(r) if r.contains("chain day must advance")));
    assert!(matches!(&back, PutResult::Rejected(r) if r.contains("chain day must advance")));
    assert!(matches!(&future, PutResult::Rejected(r) if r.contains("is in the future")));

    assert!(matches!(e.chain_day(today()).await?, PutResult::Inserted));
    let (next, _) = e.send(&alice, &utxos[2], "10", &bob_a, "5").await?;
    println!("day {}: transfer 1 → {next:?}", today());
    assert!(matches!(next, PutResult::Inserted), "a new chain day resets the count: {next:?}");

    let alice_id = address_identity(&alice_a);
    let t = today();
    e.wait_store("chain day + counter", |s| {
        s.chain_day().ok() == Some(t) && s.transfer_count(t, &alice_id).ok() == Some(1)
    })
    .await;
    println!(
        "RocksDB: chain_day={} count(today)={} count(yesterday)={} (purged by ChainDay)",
        e.store.chain_day()?,
        e.store.transfer_count(t, &alice_id)?,
        e.store.transfer_count(yesterday, &alice_id)?
    );
    assert_eq!(e.store.transfer_count(yesterday, &alice_id)?, 0, "past days purged");
    Ok(())
}

/// Délai d'adresse neuve : une adresse créditée pour la première fois au jour
/// `D` ne peut rien envoyer avant `D + 1` ; une adresse qui détenait déjà des
/// fonds avant l'activation du délai est ancienne.
#[tokio::test]
async fn new_address_cooldown_uses_the_first_credit_day() -> anyhow::Result<()> {
    let mut e = Engine::new("cooldown").await?;
    let (dave, carol) = (wallet(5), wallet(6));
    let (dave_a, carol_a, erin_a) = (
        dave.get_address("8e"),
        carol.get_address("8e"),
        wallet(7).get_address("8e"),
    );
    let dave_utxos = e.mint(&dave_a, &["50", "50"]).await?;
    let yesterday = today() - 1;
    assert!(matches!(e.chain_day(yesterday).await?, PutResult::Inserted));
    let r = e
        .set_limits(TransferLimits {
            new_address_cooldown_days: Some(1),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    // carol est créditée pour la première fois aujourd'hui (jour du DAG = hier).
    let carol_utxos = e.mint(&carol_a, &["20"]).await?;
    let (dave_sends, _) = e.send(&dave, &dave_utxos[0], "50", &erin_a, "10").await?;
    let (carol_sends, _) = e.send(&carol, &carol_utxos[0], "20", &erin_a, "5").await?;
    println!("dave (held funds before the cooldown) → {dave_sends:?}");
    println!("carol (first credited on day {yesterday}) → {carol_sends:?}");
    assert!(matches!(dave_sends, PutResult::Inserted), "{dave_sends:?}");
    assert!(rejected_for(
        &carol_sends,
        &format!("new address cooldown (credited on day {yesterday}, may send from day {})", yesterday + 1)
    ));
    assert_eq!(e.balance(&carol_a).await, d("20"));

    assert!(matches!(e.chain_day(today()).await?, PutResult::Inserted));
    let (later, _) = e.send(&carol, &carol_utxos[0], "20", &erin_a, "5").await?;
    println!("carol on day {} → {later:?}", today());
    assert!(matches!(later, PutResult::Inserted), "{later:?}");

    let carol_id = address_identity(&carol_a);
    e.wait_store("carol first credit", |s| s.first_seen_day(&carol_id).ok().flatten().is_some())
        .await;
    let dave_id = address_identity(&dave_a);
    println!(
        "RocksDB first credits: carol={:?} dave={:?} erin={:?}",
        e.store.first_seen_day(&carol_id)?,
        e.store.first_seen_day(&dave_id)?,
        e.store.first_seen_day(&address_identity(&erin_a))?
    );
    assert_eq!(e.store.first_seen_day(&carol_id)?, Some(yesterday));
    assert_eq!(e.store.first_seen_day(&dave_id)?, Some(0), "activation snapshot: established");
    Ok(())
}

/// Grief impossible : une poussière envoyée APRÈS l'activation du délai à un
/// porteur ancien ne « réveille » pas son délai — l'instantané d'activation l'a
/// noté ancien, y compris quand ses UTXOs ne sont plus dans le cache LRU.
#[tokio::test]
async fn dust_cannot_restart_an_established_holders_cooldown() -> anyhow::Result<()> {
    let mut e = Engine::new("grief").await?;
    let (frank, mallory) = (wallet(17), wallet(18));
    let (frank_a, mallory_a, out_a) = (
        frank.get_address("8e"),
        mallory.get_address("8e"),
        wallet(19).get_address("8e"),
    );
    let frank_utxos = e.mint(&frank_a, &["100"]).await?;
    let mallory_utxos = e.mint(&mallory_a, &["100"]).await?;
    assert!(matches!(e.chain_day(today()).await?, PutResult::Inserted));
    let r = e
        .set_limits(TransferLimits {
            new_address_cooldown_days: Some(3),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");
    // mallory (lui aussi ancien) envoie une poussière à frank.
    let (dust, _) = e.send(&mallory, &mallory_utxos[0], "100", &frank_a, "0.00000001").await?;
    let (frank_sends, _) = e.send(&frank, &frank_utxos[0], "100", &out_a, "50").await?;
    println!("mallory → frank dust → {dust:?}");
    println!("frank (holder before activation) sends 50 → {frank_sends:?}");
    assert!(matches!(dust, PutResult::Inserted), "{dust:?}");
    assert!(matches!(frank_sends, PutResult::Inserted), "dust must not start a cooldown: {frank_sends:?}");
    Ok(())
}

/// Exemptions : un envoi vers une adresse exemptée ne compte pas ; un émetteur
/// exempté n'est pas limité ; la clé Coordinator l'est d'office.
#[tokio::test]
async fn exempt_addresses_are_outside_the_regime() -> anyhow::Result<()> {
    let mut e = Engine::with_declared_coordinator("exempt").await?;
    let (alice, treasury) = (wallet(8), wallet(9));
    let (alice_a, treasury_a, bob_a) = (
        alice.get_address("8e"),
        treasury.get_address("8e"),
        wallet(10).get_address("8e"),
    );
    let a = e.mint(&alice_a, &["500"]).await?;
    let t = e.mint(&treasury_a, &["500"]).await?;
    let c = e.mint(&e.coord.wallet.get_address("8e"), &["500"]).await?;
    let r = e
        .set_limits(TransferLimits {
            max_native_per_transfer: Some("100".into()),
            exempt: [treasury_a.clone()].into_iter().collect(),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    let (to_exempt, _) = e.send(&alice, &a[0], "500", &treasury_a, "300").await?;
    let (from_exempt, _) = e.send(&treasury, &t[0], "500", &bob_a, "300").await?;
    let coord = e.coord.wallet.clone();
    let (from_coord, _) = e.send(&coord, &c[0], "500", &bob_a, "300").await?;
    println!("alice → treasury (exempt) 300 → {to_exempt:?}");
    println!("treasury (exempt) → bob 300 → {from_exempt:?}");
    println!("coordinator → bob 300 → {from_coord:?}");
    assert!(matches!(to_exempt, PutResult::Inserted), "{to_exempt:?}");
    assert!(matches!(from_exempt, PutResult::Inserted), "{from_exempt:?}");
    assert!(matches!(from_coord, PutResult::Inserted), "{from_coord:?}");
    assert_eq!(e.balance(&bob_a).await, d("600"));
    Ok(())
}

/// Chemin chiffré : le handler fournit le delta ; le consensus en déduit
/// l'émetteur (propriétaire des UTXOs dépensés) et applique la même règle.
#[tokio::test]
async fn encrypted_transfers_are_limited_from_their_delta() -> anyhow::Result<()> {
    use rand_core::OsRng;
    let mut e = Engine::new("enc").await?;
    let alice = wallet(11);
    let (alice_a, bob_a) = (alice.get_address("8e"), wallet(12).get_address("8e"));
    let utxos = e.mint(&alice_a, &["1000"]).await?;
    let r = e
        .set_limits(TransferLimits {
            max_native_per_transfer: Some("100".into()),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    let xsk = x25519_dalek::StaticSecret::random_from_rng(OsRng);
    let xpk = hex::encode(x25519_dalek::PublicKey::from(&xsk).to_bytes());
    let encrypted = |amount: &str, e: &mut Engine| {
        let tx = e.transfer(&alice, &utxos[0], "1000", &bob_a, amount);
        let plain = PlainPayload::TxUtxo(tx.clone());
        let enc = EncryptedPayload::encrypt_for_plain(&plain, &[xpk.clone()]).unwrap();
        let wb = e.wire(PayloadEnvelope::Encrypted(enc));
        let delta = e.adapter.build_encrypted_utxo_delta(&wb.id, &tx.inputs, &tx.outputs);
        (wb, delta)
    };
    let (wb, delta) = encrypted("150", &mut e);
    let over = e.adapter.persist_block_with_delta(&wb, delta, None).await?;
    println!("encrypted alice → bob 150 → {over:?}");
    assert!(rejected_for(&over, "per-transfer cap exceeded (native 150 > 100)"));
    assert_eq!(e.balance(&alice_a).await, d("1000"));

    let (wb, delta) = encrypted("100", &mut e);
    let ok = e.adapter.persist_block_with_delta(&wb, delta, None).await?;
    println!("encrypted alice → bob 100 → {ok:?}");
    assert!(matches!(ok, PutResult::Inserted), "{ok:?}");
    assert_eq!(e.balance(&bob_a).await, d("100"));
    Ok(())
}

/// Concurrence : 8 transferts simultanés de la même adresse (inputs distincts,
/// blocs frères) avec une limite de 3 par jour ⇒ exactement 3 acceptés.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_transfers_cannot_exceed_the_daily_count() -> anyhow::Result<()> {
    let mut e = Engine::new("race").await?;
    let alice = wallet(13);
    let (alice_a, bob_a) = (alice.get_address("8e"), wallet(14).get_address("8e"));
    let utxos = e.mint(&alice_a, &["10"; 8]).await?;
    assert!(matches!(e.chain_day(today()).await?, PutResult::Inserted));
    let r = e
        .set_limits(TransferLimits {
            max_transfers_per_day: Some(3),
            ..TransferLimits::default()
        })
        .await?;
    assert!(matches!(r, PutResult::Inserted), "{r:?}");

    let blocks: Vec<_> = utxos
        .iter()
        .map(|u| {
            let tx = e.transfer(&alice, u, "10", &bob_a, "5");
            e.wire(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx)))
        })
        .collect();
    let handles: Vec<_> = blocks
        .into_iter()
        .map(|wb| {
            let adapter = e.adapter.clone();
            tokio::spawn(async move { adapter.persist_block(&wb).await })
        })
        .collect();
    let mut accepted = 0;
    let mut limited = 0;
    for h in handles {
        match h.await?? {
            PutResult::Inserted => accepted += 1,
            r if rejected_for(&r, "daily transfer count reached (3/3)") => limited += 1,
            other => panic!("unexpected result: {other:?}"),
        }
    }
    println!("8 concurrent transfers, limit 3/day → accepted={accepted} limited={limited}");
    println!("bob balance = {}", e.balance(&bob_a).await);
    assert_eq!(accepted, 3);
    assert_eq!(limited, 5);
    assert_eq!(e.balance(&bob_a).await, d("15"));
    Ok(())
}

/// Sans limite (le défaut), rien n'est lu ni écrit : un transfert passe et
/// aucun compteur n'apparaît dans RocksDB.
#[tokio::test]
async fn no_limits_means_no_state() -> anyhow::Result<()> {
    let mut e = Engine::new("none").await?;
    let alice = wallet(15);
    let (alice_a, bob_a) = (alice.get_address("8e"), wallet(16).get_address("8e"));
    let utxos = e.mint(&alice_a, &["1000000"]).await?;
    let (r, _) = e.send(&alice, &utxos[0], "1000000", &bob_a, "999999").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let alice_id = address_identity(&alice_a);
    println!(
        "no limits: transfer → {r:?}; chain_day={} count(today)={} first_seen(bob)={:?}",
        e.store.chain_day()?,
        e.store.transfer_count(0, &alice_id)?,
        e.store.first_seen_day(&address_identity(&bob_a))?
    );
    assert!(matches!(r, PutResult::Inserted));
    assert_eq!(e.store.transfer_count(0, &alice_id)?, 0);
    assert_eq!(e.store.first_seen_day(&address_identity(&bob_a))?, None);
    Ok(())
}

/// Coût en débit (0.35.0 A6) : N transferts persistés en parallèle par
/// `persist_block`, limites éteintes puis actives (plafond + compte du jour +
/// délai d'adresse neuve : le cas le plus cher, une lecture par destinataire).
/// Mesure, pas une assertion de performance : chaque scénario doit seulement
/// tout accepter.
///
/// Run : `cargo test --release -p pms-core --test transfer_limits_test bench_ -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn bench_transfer_limit_overhead() -> anyhow::Result<()> {
    const N: usize = 20_000;
    async fn run(limited: bool) -> anyhow::Result<f64> {
        let mut e = Engine::new(if limited { "bench-on" } else { "bench-off" }).await?;
        let senders: Vec<Wallet> = (0..N).map(|i| {
            let mut seed = [0u8; 32];
            seed[..8].copy_from_slice(&(i as u64 + 1_000).to_be_bytes());
            Wallet::from_seed(&seed, None).unwrap()
        }).collect();
        // Un mint par lot de 64 sorties (plafond `max_outputs`).
        let mut inputs = Vec::with_capacity(N);
        for chunk in senders.chunks(64) {
            let (r, id) = e
                .persist(PlainPayload::Mint {
                    outputs: chunk.iter().map(|w| TxOutput::new(w.get_address("8e"), "10".to_string(), None)).collect(),
                    claim: None,
                })
                .await?;
            anyhow::ensure!(matches!(r, PutResult::Inserted), "{r:?}");
            inputs.extend((0..chunk.len() as u32).map(|index| OutputId { txid: id.clone(), index }));
        }
        assert!(matches!(e.chain_day(today() - 1).await?, PutResult::Inserted));
        if limited {
            let r = e
                .set_limits(TransferLimits {
                    max_native_per_transfer: Some("1000".into()),
                    max_transfers_per_day: Some(10),
                    new_address_cooldown_days: Some(1),
                    ..TransferLimits::default()
                })
                .await?;
            anyhow::ensure!(matches!(r, PutResult::Inserted), "{r:?}");
        }
        let blocks: Vec<_> = senders
            .iter()
            .zip(&inputs)
            .enumerate()
            .map(|(i, (w, u))| {
                // Destinataire neuf à chaque fois : le délai doit enregistrer un premier crédit.
                let mut seed = [7u8; 32];
                seed[..8].copy_from_slice(&(i as u64).to_be_bytes());
                let to = Wallet::from_seed(&seed, None).unwrap().get_address("8e");
                let tx = e.transfer(w, u, "10", &to, "5");
                e.wire(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx)))
            })
            .collect();
        let start = std::time::Instant::now();
        let handles: Vec<_> = blocks
            .into_iter()
            .map(|wb| {
                let adapter = e.adapter.clone();
                tokio::spawn(async move { adapter.persist_block(&wb).await })
            })
            .collect();
        for h in handles {
            let r = h.await??;
            anyhow::ensure!(matches!(r, PutResult::Inserted), "{r:?}");
        }
        Ok(N as f64 / start.elapsed().as_secs_f64())
    }
    let off = run(false).await?;
    let on = run(true).await?;
    println!(
        "{N} transfers: limits off = {off:.0} tx/s, limits on = {on:.0} tx/s ({:+.1} %)",
        (on - off) / off * 100.0
    );
    Ok(())
}
