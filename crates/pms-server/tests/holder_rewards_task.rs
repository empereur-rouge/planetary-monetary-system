//! Tâche de versement et lectures des récompenses aux détenteurs (0.40.0 B3e).
//!
//! Le VRAI état serveur (`make_test_state` : `CoreAdapter`, RocksDB, budget
//! d'émission) : les blocs de décor passent par `persist_block`, la vraie
//! tâche (`holder_reward_payout_tick`) forge les versements, les vraies routes
//! (`build_api_router`) les lisent. Non ignoré : `scripts/prove-guards-red.sh`
//! peut neutraliser les gardes de la tâche.
//!
//! Décor : `gold` (A 600, B 400 bloqués un an, Z 10 000 libres), jour du DAG
//! `D = aujourd'hui − 30`, politique hebdomadaire de 100 bps, budget 5 ⇒ 3 et 2
//! à la clôture de D+1..D+7 ; puis 0,1 % sur 10 000 PMS natifs bloqués = 10
//! par période (budget de politique 500, sous le plafond du couloir). Le budget
//! d'émission natif du jour est ≈ 200 000 × 3 % / 365 ≈ 16,4 PMS : un premier
//! dû de 10 passe, un second (reste 6,4) attend.
//!
//! Run : `cargo test -p pms-server --test holder_rewards_task -- --nocapture --test-threads=1`

use pms_config::{ConfigUpdate, Feature, GovernanceTier, HolderRewardCorridor, HolderRewardPolicy};
use pms_server::api::{AppState, holder_reward_payout_tick};
use pms_server::read_only::ReadOnlyReason;
use pms_storage::PutResult;
use pms_testkit::{forge_signed_wire_block_for_test, get_json};
use pms_types::{PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use rust_decimal::Decimal;

const ASSET: &str = "gold";
/// Clé qui signe les blocs de décor (déclarée admin de mint par
/// `PMS_TEST_ADMIN_PUBKEY`, comme dans `ConsensusEngine`).
const SIGNER_SEED: [u8; 32] = [42u8; 32];

fn wallet(seed: u8) -> Wallet {
    Wallet::from_seed(&[seed; 32], None).unwrap()
}

fn addr(seed: u8) -> String {
    wallet(seed).get_address("8e")
}

fn d(s: &str) -> Decimal {
    Decimal::from_str_exact(s).unwrap()
}

fn year_lock(to: &str, amount: &str, asset: Option<&str>) -> TxOutput {
    let mut o = TxOutput::new(to.to_string(), amount.to_string(), asset.map(str::to_string));
    o.locked_until = Some(pms_utils::ts_ms() + 365 * pms_config::DAY_MS);
    o
}

struct World {
    state: AppState,
    meta: pms_wire::WireMeta,
    signer: Wallet,
    nonce: u64,
}

impl World {
    async fn persist(&mut self, p: PlainPayload) -> anyhow::Result<(PutResult, String)> {
        let adapter = self.state.srv.adapter_arc();
        let parents = adapter.top_tips(8).await?;
        self.nonce += 1;
        let wb = forge_signed_wire_block_for_test(parents, &self.meta, &self.signer, self.nonce, Some(PayloadEnvelope::Plain(p)));
        let r = adapter.persist_block(&wb).await?;
        Ok((r, wb.id))
    }

    async fn ok(&mut self, label: &str, p: PlainPayload) -> anyhow::Result<String> {
        let (r, id) = self.persist(p).await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "{label}: {r:?}");
        Ok(id)
    }

    async fn govern(&mut self, id: &str, update: ConfigUpdate, tier: GovernanceTier) -> anyhow::Result<()> {
        let announced = pms_utils::ts_ms() - tier.default_duration_ms() - pms_config::DAY_MS;
        self.ok(
            id,
            PlainPayload::GovernanceProposal {
                proposal_id: id.into(),
                update,
                tier,
                reason: "task test".into(),
                announced_at_ms: announced,
                enact_after_ms: announced + tier.default_duration_ms(),
                authorization: None,
            },
        )
        .await?;
        self.ok(id, PlainPayload::GovernanceEnact { proposal_id: id.into(), reason: "task test".into() }).await?;
        Ok(())
    }

    async fn day(&mut self, day: u64) -> anyhow::Result<()> {
        self.ok("chain day", PlainPayload::ChainDay { day }).await.map(|_| ())
    }

    async fn gold(&self, a: &str) -> Decimal {
        self.state.srv.adapter_arc().balance_by_address_and_asset(a, Some(ASSET)).await
    }

    fn day_now(&self) -> u64 {
        self.state.srv.adapter_arc().chain_day().unwrap_or(0)
    }
}

