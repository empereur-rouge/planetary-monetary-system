#!/usr/bin/env bash
# =============================================================================
# prove-guards-red.sh — each security guard has a test that FAILS without it
# (0.38.0 B7, docs/SECURITY_B7.md).
#
# For every guard below the script:
#   1. checks that its test passes on the current code;
#   2. neutralises the guard in the working tree (one exact text replacement);
#   3. runs the same test and requires it to FAIL;
#   4. restores the file byte for byte (also on Ctrl-C / error).
#
# A guard whose test stays green once removed is reported as HOLLOW and the
# script exits non-zero. Add a line to GUARDS when you add a guard + its test.
#
# Usage : bash scripts/prove-guards-red.sh            (all guards)
#         bash scripts/prove-guards-red.sh <name>     (one guard)
# Needs : cargo ; PMS_CONFIG defaults to etc/config/config.dev.toml.
# =============================================================================
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PMS_CONFIG="${PMS_CONFIG:-$ROOT/etc/config/config.dev.toml}"
# The repo's own target/ (same disk as the sources, cache shared with the
# usual test runs). It used to default to /tmp/dag-pms-target, on the system
# disk: each neutralised guard rebuilt the crates there, and by 25 guards the
# cache had grown to 205 GiB and filled that disk (0.38.0 B7g).
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
# Each neutralisation is a one-off edit: incremental artifacts would only pile up.
export CARGO_INCREMENTAL=0
# Property tests (proptest) run on a fixed seed here, so a guard's verdict is
# reproducible; outside this script they draw (and print) a fresh one.
export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-20261220}"
# Only red/green matters here: no shrinking of a failing property.
export PROPTEST_MAX_SHRINK_ITERS="${PROPTEST_MAX_SHRINK_ITERS:-0}"
LOG_DIR="$ROOT/target/prove-guards"
mkdir -p "$LOG_DIR"

