use anyhow::{Result, bail};
use pms_ledger::{LedgerInstance, LedgerManager};
use pms_storage::PutResult;
use pms_types_payload::{AuthorityAuthorization, PayloadEnvelope, PlainPayload};
use pms_types_transaction::{SpendCondition, TxInput, TxOutput};
use pms_utils::{check_pow_leading_zero_bits, compute_block_id};
use pms_wallet::utils::signing_wire::canonical_wireblock_message;
use pms_wire::WireBlock;
use rust_decimal::Decimal;
use std::str::FromStr;
use std::sync::Arc;

use crate::auth::BridgeAuth;
use crate::store::BridgeStore;
use crate::types::{
    BridgeDisableRequest, BridgeEnableRequest, BridgeLink, BridgeTransferRequest,
    BridgeTransferResponse,
};

/// Orchestre les opérations de pont cross-ledger.
pub struct BridgeEngine {
    pub ledger_mgr: Arc<LedgerManager>,
    pub bridge_store: BridgeStore,
    pub node_wallet: Arc<pms_wallet::NodeIdentity>,
}

impl BridgeEngine {
    pub fn new(
        ledger_mgr: Arc<LedgerManager>,
        bridge_store: BridgeStore,
        node_wallet: Arc<pms_wallet::NodeIdentity>,
    ) -> Self {
        Self {
            ledger_mgr,
            bridge_store,
            node_wallet,
        }
    }

    /// Active un pont entre deux ledgers.
    pub fn enable_bridge(
        &self,
        req: &BridgeEnableRequest,
        is_admin: bool,
        signer_pubkey: Option<&str>,
    ) -> Result<BridgeLink> {
        let inst_a = self
            .ledger_mgr
            .get(&req.ledger_a)
            .ok_or_else(|| anyhow::anyhow!("ledger '{}' not found", req.ledger_a))?;
        let inst_b = self
            .ledger_mgr
            .get(&req.ledger_b)
            .ok_or_else(|| anyhow::anyhow!("ledger '{}' not found", req.ledger_b))?;

        if !BridgeAuth::can_enable(&inst_a.def, &inst_b.def, is_admin, signer_pubkey) {
            bail!("unauthorized: insufficient permissions to enable bridge");
        }

        if let Some(existing) = self
            .bridge_store
            .get_bridge_link(&req.ledger_a, &req.ledger_b)?
            && existing.enabled
        {
            bail!(
                "bridge already enabled between '{}' and '{}'",
                req.ledger_a,
                req.ledger_b
            );
        }

        let now = now_ms();
        let (a, b) = if req.ledger_a <= req.ledger_b {
            (req.ledger_a.clone(), req.ledger_b.clone())
        } else {
            (req.ledger_b.clone(), req.ledger_a.clone())
        };

        let link = BridgeLink {
            ledger_a: a,
            ledger_b: b,
            direction: req.direction.clone(),
            enabled: true,
            created_at: now,
            disabled_at: None,
            authorized_by: signer_pubkey
                .map(|s| vec![s.to_string()])
                .unwrap_or_default(),
        };

        self.bridge_store.set_bridge_link(&link)?;

        tracing::info!(
            ledger_a = %link.ledger_a,
            ledger_b = %link.ledger_b,
            direction = ?link.direction,
            "Bridge enabled"
        );

        Ok(link)
    }

    /// Désactive un pont entre deux ledgers.
    pub fn disable_bridge(
        &self,
        req: &BridgeDisableRequest,
        is_admin: bool,
        signer_pubkey: Option<&str>,
    ) -> Result<BridgeLink> {
        let inst_a = self
            .ledger_mgr
            .get(&req.ledger_a)
            .ok_or_else(|| anyhow::anyhow!("ledger '{}' not found", req.ledger_a))?;
        let inst_b = self
            .ledger_mgr
            .get(&req.ledger_b)
            .ok_or_else(|| anyhow::anyhow!("ledger '{}' not found", req.ledger_b))?;

        if !BridgeAuth::can_disable(&inst_a.def, &inst_b.def, is_admin, signer_pubkey) {
            bail!("unauthorized: insufficient permissions to disable bridge");
        }

        self.bridge_store
            .disable_bridge_link(&req.ledger_a, &req.ledger_b)?;

        let link = self
            .bridge_store
            .get_bridge_link(&req.ledger_a, &req.ledger_b)?
            .ok_or_else(|| anyhow::anyhow!(
                "bridge link between '{}' and '{}' disappeared after disable (concurrent deletion?)",
                req.ledger_a, req.ledger_b
            ))?;

        tracing::info!(
            ledger_a = %link.ledger_a,
            ledger_b = %link.ledger_b,
            "Bridge disabled"
        );

        Ok(link)
    }

