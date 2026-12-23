pub mod amount;
pub mod apply;
pub mod authority; // Autorité coordinator-only par type de payload (audit C-2 extension)
pub mod check;
pub mod cold_authority; // Approbations M-of-N de l'autorité froide au consensus (0.37.0 B4e)
pub mod conditions; // Spend conditions des outputs : MultiSig / HashLock (protocole 2.2)
pub mod demurrage; // Décote temporelle opt-in par asset (protocole 2.5)
pub mod fees;
mod impls;
pub mod market; // Règlement atomique marketplace + royalty de revente (protocole 2.7)
pub mod mint; // Validation de sécurité du Minting (Coordinateur Only)
pub mod nft; // Validation des actions NFT
pub mod output_form; // Montants bornés et adresses de sortie dépensables (0.40.0)
pub mod ownership; // Binding unlock pubkey ↔ propriétaire UTXO (audit C-1)
pub mod parents; // Public pour exposer parents_exist_in_store
pub mod policy;
pub mod signature; // Public : vérification des unlocks réutilisée par les handlers (audit C-2)
mod traits;
pub mod transactions;
