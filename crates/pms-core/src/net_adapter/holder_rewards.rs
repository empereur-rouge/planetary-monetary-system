//! Politiques de récompense aux détenteurs au consensus (0.40.0 B3b).
//!
//! Deux voies écrivent le calendrier d'un actif
//! ([`pms_config::HolderRewardSchedule`]) :
//!
//! 1. **Actif custom** — `PlainPayload::HolderRewardPolicySet`, signé par le
//!    `creator` de l'actif ([`CoreAdapter::apply_holder_reward_policy_set`]).
//!    Exige l'interrupteur `holder_rewards` du ledger (donc pas `closed_loop`),
//!    un jour du DAG, la signature du `creator` à la version courante du
//!    calendrier, et le couloir du ledger.
//! 2. **PMS natif** — une mise à jour de config (`SetNativeHolderRewardPolicy`,
//!    ou l'entrée en `closed_loop` qui la retire) appliquée brute ou par enact
//!    ([`CoreAdapter::plan_native_holder_rewards`]). Ledger main seulement ;
//!    couloir du ledger et jour du DAG exigés.
//!
//! Dans les deux cas l'effet est au début de la période suivante
//! ([`pms_config::HolderRewardSchedule::with_change`]).
//!
//! **Concurrence.** Toute mutation d'un calendrier tient le verrou du
//! calendrier du ledger (lecture → écriture : deux autorisations signées à la
//! même version ne passent pas toutes les deux) et le verrou du jour en lecture.
//! Toute mise à jour de config (brute ou enact) prend le même verrou :
//! une inscription relit la config sous lui. Le jour d'inscription est porté
//! par le bloc (`day`) : le jour d'effet ne dépend que du bloc. Ordre des
//! verrous : calendrier, puis jour — une tâche qui prend le jour en écriture
//! (un `ChainDay`) ne doit jamais prendre ensuite le verrou du calendrier.
//!
//! **Durabilité.** La RAM fait autorité (`holder_reward_state`) ; l'arm
//! rend un plan, appliqué au commit-point du bloc (RAM + `WriteBatch` du bloc,
//! cf. [`pms_storage::holder_reward_store`]).

use pms_config::{ConfigUpdate, Feature, HolderRewardPolicy, HolderRewardSchedule, RuntimeConfig};
use pms_storage::HolderRewardWrites;
use rust_decimal::Decimal;

use crate::CoreAdapter;

/// Préfixe commun des refus d'une politique de récompense.
pub const HOLDER_REWARD_REJECTION: &str = "holder rewards:";
/// Refus : le profil `closed_loop` interdit les récompenses. API `3073`.
pub const HOLDER_REWARD_FORBIDDEN: &str =
    "holder rewards: forbidden by the closed_loop launch profile";
/// Refus : l'interrupteur `holder_rewards` du ledger est éteint. API `3074`.
pub const HOLDER_REWARD_SWITCH_OFF: &str = "holder rewards: the holder_rewards switch is off";
/// Refus : la politique sort du couloir du ledger, ou le ledger n'en a pas.
/// API `3085`.
pub const HOLDER_REWARD_OUTSIDE_CORRIDOR: &str = "holder rewards: policy outside the ledger corridor";
/// Refus : la signature de l'autorisateur ne vérifie pas. API `4001`.
pub const HOLDER_REWARD_BAD_SIGNATURE: &str = "holder rewards: invalid creator signature";
/// Refus : la clé signataire ne dérive pas le `creator` de l'actif. API `1050`.
pub const HOLDER_REWARD_NOT_CREATOR: &str = "holder rewards: signer is not the asset creator";

/// Raison de refus préfixée [`HOLDER_REWARD_REJECTION`].
fn rej(msg: impl std::fmt::Display) -> String {
    format!("{HOLDER_REWARD_REJECTION} {msg}")
}

