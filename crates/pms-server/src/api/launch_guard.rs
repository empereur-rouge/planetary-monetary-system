//! Garde de démarrage du profil de lancement (0.35.0 phase A2).
//!
//! Avant de servir, le moteur compare ce que le TOML attend (`[launch]`,
//! `[features]`) à l'état gouverné du DAG
//! ([`pms_config::check_launch_expectations`]). Toute divergence fait **refuser
//! le démarrage** : `serve_api` renvoie l'erreur, et le watchdog de l'API arrête
//! le processus. Le message nomme la cause et, le cas échéant, l'interrupteur.
//!
//! Seul cas où le démarrage ÉCRIT au DAG : le TOML attend `closed_loop` et le
//! DAG est encore ouvert. Entrer en boucle fermée est un resserrage (timelock
//! nul) : le Coordinator le fait par la **voie de gouvernance** (proposition
//! `Constitution` + enact), donc l'acte est annoncé, signé et visible dans
//! `GET /v1/governance/history` comme tout autre changement. Un suiveur ne forge
//! rien : il reçoit ce bloc par la synchronisation.
//!
//! **Ledgers custom.** Chaque ledger porte son profil dans SON propre DAG, et son
//! consensus ne lit que celui-là : rejouer l'historique d'un ledger donne le même
//! verdict, quel que soit l'état courant des autres. Quand le main est en
//! `closed_loop`, le Coordinator y fait entrer chaque ledger custom par la même
//! voie de gouvernance ([`sync_ledger_profiles`]) : au démarrage (refus de
//! démarrer si un ledger ne peut pas suivre), dès que le profil du main change
//! (événement `LaunchProfileChanged`, quel que soit le chemin), à la création
//! d'un ledger, et en reprise périodique (`spawn_ledger_profile_sync_task`).

use crate::api::AppState;
use anyhow::{Context, Result, bail};
use pms_config::{ConfigUpdate, GovernanceTier, LaunchBootAction, LaunchProfile, Settings};
use pms_storage::ConfigStorage;

/// Vérifie le profil attendu contre le DAG et adopte `closed_loop` si le TOML
/// le demande. `Err` = refuser de démarrer.
///
/// `bin/main.rs` exécute déjà la vérification pure
/// ([`pms_config::check_launch_expectations`]) juste après l'ouverture de
/// RocksDB, avant tout réseau : les refus arrivent là. Cette fonction refait la
/// vérification (le DAG a pu changer entre-temps), puis effectue l'adoption,
/// qui exige la voie de gouvernance donc un `AppState`. `serve_api` l'appelle
/// avant de servir l'API HTTP.
///
/// `settings` est passé à part (et non lu dans `state`) pour que les tests
/// puissent exercer le vrai chemin avec une attente différente.
pub async fn enforce_launch_profile(state: &AppState, settings: &Settings) -> Result<()> {
    adopt_launch_profile(state, settings).await?;
    ensure_genesis(state, settings).await?;
    let sync = sync_ledger_profiles(state)
        .await
        .context("refusing to start — a custom ledger could not follow the main ledger's closed_loop")?;
    if !sync.waiting.is_empty() {
        tracing::warn!(
            target = "pms_launch",
            ledgers = ?sync.waiting,
            "main ledger is closed_loop but these ledgers are still open on this node — \
             waiting for the Coordinator's governance blocks via sync"
        );
    }
    Ok(())
}

/// Issue de l'alignement d'un ledger custom sur le profil du main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerAlignment {
    /// Le main n'est pas en `closed_loop` : rien à suivre.
    MainOpen,
    /// Le ledger est déjà en `closed_loop`.
    AlreadyClosed,
    /// Le Coordinator vient de l'y faire entrer (proposition + enact).
    Adopted,
    /// Ce nœud n'est pas le Coordinator : il attend les blocs par la synchro.
    WaitingForCoordinator,
}

impl LedgerAlignment {
    /// Profil du ledger après l'alignement.
    pub fn resulting_profile(self) -> LaunchProfile {
        match self {
            Self::AlreadyClosed | Self::Adopted => LaunchProfile::ClosedLoop,
            Self::MainOpen | Self::WaitingForCoordinator => LaunchProfile::Open,
        }
    }
}

