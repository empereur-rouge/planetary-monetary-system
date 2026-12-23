//! Politiques de récompense aux détenteurs de bout en bout (0.40.0 B3b), sur le
//! moteur complet de la sandbox (profil `open`) : vraies routes HTTP, vrai
//! consensus, vrai RocksDB, vraie tâche du jour du DAG.
//!
//! Parcours : un émetteur crée son actif avec SA clé et en émet 1 000 000 ; la
//! gouvernance du ledger allume l'interrupteur et pose le couloir ; l'émetteur
//! prépare, signe hors du serveur et inscrit sa politique ; elle prend effet le
//! lendemain. Puis : rejeu, intrus, hors couloir, retrait par la voie
//! custodiale, et `closed_loop` qui ferme tout.
//!
//! Run : `cargo test --release -p pms-server --test holder_rewards_e2e -- --ignored --nocapture --test-threads=1`

mod sandbox;

use anyhow::Result;
use pms_wallet::{SignerBackend, Wallet};
use sandbox::*;
use serde_json::json;
use tokio::time::{Duration, sleep};

const ASSET: &str = "hrtok";

/// La politique hebdomadaire du parcours, sous la forme canonique que le
/// `prepare` renvoie (`"1000.50"` → `"1000.5"`).
fn weekly_canon() -> pms_config::HolderRewardPolicy {
    pms_config::HolderRewardPolicy {
        rate_bps: 50,
        period_days: 7,
        period_budget: "1000.5".into(),
        min_lock_amount: "10".into(),
    }
}

