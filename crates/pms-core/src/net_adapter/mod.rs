//! `NetDagAdapter` implementation for [`CoreAdapter`].
//!
//! The actual logic is split across sub-modules for readability:
//!
//! | Module | Content |
//! |--------|---------|
//! | [`persist`] | `do_persist_block()` -- validation -> persistence -> UTXO pipeline |
//! | [`query`]   | `do_have_block()`, `do_get_block()`, `do_recent_ids()`, `do_top_tips()` |
//! | [`supply`]  | `do_circulating_supply*()`, `do_balance_by_address*()` |
//! | [`utxo`]    | `do_utxos_by_address()`, `do_utxos_for_selection()`, `do_add_utxo()` etc. |
//! | [`helpers`] | `plain_payload_type_str()` |
//!
//! This file contains only the thin `impl NetDagAdapter for CoreAdapter<S>`
//! that delegates each method to the corresponding `do_*` helper.

mod asset_supply;
mod compliance_moves;
mod freeze;
mod helpers;
mod game_settlement;
mod native_emission;
pub use game_settlement::{
    GAME_BAD_SIGNATURE, GAME_BATCH_REPLAY, GAME_BUDGET_EXHAUSTED, GAME_KEY_UNREGISTERED,
    GAME_MINT_DISABLED, GAME_SETTLE_REJECTION, GAME_SWITCH_OFF, GAME_WALLET_CAP_REACHED,
    GameSettlementState,
};
mod holder_reward_payout;
mod holder_reward_state;
mod holder_rewards;
pub use holder_reward_payout::HOLDER_REWARD_MINT_DISABLED;
pub use holder_reward_state::HolderRewardState;
pub use holder_rewards::{
    HOLDER_REWARD_BAD_SIGNATURE, HOLDER_REWARD_FORBIDDEN, HOLDER_REWARD_NOT_CREATOR,
    HOLDER_REWARD_OUTSIDE_CORRIDOR, HOLDER_REWARD_REJECTION, HOLDER_REWARD_SWITCH_OFF,
};
pub use native_emission::closed_loop_admit;

/// Prefix of the commit-point refusal of an input already claimed by another
/// block (a lost race on a double spend). API: `3080` (0.38.0 B7b).
pub const DOUBLE_SPEND_REJECTION: &str = "double-spend:";
/// Prefix of the refusal of an input absent from the UTXO set (spent or
/// unknown) found by the transfer-limit accounting. API: `3080`.
pub const INPUT_UNAVAILABLE_REJECTION: &str = "spent output not found (already spent or unknown):";
/// Prefix of the refusal of a block that creates an output no key can spend
/// (0.40.0, `validations::output_form`). API: `2010`.
pub const OUTPUT_ADDRESS_REJECTION: &str = "output form: unspendable address:";
/// Prefix of the refusal of a block that writes an amount above
/// `output_form::MAX_AMOUNT`, or a malformed one (0.40.0). API: `2020`.
pub const AMOUNT_BOUND_REJECTION: &str = "output form: amount:";
mod persist;
mod query;
mod supply;
mod transfer_limits;
mod utxo;

use crate::CoreAdapter;
use anyhow::Result;
use async_trait::async_trait;
use pms_interface::NetDagAdapter;
use pms_storage::store::PutResult;

use pms_wire::WireBlock;

