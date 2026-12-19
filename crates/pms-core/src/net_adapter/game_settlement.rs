//! Règlement des gains de jeu au consensus (0.36.0 B1) — `PlainPayload::GameSettle`.
//!
//! Le moteur ne connaît aucune règle de jeu : un jeu est une clé de service
//! autorisée, par une [`pms_config::GamePolicy`] gouvernée, à créer un actif
//! custom par lots signés sous des bornes (cf. `docs/GAME_SETTLEMENT.md`).
//!
//! Deux temps, comme le mint custodial :
//! 1. [`CoreAdapter::admit_game_settle`] (validation) : interrupteur, politique,
//!    clé, jour du DAG et forme des paiements (contrôles bon marché), puis
//!    signature, gel, anti-rejeu durable, puis — sous le verrou d'émission de
//!    l'actif (`asset_supply`, partagé avec le mint custodial), tenu jusqu'à
//!    `apply_diff` — budget du jour, plafond par identité, `max_supply` ;
//! 2. [`CoreAdapter::commit_game_settle`] (commit-point) : claim atomique du lot
//!    en RAM, totaux du jour mis à jour en RAM, mutations pour le `WriteBatch`.
//!
//! **Autorité RAM.** Les totaux du jour sont lus en RAM d'abord, puis dans
//! RocksDB : l'écriture du bloc est asynchrone (file de persistance), donc le
//! store peut être en retard sur la RAM ; la RAM d'un nœud qui redémarre est
//! vide et le store fait foi. Un `ChainDay` purge les jours révolus des deux —
//! y compris les lots réglés en RAM : un lot n'est admis que le jour qu'il
//! déclare, et le store garde l'anti-rejeu permanent.

use std::collections::{BTreeMap, HashMap};

use pms_config::{Feature, RuntimeConfig};
use pms_storage::GameSettlementWrites;
use pms_types::{SpendCondition, TxOutput};
use rust_decimal::Decimal;

use crate::CoreAdapter;
use crate::validations::ownership::address_identity;

/// Préfixe commun des raisons de rejet d'un `GameSettle`.
pub const GAME_SETTLE_REJECTION: &str = "game settle:";
/// Raison (préfixe) d'un lot refusé pour budget du jour épuisé.
pub const GAME_BUDGET_EXHAUSTED: &str = "game settle: daily budget exhausted";
/// Raison (préfixe) d'un lot refusé pour plafond d'une identité atteint.
pub const GAME_WALLET_CAP_REACHED: &str = "game settle: per-wallet daily cap reached";
/// Raison (préfixe) d'un lot déjà réglé.
pub const GAME_BATCH_REPLAY: &str = "game settle: batch already settled";
/// Raison d'un lot refusé parce que l'interrupteur `game_settlement` est éteint.
pub const GAME_SWITCH_OFF: &str = "game settle: the game_settlement switch is off";
/// Raison d'un lot refusé par le kill-switch d'émission (`mint_enabled = false`).
pub const GAME_MINT_DISABLED: &str = "game settle: mint_enabled=false (kill-switch)";
/// Raison d'un lot signé par une clé non enregistrée pour l'actif.
pub const GAME_KEY_UNREGISTERED: &str = "game settle: service key not registered for this asset";
/// Raison d'un lot dont la signature du service ne vérifie pas.
pub const GAME_BAD_SIGNATURE: &str = "game settle: invalid service signature";

/// Totaux du jour et lots réglés tenus en RAM (cf. la doc du module).
#[derive(Default)]
struct Totals {
    emitted: HashMap<(u64, String), Decimal>,
    received: HashMap<(u64, String, String), Decimal>,
    /// Clé du lot → jour du lot.
    batches: HashMap<Vec<u8>, u64>,
}

/// État RAM du règlement de jeu d'un ledger.
#[derive(Default)]
pub struct GameSettlementState {
    totals: parking_lot::Mutex<Totals>,
}

impl GameSettlementState {
    /// Nouveau jour du DAG : oublie les totaux et les lots des jours
    /// antérieurs (un lot d'un jour passé est refusé par le contrôle du jour ;
    /// le store garde l'anti-rejeu permanent).
    pub fn advance_day(&self, day: u64) {
        let mut t = self.totals.lock();
        t.emitted.retain(|(d, _), _| *d >= day);
        t.received.retain(|(d, _, _), _| *d >= day);
        t.batches.retain(|_, d| *d >= day);
    }
}

/// Lot admis par la validation, à appliquer au commit-point.
pub struct GameSettlePlan {
    /// Verrou d'émission de l'actif, tenu jusqu'à `apply_diff`.
    guard: tokio::sync::OwnedMutexGuard<()>,
    batch_key: Vec<u8>,
    day: u64,
    asset_id: String,
    emitted_after: Decimal,
    received_after: Vec<(String, Decimal)>,
}

