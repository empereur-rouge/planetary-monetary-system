use super::*;
// Helpers internes au module fee_policy : non ré-exportés (le point d'entrée
// public des chemins de cotation est `quote_transfer_fee`), testés ici.
use super::fee_policy::{apply_fee_multiplier, native_taxable_for_transfer};
use pms_config::{FeePickMode, LedgerFeesOverride};
use rust_decimal::Decimal;

/// Helper: minimal FeesSettings for tests.
fn test_fees_settings() -> pms_config::FeesSettings {
    pms_config::FeesSettings {
        epsilon: "0.001".into(),
        ratio: "0.035".into(),
        base_fee: "0.0".into(),
        mode: FeePickMode::Uniform,
        seed: None,
        platform_address: None,
        platform_address_signature: None,
        platform_fee_ratio: "0.45".into(),
        fee_tiers: vec![],
        treasury_addresses: vec![],
        treasury_fee_percent: 35,
        coordinator_fee_percent: 65,
        fee_distribution: None,
        mint_fee_base: Some("1.0".into()),
        mint_fee_ratio: Some("0.02".into()),
        token_creation_fee: Some("100".into()),
        nft_mint_fee: Some("0.5".into()),
        nft_fee_exempt_types: vec!["reward".into()],
        block_reward: "0.1".into(),
        annual_inflation_percent: 2.0,
        creator_reward_percent: 70,
        treasury_reward_percent: 20,
        burn_percent: 10,
        distribution_interval_sec: 600,
        sponsor_settle_interval_sec: 0,
        daily_inflation_enabled: false,
        daily_inflation_interval_sec: 86400,
        annual_ceiling_percent: 10.0,
        annual_floor_percent: 0.0,
        emission_epoch_duration_sec: 86400,
            coord_shard_count: 0,
        burn_rate_bps: 0,
        gas_per_tx: None,
        gas_pool_min_balance: None,
        contract_deployment_fee: None,
        storage_fee_per_kb: None,
        dynamic_fee_enabled: false,
        target_tps: 100,
        max_fee_multiplier: 5.0,
        cross_ledger_fee_multiplier: 2.0,
        ledger_annual_fee_pms: None,
    }
}

#[test]
fn resolve_no_override_uses_global() {
    let global = test_fees_settings();
    let eff = resolve_effective_fees(&global, None);

    assert_eq!(eff.ratio, "0.035");
    assert_eq!(eff.base_fee, "0.0");
    assert_eq!(eff.mint_fee_base, Some("1.0".into()));
    assert_eq!(eff.mint_fee_ratio, Some("0.02".into()));
    assert_eq!(eff.token_creation_fee, Some("100".into()));
    assert_eq!(eff.nft_mint_fee, Some("0.5".into()));
    assert_eq!(eff.nft_fee_exempt_types, vec!["reward".to_string()]);
    assert_eq!(eff.treasury_fee_percent, 35);
    assert_eq!(eff.coordinator_fee_percent, 65);
    assert!(eff.fee_distribution.is_none());
}

