//! Stockage de l'état de consensus du profil `closed_loop` pour le PMS natif
//! (0.35.0 A3) : budget de la période vu par le consensus et plafond de supply
//! (`pms_config::ClosedLoopSupply`).

use anyhow::Result;
use pms_config::ClosedLoopSupply;

/// Lecture et mise à jour atomique de [`ClosedLoopSupply`].
pub trait ClosedLoopSupplyStorage: Send + Sync {
    /// État courant ; `Default` si jamais écrit. `Err` si l'état stocké est
    /// illisible — l'appelant refuse alors le mint (fail-closed).
    fn closed_loop_supply(&self) -> Result<ClosedLoopSupply>;

    /// Lecture → `f` → écriture, sous un verrou propre à cet état : deux mints
    /// natifs concurrents ne peuvent pas consommer le même budget. Si `f`
    /// renvoie `Err`, rien n'est écrit et la raison est rendue telle quelle.
    fn update_closed_loop_supply(
        &self,
        f: &mut dyn FnMut(&mut ClosedLoopSupply) -> std::result::Result<(), String>,
    ) -> Result<std::result::Result<(), String>>;
}
