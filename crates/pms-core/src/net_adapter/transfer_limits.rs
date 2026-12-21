//! Limites de transfert dans `persist_block` (0.35.0 A6) : le pont entre le
//! pipeline de persistance et la règle de [`crate::transfer_limits`].

use std::collections::HashSet;
use std::sync::Arc;

use pms_config::RuntimeConfig;
use pms_storage::UtxoDelta;
use pms_types::{OutputId, TxOutput};
use pms_types::{PayloadEnvelope, PlainPayload};

use super::INPUT_UNAVAILABLE_REJECTION;
use crate::CoreAdapter;
use crate::transfer_limits::{
    LimitPlan, Outflows, TRANSFER_LIMIT_STATE_UNAVAILABLE, is_transfer, outflows,
};
use crate::validations::ownership::address_identity;

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Applique les limites de transfert au bloc dont le delta UTXO est
    /// `delta`. Appelée pour TOUT bloc qui déplace des UTXOs, avant toute
    /// consommation irréversible (claims d'inputs, anti-rejeu bridge et
    /// custodial) : un refus ne laisse rien à défaire.
    ///
    /// Prend d'abord le verrou du jour en lecture, PUIS lit la config : un
    /// `ChainDay` ou l'instantané d'activation du délai voit ce bloc soit
    /// entièrement avant, soit entièrement après lui. Le plan renvoyé tient ce
    /// verrou ; l'appelant le relâche après l'`apply_diff` du bloc. `Err` : raison
    /// du rejet (préfixée [`crate::transfer_limits::TRANSFER_LIMIT_REJECTION`]
    /// pour une limite atteinte, [`TRANSFER_LIMIT_STATE_UNAVAILABLE`] pour un
    /// état illisible).
    ///
    /// Les UTXOs dépensés sont encore dans le set, ce qui donne leurs
    /// propriétaires — y compris pour un payload chiffré, dont seul le delta est
    /// connu.
    pub(super) async fn check_transfer_limits(
        &self,
        payload: &Option<PayloadEnvelope>,
        delta_is_external: bool,
        delta: &UtxoDelta,
        policy: &crate::ValidatePolicy,
    ) -> Result<LimitPlan, String> {
        let subject = match payload {
            Some(PayloadEnvelope::Plain(p)) => is_transfer(p),
            // Un payload chiffré n'apporte son delta que s'il déplace des UTXOs
            // (handlers de transfert chiffré).
            Some(PayloadEnvelope::Encrypted(_)) => delta_is_external,
            None => false,
        };
        let day = self.transfer_limits.share_day().await;
        let cfg = match self.store.get_runtime_config() {
            Ok(c) => c,
            // Fail-closed : sans config, on ne peut pas prouver qu'aucune limite
            // ne s'applique.
            Err(e) if subject => {
                return Err(format!("{TRANSFER_LIMIT_STATE_UNAVAILABLE} runtime config: {e}"));
            }
            Err(_) => return Ok(LimitPlan::guard_only(day)),
        };
        let limits = &cfg.transfer_limits;
        let cooldown = limits.cooldown_days() > 0;
        if !limits.is_active() || (!subject && (!cooldown || delta.create.is_empty())) {
            return Ok(LimitPlan::guard_only(day));
        }

        let mut spent = Vec::with_capacity(delta.spend.len());
        for (txid, index) in &delta.spend {
            let op = OutputId {
                txid: txid.clone(),
                index: *index,
            };
            match self.utxos.get(&op).await {
                Some(o) => spent.push(o),
                // Input inconnu : déjà dépensé par un bloc concurrent, ou jamais
                // existé. Ce n'est pas une limite (pas de préfixe, donc pas de
                // code 5040) ; la validation l'a déjà refusé pour un payload clair.
                None if subject => {
                    return Err(format!("{INPUT_UNAVAILABLE_REJECTION} {txid}:{index}"));
                }
                None => {}
            }
        }

        let exempt = self.transfer_exempt_set(&cfg, policy);
        // Mémoïsé par bloc : une identité y est vue comme émetteur ET comme
        // destinataire, et le registre d'accepteurs est une lecture RocksDB.
        // Un accepteur illisible n'est pas exempté (plus strict).
        // (`Mutex` et non `RefCell` : le future doit rester `Send` ; jamais tenu
        // à travers un `await`.)
        let acceptors = parking_lot::Mutex::new(std::collections::HashMap::<String, bool>::new());
        let is_exempt = |id: &str| {
            exempt.contains(id)
                || *acceptors
                    .lock()
                    .entry(id.to_string())
                    .or_insert_with(|| self.store.is_acceptor(id).unwrap_or(false))
        };
        let ident = address_identity;

        let flows = if subject {
            match payload {
                // Le BridgeLock ne crée rien sur ce ledger : sa sortie est le
                // destinataire déclaré sur le ledger de destination.
                Some(PayloadEnvelope::Plain(PlainPayload::BridgeLock {
                    amount,
                    asset_id,
                    dest_address,
                    ..
                })) => {
                    let dest = TxOutput::new(dest_address.clone(), amount.clone(), asset_id.clone());
                    outflows(&spent, [&dest], ident, is_exempt)?
                }
                _ => outflows(&spent, delta.create.iter().map(|(_, _, o)| o), ident, is_exempt)?,
            }
        } else {
            Outflows::new()
        };

        let guards = self
            .transfer_limits
            .lock_ids(day, flows.keys().map(|(id, _)| id))
            .await;
        let store: &dyn pms_storage::TransferLimitStorage = self.store.as_ref();

        // Premiers crédits. Les émetteurs du bloc ne sont pas « neufs » : ils
        // dépensent. Toute identité sans trace qui reçoit est neuve — les
        // porteurs existants ont été notés par l'instantané d'activation.
        let mut credits = Vec::new();
        if cooldown {
            let senders: HashSet<String> = spent.iter().map(|o| ident(&o.address)).collect();
            let mut seen = HashSet::new();
            for (_, _, o) in &delta.create {
                let id = ident(&o.address);
                if senders.contains(&id) || is_exempt(&id) || !seen.insert(id.clone()) {
                    continue;
                }
                if self.transfer_limits.is_new(&id, store)? {
                    credits.push(id);
                }
            }
        }

        self.transfer_limits.admit(limits, &flows, credits, guards, store)
    }

    /// Instantané d'activation du délai d'adresse neuve (0.35.0 A6) : quand une
    /// mise à jour de config fait passer le délai de 0 à `n > 0`, chaque
    /// identité qui détient un solde à cet instant est notée ancienne (jour 0).
    /// Sans cela, un tiers pourrait « réveiller » le délai d'un ancien porteur
    /// en lui envoyant une poussière.
    ///
    /// Sous le verrou du jour en ÉCRITURE : chaque bloc à delta est entièrement
    /// avant ou après. Les porteurs viennent des caches de solde (complets).
    /// Renvoie les entrées à écrire dans le `WriteBatch` du bloc de config.
    pub(super) async fn note_transfer_limits_change(
        &self,
        cooldown_before: u32,
        after: &RuntimeConfig,
    ) -> Vec<(String, u64)> {
        if cooldown_before > 0 || after.transfer_limits.cooldown_days() == 0 {
            return Vec::new();
        }
        let _day = self.transfer_limits.lock_day().await;
        let holders: HashSet<String> = self
            .utxos
            .holder_addresses()
            .iter()
            .map(|a| address_identity(a))
            .collect();
        let n = holders.len();
        let writes = self.transfer_limits.mark_established(holders, self.store.as_ref());
        tracing::info!(
            target = "pms_limits",
            holders = n,
            recorded = writes.len(),
            "new-address cooldown activated: current holders recorded as established"
        );
        writes
    }

    /// Identités hors du régime de limites : liste gouvernée, adresses de frais
    /// du protocole, clé Coordinator courante. Calculées une fois par version
    /// de config (les accepteurs sont lus à part, dans leur registre).
    fn transfer_exempt_set(
        &self,
        cfg: &RuntimeConfig,
        policy: &crate::ValidatePolicy,
    ) -> Arc<HashSet<String>> {
        let key = format!(
            "{}|{}|{}",
            cfg.updated_at_block,
            cfg.updated_at_timestamp,
            policy.coordinator_public_key.as_deref().unwrap_or("")
        );
        self.transfer_limits.exempt_set(&key, || {
            cfg.transfer_limits
                .exempt
                .iter()
                .chain(policy.allowed_fee_addresses.iter())
                .chain(policy.coordinator_public_key.iter())
                .map(|a| address_identity(a))
                .collect()
        })
    }
}