#[test]
fn resolve_full_override() {
    let global = test_fees_settings();
    let ov = LedgerFeesOverride {
        ratio: Some("0.01".into()),
        base_fee: Some("0.5".into()),
        platform_fee_ratio: Some("0.10".into()),
        block_reward: Some("0.2".into()),
        fee_tiers: vec![pms_config::FeeTier {
            up_to: Some("50".into()),
            ratio: "0.05".into(),
        }],
        mint_fee_base: Some("2.0".into()),
        mint_fee_ratio: Some("0.03".into()),
        token_creation_fee: Some("200".into()),
        nft_mint_fee: Some("1.0".into()),
        nft_fee_exempt_types: vec!["cube".into()],
        fee_distribution: Some(pms_config::FeeDistributionConfig::new(8000, 2000)),
        treasury_fee_percent: Some(20),
        coordinator_fee_percent: Some(80),
        burn_rate_bps: Some(3000),
        gas_per_tx: Some("0.002".into()),
        gas_pool_min_balance: Some("20.0".into()),
        contract_deployment_fee: Some("50.0".into()),
        storage_fee_per_kb: Some("0.05".into()),
    };

    let eff = resolve_effective_fees(&global, Some(&ov));

    assert_eq!(eff.ratio, "0.01");
    assert_eq!(eff.base_fee, "0.5");
    assert_eq!(eff.platform_fee_ratio, "0.10");
    assert_eq!(eff.block_reward, "0.2");
    assert_eq!(eff.fee_tiers.len(), 1);
    assert_eq!(eff.fee_tiers[0].ratio, "0.05");
    assert_eq!(eff.mint_fee_base, Some("2.0".into()));
    assert_eq!(eff.mint_fee_ratio, Some("0.03".into()));
    assert_eq!(eff.token_creation_fee, Some("200".into()));
    assert_eq!(eff.nft_mint_fee, Some("1.0".into()));
    assert_eq!(eff.nft_fee_exempt_types, vec!["cube".to_string()]);
    assert!(eff.fee_distribution.is_some());
    assert_eq!(eff.treasury_fee_percent, 20);
    assert_eq!(eff.coordinator_fee_percent, 80);
    // Economics overrides
    assert_eq!(eff.burn_rate_bps, 3000);
    assert_eq!(eff.gas_per_tx, Some("0.002".into()));
    assert_eq!(eff.gas_pool_min_balance, Some("20.0".into()));
    assert_eq!(eff.contract_deployment_fee, Some("50.0".into()));
    assert_eq!(eff.storage_fee_per_kb, Some("0.05".into()));
}

#[test]
fn resolve_partial_override_merges() {
    let global = test_fees_settings();
    let ov = LedgerFeesOverride {
        ratio: Some("0.01".into()),
        nft_mint_fee: Some("2.0".into()),
        ..Default::default()
    };

    let eff = resolve_effective_fees(&global, Some(&ov));

    // Overridden
    assert_eq!(eff.ratio, "0.01");
    assert_eq!(eff.nft_mint_fee, Some("2.0".into()));
    // Inherited from global
    assert_eq!(eff.base_fee, "0.0");
    assert_eq!(eff.mint_fee_base, Some("1.0".into()));
    assert_eq!(eff.token_creation_fee, Some("100".into()));
    assert_eq!(eff.nft_fee_exempt_types, vec!["reward".to_string()]);
    assert_eq!(eff.treasury_fee_percent, 35);
}

#[test]
fn resolve_vec_fields_empty_override_inherits_global() {
    let global = test_fees_settings();
    // fee_tiers and nft_fee_exempt_types empty in override -> inherit global
    let ov = LedgerFeesOverride {
        fee_tiers: vec![],
        nft_fee_exempt_types: vec![],
        ..Default::default()
    };

    let eff = resolve_effective_fees(&global, Some(&ov));

    // Empty override -> inherits global nft_fee_exempt_types
    assert_eq!(eff.nft_fee_exempt_types, vec!["reward".to_string()]);
    // Global has empty fee_tiers too
    assert!(eff.fee_tiers.is_empty());
}

// ═══════════════════════════════════════════════════════════════════════════
// Assiette taxable native (v0.33.0, protocole 2.9 phase 0)
//
// Régression : avant ce fix, l'assiette était sommée sans filtrer l'`asset_id`,
// donc un transfert de token custom était facturé comme si son montant était
// libellé en PMS. Les valeurs attendues ci-dessous sont HARDCODÉES (et non
// re-dérivées via `FeePolicy`) pour que le test échoue si la formule change.
// ═══════════════════════════════════════════════════════════════════════════

/// Policy de référence = valeurs par défaut de `RuntimeConfig`
/// (`base_fee = "0.0000001"`, `fee_rate_bps = 300` → ratio `0.03`).
fn default_runtime_policy() -> pms_token::FeePolicy {
    pms_token::FeePolicy::new("0.0000001", "0.03")
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str_exact(s).expect("decimal littéral de test valide")
}