/// Champs d'un `PlainPayload::GameSettle`.
pub struct GameSettleInput<'a> {
    /// Actif créé.
    pub asset_id: &'a str,
    /// Identifiant du lot.
    pub batch_id: &'a str,
    /// Jour du DAG déclaré.
    pub day: u64,
    /// Paiements.
    pub outputs: &'a [TxOutput],
    /// Clé de service signataire.
    pub service_pubkey_hex: &'a str,
    /// Signature de service.
    pub service_signature_b64: &'a str,
}

/// Raison de rejet préfixée [`GAME_SETTLE_REJECTION`].
fn rej(msg: impl std::fmt::Display) -> String {
    format!("{GAME_SETTLE_REJECTION} {msg}")
}

fn reject<T>(msg: impl std::fmt::Display) -> Result<T, String> {
    Err(rej(msg))
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Valide un lot de gains (cf. la doc du module). `Err` : raison du rejet,
    /// préfixée [`GAME_SETTLE_REJECTION`]. Le verrou d'émission de l'actif est
    /// pris en dernier et rendu dans le plan. Le gel des destinataires n'est lu
    /// qu'après la signature : un appelant sans la clé du service ne peut pas
    /// sonder le gel d'une adresse.
    pub(super) async fn admit_game_settle(
        &self,
        g: GameSettleInput<'_>,
        cfg: Option<&RuntimeConfig>,
        now_ms: u64,
    ) -> Result<GameSettlePlan, String> {
        let Some(cfg) = cfg else {
            return reject("runtime config unavailable");
        };
        if !cfg.features.get(Feature::GameSettlement) {
            return Err(GAME_SWITCH_OFF.to_string());
        }
        if !cfg.mint_enabled {
            return Err(GAME_MINT_DISABLED.to_string());
        }
        let asset_id = g.asset_id;
        let Some(policy) = cfg.game_settlement.get(asset_id) else {
            return reject(format!("no game policy for asset {asset_id}"));
        };
        if g.batch_id.is_empty() || g.batch_id.chars().count() > pms_config::MAX_GAME_BATCH_ID_LEN {
            return reject("batch_id must be 1..=64 characters");
        }
        if !policy.has_service_key(g.service_pubkey_hex) {
            return Err(GAME_KEY_UNREGISTERED.to_string());
        }
        let current_day = self.transfer_limits.chain_day();
        if current_day == 0 {
            return reject("no DAG day yet (ChainDay)");
        }
        if g.day != current_day {
            return reject(format!("day {} is not the current DAG day {current_day}", g.day));
        }

        let cap = policy.max_outputs_per_batch as usize;
        if g.outputs.is_empty() || g.outputs.len() > cap {
            return reject(format!("{} payouts, the batch cap is 1..={cap}", g.outputs.len()));
        }
        let per_output = policy.max_per_output();
        let mut total = Decimal::ZERO;
        let mut by_identity: BTreeMap<String, Decimal> = BTreeMap::new();
        for out in g.outputs {
            if out.asset_id.as_deref() != Some(asset_id) {
                return reject("every payout must be in the batch asset");
            }
            if out.locked_until.is_some()
                || !matches!(out.spend_condition, None | Some(SpendCondition::PubKey))
            {
                return reject("payouts must be plain, unlocked outputs");
            }
            let amount = crate::validations::amount::amount_parse_pos_dec(&out.amount).map_err(rej)?;
            if amount > per_output {
                return reject(format!("payout {amount} above the per-payout cap {per_output}"));
            }
            total = total
                .checked_add(amount)
                .ok_or_else(|| rej("amount overflow"))?;
            let entry = by_identity.entry(address_identity(&out.address)).or_default();
            *entry = entry
                .checked_add(amount)
                .ok_or_else(|| rej("amount overflow"))?;
        }
        let ledger_id = self
            .ledger_id
            .get()
            .map(String::as_str)
            .unwrap_or(pms_config::MAIN_LEDGER_ID);
        let msg = pms_types::game_settle_signing_message(
            &self.wire_meta.network_id,
            ledger_id,
            asset_id,
            g.batch_id,
            g.day,
            g.outputs,
        );
        if crate::validations::signature::verify_detached_signature(
            msg.as_bytes(),
            g.service_pubkey_hex,
            g.service_signature_b64,
        )
        .is_err()
        {
            return Err(GAME_BAD_SIGNATURE.to_string());
        }

        for out in g.outputs {
            match self.store.is_frozen(&out.address) {
                Ok(false) => {}
                Ok(true) => return reject(format!("recipient address is frozen: {}", out.address)),
                Err(e) => return reject(format!("compliance check failed (fail-closed): {e}")),
            }
        }
        let meta = match self.resolve_asset_metadata_strict(asset_id) {
            Ok(Some(m)) => m,
            Ok(None) => return reject(format!("unknown asset {asset_id}")),
            Err(e) => return reject(e),
        };

        let batch_key = pms_storage::batch_key(g.service_pubkey_hex, g.batch_id);
        match self.store.settled_batch(g.service_pubkey_hex, g.batch_id) {
            Ok(None) => {}
            Ok(Some(block)) => return Err(format!("{GAME_BATCH_REPLAY} (block {block})")),
            Err(e) => return reject(format!("settled batch lookup failed: {e}")),
        }
        if self.game_settlement.totals.lock().batches.contains_key(&batch_key) {
            return Err(GAME_BATCH_REPLAY.to_string());
        }

        // `max_supply` : montants créés, fonction pure des paiements (hors verrou).
        let minted = crate::validations::mint::minted_amounts_by_custom_asset(g.outputs).map_err(rej)?;

        // ── Sous le verrou d'émission de l'actif, jusqu'à `apply_diff` ──
        let guard = self.lock_asset_supply(asset_id).await;

        // Rejeu revérifié SOUS le verrou : une copie du même lot a pu être
        // admise et réclamée pendant l'attente du verrou. Sans ce contrôle, la
        // copie lirait un total du jour qui inclut le lot lui-même et serait
        // refusée pour budget ou plafond (5041/5042) au lieu de rejeu (3050) —
        // un service qui relâche ses gains sur 5041 les paierait deux fois
        // (0.36.0 B1d, revue de sécurité d'edenite-pms).
        if self.game_settlement.totals.lock().batches.contains_key(&batch_key) {
            return Err(GAME_BATCH_REPLAY.to_string());
        }

        let day = g.day;
        let emitted = self.game_emitted(day, asset_id)?;
        let budget = policy.daily_budget();
        let emitted_after = emitted
            .checked_add(total)
            .ok_or_else(|| rej("amount overflow"))?;
        if emitted_after > budget {
            return Err(format!(
                "{GAME_BUDGET_EXHAUSTED} (requested={total}, remaining={})",
                (budget - emitted).max(Decimal::ZERO)
            ));
        }
        let wallet_cap = policy.max_per_wallet_per_day();
        let mut received_after = Vec::with_capacity(by_identity.len());
        for (identity, amount) in by_identity {
            let after = self
                .game_received(day, asset_id, &identity)?
                .checked_add(amount)
                .ok_or_else(|| rej("amount overflow"))?;
            if after > wallet_cap {
                return Err(GAME_WALLET_CAP_REACHED.to_string());
            }
            received_after.push((identity, after));
        }

        // `max_supply` / collatéral de l'actif, comme un mint de cet actif.
        self.check_asset_supply_cap(asset_id, meta, g.outputs, &minted, now_ms)
            .await
            .map_err(rej)?;

        Ok(GameSettlePlan {
            guard,
            batch_key,
            day,
            asset_id: asset_id.to_string(),
            emitted_after,
            received_after,
        })
    }

    /// Commit-point d'un lot admis : claim atomique du lot (un lot concurrent
    /// identique perd ici), totaux du jour en RAM. Rend les mutations du
    /// `WriteBatch` et le verrou d'émission de l'actif, à tenir jusqu'à
    /// `apply_diff`. `Err` : rejeu détecté au claim (le verrou est relâché).
    pub(super) fn commit_game_settle(
        &self,
        plan: GameSettlePlan,
        block_id: &str,
    ) -> Result<(GameSettlementWrites, tokio::sync::OwnedMutexGuard<()>), String> {
        let GameSettlePlan { guard, batch_key, day, asset_id, emitted_after, received_after } = plan;
        let mut t = self.game_settlement.totals.lock();
        if t.batches.contains_key(&batch_key) {
            return Err(GAME_BATCH_REPLAY.to_string());
        }
        t.batches.insert(batch_key.clone(), day);
        t.emitted.insert((day, asset_id.clone()), emitted_after);
        for (identity, after) in &received_after {
            t.received.insert((day, asset_id.clone(), identity.clone()), *after);
        }
        drop(t);
        let writes = GameSettlementWrites {
            batch_key,
            block_id: block_id.to_string(),
            day,
            asset_id,
            emitted: emitted_after,
            received: received_after,
        };
        Ok((writes, guard))
    }

    /// Total créé pour `asset_id` au jour `day` (RAM, sinon RocksDB).
    pub fn game_emitted(&self, day: u64, asset_id: &str) -> Result<Decimal, String> {
        if let Some(v) = self
            .game_settlement
            .totals
            .lock()
            .emitted
            .get(&(day, asset_id.to_string()))
        {
            return Ok(*v);
        }
        self.store
            .emitted_on(day, asset_id)
            .map_err(|e| rej(format!("day total unavailable: {e}")))
    }

    fn game_received(&self, day: u64, asset_id: &str, identity: &str) -> Result<Decimal, String> {
        if let Some(v) = self.game_settlement.totals.lock().received.get(&(
            day,
            asset_id.to_string(),
            identity.to_string(),
        )) {
            return Ok(*v);
        }
        self.store
            .received_on(day, asset_id, identity)
            .map_err(|e| rej(format!("wallet total unavailable: {e}")))
    }
}
