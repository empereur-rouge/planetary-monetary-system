//! # pms-liabilities — preuve de passif (0.39.0 B5)
//!
//! Format de snapshot versionné, arbre de Merkle **à somme** par actif et
//! vérification des preuves d'inclusion, sans le moteur.
//!
//! Le moteur (`pms-server`) construit l'arbre avec ce code et ancre
//! l'engagement signé dans un bloc `ReserveSnapshot`. Un détenteur vérifie sa
//! preuve avec le même code, avec pour seules entrées sa preuve et la clé
//! publique du Coordinator. La crate ne dépend ni de `pms-storage` ni de
//! `pms-core`.
//!
//! Spécification complète : `docs/LIABILITIES_B5.md`.
//!
//! ## Ce qu'une preuve établit
//!
//! - la feuille `(actif, identité, montant)` est dans l'arbre dont la racine
//!   est engagée ;
//! - chaque nœud du chemin porte la somme de ses enfants, et chaque somme est
//!   ≥ 0 : le total engagé contient le montant de la feuille ;
//! - l'engagement est signé par la clé attendue.
//!
//! ## Exemple
//!
//! ```
//! use pms_liabilities::{AssetTree, Salt};
//! use rust_decimal::Decimal;
//!
//! let salt: Salt = [7u8; 32];
//! let tree = AssetTree::build(
//!     None,
//!     &salt,
//!     vec![
//!         ("alice".to_string(), Decimal::new(150, 0)),
//!         ("bob".to_string(), Decimal::new(250, 0)),
//!     ],
//! )
//! .unwrap();
//! assert_eq!(tree.root().sum, Decimal::new(400, 0));
//!
//! let proof = tree.proof_for("alice", &salt).unwrap();
//! let verified = proof.verify_against(&tree.commitment(), "alice").unwrap();
//! assert_eq!(verified, Decimal::new(150, 0));
//! ```

#![deny(missing_docs)]

mod commitment;
mod encoding;
mod error;
mod proof;
mod snapshot;
mod tree;

pub use commitment::{
    AssetCommitment, COMMITMENT_SIGNING_TAG, COMMITMENT_VERSION, LiabilityCommitment,
};
pub use encoding::{canonical_amount, parse_amount};
pub use error::LiabilityError;
pub use proof::{
    AssetProof, MAX_PATH_STEPS, PROOF_FORMAT, PathStep, ProofBundle, Side, VerifiedBalance,
    VerifyExpectations,
};
pub use snapshot::{LiabilitySnapshot, SNAPSHOT_FORMAT, SNAPSHOT_VERSION, SnapshotHeader};
pub use tree::{AssetTree, LiabilityBuilder, Node, Salt, leaf_hash, leaf_nonce, node_hash};