#[test]
fn custom_asset_transfer_is_not_taxed_on_token_units() {
    let policy = default_runtime_policy();
    let amount = dec("1000000"); // 1 000 000 EDN

    let taxable = native_taxable_for_transfer(Some("edenite"), amount);
    let fee = compute_protocol_fee(&policy, taxable);

    // Ce que l'ANCIEN code exigeait : 0.0000001 + 1 000 000 × 3 % = 30000.0000001 PMS.
    let legacy_buggy_fee = compute_protocol_fee(&policy, amount);

    println!("--- transfert de 1 000 000 EDN ---");
    println!("assiette native retenue  : {taxable}");
    println!("fee exigé (corrigé)      : {fee} PMS");
    println!("fee exigé (bug v0.32.0)  : {legacy_buggy_fee} PMS");

    assert_eq!(taxable, Decimal::ZERO, "un montant en EDN n'entre pas dans l'assiette PMS");
    assert_eq!(fee, dec("0.0000001"), "seule la base_fee (plancher anti-spam) est due");
    assert_eq!(
        legacy_buggy_fee,
        dec("30000.0000001"),
        "témoin du bug corrigé : 3 % de 1 000 000 unités facturés en PMS"
    );
}

#[test]
fn native_transfer_fee_is_unchanged() {
    let policy = default_runtime_policy();
    let amount = dec("100");

    let taxable = native_taxable_for_transfer(None, amount);
    let fee = compute_protocol_fee(&policy, taxable);

    println!("--- transfert de 100 PMS natifs ---");
    println!("assiette native : {taxable}");
    println!("fee             : {fee} PMS");

    assert_eq!(taxable, dec("100"));
    assert_eq!(fee, dec("3.0000001"), "0.0000001 + 100 × 3 %");
}

#[test]
fn taxable_amount_excludes_custom_outputs_and_change() {
    let sender = "8eAlice";
    // Transaction typique d'un transfert de token custom bâtie par `prepare_tx` :
    // destination en EDN, change EDN au sender, change PMS au sender.
    let outputs = vec![
        pms_types::TxOutput::new("8eBob", "60", Some("edenite".to_string())),
        pms_types::TxOutput::new(sender, "40", Some("edenite".to_string())),
        pms_types::TxOutput::new(sender, "5", None),
    ];

    let taxable = native_taxable_amount(&outputs, Some(sender));

    println!("--- assiette d'une tx custom déjà construite ---");
    for o in &outputs {
        println!("  output {} {} asset={:?}", o.address, o.amount, o.asset_id);
    }
    println!("assiette native retenue : {taxable}");

    assert_eq!(
        taxable,
        Decimal::ZERO,
        "les outputs EDN sont exclus (mauvaise unité), le change PMS est exclu (revient au sender)"
    );
}

#[test]
fn taxable_amount_keeps_native_output_to_third_party() {
    let sender = "8eAlice";
    let outputs = vec![
        pms_types::TxOutput::new("8eBob", "70", None),
        pms_types::TxOutput::new(sender, "25", None), // change
        pms_types::TxOutput::new("8eCarol", "999", Some("edenite".to_string())),
    ];

    let taxable = native_taxable_amount(&outputs, Some(sender));
    let fee = compute_protocol_fee(&default_runtime_policy(), taxable);

    println!("--- assiette d'une tx mixte PMS + EDN ---");
    println!("assiette native retenue : {taxable}");
    println!("fee                     : {fee} PMS");

    assert_eq!(taxable, dec("70"), "seul l'output PMS vers un tiers est taxé");
    assert_eq!(fee, dec("2.1000001"), "0.0000001 + 70 × 3 %");
}

#[test]
fn build_and_validate_paths_agree_on_the_same_base() {
    // Une tx bâtie par `prepare_tx` puis re-validée par `wallet_send_tx` doit
    // donner la MÊME assiette des deux côtés, sinon le serveur rejette sa
    // propre construction pour « insufficient fees ».
    let sender = "8eAlice";
    let amount = dec("60");

    for asset in [None, Some("edenite")] {
        let build_side = native_taxable_for_transfer(asset, amount);

        // Reconstitution des outputs tels que `prepare_tx` les produit.
        let mut outputs = vec![
            pms_types::TxOutput::new("8eBob", amount.to_string(), asset.map(str::to_string)),
            // change même-asset
            pms_types::TxOutput::new(sender, "40", asset.map(str::to_string)),
        ];
        if asset.is_some() {
            // change PMS
            outputs.push(pms_types::TxOutput::new(sender, "5", None));
        }
        let validate_side = native_taxable_amount(&outputs, Some(sender));

        println!("asset={asset:?} → construction={build_side} validation={validate_side}");
        assert_eq!(
            build_side, validate_side,
            "divergence d'assiette entre construction et validation pour asset={asset:?}"
        );
    }
}