fn corridor() -> pms_config::HolderRewardCorridor {
    pms_config::HolderRewardCorridor {
        max_rate_bps: 100,
        max_budget_supply_bps: 50,
        min_period_days: 1,
        max_period_days: 30,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn holder_reward_policy_end_to_end() -> Result<()> {
    let mut sb = boot_sandbox().await?;
    let creator = Wallet::generate();
    let intruder = Wallet::generate();
    let holder = Wallet::generate().get_address("8e");
    println!("\n=== [B3b — politique de récompense, signée par l'émetteur] ===");

    // ── Actif de l'émetteur, 1 000 000 en circulation ───────────────────────
    let (st, created) = sb
        .post(
            None,
            "/v1/tokens/create",
            json!({"asset_id": ASSET, "symbol": "HRT", "name": "Holder Reward Token", "decimals": 8,
                   "creator_private_key_b64": creator.private_key_b64}),
        )
        .await;
    println!("  create            → {st} {created}");
    anyhow::ensure!(st.is_success(), "create: {created}");
    let (st, minted) = sb
        .post(
            None,
            "/v1/tokens/mint",
            json!({"asset_id": ASSET, "to": holder, "amount": "1000000",
                   "mint_authority_private_key_b64": creator.private_key_b64}),
        )
        .await;
    println!("  mint 1 000 000    → {st} {minted}");
    anyhow::ensure!(st.is_success(), "mint: {minted}");
    sleep(Duration::from_millis(200)).await;

    let weekly = json!({"rate_bps": 50, "period_days": 7, "period_budget": "1000.50", "min_lock_amount": "10"});

    // ── Interrupteur éteint : 3074 ───────────────────────────────────────────
    let (st, off) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": weekly}))
        .await;
    println!("  prepare, switch off → {st} {off}");
    assert_eq!(off["code"].as_u64(), Some(3074), "{off}");

    // ── Gouvernance du ledger (Constitution) puis jour du DAG ────────────────
    govern_tier_on(
        &sb,
        "main",
        "hr-switch",
        pms_config::ConfigUpdate::SetFeature { feature: pms_config::Feature::HolderRewards, enabled: true },
        pms_config::GovernanceTier::Constitution,
    )
    .await?;
    let (st, no_corridor) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": weekly}))
        .await;
    println!("  prepare, no corridor → {st} {no_corridor}");
    assert_eq!(no_corridor["code"].as_u64(), Some(3085), "{no_corridor}");
    govern_tier_on(
        &sb,
        "main",
        "hr-corridor",
        pms_config::ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor()) },
        pms_config::GovernanceTier::Constitution,
    )
    .await?;
    let now = pms_utils::ts_ms();
    let today = pms_config::utc_day(now);
    let advanced = pms_server::api::chain_day_tick(&sb.state, now).await;
    println!("  chain day tick    → {advanced:?}");
    assert!(advanced.contains(&("main".to_string(), today)), "the switch makes main need a DAG day");

    // ── prepare : montants normalisés, version 0, effet demain ──────────────
    let (st, prep) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": weekly}))
        .await;
    println!("  prepare           → {st} {prep}");
    anyhow::ensure!(st.is_success(), "prepare: {prep}");
    assert_eq!(prep["policy"]["period_budget"], "1000.5", "canonical amount");
    assert_eq!(prep["current_version"].as_u64(), Some(0));
    assert_eq!(prep["effective_day"].as_u64(), Some(today + 1));
    let message = prep["message_hex"].as_str().unwrap().to_string();
    let expected = pms_types::holder_reward_policy_signing_message(
        &sb.network_id,
        "main",
        ASSET,
        Some(&weekly_canon()),
        today + 7,
        0,
    );
    assert_eq!(prep["valid_until_day"].as_u64(), Some(today + 7), "a week by default");
    assert_eq!(message, expected, "the route hands out the consensus message");

    // ── Inscription pré-signée (la clé ne quitte pas l'émetteur) ────────────
    let sig_v0 = creator.sign(&message)?;
    let presigned = json!({"asset_id": ASSET, "policy": weekly,
                           "auth_pubkey_hex": creator.public_key_hex, "auth_signature_b64": sig_v0});
    let (st, set) = sb.post(None, "/v1/holder-rewards/policy", presigned.clone()).await;
    println!("  set (presigned)   → {st} {set}");
    anyhow::ensure!(st.is_success(), "set: {set}");
    assert_eq!((set["version"].as_u64(), set["effective_day"].as_u64()), (Some(1), Some(today + 1)));

    let (st, got) = sb.public_get(&format!("/v1/holder-rewards/{ASSET}")).await;
    println!("  GET               → {st} {got}");
    assert!(st.is_success());
    assert_eq!(got["switch"], true);
    assert_eq!(got["corridor"]["max_rate_bps"].as_u64(), Some(100));
    assert_eq!(got["version"].as_u64(), Some(1));
    assert!(got["active"].is_null() && got["in_force"].is_null(), "nothing in force today");
    assert_eq!(got["pending"]["effective_day"].as_u64(), Some(today + 1));
    assert_eq!(got["pending"]["policy"]["rate_bps"].as_u64(), Some(50));
    assert_eq!(got["pending"]["block_id"], set["block_id"]);

    // ── Rejeu de la même autorisation : 4001 par la route, refus du consensus
    // par `/submit/block` (le bloc brut ne passe par aucun handler) ────────────
    let (st, replay) = sb.post(None, "/v1/holder-rewards/policy", presigned).await;
    println!("  replay (route)    → {st} {replay}");
    assert_eq!(replay["code"].as_u64(), Some(4001), "{replay}");
    let raw = pms_types::PlainPayload::HolderRewardPolicySet {
        asset_id: ASSET.into(),
        day: today,
        valid_until_day: today + 7,
        policy: Some(weekly_canon()),
        auth_pubkey_hex: creator.public_key_hex.clone(),
        auth_signature_b64: sig_v0.clone(),
    };
    let (st, raw_replay) = submit_raw_plain(&sb, raw).await?;
    println!("  replay (raw block) → {st} {raw_replay}");
    // `/submit/block` mappe la raison du consensus sur son code stable, message
    // public vague (anti-énumération).
    let raw_replay: serde_json::Value = serde_json::from_str(&raw_replay)?;
    assert_eq!((st.as_u16(), raw_replay["code"].as_u64()), (401, Some(4001)), "{raw_replay}");
    let (_, got) = sb.public_get(&format!("/v1/holder-rewards/{ASSET}")).await;
    assert_eq!(got["version"].as_u64(), Some(1), "the replays changed nothing");

    // ── Un intrus signe le bon message : 1050 (le consensus juge le creator) ─
    let lower = json!({"rate_bps": 20, "period_days": 7, "period_budget": "1000", "min_lock_amount": "10"});
    let (_, prep1) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": lower}))
        .await;
    let msg_v1 = prep1["message_hex"].as_str().unwrap();
    let (st, intr) = sb
        .post(
            None,
            "/v1/holder-rewards/policy",
            json!({"asset_id": ASSET, "policy": lower,
                   "auth_pubkey_hex": intruder.public_key_hex, "auth_signature_b64": intruder.sign(msg_v1)?}),
        )
        .await;
    println!("  intruder          → {st} {intr}");
    assert_eq!(intr["code"].as_u64(), Some(1050), "{intr}");

    // ── Hors couloir : budget > 50 bps de 1 000 000 = 5 000 → 3085 ───────────
    let greedy = json!({"rate_bps": 50, "period_days": 7, "period_budget": "5000.1", "min_lock_amount": "10"});
    let (st, out) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": greedy}))
        .await;
    println!("  outside corridor  → {st} {out}");
    assert_eq!(out["code"].as_u64(), Some(3085), "{out}");
    assert!(!out["message"].as_str().unwrap_or("").contains("1000000"), "supply stays internal: {out}");

    // ── Retrait par la voie custodiale : l'attente est annulée ──────────────
    let (st, removed) = sb
        .post(
            None,
            "/v1/holder-rewards/policy",
            json!({"asset_id": ASSET, "authorizer_private_key_b64": creator.private_key_b64}),
        )
        .await;
    println!("  removal           → {st} {removed}");
    anyhow::ensure!(st.is_success(), "removal: {removed}");
    let (_, got) = sb.public_get(&format!("/v1/holder-rewards/{ASSET}")).await;
    println!("  GET after removal → {got}");
    assert_eq!(got["version"].as_u64(), Some(2));
    assert!(got["pending"].is_null() && got["active"].is_null(), "{got}");

    // ── closed_loop : 3073, par la route (une application à clé API, la
    // lecture sans clé étant fermée sous ce profil) et par le consensus ──────
    enter_closed_loop(&sb).await?;
    let raw = pms_types::PlainPayload::HolderRewardPolicySet {
        asset_id: ASSET.into(),
        day: today,
        valid_until_day: today,
        policy: None,
        auth_pubkey_hex: creator.public_key_hex.clone(),
        auth_signature_b64: creator.sign(&pms_types::holder_reward_policy_signing_message(
            &sb.network_id,
            "main",
            ASSET,
            None,
            today,
            2,
        ))?,
    };
    let (st, raw_closed) = submit_raw_plain(&sb, raw).await?;
    println!("  closed_loop (raw)  → {st} {raw_closed}");
    let raw_closed: serde_json::Value = serde_json::from_str(&raw_closed)?;
    assert_eq!(raw_closed["code"].as_u64(), Some(3073), "{raw_closed}");
    // Une application dédiée : scope par préfixe de chemin, comme `/v1/game`.
    let key = sb.create_api_key("hr-app", &["/v1/holder-rewards"]).await?;
    sb.use_api_key(&key)?;
    let (st, closed) = sb
        .post(None, "/v1/holder-rewards/policy/prepare", json!({"asset_id": ASSET, "policy": lower}))
        .await;
    println!("  closed_loop       → {st} {closed}");
    assert_eq!(closed["code"].as_u64(), Some(3073), "{closed}");
    let (_, got) = sb.public_get(&format!("/v1/holder-rewards/{ASSET}")).await;
    assert_eq!((got["switch"].as_bool(), got["forbidden_by_profile"].as_bool()), (Some(false), Some(true)));
    Ok(())
}