# name ~ file ~ exact text to neutralise ~ replacement ~ cargo test args (`~` never
# appears in the guarded code; `|` would, in closures).
GUARDS=(
  "dedup-inputs~crates/pms-core/src/validations/transactions.rs~        if !seen.insert(key) {
            return Err(ValidationError::DoubleSpend);~        if false && !seen.insert(key) {
            return Err(ValidationError::DoubleSpend);~-p pms-core --test spend_conditions a_duplicated_input_is_refused_by_validation"
  "frozen-sender~crates/pms-core/src/net_adapter/persist.rs~        if let Some(party) = self.frozen_party_among(&tx_input_outputs) {~        if let Some(party) = None::<String> {~-p pms-core --test output_form_test a_frozen_key_neither_receives_nor_spends_under_multisig"
  "frozen-signing-key~crates/pms-core/src/net_adapter/persist.rs~        if let Some(pk) = self.frozen_signer_of(&tx.unlocks) {
            return Err(TxRejection::new(~        if let Some(pk) = None::<String> {
            return Err(TxRejection::new(~-p pms-core --test output_form_test a_frozen_key_cannot_spend_a_hashlock_it_knows_the_secret_of"
  "frozen-recipient~crates/pms-core/src/net_adapter/persist.rs~        if let Some(party) = self.frozen_party_among(&tx.outputs) {~        if let Some(party) = None::<String> {~-p pms-server --test wallet_send_tx_e2e frozen_recipient_rejected_via_encrypted_path"
  "time-lock~crates/pms-core/src/validations/transactions.rs~    check_input_time_locks(&input_outputs, now_ms)?;

    check_asset_conservation_with_demurrage~    let _ = check_input_time_locks;

    check_asset_conservation_with_demurrage~-p pms-server --test wallet_send_tx_e2e timelocked_input_cannot_be_spent_early_via_encrypted_path"
  "spend-condition-multisig~crates/pms-core/src/validations/transactions.rs~    check_spend_authorization(&tx.unlocks, &input_outputs)?;

    check_input_time_locks~    let _ = check_spend_authorization;

    check_input_time_locks~-p pms-server --test wallet_send_tx_e2e multisig_needs_its_quorum_via_encrypted_path"
  "spend-condition-hashlock~crates/pms-core/src/validations/transactions.rs~    check_spend_authorization(&tx.unlocks, &input_outputs)?;

    check_input_time_locks~    let _ = check_spend_authorization;

    check_input_time_locks~-p pms-server --test wallet_send_tx_e2e hashlock_needs_its_preimage_via_encrypted_path"
  "freeze-by-identity~crates/pms-storage/src/rocks_store/compliance_registry.rs~        Ok(self.frozen_set.contains_key(&address_identity(address)))~        Ok(self.frozen_set.contains_key(address))~-p pms-core --test freeze_identity_test a_freeze_covers_every_form_of_the_address"
  "freezes-at-boot~crates/pms-ledger/src/instance.rs~        store.load_frozen_cache().with_context(|| {
            format!(
                \"load_frozen_cache failed for ledger '{}' — refusing to start without its freezes\",
                def.id
            )
        })?;~        let _ = store.load_frozen_cache();~-p pms-ledger --test multi_ledger_test a_ledger_with_unreadable_freezes_refuses_to_start"
  "restricted-mode-config~crates/pms-core/src/net_adapter/persist.rs~            .map(|c| c.restricted_mode)
            .map_err(|e| {
                TxRejection::new(
                    TxRejectKind::Other,
                    format!(\"restricted mode: runtime config unreadable — transfer refused: {e}\"),
                )
            })?;~            .map(|c| c.restricted_mode)
            .unwrap_or(false);~-p pms-core --test freeze_identity_test restricted_mode_fails_closed_on_an_unreadable_config"
  "tx-shape-consensus~crates/pms-core/src/net_adapter/persist.rs~        crate::validations::amount::check_tx_shape(tx, policy).map_err(utxo_rejection)?;~        let _ = crate::validations::amount::check_tx_shape;~-p pms-core --test tx_size_caps_test sixty_five_inputs_or_outputs_are_refused_at_consensus"
  "tx-bytes-encrypted~crates/pms-core/src/net_adapter/mod.rs~        crate::validations::amount::check_tx_bytes(tx, &policy).map_err(persist::utxo_rejection)?;~        let _ = crate::validations::amount::check_tx_bytes;~-p pms-core --test tx_size_caps_test the_encrypted_entry_refuses_an_oversized_tx_before_any_signature"
  "contract-fee-checked~crates/pms-contracts/src/engine.rs~            let fee = amount
                .checked_mul(Decimal::from(*rate_bps))
                .ok_or_else(|| Overflow(format!(\"PercentageBps: amount {amount} too large\")))?
                / Decimal::from(10_000u32);~            let fee = amount * Decimal::from(*rate_bps) / Decimal::from(10_000u32);~-p pms-contracts --lib engine::tests::an_overflowing_transfer_fee_is_an_error_not_a_panic"
  "contract-mint-checked~crates/pms-contracts/src/engine.rs~                    let Some(scaled) = burn_amount.checked_mul(Decimal::from(*rate_numerator))~                    let Some(scaled) = Some(burn_amount * Decimal::from(*rate_numerator))~-p pms-contracts --lib engine::tests::an_overflowing_token_burn_mints_nothing"
  "request-amount-bound~crates/pms-server/src/api_fn/tx_helpers/mod.rs~    if amount > rust_decimal::Decimal::from(MAX_REQUEST_AMOUNT) {~    if false {~-p pms-server --test wallet_send_tx_e2e absurd_amounts_are_refused_not_overflowed"
  "p2p-tcp-slot-held~crates/pms-server/src/server/listener.rs~            self.run_peer(r, w, sa, true, Some(permit)).await;~            drop(permit);
            self.run_peer(r, w, sa, true, None).await;~-p pms-server --test p2p_limits plain_tcp_slot_is_held_for_the_connection_life"
  "p2p-peer-leaves-on-eof~crates/pms-server/src/server/peer.rs~            this.peers.remove_if(&sa, |_, p| p.conn_id == conn_id);
            if !writer_done~            if !writer_done~-p pms-server --test p2p_limits half_closed_peer_leaves_and_gives_its_slot_back"
  "p2p-tls-whitelist~crates/pms-server/src/server/mod.rs~        self.strict_whitelist && !self.is_peer_allowed(addr)~        false~-p pms-server --test p2p_limits tls_listener_applies_the_whitelist"
  "p2p-tls-slot-held~crates/pms-server/src/server/listener.rs~                        this.run_peer(r, w, sa, true, Some(permit)).await;~                        drop(permit);
                        this.run_peer(r, w, sa, true, None).await;~-p pms-server --test p2p_limits tls_slot_is_held_for_the_connection_life"
  "p2p-tls-handshake-timeout~crates/pms-server/src/server/listener.rs~                    Duration::from_millis(TLS_ACCEPT_TIMEOUT_MS),~                    Duration::from_secs(3600),~-p pms-server --test p2p_limits tls_handshake_is_bounded_in_time"
  "p2p-getblocks-cap~crates/pms-server/src/server/peer.rs~                            let ids = bounded_unique_ids(ids, MAX_BLOCKS_BATCH);~                            let _ = bounded_unique_ids;~-p pms-server --test p2p_limits get_blocks_is_capped_and_deduplicated"
  "p2p-gettips-cap~crates/pms-server/src/server/peer.rs~this.all_tips(limit.min(MAX_TIPS_PER_REQUEST))~this.all_tips(limit)~-p pms-server --test p2p_limits get_tips_is_capped"
  "conservation-per-asset~crates/pms-core/src/validations/transactions.rs~        if violated {~        if false && violated {~-p pms-core --test conservation_props plain_path_conserves_value_per_asset"
  "no-asset-from-nothing~crates/pms-core/src/validations/transactions.rs~        if !inputs_by_asset.contains_key(asset_id) {~        if false {~-p pms-core --test conservation_props plain_path_conserves_value_per_asset"
  "encrypted-delta-spends-inputs~crates/pms-interface/src/net_adapter.rs~        let spend = inputs
            .iter()
            .map(|inp|~        let spend = inputs
            .iter()
            .take(0)
            .map(|inp|~-p pms-server --test wallet_send_tx_e2e encrypted_path_conserves_value_per_asset"
  "encrypted-fee-floor~crates/pms-server/src/api_fn/transaction.rs~    if burned_fee < expected_fee {~    if false {~-p pms-server --test wallet_send_tx_e2e encrypted_path_conserves_value_per_asset"
  "spend-prefix-matches-identity~crates/pms-core/src/validations/ownership.rs~    if pms_types::strip_hex_prefix(addr).eq_ignore_ascii_case(pk_norm) {~    if addr.trim_start_matches(\"0x\").eq_ignore_ascii_case(pk_norm.trim_start_matches(\"0x\")) {~-p pms-core --lib validations::ownership::tests::a_repeated_0x_prefix_belongs_to_no_key"
  # ── 0.39.0 B5 : preuve de passif ──
  "liab-consensus-totals~crates/pms-core/src/validations/authority.rs~    if !matches {~    if false {~-p pms-core --test liabilities_consensus_test a_commitment_that_does_not_cover_the_supply_is_refused"
  "liab-consensus-signer~crates/pms-core/src/validations/authority.rs~        Some(spk) if spk.eq_ignore_ascii_case(&commitment.signer_pk) => {}~        Some(_) => {}~-p pms-core --test liabilities_consensus_test a_commitment_not_signed_by_the_block_signer_is_refused"
  "liab-consensus-signature~crates/pms-core/src/validations/authority.rs~    commitment.verify_signature().map_err(|_| {~    Ok::<(), pms_liabilities::LiabilityError>(()).map_err(|_| {~-p pms-core --test liabilities_consensus_test a_commitment_not_signed_by_the_block_signer_is_refused"
  "liab-consensus-network~crates/pms-core/src/validations/authority.rs~    if commitment.network_id != policy.network_id {~    if false {~-p pms-core --test liabilities_consensus_test a_malformed_or_foreign_network_commitment_is_refused"
  "liab-negative-sum~crates/pms-liabilities/src/encoding.rs~    if d.is_sign_negative() && !d.is_zero() {~    if false {~-p pms-liabilities --test liabilities_tree tampered_shares_are_refused_with_the_right_reason"
  "liab-total-matches-root~crates/pms-liabilities/src/proof.rs~    if parse_amount(&commitment.total)? != root.sum {~    if false {~-p pms-liabilities --test liabilities_tree tampered_shares_are_refused_with_the_right_reason"
  "liab-expected-signer~crates/pms-liabilities/src/commitment.rs~        if !self.signer_pk.eq_ignore_ascii_case(expected_signer) {~        if false {~-p pms-liabilities --test liabilities_tree commitment_signature_binds_every_field"
  "liab-address-identity~crates/pms-liabilities/src/proof.rs~            if pms_types_transaction::address_identity(addr) != self.identity {~            if false {~-p pms-liabilities --test liabilities_tree bundle_binds_the_address_identity_and_the_published_fingerprint"
  "liab-file-recomputes~crates/pms-liabilities/src/snapshot.rs~        if recomputed != commitment.assets {~        if false {~-p pms-liabilities --test liabilities_tree snapshot_file_round_trips_and_detects_any_edit"
  "liab-published-match~crates/pms-liabilities/src/proof.rs~            if self.block_id != block_id || !self.commitment.id().eq_ignore_ascii_case(commitment_id) {~            if false {~-p pms-liabilities --test liabilities_tree bundle_binds_the_address_identity_and_the_published_fingerprint"
  "liab-all-shares~crates/pms-liabilities/src/proof.rs~            if parts.iter().any(|p| p.shares != shares) || parts.len() != shares as usize {~            if false {~-p pms-liabilities --test liabilities_tree bundle_binds_the_address_identity_and_the_published_fingerprint"
  "liab-share-bounds~crates/pms-liabilities/src/proof.rs~        if self.shares == 0 || self.shares > MAX_SHARES || self.share >= self.shares {~        if false {~-p pms-liabilities --test liabilities_tree tampered_shares_are_refused_with_the_right_reason"
  "liab-exact-add~crates/pms-liabilities/src/encoding.rs~    (sum.scale() >= a.scale().max(b.scale())).then_some(sum)~    Some(sum)~-p pms-liabilities --test liabilities_tree rounding_additions_are_refused_everywhere"
  "liab-share-scale~crates/pms-liabilities/src/tree.rs~    while scale > finest && mantissa_at(total, scale).is_none() {~    while false && mantissa_at(total, scale).is_none() {~-p pms-liabilities --test liabilities_tree a_huge_supply_splits_at_a_coarser_scale_and_sums_exactly"
  "liab-trees-cover-supply~crates/pms-server/src/api_fn/reserves.rs~    if covered {~    if true {~-p pms-server --lib api_fn::reserves::tests::trees_must_add_up_to_the_supply_before_anchoring"
  "amount-bound~crates/pms-core/src/validations/output_form.rs~    if d.abs() > Decimal::from(MAX_AMOUNT) {~    if false {~-p pms-core --test output_form_test amounts_above_the_bound_are_refused_at_consensus"
  "output-address-form~crates/pms-core/src/validations/output_form.rs~        if !is_output_address_form(&out.address) || multisig_without_condition {~        if multisig_without_condition {~-p pms-core --test output_form_test outputs_to_an_address_no_key_can_spend_are_refused"
  "msig-needs-its-condition~crates/pms-core/src/validations/output_form.rs~            && !matches!(out.spend_condition, Some(SpendCondition::MultiSig { .. }));~            && false;~-p pms-core --test output_form_test outputs_to_an_address_no_key_can_spend_are_refused"
  "freeze-multisig-keys~crates/pms-core/src/net_adapter/freeze.rs~            return pubkeys.iter().find(|pk| self.frozen_or_unreadable(pk)).cloned();~            let _ = pubkeys;~-p pms-core --test output_form_test a_frozen_key_neither_receives_nor_spends_under_multisig"
  "freeze-signing-keys~crates/pms-core/src/net_adapter/freeze.rs~            .find(|pk| self.frozen_or_unreadable(pk))~            .find(|_| false)~-p pms-core --test output_form_test a_frozen_key_cannot_spend_a_hashlock_it_knows_the_secret_of"
  "p2p-per-ip~crates/pms-server/src/server/listener.rs~            if *held >= self.max_connections_per_ip {~            if false {~-p pms-server --test p2p_limits one_ip_holds_at_most_max_connections_per_ip"
  "p2p-inv-cap~crates/pms-server/src/server/peer.rs~                            // (0.40.0 ; nos nœuds en annoncent ≤ 100).
                            let ids = bounded_unique_ids(ids, MAX_ANNOUNCED_IDS);~                            // (0.40.0 ; nos nœuds en annoncent ≤ 100).~-p pms-server --test p2p_limits inv_and_tips_read_at_most_4096_distinct_ids"
  "p2p-tips-cap~crates/pms-server/src/server/peer.rs~                            // ≤ MAX_TIPS_PER_REQUEST tips par ledger.
                            let ids = bounded_unique_ids(ids, MAX_ANNOUNCED_IDS);~                            // ≤ MAX_TIPS_PER_REQUEST tips par ledger.~-p pms-server --test p2p_limits inv_and_tips_read_at_most_4096_distinct_ids"
  "p2p-write-deadline~crates/pms-server/src/server/peer.rs~                                if !written_within(write_deadline, write, &sa).await {~                                if !written_within(Duration::from_secs(3600), write, &sa).await {~-p pms-server --test p2p_limits a_peer_that_never_reads_loses_its_slot"
  "hr-switch~crates/pms-core/src/net_adapter/holder_rewards.rs~        if !cfg.features.get(Feature::HolderRewards) {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());~        if false {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());~-p pms-core --test holder_reward_policy_test a_creator_policy_takes_effect_at_the_next_period_only"
  "hr-closed-loop~crates/pms-core/src/net_adapter/holder_rewards.rs~        if cfg.is_closed_loop() {
            return Err(HOLDER_REWARD_FORBIDDEN.to_string());~        if false {
            return Err(HOLDER_REWARD_FORBIDDEN.to_string());~-p pms-core --test holder_reward_policy_test closed_loop_refuses_every_holder_reward_policy"
  "hr-creator-signature~crates/pms-core/src/net_adapter/holder_rewards.rs~        if crate::validations::signature::verify_detached_signature(
            msg.as_bytes(),
            input.auth_pubkey_hex,~        if false && crate::validations::signature::verify_detached_signature(
            msg.as_bytes(),
            input.auth_pubkey_hex,~-p pms-core --test holder_reward_policy_test only_the_creator_within_the_corridor_sets_a_policy"
  "hr-signature-version~crates/pms-core/src/net_adapter/holder_rewards.rs~            input.policy,
            input.valid_until_day,
            schedule.version,
        );~            input.policy,
            input.valid_until_day,
            0,
        );~-p pms-core --test holder_reward_policy_test a_creator_policy_takes_effect_at_the_next_period_only"
  "hr-creator-binding~crates/pms-core/src/net_adapter/holder_rewards.rs~        if !crate::validations::ownership::unlock_matches_address(input.auth_pubkey_hex, &meta.creator) {~        if false {~-p pms-core --test holder_reward_policy_test only_the_creator_within_the_corridor_sets_a_policy"
  "hr-corridor~crates/pms-core/src/net_adapter/holder_rewards.rs~            check_corridor(p, cfg.holder_rewards_corridor.as_ref(), supply)?;~            let _ = (p, supply);~-p pms-core --test holder_reward_policy_test only_the_creator_within_the_corridor_sets_a_policy"
  "hr-next-period~crates/pms-config/src/holder_rewards.rs~        let effective_day = Self::boundary_after(s.active.as_ref(), day);~        let effective_day = day;~-p pms-core --test holder_reward_policy_test a_creator_policy_takes_effect_at_the_next_period_only"
  "hr-native-main-only~crates/pms-core/src/net_adapter/holder_rewards.rs~            if !self.is_main_ledger() {~            if false {~-p pms-core --test holder_reward_policy_test a_custom_ledger_has_no_native_policy_but_signs_for_itself"
  "hr-native-corridor~crates/pms-core/src/net_adapter/holder_rewards.rs~            check_corridor(p, next.holder_rewards_corridor.as_ref(), native_supply)?;~            let _ = (p, native_supply);~-p pms-core --test holder_reward_policy_test the_native_policy_is_governed_and_scheduled_like_any_policy"
  "hr-payload-day~crates/pms-core/src/net_adapter/holder_rewards.rs~        if input.day != day {~        if false {~-p pms-core --test holder_reward_policy_test only_the_creator_within_the_corridor_sets_a_policy"
  "hr-closed-loop-stop~crates/pms-core/src/net_adapter/holder_rewards.rs~        if next.is_closed_loop() && !current.is_closed_loop() {~        if false {~-p pms-core --test holder_reward_policy_test the_native_policy_is_governed_and_scheduled_like_any_policy"
  "hr-valid-until~crates/pms-core/src/net_adapter/holder_rewards.rs~        if day > input.valid_until_day {~        if false {~-p pms-core --test holder_reward_policy_test only_the_creator_within_the_corridor_sets_a_policy"
  "hr-index-create~crates/pms-core/src/net_adapter/holder_reward_state.rs~        for (op, out) in creates.iter().filter(|(_, o)| is_indexed_lock(o)) {~        for (op, out) in creates.iter().filter(|_| false) {~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-index-condition~crates/pms-storage/src/holder_reward_store.rs~    out.locked_until.is_some() && matches!(out.spend_condition, None | Some(SpendCondition::PubKey))~    out.locked_until.is_some()~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-index-spent~crates/pms-core/src/net_adapter/holder_reward_state.rs~                    lock.spent_day = Some(day);~                    let _ = day;~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-index-purge~crates/pms-core/src/net_adapter/holder_reward_state.rs~                let keep = l.outlives(day);~                let keep = true;~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-state-reload~crates/pms-core/src/net_adapter/holder_reward_state.rs~                    state.locks.entry(lock.txid.clone()).or_default().push(lock);~                    let _ = lock;~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-schedule-reload~crates/pms-core/src/net_adapter/holder_reward_state.rs~                    state.schedules.insert(asset, schedule);~                    let _ = (asset, schedule);~-p pms-core --test holder_reward_policy_test a_creator_policy_takes_effect_at_the_next_period_only"
  "hr-close-created-before~crates/pms-config/src/holder_rewards.rs~        self.created_day < period.start_day
            && self.locked_until >= period.end_ms()~        self.locked_until >= period.end_ms()~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-close-locked-to-end~crates/pms-config/src/holder_rewards.rs~            && self.locked_until >= period.end_ms()
            && self.spent_day~            && self.spent_day~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-close-min-lock~crates/pms-core/src/net_adapter/holder_reward_payout.rs~                        .filter(|(_, a)| min_lock.is_some_and(|m| *a >= m))~                        .filter(|_| min_lock.is_some())~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-close-frozen~crates/pms-core/src/net_adapter/holder_reward_payout.rs~                        .filter(|(l, _)| !self.frozen_or_unreadable(&l.address))~                        .filter(|(l, _)| !l.address.is_empty())~-p pms-core --test holder_reward_payout_test late_days_close_every_period_capped_by_the_corridor_in_force"
  "hr-close-void~crates/pms-core/src/net_adapter/holder_reward_payout.rs~            Some(c) if !c.features.get(Feature::HolderRewards) => Some(\"holder_rewards switch off\".into()),~            Some(c) if false && !c.features.get(Feature::HolderRewards) => Some(\"holder_rewards switch off\".into()),~-p pms-core --test holder_reward_payout_test late_days_close_every_period_capped_by_the_corridor_in_force"
  "hr-close-clamp~crates/pms-config/src/holder_rewards.rs~    let rate = policy.rate_bps.min(c.max_rate_bps);~    let rate = policy.rate_bps;~-p pms-core --test holder_reward_payout_test late_days_close_every_period_capped_by_the_corridor_in_force"
  "hr-prorata~crates/pms-config/src/holder_rewards.rs~    let full = &total * &rate <= &budget_u * &bps;~    let full = true;~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-payout-match~crates/pms-core/src/net_adapter/holder_reward_payout.rs~            if out.address != due.address || out.amount != due.amount {~            if false {~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-payout-frozen~crates/pms-core/src/net_adapter/holder_reward_payout.rs~        if let Some(party) = self.frozen_party_among(&outputs) {~        if let Some(party) = None::<String> {~-p pms-core --test holder_reward_payout_test a_closed_period_pays_exactly_its_dues_once"
  "hr-payout-switch~crates/pms-core/src/net_adapter/holder_reward_payout.rs~        if !cfg.features.get(Feature::HolderRewards) {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());~        if false {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());~-p pms-core --test holder_reward_payout_test late_days_close_every_period_capped_by_the_corridor_in_force"
  "hr-payout-mint~crates/pms-core/src/net_adapter/holder_reward_payout.rs~        if !cfg.mint_enabled {~        if false {~-p pms-core --test holder_reward_payout_test native_rewards_close_pay_and_survive_a_restart"
  "hr-dues-reload~crates/pms-core/src/net_adapter/holder_reward_state.rs~                        d.insert(due);~                        let _ = due;~-p pms-core --test holder_reward_payout_test native_rewards_close_pay_and_survive_a_restart"
  "hr-task-read-only~crates/pms-server/src/api/tasks.rs~pub async fn holder_reward_payout_tick(state: &AppState, now_ms: u64) -> Vec<HolderRewardPayoutDone> {
    if state.read_only.is_armed() {~pub async fn holder_reward_payout_tick(state: &AppState, now_ms: u64) -> Vec<HolderRewardPayoutDone> {
    if false {~-p pms-server --test holder_rewards_task the_payout_task_pays_dues_once_and_the_routes_show_them"
  "hr-task-native-budget~crates/pms-server/src/api/tasks.rs~            let reserved = match &asset_id {~            let reserved = match &Some(String::new()) {~-p pms-server --test holder_rewards_task the_payout_task_pays_dues_once_and_the_routes_show_them"
  "hr-task-skip-refused~crates/pms-server/src/api/tasks.rs~                        after = Some((None, start_day));
                        continue;~                        break;~-p pms-server --test holder_rewards_task the_payout_task_pays_dues_once_and_the_routes_show_them"
  "hr-spent-before-end~crates/pms-config/src/holder_rewards.rs~            && self.spent_day.is_none_or(|d| d >= period.end_day)~            && true~-p pms-config --lib holder_rewards::tests::a_lock_outlives_a_day_until_spent_or_unlocked"
  "hr-index-no-pool~crates/pms-storage/src/holder_reward_store.rs~        && !out.address.starts_with(pms_types::SPONSOR_POOL_PREFIX)~        && true~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-index-backfill~crates/pms-storage/src/rocks_store/holder_reward_storage.rs~            batch.put_cf(&cf, key, serde_json::to_vec(&lock).context(\"holder reward lock: encode\")?);~            let _ = (key, lock);~-p pms-core --test holder_reward_index_test locks_are_indexed_marked_spent_purged_and_reloaded"
  "hr-native-closed-loop~crates/pms-config/src/runtime.rs~            .or_else(|| {
                self.native_holder_rewards
                    .is_some()
                    .then_some(crate::Feature::HolderRewards)
            })~            .or(None)~-p pms-config --lib runtime::tests::native_holder_reward_policy_follows_the_launch_profile"
)

BACKUP=""
FILE=""
restore() {
  if [[ -n "$BACKUP" && -f "$BACKUP" ]]; then
    cp "$BACKUP" "$FILE" && rm -f "$BACKUP"
    BACKUP=""
  fi
}
trap restore EXIT INT TERM

run_test() { # $1 = cargo args ; $2 = log ; 0 = pass, 3 = does not compile, else = fails
  # Build first: a failed build is not a failed test (it proves nothing).
  # shellcheck disable=SC2086
  if ! cargo test $1 --no-run >"$2" 2>&1; then
    return 3
  fi
  # shellcheck disable=SC2086
  cargo test $1 -- --exact --nocapture --test-threads=4 >"$2" 2>&1
  local rc=$?
  # A filter that matched no test is not a pass.
  if [[ $rc -eq 0 ]] && grep -q "running 0 tests" "$2" && ! grep -q "test result: ok. [1-9]" "$2"; then
    echo "      (no test matched — check the filter)"; return 2
  fi
  return $rc
}

ONLY="${1:-}"
HOLLOW=0
for entry in "${GUARDS[@]}"; do
  # Entries span several lines: read up to NUL, then drop the trailing newline.
  IFS='~' read -r -d '' name file old new args <<<"$entry" || true
  args="${args%$'\n'}"
  [[ -n "$ONLY" && "$ONLY" != "$name" ]] && continue
  echo "── $name  ($file)"
  if ! run_test "$args" "$LOG_DIR/$name.green.log"; then
    echo "   ✗ test does not pass WITH the guard — see $LOG_DIR/$name.green.log"; HOLLOW=1; continue
  fi
  echo "   ✓ green with the guard"
  FILE="$file"; BACKUP="$(mktemp)"; cp "$file" "$BACKUP"
  if ! python3 - "$file" "$old" "$new" <<'PY'
import sys
path, old, new = sys.argv[1], sys.argv[2], sys.argv[3]
s = open(path).read()
n = s.count(old)
if n != 1:
    sys.exit(f"guard text found {n} times in {path}, expected exactly 1")
open(path, "w").write(s.replace(old, new))
PY
  then
    echo "   ✗ could not neutralise the guard (text drifted?)"; restore; HOLLOW=1; continue
  fi
  run_test "$args" "$LOG_DIR/$name.red.log"; rc=$?
  if [[ $rc -eq 0 ]]; then
    echo "   ✗ HOLLOW: the test stays green without the guard — see $LOG_DIR/$name.red.log"; HOLLOW=1
  elif [[ $rc -eq 3 ]]; then
    echo "   ✗ the neutralised code does not compile — fix the replacement text ($LOG_DIR/$name.red.log)"; HOLLOW=1
  else
    reason=$(grep -m1 -E "panicked at|assertion|error\[" "$LOG_DIR/$name.red.log" | cut -c1-160)
    echo "   ✓ red without the guard: $reason"
  fi
  restore
done

if [[ $HOLLOW -ne 0 ]]; then echo "SOME GUARDS ARE NOT PROVEN"; exit 1; fi
echo "ALL GUARDS PROVEN (each test fails without its guard)"
