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