    /// Liste tous les ponts.
    pub fn list_bridges(&self) -> Result<Vec<BridgeLink>> {
        self.bridge_store.list_bridge_links()
    }

    /// Statut d'un transfert bridge (par lock_block_id).
    pub fn transfer_status(&self, lock_block_id: &str) -> Result<Option<String>> {
        self.bridge_store.get_bridge_mint_for_lock(lock_block_id)
    }

    /// Exécute un transfert cross-ledger : un `BridgeLock` sur la source, puis
    /// le `BridgeMint` correspondant sur la destination.
    ///
    /// - La sélection de coins prend les UTXOs LIBRES de `req.from_address`
    ///   dans l'actif du transfert (ni time-lock en cours, ni condition de
    ///   dépense autre que la clé du propriétaire : le bridge ne doit pas les
    ///   rendre libres), les plus gros d'abord, jusqu'à `amount + fee` ;
    ///   l'excédent revient à l'émetteur comme rendu de monnaie (`change` du
    ///   `BridgeLock`). `fee` est brûlé dans le lock : PMS natif seulement (un
    ///   lock ne dépense qu'un actif), `0` pour un token.
    /// - Si le `BridgeMint` est refusé, le lock reste persisté : le résultat est
    ///   [`TransferOutcome::MintPending`], et [`Self::retry_mint`] livre le mint
    ///   plus tard, une fois au plus (anti-rejeu de la destination). Les fonds
    ///   ne sont jamais perdus.
    ///
    /// **`authorized` est OBLIGATOIRE** : le `BridgeLock` consomme les fonds de
    /// `from_address` sans `unlocks` (le bloc n'est signé que par le
    /// coordinateur), donc l'engine ne peut pas vérifier lui-même la propriété
    /// des fonds — c'est à l'APPELANT de prouver l'autorisation AVANT d'appeler :
    /// soit une autorité opérateur (admin/coordinateur, seize-like), soit une
    /// **preuve de contrôle de `from_address`** (signature de son propriétaire —
    /// cf. `bridge_transfer_signing_message` côté serveur). Sans ça, exposer le
    /// bridge hors-admin laisserait un tiers (ex: owner d'un ledger) drainer
    /// n'importe quel utilisateur. Ce garde fail-closed refuse tout appel non
    /// autorisé. Revue sécurité v0.30.1.
    pub async fn execute_transfer(
        &self,
        req: &BridgeTransferRequest,
        authorized: bool,
        fee: Decimal,
    ) -> Result<TransferOutcome> {
        if !authorized {
            bail!(
                "bridge transfer not authorized: caller must be admin OR prove control of from_address '{}'",
                req.from_address
            );
        }
        if fee < Decimal::ZERO || (fee > Decimal::ZERO && req.asset_id.is_some()) {
            bail!("bridge fee must be zero or positive, and native PMS only");
        }
        if !self
            .bridge_store
            .is_bridge_enabled(&req.from_ledger, &req.to_ledger)?
        {
            bail!(
                "no active bridge from '{}' to '{}'",
                req.from_ledger,
                req.to_ledger
            );
        }
        let source = self
            .ledger_mgr
            .get(&req.from_ledger)
            .ok_or_else(|| anyhow::anyhow!("source ledger '{}' not found", req.from_ledger))?;
        let dest = self
            .ledger_mgr
            .get(&req.to_ledger)
            .ok_or_else(|| anyhow::anyhow!("dest ledger '{}' not found", req.to_ledger))?;

        let amount_dec = Decimal::from_str(&req.amount)
            .map_err(|e| anyhow::anyhow!("invalid amount '{}': {}", req.amount, e))?;
        if amount_dec <= Decimal::ZERO {
            bail!("amount must be positive");
        }
        let needed = amount_dec
            .checked_add(fee)
            .ok_or_else(|| anyhow::anyhow!("amount + fee overflows"))?;

        // Coin selection : UTXOs libres, les plus gros d'abord.
        let now = now_ms().max(0) as u64;
        let mut free: Vec<_> = source
            .adapter
            .utxos_by_address(&req.from_address)
            .await
            .into_iter()
            .filter(|(_, o)| o.asset_id == req.asset_id)
            .filter(|(_, o)| o.locked_until.is_none_or(|until| until <= now))
            .filter(|(_, o)| matches!(o.spend_condition, None | Some(SpendCondition::PubKey)))
            .filter_map(|(id, o)| Decimal::from_str(&o.amount).ok().map(|amt| (id, amt)))
            .collect();
        if free.is_empty() {
            bail!(
                "no spendable UTXOs for address '{}' on ledger '{}'",
                req.from_address,
                req.from_ledger
            );
        }
        free.sort_by(|a, b| b.1.cmp(&a.1));
        let mut inputs = Vec::new();
        let mut selected_sum = Decimal::ZERO;
        for (out_id, amt) in free {
            if selected_sum >= needed {
                break;
            }
            selected_sum += amt;
            inputs.push(TxInput { out: out_id });
        }
        if selected_sum < needed {
            bail!(
                "insufficient balance: need {needed} (amount {} + fee {fee}), have {selected_sum} on ledger '{}'",
                req.amount,
                req.from_ledger
            );
        }
        let rest = selected_sum - needed;
        let change = if rest > Decimal::ZERO {
            vec![TxOutput::new(
                req.from_address.clone(),
                rest.normalize().to_string(),
                req.asset_id.clone(),
            )]
        } else {
            vec![]
        };

        let locked = LockedTransfer {
            amount: req.amount.clone(),
            asset_id: req.asset_id.clone(),
            dest_ledger_id: req.to_ledger.clone(),
            dest_address: req.to_address.clone(),
        };
        let lock_payload = PayloadEnvelope::Plain(PlainPayload::BridgeLock {
            inputs,
            amount: locked.amount.clone(),
            asset_id: locked.asset_id.clone(),
            dest_ledger_id: locked.dest_ledger_id.clone(),
            dest_address: locked.dest_address.clone(),
            change,
        });
        let lock_wb = self.build_and_sign_block(&source.adapter, lock_payload).await?;
        let lock_block_id = lock_wb.id.clone();
        match source.adapter.persist_block(&lock_wb).await? {
            PutResult::Inserted => {}
            PutResult::AlreadyExists => bail!("BridgeLock block already exists (race condition)"),
            PutResult::Rejected(r) => bail!("BridgeLock rejected: {}", r),
        }
        tracing::info!(
            lock_block_id = %lock_block_id,
            from = %req.from_ledger,
            to = %req.to_ledger,
            amount = %req.amount,
            %fee,
            "BridgeLock persisted"
        );

        // L'anti-rejeu AUTORITATIF est au persist du BridgeMint (claim
        // atomique RAM + CF `bridge_consumed` de la destination), comme la
        // réconciliation montant/asset/destinataire avec le lock.
        match self
            .mint_for_lock(&req.from_ledger, &lock_block_id, &locked, &dest, None)
            .await
        {
            Ok(mint_block_id) => Ok(TransferOutcome::Minted(locked.response(
                &req.from_ledger,
                lock_block_id,
                mint_block_id,
                fee,
            ))),
            Err(e) => {
                let reason = e.describe();
                tracing::error!(
                    target = "pms_bridge",
                    lock_block_id = %lock_block_id,
                    "BridgeMint failed after the lock was persisted (funds locked, mint pending): {reason}"
                );
                Ok(TransferOutcome::MintPending {
                    lock_block_id,
                    reason,
                    refused: e.into_refused(),
                })
            }
        }
    }

