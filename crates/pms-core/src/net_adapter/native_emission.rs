//! Règle de consensus de l'émission de PMS natif (0.35.0 phase A3).
//!
//! Avant 0.35.0, le budget d'émission n'était appliqué qu'au moment de forger
//! un mint (gate du serveur) : un `Mint` signé par le Coordinator et soumis
//! par `/submit/block` ou le P2P créait du PMS natif sans aucun budget. Cette
//! règle l'applique à la **validation**, donc sur tous les chemins.
//!
//! - **Tous profils** : un mint natif dont la voie consomme du budget
//!   (`Baseline`, `TokenConversion`, `OnRamp`, `Faucet`) est refusé si
//!   `mint_enabled = false` — le kill-switch tient au consensus.
//! - **Profil `closed_loop`** : tout mint natif doit déclarer sa voie
//!   ([`pms_types::MintClaim`]) et respecter
//!   [`pms_config::ClosedLoopSupply::admit`] — budget de la période pour une
//!   émission, plafond de supply pour un recyclage de frais. `Faucet` est
//!   refusé ; `OnRamp` exige l'interrupteur `fiat_onramp`, interdit par le
//!   profil.
//!
//! Le profil est lu dans la config du store de CE ledger, donc dans son propre
//! DAG : la validation d'un ledger ne dépend jamais de l'état courant d'un autre
//! (un suiveur qui rejoue l'historique d'un ledger obtient le même verdict). Le
//! Coordinator aligne chaque ledger custom sur le main
//! (`pms_server::api::launch_guard::sync_ledger_profiles`) : sous `closed_loop`,
//! chaque ledger a son propre plafond et son propre budget, et le bridge déplace
//! le plafond avec le PMS. L'allocation initiale (`Genesis`) n'a lieu que sur le
//! ledger main.

use std::str::FromStr;

use pms_config::{LaunchProfile, NativeMintKind, RuntimeConfig};
use pms_types::{MintClaim, TxOutput};
use rust_decimal::Decimal;

use crate::CoreAdapter;

/// Somme des outputs natifs (`asset_id = None`) d'un mint.
fn native_total(outputs: &[TxOutput]) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for out in outputs.iter().filter(|o| o.asset_id.is_none()) {
        let v = Decimal::from_str(&out.amount)
            .map_err(|_| format!("native mint output amount is not a decimal: {}", out.amount))?;
        total = total
            .checked_add(v)
            .ok_or_else(|| "native mint amount overflow".to_string())?;
    }
    Ok(total)
}

/// LA règle `closed_loop` d'un mint natif, appliquée à `st` : sens de la voie
/// puis [`pms_config::ClosedLoopSupply::admit`]. Partagée par le consensus
/// (sous verrou, état persisté) et par le pré-contrôle du serveur avant une
/// opération irréversible (burn de la conversion voie B, sur une copie).
/// L'allocation initiale attendue vient du DAG (`cfg.genesis_supply`), jamais
/// du TOML du nœud.
pub fn closed_loop_admit(
    st: &mut pms_config::ClosedLoopSupply,
    claim: Option<MintClaim>,
    cfg: &RuntimeConfig,
    fees: &pms_config::FeesSettings,
    amount: Decimal,
    circulating: Decimal,
    now_ms: u64,
) -> Result<(), String> {
    let kind = closed_loop_kind(claim, cfg)?;
    let params = pms_config::EmissionParams::from_config(fees, cfg);
    st.admit(kind, amount, circulating, now_ms, params)
}

