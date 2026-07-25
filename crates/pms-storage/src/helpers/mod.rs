mod activity_keys;
mod classify;
mod encoding;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
mod time_index;

// Re-export everything to maintain the existing public API.
// All callers use `crate::helpers::X` or `pms_storage::helpers::X`.

pub use encoding::{
    be_to_i64, be_to_ts, be_u64, from_be_i64, le_to_u64, now_ms, now_ms_i64, ts_bytes, ts_to_be,
    u64_to_le,
};

pub use time_index::{key_time_index, parse_time_index_key};

pub use activity_keys::{
    key_addr_activity, key_addr_type_activity, parse_addr_activity_key,
    parse_addr_type_activity_key, prefix_addr_activity, prefix_addr_type_activity,
};

pub use classify::{
    ActivityCategory, classify_for_storage, extract_involved_addresses,
    extract_involved_with_category, is_fee_output_only, precompute_all_items,
};