/// De bout en bout, la tâche de versement qui TOURNE dans la sandbox (comme en
/// prod) : l'émetteur bloque ses détenteurs par `/v1/tokens/mint` avec
/// `locked_until`, inscrit sa politique par les routes, les jours du DAG
/// avancent par la vraie tâche du jour, la période se clôt, et la tâche de
/// fond verse — sans appel direct. Lecture : routes publiques et route de
/// l'adresse.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn holder_rewards_are_paid_by_the_running_task() -> Result<()> {
    const PAY: &str = "paytok";
    let sb = boot_sandbox().await?;
    let creator = Wallet::generate();
    let (a, b, z) = (
        Wallet::generate().get_address("8e"),
        Wallet::generate().get_address("8e"),
        Wallet::generate().get_address("8e"),
    );
    println!("\n=== [B3e — versement par la tâche de fond] ===");
    let (st, created) = sb
        .post(
            None,
            "/v1/tokens/create",
            json!({"asset_id": PAY, "symbol": "PAY", "name": "Pay Token", "decimals": 8,
                   "creator_private_key_b64": creator.private_key_b64}),
        )
        .await;
    anyhow::ensure!(st.is_success(), "create: {created}");
    for (id, update) in [
        ("hr-switch", pms_config::ConfigUpdate::SetFeature { feature: pms_config::Feature::HolderRewards, enabled: true }),
        ("hr-corridor", pms_config::ConfigUpdate::SetHolderRewardCorridor { corridor: Some(corridor()) }),
    ] {
        govern_tier_on(&sb, "main", id, update, pms_config::GovernanceTier::Constitution).await?;
    }
    let dd = pms_config::utc_day(pms_utils::ts_ms()) - 30;
    let at = |day: u64| day * pms_config::DAY_MS + 3_600_000;
    let wrote = pms_server::api::chain_day_tick(&sb.state, at(dd)).await;
    println!("  chain day D       → {wrote:?}");
    anyhow::ensure!(wrote == vec![("main".to_string(), dd)], "day D: {wrote:?}");

    let year = pms_utils::ts_ms() + 365 * pms_config::DAY_MS;
    for (to, amount, locked_until) in [(&a, "600", Some(year)), (&b, "400", Some(year)), (&z, "10000", None)] {
        let (st, minted) = sb
            .post(
                None,
                "/v1/tokens/mint",
                json!({"asset_id": PAY, "to": to, "amount": amount, "locked_until": locked_until,
                       "mint_authority_private_key_b64": creator.private_key_b64}),
            )
            .await;
        println!("  mint {amount:>5} locked={:<5} → {st}", locked_until.is_some());
        anyhow::ensure!(st.is_success(), "mint: {minted}");
    }

    let policy = json!({"rate_bps": 100, "period_days": 7, "period_budget": "5", "min_lock_amount": "10"});
    let (st, set) = sb
        .post(
            None,
            "/v1/holder-rewards/policy",
            json!({"asset_id": PAY, "policy": policy, "authorizer_private_key_b64": creator.private_key_b64}),
        )
        .await;
    println!("  policy set        → {st} {set}");
    anyhow::ensure!(st.is_success(), "policy: {set}");
    assert_eq!(set["effective_day"].as_u64(), Some(dd + 1));

    for day in [dd + 1, dd + 8] {
        let wrote = pms_server::api::chain_day_tick(&sb.state, at(day)).await;
        anyhow::ensure!(wrote == vec![("main".to_string(), day)], "day {day}: {wrote:?}");
    }
    let (_, view) = sb.public_get(&format!("/v1/holder-rewards/{PAY}")).await;
    println!("  after the close   → closures={} outstanding={}", view["closures"], view["outstanding"]);
    assert_eq!(view["closures"][0]["total_due"], "5");
    assert_eq!(view["closures"][0]["total_locked"], "1000");

    // La tâche de fond passe toutes les 30 s.
    let deadline = std::time::Instant::now() + Duration::from_secs(70);
    loop {
        let (ba, bb) = (
            sb.get_asset_balance("main", &a, Some(PAY)).await?,
            sb.get_asset_balance("main", &b, Some(PAY)).await?,
        );
        if ba == "603".parse()? && bb == "402".parse()? {
            println!("  paid by the task  → A={ba} B={bb}");
            break;
        }
        anyhow::ensure!(std::time::Instant::now() < deadline, "the running task never paid (A={ba} B={bb})");
        sleep(Duration::from_secs(2)).await;
    }
    let (_, view) = sb.public_get(&format!("/v1/holder-rewards/{PAY}")).await;
    assert_eq!(view["outstanding"]["dues"], 0, "{view}");
    let (st, mine) = sb.public_get(&format!("/v1/wallet/{a}/holder-rewards")).await;
    println!("  GET wallet A      → {st} locks={} dues={}", mine["locks"].as_array().map_or(0, Vec::len), mine["dues"]);
    assert!(st.is_success());
    assert_eq!(mine["locks"].as_array().map(Vec::len), Some(1));
    assert_eq!(mine["dues"].as_array().map(Vec::len), Some(0));
    Ok(())
}