/// Sens de la voie pour la règle `closed_loop`, ou la raison du refus.
fn closed_loop_kind(claim: Option<MintClaim>, cfg: &RuntimeConfig) -> Result<NativeMintKind, String> {
    match claim {
        None => Err("closed_loop: a native mint must declare its emission claim".into()),
        Some(MintClaim::Faucet) => Err("closed_loop: faucet mints are not allowed".into()),
        Some(MintClaim::OnRamp { .. }) if !cfg.features.fiat_onramp => {
            Err("closed_loop: fiat on-ramp mints are forbidden".into())
        }
        Some(MintClaim::Genesis) => Ok(NativeMintKind::Genesis {
            expected: cfg.genesis_supply_amount(),
        }),
        Some(
            MintClaim::Baseline { epoch }
            | MintClaim::TokenConversion { epoch }
            | MintClaim::OnRamp { epoch },
        ) => Ok(NativeMintKind::Budgeted { epoch }),
        Some(MintClaim::FeeRecycle) => Ok(NativeMintKind::Recycled),
    }
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// CE ledger est-il le ledger main ? Fixé à la construction
    /// (`set_ledger_id`, appelé par `LedgerInstance::bootstrap`). Un adapter
    /// sans identifiant est un moteur à un seul ledger : le main.
    /// Id du ledger de cet adapter (`main` tant qu'il n'a pas été fixé par
    /// `set_ledger_id`, comme [`Self::is_main_ledger`]).
    pub(super) fn ledger_label(&self) -> &str {
        self.ledger_id
            .get()
            .map(String::as_str)
            .unwrap_or(pms_config::MAIN_LEDGER_ID)
    }

    pub(super) fn is_main_ledger(&self) -> bool {
        self.ledger_id
            .get()
            .is_none_or(|id| id == pms_config::MAIN_LEDGER_ID)
    }

    /// Verrou des mouvements de PMS natif soumis à la règle `closed_loop`
    /// (mints, entrée en boucle, bridge).
    pub(super) fn native_mint_lock(&self) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        self.native_mint_lock.clone()
    }

    /// Sous `closed_loop`, fait suivre le plafond à du PMS natif qui quitte
    /// (`delta < 0`, `BridgeLock`) ou rejoint (`delta > 0`, `BridgeMint`) ce
    /// ledger. L'appelant tient [`Self::native_mint_lock`]. No-op hors
    /// `closed_loop`.
    pub(super) async fn note_native_bridge_move(&self, delta: Decimal) -> Result<(), String> {
        if delta.is_zero() {
            return Ok(());
        }
        let cfg = self
            .store
            .get_runtime_config()
            .map_err(|e| format!("bridge: runtime config unavailable: {e}"))?;
        if !cfg.is_closed_loop() {
            return Ok(());
        }
        let (circulating, _) = self.utxos.circulating_supply().await;
        self.store
            .update_closed_loop_supply(&mut |st| {
                st.adjust_cap(delta, circulating);
                Ok(())
            })
            .map_err(|e| format!("bridge: closed_loop state unavailable: {e}"))?
    }

    /// Applique la règle d'émission du PMS natif à un `Mint` (cf. doc du
    /// module). `Ok` si le mint ne crée pas de PMS natif.
    ///
    /// L'appelant doit tenir [`Self::native_mint_lock`] jusqu'à l'insertion
    /// du bloc dans le DAG : la supply en circulation lue ici inclut
    /// alors tout mint natif précédent.
    pub(super) async fn check_native_mint(
        &self,
        outputs: &[TxOutput],
        claim: Option<MintClaim>,
        now_ms: u64,
    ) -> Result<(), String> {
        let native = native_total(outputs)?;
        if native.is_zero() {
            return Ok(());
        }
        // Fail-closed : sans config lisible, on ne peut prouver ni le
        // kill-switch ni le profil.
        let cfg = self
            .store
            .get_runtime_config()
            .map_err(|e| format!("native mint: runtime config unavailable: {e}"))?;
        // Kill-switch : toute création de PMS natif sauf le recyclage de frais
        // (qui ne fait que rendre ce que les frais ont détruit). Un mint SANS
        // voie compte comme une émission : l'omettre ne contourne rien.
        if claim != Some(MintClaim::FeeRecycle) && !cfg.mint_enabled {
            return Err("native mint refused: mint_enabled=false (kill-switch)".into());
        }
        if !cfg.is_closed_loop() {
            return Ok(());
        }
        // La genèse est celle du RÉSEAU : sur le ledger main seulement. Sinon un
        // `SetLaunchProfile` brut (resserrage, donc instantané) déclarant une
        // `genesis_supply` sur un ledger custom permettrait un mint hors budget,
        // que le bridge porterait ensuite vers le main.
        if claim == Some(MintClaim::Genesis) && !self.is_main_ledger() {
            return Err("closed_loop: the genesis allocation happens on the main ledger only".into());
        }
        let (circulating, _) = self.utxos.circulating_supply().await;
        let fees = &self.settings.fees;
        self.store
            .update_closed_loop_supply(&mut |st| {
                closed_loop_admit(st, claim, &cfg, fees, native, circulating, now_ms)
            })
            .map_err(|e| format!("native mint: closed_loop state unavailable: {e}"))?
    }

    /// Variante journalisée de [`Self::on_launch_profile_applied`] pour les
    /// arms de config : la config est déjà appliquée, donc un échec ici ne
    /// rejette pas le bloc — le plafond sera alors initialisé au premier mint
    /// natif (repli de `ClosedLoopSupply::admit`).
    ///
    /// Point unique de tous les chemins qui changent le profil (`ConfigUpdate`
    /// brut, enact, bloc reçu par la synchro) : émet aussi
    /// [`pms_event::PmsEvent::LaunchProfileChanged`], que le Coordinator écoute
    /// sur le bus du main pour aligner les ledgers custom sans délai.
    pub(super) async fn note_launch_profile_change(&self, was_closed: bool, after: &RuntimeConfig) {
        if let Err(e) = self.on_launch_profile_applied(was_closed, after.launch_profile).await {
            tracing::error!(target = "pms_launch", "{e}");
        }
        if was_closed != after.is_closed_loop() {
            self.event_bus.emit(pms_event::PmsEvent::LaunchProfileChanged {
                block_id: after.updated_at_block.clone(),
                profile: after.launch_profile.as_str().to_string(),
            });
        }
    }

    /// À appeler après qu'une mise à jour de config a été appliquée : si elle a
    /// fait ENTRER le réseau en `closed_loop`, fige le plafond de supply native
    /// à la supply en circulation à cet instant. Tout ce qui existe avant
    /// l'entrée compte comme émis ; les frais brûlés ensuite pourront être
    /// recyclés, rien de plus.
    pub(super) async fn on_launch_profile_applied(
        &self,
        was_closed: bool,
        after: LaunchProfile,
    ) -> Result<(), String> {
        if was_closed || after != LaunchProfile::ClosedLoop {
            return Ok(());
        }
        // Même verrou que les mints natifs : un mint en cours (validé en profil
        // ouvert, delta pas encore appliqué) est attendu, sa supply comptée.
        let _guard = self.native_mint_lock().lock_owned().await;
        let (circulating, _) = self.utxos.circulating_supply().await;
        self.store
            .update_closed_loop_supply(&mut |st| {
                st.issued_cap = Some(circulating);
                Ok(())
            })
            .map_err(|e| format!("closed_loop supply init failed: {e}"))?
    }
}
