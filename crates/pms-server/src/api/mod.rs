// pms-server/src/api — HTTP API module.
//
// Split into sub-modules for maintainability:
// - state:           AppState, DAG size metric helpers
// - middleware:      Authentication and authorization middleware
// - routes:          Router construction (ledger-scoped, admin, full API)
// - serve:           TLS/HTTP server bootstrap (`serve_api`)
// - ledger_dispatch: Dynamic per-ledger request routing
// - tasks:           Background tasks (fee distribution, inflation mint)
// - launch_guard:    Boot check of the launch profile (TOML vs DAG)
// - read_gate:       Read classes under the closed_loop profile (A5)

pub mod launch_guard;
mod ledger_dispatch;
mod middleware;
pub mod read_gate;
mod routes;
pub(crate) mod serve;
mod state;
mod tasks;

// Re-export public API — these are imported throughout the codebase
// as `crate::api::AppState`, `pms_server::api::AppState`, etc.
pub use routes::build_api_router;
pub use serve::serve_api;
pub use state::{AppState, effective_coordinator_pk};
pub use tasks::{
    chain_day_tick, consolidation_tick, distribute_for_ledger, governance_enact_tick, spawn_chain_day_task, spawn_activity_backfill_task,
    spawn_activity_retention_task, spawn_consolidation_task, spawn_fee_distributor_task,
    spawn_governance_enact_task, spawn_inflation_mint_task, spawn_metrics_sampler_task,
    spawn_ledger_profile_sync_task, spawn_reserve_snapshot_task, spawn_resource_guard_task,
    spawn_sponsor_settlement_task, spawn_holder_reward_payout_task, holder_reward_payout_tick,
    HolderRewardPayoutDone, HOLDER_REWARD_PAYOUT_SECS, MAX_HOLDER_REWARD_PAYOUTS_PER_TICK,
};