/// Bilan de [`sync_ledger_profiles`].
#[derive(Debug, Default)]
pub struct LedgerProfileSync {
    /// Ledgers que ce passage a fait entrer en `closed_loop`.
    pub adopted: Vec<String>,
    /// Ledgers encore ouverts sur ce nœud suiveur.
    pub waiting: Vec<String>,
}

/// Sérialise les alignements (événement, tâche, démarrage, création de
/// ledger) : deux passages simultanés forgeraient deux propositions.
static ALIGN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fait suivre à CHAQUE ledger custom le profil `closed_loop` du main.
/// `Err` si un ledger n'a pas pu entrer en boucle fermée (les autres sont
/// quand même traités) ; no-op si le main est ouvert.
pub async fn sync_ledger_profiles(state: &AppState) -> Result<LedgerProfileSync> {
    let mut out = LedgerProfileSync::default();
    let Some(mgr) = &state.ledger_mgr else {
        return Ok(out);
    };
    if !main_is_closed_loop(state)? {
        return Ok(out);
    }
    let mut failures = Vec::new();
    for instance in mgr.list_all() {
        if instance.id == pms_config::MAIN_LEDGER_ID {
            continue;
        }
        match follow_closed_loop(state, &instance).await {
            Ok(LedgerAlignment::Adopted) => out.adopted.push(instance.id.clone()),
            Ok(LedgerAlignment::WaitingForCoordinator) => out.waiting.push(instance.id.clone()),
            Ok(_) => {}
            Err(e) => failures.push(format!("{}: {e:#}", instance.id)),
        }
    }
    if !failures.is_empty() {
        bail!("ledgers still open under closed_loop: {}", failures.join("; "));
    }
    Ok(out)
}

/// Fait entrer le ledger `instance` en `closed_loop` si le main y est (cf.
/// [`sync_ledger_profiles`] pour tous les ledgers).
pub async fn align_ledger_profile(
    state: &AppState,
    instance: &pms_ledger::LedgerInstance,
) -> Result<LedgerAlignment> {
    if !main_is_closed_loop(state)? {
        return Ok(LedgerAlignment::MainOpen);
    }
    follow_closed_loop(state, instance).await
}

fn main_is_closed_loop(state: &AppState) -> Result<bool> {
    Ok(state
        .main_runtime_config()
        .context("main ledger runtime config unreadable")?
        .is_closed_loop())
}

/// Le main étant en `closed_loop`, y fait entrer `instance`. Même voie que
/// l'adoption du main, forgée sur CE ledger, donc annoncée et inscrite dans son
/// propre DAG. Sans `genesis_supply` : la genèse est celle du main (le
/// consensus refuse une genèse ailleurs).
async fn follow_closed_loop(
    state: &AppState,
    instance: &pms_ledger::LedgerInstance,
) -> Result<LedgerAlignment> {
    let read = || {
        instance
            .store
            .get_runtime_config()
            .context("ledger runtime config unreadable")
    };
    if read()?.is_closed_loop() {
        return Ok(LedgerAlignment::AlreadyClosed);
    }
    if !state.is_coordinator() {
        return Ok(LedgerAlignment::WaitingForCoordinator);
    }
    let _guard = ALIGN_LOCK.lock().await;
    if read()?.is_closed_loop() {
        return Ok(LedgerAlignment::AlreadyClosed);
    }
    let proposal_id = enter_closed_loop_by_governance(
        &state.for_ledger(instance),
        None,
        "the main ledger is closed_loop: this ledger follows",
    )
    .await?;
    if !read()?.is_closed_loop() {
        bail!("still open after the enact");
    }
    tracing::info!(
        target = "pms_launch",
        ledger = %instance.id,
        proposal = %proposal_id,
        "ledger entered closed_loop, following the main ledger"
    );
    Ok(LedgerAlignment::Adopted)
}

