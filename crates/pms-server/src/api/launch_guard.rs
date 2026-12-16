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
    ensure_genesis(state, settings).await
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

async fn adopt_launch_profile(state: &AppState, settings: &Settings) -> Result<()> {
    let read = || {
        state
            .store
            .get_runtime_config()
            .context("launch profile check: runtime config unreadable")
    };
    match pms_config::check_launch_expectations(settings, &read()?) {
        Ok(LaunchBootAction::Conforming) => return Ok(()),
        Ok(LaunchBootAction::AdoptClosedLoop) => {}
        Err(reason) => bail!("refusing to start — launch profile check failed: {reason}"),
    }

    if !state.is_coordinator() {
        tracing::warn!(
            target = "pms_launch",
            "[launch] expects closed_loop but this node's DAG is still open — \
             waiting for the Coordinator's governance block via sync"
        );
        return Ok(());
    }

    let proposed = crate::api_fn::governance::do_propose(
        state,
        ConfigUpdate::SetLaunchProfile {
            profile: LaunchProfile::ClosedLoop,
            // L'allocation initiale attendue est enregistrée dans le DAG avec
            // l'entrée : tous les nœuds la liront de là.
            genesis_supply: settings
                .launch
                .genesis_supply()
                .map_err(|e| anyhow::anyhow!(e))?
                .map(|v| v.normalize().to_string()),
        },
        GovernanceTier::Constitution,
        "boot: [launch] profile = closed_loop".to_string(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("adopting closed_loop: propose failed: {e:?}"))?;
    if !proposed.instant {
        bail!("adopting closed_loop: the protocol did not classify it as a tightening");
    }
    crate::api_fn::governance::do_enact(
        state,
        &proposed.proposal_id,
        "boot: adopt [launch] profile".to_string(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("adopting closed_loop: enact failed: {e:?}"))?;

    match pms_config::check_launch_expectations(settings, &read()?) {
        Ok(LaunchBootAction::Conforming) => {
            tracing::info!(
                target = "pms_launch",
                proposal = %proposed.proposal_id,
                "launch profile closed_loop adopted and written to the DAG"
            );
            Ok(())
        }
        Ok(LaunchBootAction::AdoptClosedLoop) => {
            bail!("adopting closed_loop: the DAG is still open after the enact")
        }
        Err(reason) => bail!("refusing to start — after adopting closed_loop: {reason}"),
    }
}
