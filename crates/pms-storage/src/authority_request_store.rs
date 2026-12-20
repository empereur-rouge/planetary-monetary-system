//! Anti-replay of cold-authority approvals (0.37.0 B4e, `docs/KEY_CUSTODY.md`
//! §5.3).
//!
//! Every privileged act approved by the ledger's authority set carries a
//! random `request_id`; the consensus consumes it once. Consumed ids live in
//! the transfer-limits column family ([`CF_TRANSFER_LIMITS`]), like the
//! settled game batches — a whole CF per ledger for a table of a few rows a
//! month would cost memtables for nothing:
//!
//! | Key | Value | Role |
//! |-----|-------|------|
//! | `b'r' ‖ request_id` (lower-case) | block id (UTF-8) | approval consumed — permanent |
//!
//! The prefix `r` is disjoint from the limits' (`d`, `c`, `f`) and the game's
//! (`b`, `e`, `w`). The write rides in the block's `WriteBatch`
//! ([`crate::BlockWrite::authority_request`]): an approval is consumed
//! exactly when, and only if, its block is persisted.

use anyhow::Result;

pub use crate::transfer_limit_store::CF_TRANSFER_LIMITS;

/// Key of a consumed approval request.
pub fn authority_request_key(request_id: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + request_id.len());
    k.push(b'r');
    k.extend_from_slice(request_id.to_ascii_lowercase().as_bytes());
    k
}

/// Consumption of an approval request, written in the block's batch.
#[derive(Debug, Clone)]
pub struct AuthorityRequestWrite {
    /// [`authority_request_key`].
    pub key: Vec<u8>,
    /// Block that consumed it.
    pub block_id: String,
}

/// Reads of the approval anti-replay table (writes go through the block batch).
pub trait AuthorityRequestStorage {
    /// Block that consumed `request_id`, if any.
    fn consumed_authority_request(&self, request_id: &str) -> Result<Option<String>>;
}

impl AuthorityRequestStorage for crate::rocks_store::store::RocksStore {
    fn consumed_authority_request(&self, request_id: &str) -> Result<Option<String>> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        Ok(self
            .db
            .get_cf(&cf, authority_request_key(request_id))?
            .map(|v| String::from_utf8_lossy(&v).into_owned()))
    }
}