/// Entre en `closed_loop` sur le ledger de `state` par la voie de gouvernance :
/// proposition `Constitution` (resserrage, donc timelock nul) puis enact.
/// Renvoie l'id de la proposition. Partagé par l'adoption du main et
/// l'alignement des ledgers custom.
async fn enter_closed_loop_by_governance(
    state: &AppState,
    genesis_supply: Option<String>,
    reason: &str,
) -> Result<String> {
    let proposed = crate::api_fn::governance::do_propose(
        state,
        ConfigUpdate::SetLaunchProfile {
            profile: LaunchProfile::ClosedLoop,
            genesis_supply,
        },
        GovernanceTier::Constitution,
        reason.to_string(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("propose failed: {e:?}"))?;
    if !proposed.instant {
        bail!("the protocol did not classify entering closed_loop as a tightening");
    }
    crate::api_fn::governance::do_enact(state, &proposed.proposal_id, reason.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("enact failed: {e:?}"))?;
    Ok(proposed.proposal_id)
}

/// Allocation initiale d'un réseau `closed_loop` (0.35.0 A3) : si l'entrée en
/// boucle a enregistré une `genesis_supply` dans le DAG et qu'elle n'a pas
/// encore eu lieu, le Coordinator minte EXACTEMENT ce montant vers la
/// trésorerie, une fois, voie `Genesis`. Le consensus vérifie le montant contre
/// la même valeur du DAG et refuse toute seconde genèse.
async fn ensure_genesis(state: &AppState, settings: &Settings) -> Result<()> {
    use pms_storage::ClosedLoopSupplyStorage;
    let cfg = state
        .store
        .get_runtime_config()
        .context("genesis: runtime config unreadable")?;
    let Some(amount) = cfg.genesis_supply_amount() else {
        return Ok(());
    };
    if !cfg.is_closed_loop() || !state.is_coordinator() {
        return Ok(());
    }
    if state
        .store
        .closed_loop_supply()
        .context("genesis: closed_loop state unreadable")?
        .genesis_done
    {
        return Ok(());
    }
    let treasury = state.treasury_address();
    let parents = crate::api_fn::tx_helpers::get_block_parents(&state.store, settings)
        .await
        .map_err(|e| anyhow::anyhow!("genesis: parents: {e}"))?;
    let wb = crate::api_fn::tx_helpers::forge_and_sign_block(
        Some(pms_types::PayloadEnvelope::Plain(pms_types::PlainPayload::Mint {
            outputs: vec![pms_types::TxOutput::new(
                treasury.clone(),
                amount.normalize().to_string(),
                None,
            )],
            claim: Some(pms_types::MintClaim::Genesis),
        })),
        parents,
        &state.srv.adapter_arc(),
        &state.node_wallet,
        settings,
        Some("closed_loop genesis allocation"),
    )
    .await
    .map_err(|e| anyhow::anyhow!("genesis: forge: {e}"))?;
    match crate::api_fn::tx_helpers::persist_and_broadcast(state, &wb).await {
        Ok(pms_storage::PutResult::Inserted) => {
            tracing::info!(
                target = "pms_launch",
                amount = %amount,
                treasury = %treasury,
                block = %wb.id,
                "closed_loop genesis allocation minted"
            );
            Ok(())
        }
        other => bail!("refusing to start — genesis allocation not accepted: {other:?}"),
    }
}

/// Adopte ce que le TOML attend, une étape à la fois (profil puis limites),
/// jusqu'à ce que la vérification soit conforme. Chaque adoption est un
/// resserrage forgé par la voie de gouvernance ; un suiveur n'adopte rien et
/// attend les blocs du Coordinator.
async fn adopt_launch_profile(state: &AppState, settings: &Settings) -> Result<()> {
    let read = || {
        state
            .store
            .get_runtime_config()
            .context("launch profile check: runtime config unreadable")
    };
    // Deux adoptions possibles (profil, limites) : une troisième itération
    // non conforme est une incohérence, pas une raison de boucler.
    for _ in 0..3 {
        let action = match pms_config::check_launch_expectations(settings, &read()?) {
            Ok(LaunchBootAction::Conforming) => return Ok(()),
            Ok(action) => action,
            Err(reason) => bail!("refusing to start — launch profile check failed: {reason}"),
        };
        if !state.is_coordinator() {
            tracing::warn!(
                target = "pms_launch",
                ?action,
                "[launch] expects a change this node's DAG does not have yet — \
                 waiting for the Coordinator's governance block via sync"
            );
            return Ok(());
        }
        match action {
            LaunchBootAction::AdoptClosedLoop => {
                // L'allocation initiale attendue est enregistrée dans le DAG
                // avec l'entrée : tous les nœuds la liront de là.
                let genesis_supply = settings
                    .launch
                    .genesis_supply()
                    .map_err(|e| anyhow::anyhow!(e))?
                    .map(|v| v.normalize().to_string());
                let proposal_id = enter_closed_loop_by_governance(
                    state,
                    genesis_supply,
                    "boot: [launch] profile = closed_loop",
                )
                .await
                .context("adopting closed_loop")?;
                tracing::info!(
                    target = "pms_launch",
                    proposal = %proposal_id,
                    "launch profile closed_loop adopted and written to the DAG"
                );
            }
            LaunchBootAction::AdoptTransferLimits => {
                adopt_transfer_limits(state, settings, &read()?)
                    .await
                    .context("adopting [launch.limits]")?;
            }
            LaunchBootAction::Conforming => unreachable!("handled above"),
        }
    }
    bail!("refusing to start — the DAG still differs from [launch] after adoption")
}

/// Écrit au DAG les limites de `[launch.limits]` (0.35.0 A6), qui resserrent
/// celles du DAG (cf. [`pms_config::limits_adoption`]) : proposition `Policy`
/// au timelock nul, puis enact.
///
/// Premier amorçage (DAG sans aucune limite) : le Coordinator ajoute aux
/// exemptions ses propres adresses — nœud, trésorerie, shards, adresses de
/// frais — que le consensus ne peut pas déduire seul (les shards sont dérivés
/// de la clé privée). C'est le seul moment où ajouter une exemption est
/// instantané : depuis « aucune limite », toute config resserre.
async fn adopt_transfer_limits(
    state: &AppState,
    settings: &Settings,
    dag: &pms_config::RuntimeConfig,
) -> Result<()> {
    let Some(want) = settings
        .launch
        .transfer_limits()
        .map_err(|e| anyhow::anyhow!(e))?
    else {
        bail!("no [launch.limits] to adopt");
    };
    let Some(mut target) =
        pms_config::limits_adoption(&want, &dag.transfer_limits).map_err(|e| anyhow::anyhow!(e))?
    else {
        return Ok(());
    };
    if !dag.transfer_limits.is_active() {
        target.exempt.extend(coordinator_owned_addresses(state));
    }
    let summary = target.summary();
    let reason = "boot: [launch.limits]".to_string();
    let proposed = crate::api_fn::governance::do_propose(
        state,
        ConfigUpdate::SetTransferLimits { limits: target },
        GovernanceTier::Policy,
        reason.clone(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("propose failed: {e:?}"))?;
    if !proposed.instant {
        bail!("the protocol did not classify [launch.limits] as a tightening");
    }
    crate::api_fn::governance::do_enact(state, &proposed.proposal_id, reason)
        .await
        .map_err(|e| anyhow::anyhow!("enact failed: {e:?}"))?;
    tracing::info!(
        target = "pms_launch",
        proposal = %proposed.proposal_id,
        limits = %summary,
        "transfer limits from [launch.limits] written to the DAG"
    );
    Ok(())
}

/// Adresses que le Coordinator de ce nœud détient : son adresse de nœud, la
/// trésorerie, ses shards et les adresses de frais configurées.
pub fn coordinator_owned_addresses(state: &AppState) -> Vec<String> {
    let mut out: Vec<String> = state
        .fee_recipient_addresses()
        .into_iter()
        .chain(state.treasury_wallets.list.iter().cloned())
        .chain(std::iter::once(state.treasury_address()))
        .chain(std::iter::once(
            state.node_wallet.get_address(&state.settings.address.hrp),
        ))
        .collect();
    out.sort();
    out.dedup();
    out
}