#[test]
fn congestion_multiplier_scales_and_rounds_to_8_decimals() {
    let base = dec("3.0000001");

    let unchanged = apply_fee_multiplier(base, Decimal::ONE);
    let doubled = apply_fee_multiplier(base, dec("2.5"));
    let below_one = apply_fee_multiplier(base, dec("0.5"));
    let zero_fee = apply_fee_multiplier(Decimal::ZERO, dec("5"));

    println!("--- multiplicateur de congestion ---");
    println!("×1.0 : {unchanged}");
    println!("×2.5 : {doubled}");
    println!("×0.5 : {below_one}  (jamais de remise)");
    println!("fee 0 ×5 : {zero_fee}");

    assert_eq!(unchanged, dec("3.0000001"));
    assert_eq!(doubled, dec("7.50000025"), "3.0000001 × 2.5, arrondi 8 décimales");
    assert_eq!(below_one, dec("3.0000001"), "un multiplicateur < 1 ne réduit jamais le fee");
    assert_eq!(zero_fee, Decimal::ZERO);
}

#[test]
fn change_is_excluded_across_address_forms() {
    // `sender_address` vient du PREMIER INPUT, qui peut être détenu sous forme
    // pubkey-hex (forme historique du SDK), alors que les chemins de
    // construction émettent le change en bech32m canonique. Un compare de
    // string brute ne reconnaîtrait pas ce change et le taxerait → le sender
    // paierait un frais sur de l'argent qui lui revient.
    use pms_wallet::SignerBackend;
    let wallet = pms_wallet::Wallet::from_seed(&[7u8; 32], None).expect("wallet de test");
    let bech32m = wallet.get_address("pms");
    let pubkey_hex = wallet.public_key_hex.clone();

    assert_ne!(bech32m, pubkey_hex, "les deux formes doivent bien différer");

    let outputs = vec![
        pms_types::TxOutput::new("8eBob", "70", None),
        // change émis en bech32m canonique…
        pms_types::TxOutput::new(bech32m.clone(), "25", None),
    ];

    // …alors que le sender est identifié par sa pubkey hex (forme de l'input).
    let taxable = native_taxable_amount(&outputs, Some(&pubkey_hex));
    // Contrôle : même calcul avec le sender déjà sous forme canonique.
    let taxable_same_form = native_taxable_amount(&outputs, Some(&bech32m));

    println!("--- change sous une forme d'adresse différente du sender ---");
    println!("sender (forme input, pubkey hex) : {}…", &pubkey_hex[..24]);
    println!("change (forme canonique bech32m) : {}…", &bech32m[..24]);
    println!("assiette (sender en hex)         : {taxable}");
    println!("assiette (sender en bech32m)     : {taxable_same_form}");

    assert_eq!(
        taxable,
        dec("70"),
        "le change bech32m doit être exclu même quand le sender est identifié par sa pubkey hex"
    );
    assert_eq!(taxable, taxable_same_form, "la forme d'adresse ne doit rien changer");
}

#[test]
fn sponsor_decimals_match_amount_precision() {
    // `SPONSOR_DECIMALS` (pms-types-payload) recopie la précision du protocole
    // plutôt que d'importer `pms-token` dans le crate de types. Ce test est le
    // verrou de cette recopie : si la précision monétaire bouge, la validation
    // des montants de sponsorisation doit bouger avec, sinon elle continuerait
    // d'imposer 8 décimales à des champs (gas_rate, daily_cap_pms,
    // max_fee_per_tx_pms) que la couche arithmétique traiterait autrement.
    println!("SPONSOR_DECIMALS = {}", pms_types_payload::SPONSOR_DECIMALS);
    println!("Amount::DECIMALS  = {}", pms_token::Amount::DECIMALS);
    assert_eq!(
        pms_types_payload::SPONSOR_DECIMALS,
        pms_token::Amount::DECIMALS,
        "la précision des montants de sponsorisation a divergé de celle du protocole"
    );
}