#[async_trait]
impl<S> NetDagAdapter for CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    async fn have_block(&self, id: &str) -> bool {
        self.do_have_block(id).await
    }

    #[allow(clippy::too_many_lines)]
    async fn persist_block(&self, wb: &WireBlock) -> Result<PutResult> {
        self.do_persist_block_internal(wb, None).await
    }

    fn sponsor_quota_used(&self, asset_id: &str, identity: &str, now_ms: u64) -> u32 {
        self.sponsor_quota.used(asset_id, identity, now_ms)
    }

    fn current_coordinator_pk(&self) -> Option<String> {
        self.key_rotation_state
            .read()
            .current_pk()
            .map(str::to_string)
    }

    async fn persist_block_with_delta(
        &self,
        wb: &WireBlock,
        delta: pms_storage::UtxoDelta,
        sponsor_charge: Option<pms_types_economics::SponsorCharge>,
    ) -> Result<PutResult> {
        self.do_persist_block_internal_with(wb, Some(delta), sponsor_charge)
            .await
    }

    /// Override (vs le défaut fail-closed du trait) : valide le plaintext d'un
    /// `TxUtxo` via la MÊME logique que le hot-path (`validate_plain_txutxo`),
    /// pour que les handlers de payload chiffré appliquent exactement les mêmes
    /// contrôles.
    ///
    /// Construit la MÊME policy effective que le hot-path (`do_persist_block_internal`) :
    /// `self.policy` (base) + `update_from_runtime_config` (hot-swap). On omet
    /// seulement l'override de rotation `coordinator_public_key`, qui n'est pas
    /// lu par la validation TxUtxo — ainsi le chemin chiffré valide sous une
    /// policy identique au chemin plain, même si un champ runtime devient un jour
    /// pertinent pour la validation des tx.
    async fn validate_txutxo_full(
        &self,
        tx: &pms_types::Transaction,
        now_ms: u64,
    ) -> std::result::Result<Vec<pms_types::TxOutput>, pms_interface::TxRejection> {
        let mut policy = self.policy.clone();
        if let Ok(runtime_config) = self.store.get_runtime_config() {
            policy.update_from_runtime_config(&runtime_config);
        }
        // The encrypted handlers receive bodies up to `max_body_bytes`: the
        // serialized size is bounded here, before any signature (0.38.0 B7d).
        crate::validations::amount::check_tx_bytes(tx, &policy).map_err(persist::utxo_rejection)?;
        // Montants bornés et adresses de sortie dépensables (0.40.0) : un payload
        // clair passe `check_payload_form` dans `persist_block` ; la transaction
        // déchiffrée, elle, ne passe que par ici.
        crate::validations::output_form::check_tx_form(tx).map_err(persist::utxo_rejection)?;
        self.validate_plain_txutxo(tx, &policy, now_ms).await
    }

    async fn broadcast_block(&self, wb: &WireBlock) -> Result<()> {
        self.do_broadcast_block(wb).await
    }

    fn persist_queue_depth(&self) -> Option<(usize, usize)> {
        let max = self.persist_tx.max_capacity();
        let avail = self.persist_tx.capacity();
        Some((max.saturating_sub(avail), max))
    }

    async fn utxo_set_size(&self) -> Option<usize> {
        Some(self.utxos.total_len().await)
    }

    fn set_bridge_resolver(
        &self,
        resolver: std::sync::Arc<dyn pms_interface::BridgeLockResolver>,
        ledger_id: String,
    ) {
        // Interior mutability (parking_lot::RwLock) so the LedgerManager can wire
        // the cross-ledger resolver + this adapter's ledger id AFTER the adapter
        // is already upcast to `Arc<dyn NetDagAdapter>` inside a LedgerInstance
        // (audit rang 3, B3).
        *self.bridge_resolver.write() = Some((resolver, ledger_id));
    }

    fn set_ledger_id(&self, ledger_id: String) {
        let _ = self.ledger_id.set(ledger_id);
    }

    fn closed_loop_status(&self) -> Result<bool> {
        Ok(self.store.get_runtime_config()?.is_closed_loop())
    }

    fn chain_day(&self) -> Option<u64> {
        Some(self.transfer_limits.chain_day())
    }

    fn game_emitted(&self, day: u64, asset_id: &str) -> Result<rust_decimal::Decimal> {
        CoreAdapter::game_emitted(self, day, asset_id).map_err(anyhow::Error::msg)
    }

    fn holder_reward_schedule(&self, asset_id: Option<&str>) -> Result<Option<pms_config::HolderRewardSchedule>> {
        self.holder_rewards.stored_schedule(asset_id).map_err(anyhow::Error::msg)
    }

    fn holder_reward_locks(&self, asset_id: Option<&str>) -> Result<Vec<pms_config::HolderRewardLock>> {
        self.holder_rewards.locks_of_asset(asset_id).map_err(anyhow::Error::msg)
    }

    fn holder_reward_locks_of(&self, address: &str) -> Result<Vec<pms_config::HolderRewardLock>> {
        self.holder_rewards.locks_of_address(address).map_err(anyhow::Error::msg)
    }

    fn holder_reward_dues(
        &self,
        asset_id: Option<Option<&str>>,
        address: Option<&str>,
    ) -> Result<Vec<pms_config::HolderRewardDue>> {
        self.holder_rewards.dues_of(asset_id, address).map_err(anyhow::Error::msg)
    }

    fn holder_reward_outstanding(&self, asset_id: Option<&str>) -> Result<(usize, rust_decimal::Decimal)> {
        self.holder_rewards.outstanding_of(asset_id).map_err(anyhow::Error::msg)
    }

    fn holder_reward_closures(&self, asset_id: Option<&str>, max: usize) -> Result<Vec<pms_config::HolderRewardClosure>> {
        self.holder_rewards.ensure_available().map_err(anyhow::Error::msg)?;
        Ok(self.holder_rewards.closures_of(&asset_id.map(str::to_string), max))
    }

    fn holder_reward_payable(
        &self,
        max: usize,
        after: Option<&(Option<String>, u64)>,
    ) -> Option<(Option<String>, u64, Vec<pms_types::HolderRewardPayoutLine>)> {
        CoreAdapter::holder_reward_payable(self, max, after)
    }

    async fn top_tips(&self, limit: usize) -> Result<Vec<String>> {
        self.do_top_tips(limit).await
    }

    async fn get_block(&self, id: &str) -> Result<Option<WireBlock>> {
        self.do_get_block(id).await
    }

    async fn recent_ids(&self, limit: usize) -> Result<Vec<String>> {
        self.do_recent_ids(limit).await
    }

    async fn get_blocks_by_ids(&self, ids: &[String]) -> Result<Vec<WireBlock>> {
        self.do_get_blocks_by_ids(ids).await
    }

    async fn tip_count_estimate(&self) -> usize {
        self.store.tip_count_estimate().await
    }

    async fn count_descendants(&self, block_id: &str, max_count: usize) -> usize {
        self.dag.count_descendants(block_id, max_count)
    }

    async fn is_finalized(&self, block_id: &str) -> bool {
        self.dag.is_final(block_id)
    }

    async fn last_milestone(&self) -> Option<String> {
        self.dag.finality.read().last_milestone.clone()
    }

    fn min_pow_leading_zero_bits(&self) -> u8 {
        self.policy.min_pow_leading_zero_bits
    }

    fn wire_meta(&self) -> Option<pms_wire::WireMeta> {
        Some(self.wire_meta.clone())
    }

    async fn circulating_supply(&self) -> (rust_decimal::Decimal, u64) {
        self.do_circulating_supply().await
    }

    async fn circulating_supply_by_asset(
        &self,
        asset_id: Option<&str>,
    ) -> (rust_decimal::Decimal, u64) {
        self.do_circulating_supply_by_asset(asset_id).await
    }

    async fn balance_by_address(&self, address: &str) -> rust_decimal::Decimal {
        self.do_balance_by_address(address).await
    }

    async fn balance_by_address_and_asset(
        &self,
        address: &str,
        asset_id: Option<&str>,
    ) -> rust_decimal::Decimal {
        self.do_balance_by_address_and_asset(address, asset_id)
            .await
    }

    async fn utxos_by_address(
        &self,
        address: &str,
    ) -> Vec<(pms_types::OutputId, pms_types::TxOutput)> {
        self.do_utxos_by_address(address).await
    }

    async fn utxos_for_selection(
        &self,
        address: &str,
        asset_id: &Option<String>,
        target: rust_decimal::Decimal,
        limit: usize,
    ) -> (
        Vec<(
            pms_types::OutputId,
            pms_types::TxOutput,
            rust_decimal::Decimal,
        )>,
        rust_decimal::Decimal,
    ) {
        self.do_utxos_for_selection(address, asset_id, target, limit)
            .await
    }

    async fn add_utxo(&self, txid: String, index: u32, output: pms_types::TxOutput) {
        self.do_add_utxo(txid, index, output).await;
    }

    async fn remove_utxo(&self, output_id: &pms_types::OutputId) -> bool {
        self.do_remove_utxo(output_id).await
    }

    async fn get_utxo(&self, output_id: &pms_types::OutputId) -> Option<pms_types::TxOutput> {
        self.do_get_utxo(output_id).await
    }

    fn event_bus(&self) -> Option<pms_event::EventBus> {
        Some(self.event_bus.clone())
    }
}