    /// Livre le `BridgeMint` d'un `BridgeLock` déjà persisté sur
    /// `from_ledger` dont le mint a échoué ([`TransferOutcome::MintPending`]).
    /// Tout est relu dans le bloc du lock (destination, destinataire, montant,
    /// actif) : rien ne peut être livré ailleurs ni en plus. Le lien de bridge
    /// n'est pas re-vérifié : un transfert verrouillé est dû même si le lien a
    /// été désactivé depuis.
    ///
    /// `native_mint_allowed` : le kill-switch d'émission de la gouvernance ; un
    /// lock de PMS natif n'est pas livré quand il est coupé.
    ///
    /// `authorization` : les approbations de l'autorité froide du ledger de
    /// destination (0.37.0 B4e), exigées dès qu'un ensemble y est installé.
    pub async fn retry_mint(
        &self,
        from_ledger: &str,
        lock_block_id: &str,
        native_mint_allowed: bool,
        authorization: Option<AuthorityAuthorization>,
    ) -> Result<RetryOutcome> {
        let Some(lock) = self.read_lock(from_ledger, lock_block_id).await? else {
            return Ok(RetryOutcome::NotALock);
        };
        if lock.asset_id.is_none() && !native_mint_allowed {
            return Ok(RetryOutcome::NativeMintDisabled);
        }
        let dest = self
            .ledger_mgr
            .get(&lock.dest_ledger_id)
            .ok_or_else(|| anyhow::anyhow!("dest ledger '{}' not found", lock.dest_ledger_id))?;
        // Déjà livré ? Réponse explicite plutôt que le refus du mint en double.
        // Deux sources : le CF `bridge_consumed` de la destination (anti-rejeu
        // du persist) et l'index de statut (seul témoin d'un mint antérieur à
        // ce CF).
        if pms_storage::DagStorage::is_bridge_lock_consumed(dest.store.as_ref(), lock_block_id).await?
            || self.bridge_store.get_bridge_mint_for_lock(lock_block_id)?.is_some()
        {
            return Ok(RetryOutcome::AlreadyMinted);
        }
        Ok(match self
            .mint_for_lock(from_ledger, lock_block_id, &lock, &dest, authorization)
            .await
        {
            Ok(mint_block_id) => RetryOutcome::Minted(lock.response(
                from_ledger,
                lock_block_id.to_string(),
                mint_block_id,
                Decimal::ZERO,
            )),
            Err(e) => RetryOutcome::MintPending {
                reason: e.describe(),
                refused: e.into_refused(),
            },
        })
    }