/// La tâche verse exactement ce qui est dû, une seule fois ; rien en lecture
/// seule ; les routes montrent clôtures, dus et blocages ; le PMS natif passe
/// par le budget d'émission partagé.
#[tokio::test]
async fn the_payout_task_pays_dues_once_and_the_routes_show_them() -> anyhow::Result<()> {
    let signer = Wallet::from_seed(&SIGNER_SEED, None).unwrap();
    // SAFETY: valeur fixe, la même pour tous les tests du binaire.
    unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", signer.encoded_public_key()) };
    let (state, store, meta) = pms_testkit::make_test_state().await?;
    let mut w = World { state, meta, signer, nonce: 0 };
    let creator = wallet(5);
    let dd = pms_config::utc_day(pms_utils::ts_ms()) - 30;

    let meta_gold: pms_types::TokenMetadata = serde_json::from_value(serde_json::json!({
        "asset_id": ASSET, "symbol": "GLD", "name": "Gold", "decimals": 8,
        "creator": creator.get_address("8e"), "mint_authority": w.signer.public_key_hex,
    }))?;
    store.put_token(&meta_gold)?;
    w.day(dd).await?;
    let locks = w
        .ok(
            "gold mint",
            PlainPayload::Mint {
                outputs: vec![
                    year_lock(&addr(1), "600", Some(ASSET)),
                    year_lock(&addr(2), "400", Some(ASSET)),
                    TxOutput::new(addr(9), "10000", Some(ASSET.to_string())),
                ],
                claim: None,
            },
        )
        .await?;
    w.govern("hr-switch", ConfigUpdate::SetFeature { feature: Feature::HolderRewards, enabled: true }, GovernanceTier::Constitution).await?;
    let corridor = HolderRewardCorridor { max_rate_bps: 100, max_budget_supply_bps: 50, min_period_days: 1, max_period_days: 30 };
    w.govern("hr-corridor", ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor) }, GovernanceTier::Constitution).await?;
    let weekly = HolderRewardPolicy { rate_bps: 100, period_days: 7, period_budget: "5".into(), min_lock_amount: "10".into() };
    let until = w.day_now() + 7;
    let msg = pms_types::holder_reward_policy_signing_message(&w.meta.network_id, "main", ASSET, Some(&weekly), until, 0);
    w.ok(
        "policy",
        PlainPayload::HolderRewardPolicySet {
            asset_id: ASSET.into(),
            day: w.day_now(),
            valid_until_day: until,
            policy: Some(weekly),
            auth_pubkey_hex: creator.public_key_hex.clone(),
            auth_signature_b64: creator.sign(&msg)?,
        },
    )
    .await?;

    let now = pms_utils::ts_ms();
    let idle = holder_reward_payout_tick(&w.state, now).await;
    println!("nothing closed yet → tick {idle:?}");
    assert!(idle.is_empty());
    w.day(dd + 1).await?;
    w.day(dd + 8).await?;

    // Lecture seule : la tâche ne forge rien, les dus attendent.
    w.state.read_only.arm(ReadOnlyReason::Manual);
    let blocked = holder_reward_payout_tick(&w.state, now).await;
    println!("read-only → tick {blocked:?}");
    assert!(blocked.is_empty());
    w.state.read_only.disarm();

    let paid = holder_reward_payout_tick(&w.state, now).await;
    println!("tick → {paid:?}");
    assert_eq!(paid.len(), 1);
    assert_eq!((paid[0].asset_id.as_deref(), paid[0].start_day, paid[0].lines), (Some(ASSET), dd + 1, 2));
    println!("balances A={} B={}", w.gold(&addr(1)).await, w.gold(&addr(2)).await);
    assert_eq!((w.gold(&addr(1)).await, w.gold(&addr(2)).await), (d("603"), d("402")));
    let again = holder_reward_payout_tick(&w.state, now).await;
    println!("second tick → {again:?}");
    assert!(again.is_empty(), "paid once");

    let app = pms_server::api::build_api_router(w.state.clone(), &w.state.settings);
    let (st, view) = get_json(&app, "/v1/holder-rewards/gold").await;
    println!("GET /v1/holder-rewards/gold → {st} {view}");
    assert!(st.is_success());
    assert_eq!(view["closures"].as_array().map(Vec::len), Some(1));
    assert_eq!(view["closures"][0]["total_due"], "5");
    assert_eq!(view["outstanding"]["dues"], 0);
    assert_eq!(view["creator"], creator.get_address("8e"));
    let (st, mine) = get_json(&app, &format!("/v1/wallet/{}/holder-rewards", addr(1))).await;
    println!("GET /v1/wallet/A/holder-rewards → {st} {mine}");
    assert!(st.is_success());
    assert_eq!(mine["locks"].as_array().map(Vec::len), Some(1));
    assert_eq!(mine["locks"][0]["txid"], locks.as_str());
    assert_eq!(mine["dues"].as_array().map(Vec::len), Some(0));

    // PMS natif : politique gouvernée sur main, blocage de 100 000 PMS, clôture,
    // versement réservé dans le budget d'émission partagé.
    let funds = w
        .ok("native mint", PlainPayload::Mint { outputs: vec![TxOutput::new(addr(1), "200000", None)], claim: None })
        .await?;
    let tx = Transaction {
        inputs: vec![TxInput { out: pms_types::OutputId { txid: funds, index: 0 } }],
        outputs: vec![year_lock(&addr(1), "10000", None), TxOutput::new(addr(1), "189999", None)],
        fee: "1".into(),
        unlocks: vec![],
    };
    let native_lock = w
        .ok("native lock", PlainPayload::TxUtxo(pms_testkit::sign_tx_inputs(&wallet(1), &tx, &w.meta.network_id)))
        .await?;
    let native = HolderRewardPolicy { rate_bps: 10, period_days: 7, period_budget: "500".into(), min_lock_amount: "10".into() };
    w.govern("native", ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(native) }, GovernanceTier::Constitution).await?;
    let start = w.day_now() + 1;
    w.day(start).await?;
    w.day(start + 7).await?;
    let (_, native_view) = get_json(&app, "/v1/holder-rewards").await;
    println!("GET /v1/holder-rewards → {native_view}");
    assert_eq!(native_view["outstanding"]["dues"], 1);
    assert_eq!(native_view["outstanding"]["amount"], "10");
    assert_eq!(native_view["voted"]["rate_bps"], 10);

    let gate = w.state.emission_gate.snapshot().await;
    println!("emission gate: epoch {} budget {} emitted {} remaining {}", gate.epoch_id, gate.budget, gate.emitted, gate.remaining());
    let before = gate.emitted;
    let balance = w.state.srv.adapter_arc().balance_by_address(&addr(1)).await;
    // La politique de `gold` court toujours : ne retenir que le PMS natif.
    let native_only = |v: Vec<pms_server::api::HolderRewardPayoutDone>| v.into_iter().filter(|p| p.asset_id.is_none()).collect::<Vec<_>>();
    let native_paid = native_only(holder_reward_payout_tick(&w.state, pms_utils::ts_ms()).await);
    let after = w.state.emission_gate.snapshot().await.emitted;
    println!("native tick → {native_paid:?} ; gate emitted {before} → {after}");
    assert_eq!(native_paid.len(), 1);
    assert_eq!((native_paid[0].asset_id.clone(), native_paid[0].lines), (None, 1));
    assert_eq!(after - before, d("10"), "the payout is counted in the shared emission budget");
    assert_eq!(w.state.srv.adapter_arc().balance_by_address(&addr(1)).await - balance, d("10"));

    // Période suivante : 10 de plus, mais le budget du jour n'a plus que ≈ 6,4.
    w.day(start + 14).await?;
    let gate = w.state.emission_gate.snapshot().await;
    let all = holder_reward_payout_tick(&w.state, pms_utils::ts_ms()).await;
    println!("tick with the native budget exhausted → {all:?}");
    let gold_paid = all.iter().filter(|p| p.asset_id.as_deref() == Some(ASSET)).count();
    let exhausted = native_only(all);
    let (_, native_view) = get_json(&app, "/v1/holder-rewards").await;
    println!(
        "budget left {} → tick {exhausted:?} ; outstanding {}",
        gate.remaining(),
        native_view["outstanding"]
    );
    assert!(gate.remaining() < d("10"));
    assert!(exhausted.is_empty(), "the shared budget is exhausted: nothing is paid");
    assert_eq!(native_view["outstanding"]["dues"], 1, "the due waits for the next emission period");
    assert_eq!(w.state.emission_gate.snapshot().await.emitted, after, "nothing reserved");
    // Le budget natif épuisé ne bloque pas les dus de `gold` : ils sont versés.
    let (_, gold_view) = get_json(&app, "/v1/holder-rewards/gold").await;
    println!("gold paid in that tick: {gold_paid} batch(es) ; gold outstanding {}", gold_view["outstanding"]);
    assert!(gold_paid >= 1, "gold periods closed meanwhile are paid in the same tick");
    assert_eq!(gold_view["outstanding"]["dues"], 0);
    let (_, mine) = get_json(&app, &format!("/v1/wallet/{}/holder-rewards", addr(1))).await;
    let txids: Vec<&str> = mine["locks"].as_array().unwrap().iter().filter_map(|l| l["txid"].as_str()).collect();
    println!("A's locks → {txids:?}");
    assert!(txids.contains(&native_lock.as_str()) && txids.contains(&locks.as_str()));
    Ok(())
}
