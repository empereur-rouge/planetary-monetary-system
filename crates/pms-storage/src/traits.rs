use crate::{PutResult, StoredBlock, UtxoDelta};
use anyhow::Result;
use async_trait::async_trait;
use pms_wire::WireBlock;

/// Un bloc et tout ce que sa persistance doit écrire **dans le même
/// `WriteBatch` que lui**.
///
/// Struct nommée plutôt qu'un uplet : chaque état dérivé qu'on ajoute ici suit
/// la même règle — « calculé par le producteur sous l'autorité RAM, écrit en
/// valeur ABSOLUE par le consommateur ». Ce n'est pas un détail de style : un
/// `WriteBatch` ne retient que le DERNIER `put_cf` d'une clé donnée, donc deux
/// blocs du même lot qui muteraient la même clé par delta perdraient
/// silencieusement une des deux mutations. L'ordre FIFO mono-consommateur
/// garantit que la dernière valeur absolue écrite est la plus récente.
pub struct BlockWrite<'a> {
    pub block: &'a StoredBlock,
    pub delta: Option<&'a UtxoDelta>,
    /// `children_count` post-insertion de chaque parent, capturé depuis le DAG
    /// RAM par le producteur. Évite au consommateur un `multi_get_cf` par lot,
    /// qui devenait le coût dominant à mesure que le DAG grossissait. `&[]` =
    /// inconnu, l'implémentation retombe sur la lecture LSM.
    pub parent_counts: &'a [(String, u64)],
    /// État post-mutation des pools de sponsorisation touchés par ce bloc
    /// (protocole 2.9). Calculé au commit-point sous le lock par asset, écrit
    /// en absolu — cf. la règle ci-dessus.
    pub sponsor_pools: &'a [pms_types_economics::SponsorPool],
    /// Mutations des limites de transfert causées par ce bloc (0.35.0 A6) :
    /// compteurs du jour, premiers crédits, nouveau jour du DAG. Calculées au
    /// commit-point par le producteur, écrites en absolu (même règle).
    pub transfer_limits: Option<&'a crate::TransferLimitWrites>,
    /// Mutations du règlement de jeu causées par ce bloc (0.36.0 B1) : lot
    /// réglé, totaux du jour, purge au `ChainDay`. Calculées au commit-point,
    /// écrites en absolu.
    pub game_settlement: Option<&'a crate::GameSettlementWrites>,
    /// Approbation de l'autorité froide consommée par ce bloc (0.37.0 B4e) :
    /// anti-rejeu permanent, écrit dans le batch du bloc.
    pub authority_request: Option<&'a crate::AuthorityRequestWrite>,
    /// Mutations des récompenses aux détenteurs causées par ce bloc (0.40.0
    /// B3) : calendriers, blocages indexés. Calculées au commit-point, écrites
    /// en absolu.
    pub holder_rewards: Option<&'a crate::HolderRewardWrites>,
}

#[async_trait]
pub trait DagStorage: Send + Sync {
    async fn put_block(&self, b: &StoredBlock) -> Result<PutResult>;
    async fn get_block(&self, id: &str) -> Result<Option<StoredBlock>>;

    async fn add_child_edge(&self, parent: &str, child: &str) -> Result<()>;
    async fn children_count(&self, id: &str) -> Result<u64>;

    async fn add_tip(&self, id: &str) -> Result<()>;
    async fn remove_tip(&self, id: &str) -> Result<()>;
    async fn top_tips(&self, limit: usize) -> Result<Vec<String>>;

    async fn all_block_ids(&self) -> Result<Vec<String>>;

    /// Returns the `n` lexicographically largest block IDs (i.e. the "newest"
    /// in RocksDB key order).  When `n == 0`, returns **all** IDs (same as
    /// `all_block_ids()`).
    ///
    /// The default implementation falls back to `all_block_ids()` + truncation.
    /// `RocksStore` overrides this with a **reverse iterator** so that only `n`
    /// keys are ever read — critical for ledgers with millions of blocks where
    /// loading all IDs would consume hundreds of MB of RAM.
    async fn newest_block_ids(&self, n: usize) -> Result<Vec<String>> {
        let mut all = self.all_block_ids().await?;
        if n > 0 && all.len() > n {
            all = all.split_off(all.len() - n);
        }
        Ok(all)
    }

    /// O(1) check whether the storage contains any blocks.
    ///
    /// Default implementation falls back to `all_block_ids()`.
    /// `RocksStore` overrides with a single iterator seek on `idx_blocks` CF.
    async fn is_empty(&self) -> Result<bool> {
        Ok(self.all_block_ids().await?.is_empty())
    }