/// Champs d'un `PlainPayload::HolderRewardPolicySet`.
pub struct HolderRewardPolicyInput<'a> {
    /// Actif custom visé.
    pub asset_id: &'a str,
    /// Jour du DAG de l'inscription déclaré par le bloc.
    pub day: u64,
    /// Dernier jour du DAG où l'autorisation vaut (signé).
    pub valid_until_day: u64,
    /// Nouvelle politique (`None` = retrait).
    pub policy: Option<&'a HolderRewardPolicy>,
    /// Clé publique de l'autorisateur.
    pub auth_pubkey_hex: &'a str,
    /// Signature de l'autorisateur.
    pub auth_signature_b64: &'a str,
}

/// Inscription admise par l'arm, appliquée au commit-point du bloc ; tient les
/// verrous du calendrier jusque-là.
pub struct HolderRewardPolicyPlan {
    _guard: ScheduleGuard,
    asset_id: String,
    next: HolderRewardSchedule,
}

/// Verrous tenus pendant la mutation d'un calendrier (cf. la doc du module).
pub struct ScheduleGuard {
    _schedule: tokio::sync::OwnedMutexGuard<()>,
    _day: crate::transfer_limits::DayShare,
}

/// `Ok` si la politique tient dans le couloir `corridor` pour une supply de
/// `supply` (refus préfixé [`HOLDER_REWARD_OUTSIDE_CORRIDOR`]).
fn check_corridor(
    policy: &HolderRewardPolicy,
    corridor: Option<&pms_config::HolderRewardCorridor>,
    supply: Decimal,
) -> Result<(), String> {
    let Some(c) = corridor else {
        return Err(format!("{HOLDER_REWARD_OUTSIDE_CORRIDOR} (no corridor governed)"));
    };
    c.admits(policy, supply)
        .map_err(|reason| format!("{HOLDER_REWARD_OUTSIDE_CORRIDOR} ({reason})"))
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Prend les verrous d'une mutation de calendrier (cf. la doc du module),
    /// dans cet ordre : calendrier, puis jour en lecture.
    pub(super) async fn lock_holder_reward_schedule(&self) -> ScheduleGuard {
        let schedule = self.holder_reward_lock.clone().lock_owned().await;
        let day = self.transfer_limits.share_day().await;
        ScheduleGuard {
            _schedule: schedule,
            _day: day,
        }
    }

    /// Jour courant du DAG, refus s'il n'y en a pas encore.
    fn holder_reward_day(&self) -> Result<u64, String> {
        match self.transfer_limits.chain_day() {
            0 => Err(rej("no DAG day yet (ChainDay)")),
            day => Ok(day),
        }
    }

    /// Valide et inscrit la politique d'un actif custom signée par son
    /// `creator` (cf. la doc du module). Rend le plan à appliquer au
    /// commit-point ([`Self::commit_holder_reward_policy`]). `Err` : raison du
    /// refus, préfixée [`HOLDER_REWARD_REJECTION`] ; rien n'est écrit.
    ///
    /// La config est lue **sous** le verrou du calendrier : toute mise à jour
    /// de config prend le même verrou ([`NativeHolderRewardHook`]), donc
    /// l'inscription voit la config d'après elle (entrée en `closed_loop`,
    /// interrupteur, couloir), jamais une copie lue au début du bloc.
    pub(super) async fn apply_holder_reward_policy_set(
        &self,
        input: HolderRewardPolicyInput<'_>,
        block_id: &str,
    ) -> Result<HolderRewardPolicyPlan, String> {
        let asset_id = input.asset_id;
        if asset_id.is_empty() || asset_id.trim() != asset_id {
            return Err(rej("asset_id must be a non-empty, trimmed custom asset id"));
        }
        if let Some(p) = input.policy {
            p.validate().map_err(rej)?;
        }
        let meta = match self.resolve_asset_metadata_strict(asset_id) {
            Ok(Some(m)) => m,
            Ok(None) => return Err(rej(format!("asset not found: {asset_id}"))),
            Err(e) => return Err(rej(format!("asset lookup: {e}"))),
        };

        let guard = self.lock_holder_reward_schedule().await;
        let cfg = self
            .store
            .get_runtime_config()
            .map_err(|e| rej(format!("runtime config unavailable: {e}")))?;
        if cfg.is_closed_loop() {
            return Err(HOLDER_REWARD_FORBIDDEN.to_string());
        }
        if !cfg.features.get(Feature::HolderRewards) {
            return Err(HOLDER_REWARD_SWITCH_OFF.to_string());
        }
        // Le jour est celui que déclare le bloc, et c'est le jour courant :
        // le jour d'effet ne dépend que du bloc (cf. le payload).
        let day = self.holder_reward_day()?;
        if input.day != day {
            return Err(rej(format!("day {} is not the current DAG day {day}", input.day)));
        }
        if day > input.valid_until_day {
            return Err(rej(format!(
                "authorization expired (valid until DAG day {}, now {day})",
                input.valid_until_day
            )));
        }
        let schedule = self.holder_rewards.schedule(Some(asset_id))?;

        // Signature du `creator` sur EXACTEMENT ce changement, à la version
        // courante (anti-rejeu), avant toute lecture d'état propre à l'actif.
        let msg = pms_types::holder_reward_policy_signing_message(
            &self.wire_meta.network_id,
            self.ledger_label(),
            asset_id,
            input.policy,
            input.valid_until_day,
            schedule.version,
        );
        if crate::validations::signature::verify_detached_signature(
            msg.as_bytes(),
            input.auth_pubkey_hex,
            input.auth_signature_b64,
        )
        .is_err()
        {
            return Err(HOLDER_REWARD_BAD_SIGNATURE.to_string());
        }
        if !crate::validations::ownership::unlock_matches_address(input.auth_pubkey_hex, &meta.creator) {
            return Err(HOLDER_REWARD_NOT_CREATOR.to_string());
        }

        if let Some(p) = input.policy {
            let (supply, _) = self.utxos.circulating_supply_by_asset(Some(asset_id)).await;
            check_corridor(p, cfg.holder_rewards_corridor.as_ref(), supply)?;
        }
        let next = schedule
            .with_change(input.policy, day, block_id)
            .ok_or_else(|| rej("nothing to change"))?;
        Ok(HolderRewardPolicyPlan { _guard: guard, asset_id: asset_id.to_string(), next })
    }

    /// Commit-point d'une inscription admise : calendrier en RAM et dans le
    /// `WriteBatch` du bloc, puis verrous rendus.
    pub(super) fn commit_holder_reward_policy(
        &self,
        plan: HolderRewardPolicyPlan,
        block_id: &str,
        writes: &mut HolderRewardWrites,
    ) {
        let HolderRewardPolicyPlan { _guard, asset_id, next } = plan;
        tracing::info!(
            target: "pms_holder_rewards",
            asset_id = %asset_id,
            version = next.version,
            effective_day = next.pending.as_ref().map(|p| p.effective_day),
            policy = next
                .pending
                .as_ref()
                .map(|p| p.policy.as_ref().map(HolderRewardPolicy::summary).unwrap_or_else(|| "removed".into()))
                .unwrap_or_else(|| "pending change cancelled".into()),
            block_id,
            "holder reward policy set by the asset creator"
        );
        self.holder_rewards.set_schedule(Some(asset_id), next, writes);
    }

    /// Calendrier du PMS natif après `update`, si `update` change sa politique
    /// votée (`RuntimeConfig::native_holder_rewards`) ; `Ok(None)` sinon. À
    /// appeler sous [`Self::lock_holder_reward_schedule`], sur la config
    /// COURANTE (celle du verrou d'écriture de config). `Err` : refus du bloc.
    ///
    /// Une mise à jour invalide pour une autre raison renvoie `Ok(None)` : son
    /// refus vient de `apply_update`.
    ///
    /// - **Entrée en `closed_loop`** : le calendrier natif s'arrête sur-le-champ
    ///   ([`HolderRewardSchedule::stopped`]), période en cours comprise — sous
    ///   ce profil, rémunérer les avoirs est interdit à l'instant.
    /// - **Idempotent** : un calendrier qui porte déjà la cible (« rien à
    ///   changer ») n'est pas un refus. Une config et un calendrier désaccordés
    ///   (écriture interrompue) ne bloquent donc jamais un resserrage.
    pub(super) fn plan_native_holder_rewards(
        &self,
        current: &RuntimeConfig,
        update: &ConfigUpdate,
        native_supply: Decimal,
        block_id: &str,
    ) -> Result<Option<HolderRewardSchedule>, String> {
        let Ok(next) = current.apply_update(update, block_id, 0) else {
            return Ok(None);
        };
        if next.is_closed_loop() && !current.is_closed_loop() {
            // Un état indisponible ne bloque jamais ce resserrage : sous
            // `closed_loop`, toute clôture est vide et tout versement refusé.
            return Ok(self.holder_rewards.schedule(None).ok().and_then(|s| s.stopped()));
        }
        if next.native_holder_rewards == current.native_holder_rewards {
            return Ok(None);
        }
        if let Some(p) = &next.native_holder_rewards {
            if !self.is_main_ledger() {
                return Err(rej("the native PMS policy is governed on the main ledger only"));
            }
            check_corridor(p, next.holder_rewards_corridor.as_ref(), native_supply)?;
        }
        let day = self.holder_reward_day()?;
        Ok(self
            .holder_rewards
            .schedule(None)?
            .with_change(next.native_holder_rewards.as_ref(), day, block_id))
    }
}

