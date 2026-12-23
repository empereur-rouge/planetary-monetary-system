mod block_ops;
mod coin_selection;
mod fee_accumulation;
mod fee_policy;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;

// Re-export everything to maintain the existing public API.
// All callers use `crate::api_fn::tx_helpers::X` and must continue to work.

pub use fee_policy::{
    EffectiveFees,
    compute_protocol_fee,
    fee_policy_from_config,
    is_nft_type_fee_exempt,
    load_burn_rate_bps,
    load_contract_deployment_fee,
    load_fee_policy,
    load_mint_fee_policy,
    load_nft_mint_fee,
    load_storage_fee_per_kb,
    load_token_creation_fee,
    // Chemin de validation uniquement (pas de multiplicateur de congestion).
    native_taxable_amount,
    // Chemins de cotation / construction : un seul point d'entrée.
    quote_transfer_fee,
    quote_transfer_gas,
    resolve_effective_fees,
};

pub use coin_selection::{select_utxos, select_utxos_multi};

pub use block_ops::{
    apply_utxo_delta, forge_and_sign_block, get_block_parents, persist_and_broadcast,
    persist_and_broadcast_with_delta, rejected_reply, replicate_unlocks,
};

pub use fee_accumulation::{accumulate_tx_fee, create_reward_block};

/// Largest amount a transfer request may name: 10^18 (0.38.0 B7d). Far above
/// any real supply at 8 decimals, and small enough that every fee formula
/// (`amount × bps`, contract splits) and every sum the handlers make stays
/// inside `Decimal` — an absurd amount is a `400`, never an overflow panic.
/// The consensus bound itself since 0.40.0
/// ([`pms_core::validations::output_form::MAX_AMOUNT`]): a request the route
/// accepts is never refused by the block rule for its amount.
pub const MAX_REQUEST_AMOUNT: u64 = pms_core::validations::output_form::MAX_AMOUNT;

/// `2020` if `amount` exceeds [`MAX_REQUEST_AMOUNT`].
pub fn check_request_amount(amount: rust_decimal::Decimal) -> Result<(), crate::api_error::ApiError> {
    if amount > rust_decimal::Decimal::from(MAX_REQUEST_AMOUNT) {
        return Err(crate::api_error::ApiError::InvalidAmount {
            reason: format!("amount must be <= {MAX_REQUEST_AMOUNT}"),
        });
    }
    Ok(())
}

/// A transfer request's amount: an exact decimal, `> 0`, within
/// [`MAX_REQUEST_AMOUNT`] — else `2020`. The single parser of the transfer
/// routes (`tx/prepare`, send-simple), so none can forget the bound.
pub fn parse_request_amount(raw: &str) -> Result<rust_decimal::Decimal, crate::api_error::ApiError> {
    let amount = rust_decimal::Decimal::from_str_exact(raw).map_err(|_| {
        crate::api_error::ApiError::InvalidAmount {
            reason: "invalid amount decimal format".into(),
        }
    })?;
    if amount <= rust_decimal::Decimal::ZERO {
        return Err(crate::api_error::ApiError::InvalidAmount {
            reason: "amount must be > 0".into(),
        });
    }
    check_request_amount(amount)?;
    Ok(amount)
}

/// The transfer-fee contracts of a transfer (0.38.0 B7d): `2020` when the
/// amount makes a fee overflow, `9999` when a contract is misconfigured (a
/// server-side fault, logged — not the caller's amount).
pub fn transfer_fees(
    state: &crate::api::AppState,
    asset_id: Option<&str>,
    amount: rust_decimal::Decimal,
) -> Result<Vec<pms_contracts::engine::TransferFeeResult>, crate::api_error::ApiError> {
    use pms_contracts::engine::TransferFeeError;
    pms_contracts::engine::evaluate_transfer(state.contract_store.as_ref(), &state.ledger_id, asset_id, amount)
        .map_err(|e| match e {
            TransferFeeError::Overflow(m) => crate::api_error::ApiError::InvalidAmount {
                reason: format!("transfer fee: {m}"),
            },
            TransferFeeError::InvalidFormula(m) => crate::api_error::ApiError::Internal {
                reason: format!("transfer fee contract misconfigured: {m}"),
            },
        })
}