    /// Returns up to `n` block IDs ordered by insertion timestamp (newest first
    /// in the iterator, reversed to oldest-first in the returned Vec).
    ///
    /// Uses the `by_time` index for true chronological ordering.  This is
    /// critical for bootstrap: consecutive blocks reference recent parents,
    /// so loading the N most-recent blocks preserves parent-child locality
    /// and minimises orphan tips (~2-5% vs ~99.8% with lexicographic order).
    ///
    /// Falls back to `newest_block_ids(n)` (lexicographic) when the time
    /// index is unavailable (e.g. `MockStore`, or blocks imported via
    /// `import_json` which skips the `by_time` CF).
    async fn newest_block_ids_by_time(&self, n: usize) -> Result<Vec<String>> {
        self.newest_block_ids(n).await
    }

    /// Returns the total number of blocks in the DAG
    async fn block_count(&self) -> Result<u64>;

    /// Returns an **approximate** block count using storage metadata.
    ///
    /// `RocksStore` uses RocksDB's `estimate-num-keys` property (O(1)).
    /// Default falls back to the exact (but potentially slow) `block_count()`.
    async fn block_count_estimate(&self) -> Result<u64> {
        self.block_count().await
    }

    /// Approximate current tip count (atomic counter, O(1)). Default impl
    /// falls back to the exact `top_tips` length — concrete implementations
    /// should override for perf when an inline counter exists.
    async fn tip_count_estimate(&self) -> usize {
        self.top_tips(usize::MAX)
            .await
            .map(|v| v.len())
            .unwrap_or(0)
    }

    async fn export_json(&self) -> Result<String>;
    async fn export_namespace(&self) -> Result<String>;
    async fn import_json(&self, dump: &str) -> Result<()>;

    async fn append_block_atomic(&self, b: &StoredBlock) -> Result<bool>;
    async fn load_final(&self) -> Result<Vec<String>>;
    async fn load_last_milestone(&self) -> Result<Option<String>>;

    /// Derniers ids insérés (du plus récent au plus ancien), borne par `limit`.
    async fn recent_ids(&self, limit: usize) -> Result<Vec<String>>;
    /// Itère les IDs du plus récent au plus ancien, avec curseur (ts,id).
    /// `after_ts`/`after_id` = point de reprise exclusif (on retourne Strictement plus anciens).
    /// Retourne: (ids, next_cursor=(ts,id,has_more))
    async fn recent_ids_by_time(
        &self,
        after_ts: Option<i64>,
        after_id: Option<String>,
        limit: usize,
    ) -> Result<(Vec<String>, Option<(i64, String, bool)>)>;

    /// Récupère un lot de blocs complets (ordre identique à `ids' ; ceux manquants sont ignorés).
    async fn get_blocks_by_ids(&self, ids: &[String]) -> Result<Vec<WireBlock>>;

    async fn persist_final(&self, ids: &[String]) -> Result<()>;
    async fn persist_last_milestone(&self, id: &str) -> Result<()>;
    async fn append_block_atomic_with_utxo(
        &self,
        b: &StoredBlock,
        delta: Option<&UtxoDelta>,
    ) -> Result<bool>;