/// Crochet de la politique native autour de l'application d'une mise à jour de
/// config (arm `ConfigUpdate` brut et `GovernanceEnact`).
///
/// 1. [`Self::prepare`], avant `apply_config_update_checked` : prend les
///    verrous du calendrier et lit la supply native — pour TOUTE mise à jour
///    de config (rares) : une inscription concurrente (`HolderRewardPolicySet`)
///    attend donc la fin de la mise à jour et lit la config d'après, sans
///    liste de variantes à tenir à la main ;
/// 2. [`Self::plan`], dans le contrôle évalué sous le verrou d'écriture de
///    config : calcule le calendrier natif (ou refuse le bloc) sans rien écrire ;
/// 3. [`Self::commit`], après l'application : écrit le calendrier et rend les
///    verrous — AVANT les crochets qui prennent le verrou du jour en écriture
///    (`note_transfer_limits_change`), sinon une mise à jour groupée qui
///    toucherait les deux s'interbloquerait.
pub(super) struct NativeHolderRewardHook {
    guard: ScheduleGuard,
    supply: Decimal,
    planned: parking_lot::Mutex<Option<HolderRewardSchedule>>,
}

impl NativeHolderRewardHook {
    /// Étape 1 (cf. la doc du type).
    pub(super) async fn prepare<S: pms_storage::EngineStorage>(adapter: &CoreAdapter<S>) -> Self {
        let guard = adapter.lock_holder_reward_schedule().await;
        let (supply, _) = adapter.utxos.circulating_supply_by_asset(None).await;
        Self { guard, supply, planned: Default::default() }
    }

    /// Étape 2 : `current` est la config que la mise à jour modifie.
    pub(super) fn plan<S: pms_storage::EngineStorage>(
        &self,
        adapter: &CoreAdapter<S>,
        current: &RuntimeConfig,
        update: &ConfigUpdate,
        block_id: &str,
    ) -> Result<(), String> {
        *self.planned.lock() = adapter.plan_native_holder_rewards(current, update, self.supply, block_id)?;
        Ok(())
    }

    /// Étape 3 : écrit le calendrier planifié, s'il y en a un (RAM + `writes`,
    /// le `WriteBatch` du bloc), puis rend les verrous.
    pub(super) fn commit<S: pms_storage::EngineStorage>(
        self,
        adapter: &CoreAdapter<S>,
        block_id: &str,
        writes: &mut HolderRewardWrites,
    ) {
        let Self { guard, planned, .. } = self;
        if let Some(schedule) = planned.into_inner() {
            tracing::info!(
                target: "pms_holder_rewards",
                version = schedule.version,
                effective_day = schedule.pending.as_ref().map(|p| p.effective_day),
                block_id,
                "native PMS holder reward policy scheduled"
            );
            adapter.holder_rewards.set_schedule(None, schedule, writes);
        }
        drop(guard);
    }
}