    /// Le `BridgeMint` (sans approbations) que [`Self::retry_mint`] forgerait
    /// pour le lock `lock_block_id` de `from_ledger`, et son ledger de
    /// destination ; `None` si ce bloc n'est pas un `BridgeLock`. C'est le
    /// sujet que l'autorité froide de la destination approuve.
    pub async fn pending_mint(
        &self,
        from_ledger: &str,
        lock_block_id: &str,
    ) -> Result<Option<(String, PlainPayload)>> {
        Ok(self
            .read_lock(from_ledger, lock_block_id)
            .await?
            .map(|lock| {
                let payload = mint_payload(from_ledger, lock_block_id, &lock, None);
                (lock.dest_ledger_id, payload)
            }))
    }

    /// Le `BridgeLock` `lock_block_id` de `from_ledger`, relu dans son bloc ;
    /// `None` si le bloc n'existe pas ou n'est pas un `BridgeLock`.
    async fn read_lock(
        &self,
        from_ledger: &str,
        lock_block_id: &str,
    ) -> Result<Option<LockedTransfer>> {
        let source = self
            .ledger_mgr
            .get(from_ledger)
            .ok_or_else(|| anyhow::anyhow!("source ledger '{from_ledger}' not found"))?;
        let Some(wb) = source.adapter.get_block(lock_block_id).await? else {
            return Ok(None);
        };
        Ok(match wb
            .payload_json
            .as_deref()
            .map(serde_json::from_str::<PayloadEnvelope>)
            .transpose()?
        {
            Some(PayloadEnvelope::Plain(PlainPayload::BridgeLock {
                amount,
                asset_id,
                dest_ledger_id,
                dest_address,
                ..
            })) => Some(LockedTransfer {
                amount,
                asset_id,
                dest_ledger_id,
                dest_address,
            }),
            _ => None,
        })
    }