    /// Persist multiple blocks in a single atomic write.
    ///
    /// Returns the number of NEW blocks persisted (duplicates are skipped).
    /// Default implementation falls back to calling `append_block_atomic_with_utxo`
    /// for each block sequentially. RocksStore overrides with a single `WriteBatch`
    /// for all blocks — reducing WAL appends and mutex acquisitions by up to 64×.
    async fn append_blocks_batch(&self, blocks: &[BlockWrite<'_>]) -> Result<usize> {
        let mut count = 0usize;
        for w in blocks {
            if self.append_block_atomic_with_utxo(w.block, w.delta).await? {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Persist the activity-index entries (`addr_activity` +
    /// `addr_type_activity` + `activity_items`) for a batch of blocks.
    ///
    /// These three CFs feed the dashboard's history API and are not on
    /// the consensus / balance / UTXO path. The persist consumer used to
    /// write them inline with `append_blocks_batch`, but as the DAG grew
    /// the per-block consumer cost rose enough to throttle producers
    /// through `persist_tx.send().await` back-pressure. Splitting the
    /// activity writes into a separate batch lets the activity task run
    /// on a different `db.write()` call, which RocksDB pipelines in
    /// parallel with the critical persist write.
    ///
    /// Default impl is a no-op so non-RocksDB backends (mocks) don't
    /// need to maintain a separate index. The RocksStore override is
    /// what actually persists to disk.
    async fn append_activity_batch(&self, _blocks: &[(&StoredBlock, i64)]) -> Result<usize> {
        Ok(0)
    }

    /// Returns the persistence timestamp (milliseconds since UNIX epoch)
    /// of a block, or `Ok(None)` if the block isn't indexed for time.
    /// Default `Ok(None)` so mocks don't have to fake a timestamp index.
    /// `RocksStore` reads from the `id2ts` column family directly.
    /// Used by `/healthz` to compute `last_block_age`.
    async fn block_ts_ms(&self, _id: &str) -> Result<Option<i64>> {
        Ok(None)
    }

    /// True when RocksDB has stopped accepting writes because L0 file
    /// count exceeded `level0_stop_writes_trigger`. Default `None` lets
    /// non-RocksDB backends opt out (the metrics sampler ignores `None`).
    /// `RocksStore` reads the `rocksdb.is-write-stopped` property — this
    /// is the canonical "writes are blocked" signal exposed by RocksDB
    /// itself (see DBOptions). Used by the metrics sampler to drive
    /// `pms_rocksdb_write_stalled_seconds_total`, which is the alerting
    /// signal an operator wires to PagerDuty / Better Uptime.
    fn is_write_stopped(&self) -> Option<bool> {
        None
    }

    /// Authoritative check: has this outpoint been spent at any point in the
    /// DAG's history?
    ///
    /// Reads from the on-disk `utxo_spent` column family in `RocksStore`, which
    /// is the single source of truth for double-spend detection across
    /// restarts and independently of any in-RAM LRU/FIFO eviction. The default
    /// implementation returns `Ok(false)` so mocks remain simple — backends
    /// that cannot spent-track must never be trusted for financial flows.
    ///
    /// See [`ConcurrentDag::is_outpoint_spent_authoritative`] for the RAM
    /// fast-path + storage fallback wrapper used in production validation.
    async fn is_outpoint_spent(&self, _txid: &str, _index: u32) -> Result<bool> {
        Ok(false)
    }

    /// Authoritative bridge-mint anti-replay check: has the source-ledger
    /// `BridgeLock` identified by `lock_block_id` already been minted on THIS
    /// ledger?
    ///
    /// A `BridgeMint` creates funds on the destination ledger "backed by" a
    /// `BridgeLock` that removed equal funds on the source ledger. Each source
    /// lock must be minted **at most once** — otherwise a re-signed/replayed
    /// `BridgeMint` reusing the same `lock_block_id` re-mints out of nothing
    /// (inflation). `RocksStore` reads the on-disk `bridge_consumed` column
    /// family (written in the same atomic batch as the mint block), which is the
    /// single source of truth across restarts and independent of any in-RAM
    /// tracker. The default returns `Ok(false)` so mocks stay simple — backends
    /// that cannot track consumed locks must never be trusted for bridge flows.
    ///
    /// See [`ConcurrentDag::try_consume_bridge_lock`] for the in-process atomic
    /// claim that pairs with this durable record (audit rang 3, B3).
    async fn is_bridge_lock_consumed(&self, _lock_block_id: &str) -> Result<bool> {
        Ok(false)
    }

    /// Durable anti-replay check for a **custodial mint** (protocole 2.8).
    ///
    /// A `CustodialMint` creates fresh units of a custom asset authorized by the
    /// `mint_authority` signature; each `(asset_id, mint_nonce)` — encoded by
    /// [`pms_types_payload::custodial_mint_consumed_key`] as `consumed_key` — must
    /// be minted **at most once**, else a replayed signed payload re-mints out of
    /// nothing (inflation). `RocksStore` reads the on-disk `custodial_mint_consumed`
    /// column family (written in the same atomic batch as the mint block), the
    /// single source of truth across restarts. The default returns `Ok(false)` so
    /// mocks stay simple — backends that cannot track consumed nonces must never
    /// be trusted for custodial-mint flows.
    ///
    /// See [`ConcurrentDag::try_consume_custodial_mint`] for the in-process atomic
    /// claim that pairs with this durable record.
    async fn is_custodial_mint_consumed(&self, _consumed_key: &str) -> Result<bool> {
        Ok(false)
    }

    /// Paginated reverse-chronological scan of block IDs involving a specific
    /// address.  Returns `(block_ids, next_cursor)`.
    /// Default no-op returns empty results (used by non-RocksDB backends).
    async fn recent_ids_by_address(
        &self,
        _addr: &str,
        _after_ts: Option<i64>,
        _after_id: Option<String>,
        _limit: usize,
    ) -> Result<(Vec<String>, Option<(i64, String, bool)>)> {
        Ok((vec![], None))
    }

    /// Like `recent_ids_by_address` but filtered by one or more activity
    /// categories (see `ActivityCategory`).  When a single category is given
    /// it's a simple prefix scan; multiple categories trigger a k-way merge.
    /// Default no-op returns empty results (used by non-RocksDB backends).
    async fn recent_ids_by_address_and_categories(
        &self,
        _addr: &str,
        _categories: &[u8],
        _after_ts: Option<i64>,
        _after_id: Option<String>,
        _limit: usize,
    ) -> Result<(Vec<String>, Option<(i64, String, bool)>)> {
        Ok((vec![], None))
    }
}
