use pms_config::Settings;
use pms_errors::ValidationError;
use pms_types::TxOutput;
use pms_wire::WireBlock;
use rust_decimal::Decimal;
use std::str::FromStr;

/// Vérifie la politique de mint pour un PlainPayload::Reward.
///
/// - `outputs` : les sorties du reward (PlainPayload::Reward { outputs }).
/// - `wb` : le WireBlock d'origine (pour id + signer_pk_hex).
/// - `settings` : config globale (on y lit les admins).
/// - `max_per_block` : plafond du total minté par bloc, tous actifs confondus —
///   `RuntimeConfig::max_mint_per_block`, gouverné (0.35.0 A3 ; était une
///   constante de 1 000 000).
pub fn validate_mint_policy(
    outputs: &[TxOutput],
    wb: &WireBlock,
    settings: &Settings,
    max_per_block: u64,
) -> Result<(), ValidationError> {
    let signer = wb.signer_pk_hex.trim();

    // ============================================================
    // 0) MODE TEST — override uniquement si prefix = "pms:dev"
    // ============================================================

    if let Ok(test_pk) = std::env::var("PMS_TEST_ADMIN_PUBKEY") {
        let test_pk = test_pk.trim();

        // On ne déclenche le mode test que si on est vraiment en réseau dev
        if matches!(settings.network.mode, pms_config::NetworkMode::Dev) && !test_pk.is_empty() {
            if !test_pk.eq_ignore_ascii_case(signer) {
                return Err(ValidationError::UnauthorizedMint {
                    id: wb.id.clone(),
                    signer_pk_hex: signer.to_string(),
                });
            }

            // OK → admin de test valide, on vérifie uniquement le montant
            return check_mint_amount(outputs, &wb.id, max_per_block);
        }
    }

    // ============================================================
    // 1) MODE NORMAL — prod/dev sans override
    // ============================================================

    let admin_pubkeys = &settings.admin.signer_pubkeys;

    // Si une liste explicite existe → on force le check strict
    if !admin_pubkeys.is_empty() {
        let ok = admin_pubkeys
            .iter()
            .any(|pk| pk.eq_ignore_ascii_case(signer));

        if !ok {
            return Err(ValidationError::UnauthorizedMint {
                id: wb.id.clone(),
                signer_pk_hex: signer.to_string(),
            });
        }
    } else if settings.network.mode == pms_config::NetworkMode::Dev {
        // Dev local sans liste admin → on laisse passer mais on log
        tracing::warn!(
            "[policy] validate_mint_policy: signer_pubkeys vide, bypass admin check (dev)"
        );
    } else {
        // Testnet/Mainnet : signer_pubkeys obligatoire
        return Err(ValidationError::UnauthorizedMint {
            id: wb.id.clone(),
            signer_pk_hex: format!(
                "{} (admin.signer_pubkeys is empty — required in {:?} mode)",
                signer, settings.network.mode
            ),
        });
    }

    // ============================================================
    // 2) Validation du montant total Mint
    // ============================================================
    check_mint_amount(outputs, &wb.id, max_per_block)
}

fn check_mint_amount(
    outputs: &[TxOutput],
    block_id: &str,
    max_per_block: u64,
) -> Result<(), ValidationError> {
    let mut total = Decimal::ZERO;

    for out in outputs {
        let v = Decimal::from_str(&out.amount).map_err(|_| ValidationError::InvalidAmount {
            reason: format!("reward output amount not a valid decimal: '{}'", out.amount),
        })?;

        if v < Decimal::ZERO {
            return Err(ValidationError::InvalidAmount {
                reason: "reward output amount is negative".into(),
            });
        }

        // checked_add : pas de panic d'overflow sur des montants near-MAX (audit S2).
        total = total.checked_add(v).ok_or(ValidationError::InvalidAmount {
            reason: "reward output sum overflow".into(),
        })?;
    }

    if total > Decimal::from(max_per_block) {
        return Err(ValidationError::MintAmountTooHigh {
            id: block_id.to_string(),
            max_allowed: max_per_block.to_string(),
        });
    }

    Ok(())
}