    /// Forge et persiste sur `dest` le `BridgeMint` du lock `lock_block_id`
    /// (de contenu `lock`), puis l'inscrit à l'index de statut. La destination
    /// réconcilie le mint avec le lock réel (montant, actif, destinataire) et
    /// refuse un second mint du même lock. Renvoie l'id du mint ; `Err` si le
    /// mint n'est PAS inscrit au DAG — avec le mint refusé quand c'est le
    /// consensus de la destination qui l'a refusé ([`RefusedMint`]).
    async fn mint_for_lock(
        &self,
        from_ledger: &str,
        lock_block_id: &str,
        lock: &LockedTransfer,
        dest: &LedgerInstance,
        authorization: Option<AuthorityAuthorization>,
    ) -> std::result::Result<String, MintFailure> {
        let payload = mint_payload(from_ledger, lock_block_id, lock, authorization);
        let mint_wb = self
            .build_and_sign_block(&dest.adapter, PayloadEnvelope::Plain(payload.clone()))
            .await?;
        let mint_block_id = mint_wb.id.clone();
        match dest.adapter.persist_block(&mint_wb).await? {
            PutResult::Inserted => {}
            PutResult::AlreadyExists => {
                return Err(anyhow::anyhow!("BridgeMint block already exists (race condition)").into());
            }
            PutResult::Rejected(reason) => {
                return Err(MintFailure::Refused(RefusedMint {
                    dest_ledger_id: lock.dest_ledger_id.clone(),
                    payload,
                    reason,
                }));
            }
        }
        tracing::info!(
            mint_block_id = %mint_block_id,
            lock_block_id = %lock_block_id,
            "BridgeMint persisted"
        );
        // Index de statut (NON autoritaire) : le mint est fait, un échec ici ne
        // doit pas le faire passer pour en attente.
        if let Err(e) = self.bridge_store.mark_bridge_lock_consumed(lock_block_id, &mint_block_id) {
            tracing::error!(
                target = "pms_bridge",
                lock_block_id = %lock_block_id,
                mint_block_id = %mint_block_id,
                "bridge status index not updated after the mint: {e:#}"
            );
        }
        Ok(mint_block_id)
    }

    /// Construit un WireBlock signé par le coordinator wallet, prêt à être persisté.
    ///
    /// Le `network_id` / `protocol_version` sont ceux qu'attend l'adapter du
    /// ledger visé ([`pms_interface::NetDagAdapter::wire_meta`]), pas ceux de
    /// la définition du ledger : un ledger créé avec son propre `network_id`
    /// valide ses blocs contre le `network_id` du nœud.
    async fn build_and_sign_block(
        &self,
        adapter: &Arc<dyn pms_interface::NetDagAdapter>,
        payload: PayloadEnvelope,
    ) -> Result<WireBlock> {
        let meta = adapter
            .wire_meta()
            .ok_or_else(|| anyhow::anyhow!("ledger adapter exposes no wire meta"))?;
        // Single-writer mode: 1 parent
        let mut parents = adapter.top_tips(1).await?;
        if parents.is_empty() {
            bail!("no tips available on ledger");
        }
        parents.truncate(1);

        let payload_opt = Some(payload);
        let mut block_id = compute_block_id(&parents, &payload_opt, 0);
        let mut nonce: u64 = 0;

        // PoW si requis
        let min_bits = adapter.min_pow_leading_zero_bits();
        if min_bits > 0 {
            while !check_pow_leading_zero_bits(&block_id, min_bits) {
                nonce += 1;
                block_id = compute_block_id(&parents, &payload_opt, nonce);
            }
        }

        let payload_json = payload_opt
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        let mut wb = WireBlock {
            id: block_id,
            parents,
            payload_json,
            nonce,
            network_id: meta.network_id,
            protocol_version: meta.protocol_version as u16,
            signer_pk_hex: self.node_wallet.encoded_public_key(),
            signature_hex: String::new(),
            metadata: None,
        };

        let msg = canonical_wireblock_message(&wb);
        wb.signature_hex = self.node_wallet.sign(&msg)?;

        Ok(wb)
    }
}

/// Le `BridgeMint` d'un lock : tout est relu dans le lock.
fn mint_payload(
    from_ledger: &str,
    lock_block_id: &str,
    lock: &LockedTransfer,
    authorization: Option<AuthorityAuthorization>,
) -> PlainPayload {
    PlainPayload::BridgeMint {
        outputs: vec![TxOutput::new(
            lock.dest_address.clone(),
            lock.amount.clone(),
            lock.asset_id.clone(),
        )],
        lock_block_id: lock_block_id.to_string(),
        source_ledger_id: from_ledger.to_string(),
        authorization,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Ce qu'un `BridgeLock` doit livrer sur sa destination.
struct LockedTransfer {
    amount: String,
    asset_id: Option<String>,
    dest_ledger_id: String,
    dest_address: String,
}

impl LockedTransfer {
    fn response(
        &self,
        from_ledger: &str,
        lock_block_id: String,
        mint_block_id: String,
        fee: Decimal,
    ) -> BridgeTransferResponse {
        BridgeTransferResponse {
            lock_block_id,
            mint_block_id,
            from_ledger: from_ledger.to_string(),
            to_ledger: self.dest_ledger_id.clone(),
            amount: self.amount.clone(),
            asset_id: self.asset_id.clone(),
            fee: fee.normalize().to_string(),
        }
    }
}

/// Issue d'un [`BridgeEngine::execute_transfer`] dont le lock a été persisté.
#[derive(Debug, Clone)]
pub enum TransferOutcome {
    /// Lock et mint inscrits.
    Minted(BridgeTransferResponse),
    /// Le lock est inscrit, son mint a été refusé : les fonds sont verrouillés,
    /// pas perdus ; [`BridgeEngine::retry_mint`] le livre.
    MintPending {
        /// Le lock persisté sur le ledger source.
        lock_block_id: String,
        /// Pourquoi le mint a été refusé (détail interne).
        reason: String,
        /// Le mint, si c'est le consensus de la destination qui l'a refusé.
        refused: Option<RefusedMint>,
    },
}

/// Un `BridgeMint` refusé par le consensus de sa destination (0.37.0 B4e) :
/// ce qui a été refusé, où et pourquoi — de quoi ouvrir une demande
/// d'approbation à l'autorité froide de la destination sans relire le lock.
#[derive(Debug, Clone)]
pub struct RefusedMint {
    /// Ledger de destination.
    pub dest_ledger_id: String,
    /// Le `BridgeMint` refusé.
    pub payload: PlainPayload,
    /// La raison du consensus.
    pub reason: String,
}

/// Échec de [`BridgeEngine::mint_for_lock`].
enum MintFailure {
    Refused(RefusedMint),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for MintFailure {
    fn from(e: anyhow::Error) -> Self {
        MintFailure::Other(e)
    }
}

impl MintFailure {
    fn describe(&self) -> String {
        match self {
            MintFailure::Refused(r) => format!("BridgeMint rejected: {}", r.reason),
            MintFailure::Other(e) => format!("{e:#}"),
        }
    }
    fn into_refused(self) -> Option<RefusedMint> {
        match self {
            MintFailure::Refused(r) => Some(r),
            MintFailure::Other(_) => None,
        }
    }
}

/// Issue d'un [`BridgeEngine::retry_mint`].
#[derive(Debug, Clone)]
pub enum RetryOutcome {
    /// Le mint vient d'être inscrit.
    Minted(BridgeTransferResponse),
    /// Ce lock a déjà été livré : rien n'est forgé.
    AlreadyMinted,
    /// Aucun `BridgeLock` de cet id sur ce ledger.
    NotALock,
    /// Lock de PMS natif alors que le kill-switch d'émission est coupé.
    NativeMintDisabled,
    /// Le mint est encore refusé (détail interne).
    MintPending {
        /// Pourquoi.
        reason: String,
        /// Le mint, si c'est le consensus de la destination qui l'a refusé.
        refused: Option<RefusedMint>,
    },
}
