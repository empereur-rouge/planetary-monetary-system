//! Preuves d'inclusion et leur vérification.

use crate::encoding::{check_asset_id, decode32, parse_amount};
use crate::tree::{leaf_hash, node_hash};
use crate::{AssetCommitment, LiabilityCommitment, LiabilityError, Node};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Marqueur de format d'un lot de preuves.
pub const PROOF_FORMAT: &str = "pms-liabilities-proof";

/// Étapes maximales d'un chemin : un arbre de 2⁶⁴ feuilles. Au-delà, la
/// preuve est forgée.
pub const MAX_PATH_STEPS: usize = 64;

/// Côté du **frère** par rapport au nœud courant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// Le frère est à gauche : `parent = nœud(frère, courant)`.
    Left,
    /// Le frère est à droite : `parent = nœud(courant, frère)`.
    Right,
}

/// Une étape du chemin : le frère à ce niveau.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathStep {
    /// Côté du frère.
    pub side: Side,
    /// Hash du frère (64 hex).
    pub hash: String,
    /// Somme du frère (décimal canonique ≥ 0).
    pub sum: String,
}

/// Preuve d'inclusion d'une identité dans l'arbre d'un actif.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetProof {
    /// Actif (`None` = natif du ledger).
    pub asset_id: Option<String>,
    /// Solde de l'identité au snapshot (décimal canonique).
    pub amount: String,
    /// Nonce de la feuille (64 hex).
    pub nonce: String,
    /// Frères, de la feuille vers la racine.
    pub path: Vec<PathStep>,
}

impl AssetProof {
    /// Recalcule la racine `(hash, somme)` depuis la feuille de `identity`.
    ///
    /// Refuse un montant ou une somme non canonique ou négative, un
    /// débordement, un chemin plus long que [`MAX_PATH_STEPS`].
    pub fn compute_root(&self, identity: &str) -> Result<Node, LiabilityError> {
        check_asset_id(self.asset_id.as_deref())?;
        if identity.is_empty() {
            return Err(LiabilityError::EmptyIdentity);
        }
        if self.path.len() > MAX_PATH_STEPS {
            return Err(LiabilityError::PathTooLong);
        }
        let amount = parse_amount(&self.amount)?;
        if amount.is_zero() {
            return Err(LiabilityError::ZeroLeaf);
        }
        let nonce = decode32(&self.nonce, "nonce")?;
        let mut cur = Node {
            hash: leaf_hash(self.asset_id.as_deref(), identity, &nonce, &amount),
            sum: amount,
        };
        for step in &self.path {
            let sibling = Node {
                hash: decode32(&step.hash, "sibling hash")?,
                sum: parse_amount(&step.sum)?,
            };
            cur = match step.side {
                Side::Left => node_hash(&sibling, &cur)?,
                Side::Right => node_hash(&cur, &sibling)?,
            };
        }
        Ok(cur)
    }

    /// Vérifie la preuve contre l'engagement de son actif et rend le montant
    /// prouvé.
    pub fn verify_against(
        &self,
        commitment: &AssetCommitment,
        identity: &str,
    ) -> Result<Decimal, LiabilityError> {
        if commitment.asset_id != self.asset_id {
            return Err(LiabilityError::UnknownAsset);
        }
        let root = self.compute_root(identity)?;
        if hex::encode(root.hash) != commitment.root.to_ascii_lowercase() {
            return Err(LiabilityError::RootMismatch);
        }
        if parse_amount(&commitment.total)? != root.sum {
            return Err(LiabilityError::TotalMismatch);
        }
        parse_amount(&self.amount)
    }
}

/// Ce que le vérificateur attend d'un lot de preuves.
#[derive(Debug, Clone)]
pub struct VerifyExpectations<'a> {
    /// Clé publique du Coordinator (SEC1 hex), obtenue hors de la preuve.
    pub coordinator_pk: &'a str,
    /// Réseau attendu, si connu.
    pub network_id: Option<&'a str>,
    /// Adresse du détenteur : son identité doit être celle du lot.
    pub address: Option<&'a str>,
    /// Engagement publié (`GET /v1/liabilities/latest` : `block_id` et
    /// `liabilities`), obtenu hors de la preuve. Quand il est donné, le lot
    /// doit porter **exactement** ce bloc et cet engagement.
    ///
    /// La signature ne couvre pas le `block_id` (il dérive du payload qui
    /// porte l'engagement) : sans cette comparaison, un engagement signé mais
    /// jamais ancré — donc jamais confronté à la supply par le consensus — se
    /// vérifierait aussi.
    pub published: Option<(&'a str, &'a LiabilityCommitment)>,
}

/// Solde prouvé pour un actif.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBalance {
    /// Actif (`None` = natif du ledger).
    pub asset_id: Option<String>,
    /// Montant prouvé.
    pub amount: Decimal,
    /// Total engagé de l'actif.
    pub total: Decimal,
}

/// Lot de preuves d'une identité pour un snapshot, tel que le sert
/// `GET /v1/wallet/{address}/liabilities/proof`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProofBundle {
    /// [`PROOF_FORMAT`].
    pub format: String,
    /// Version (= [`crate::SNAPSHOT_VERSION`]).
    pub version: u32,
    /// Bloc `ReserveSnapshot` qui ancre l'engagement.
    pub block_id: String,
    /// Identité de l'adresse (`address_identity`).
    pub identity: String,
    /// Engagement signé du snapshot.
    pub commitment: LiabilityCommitment,
    /// Une preuve par actif détenu ; vide si le solde était nul partout.
    pub proofs: Vec<AssetProof>,
}

impl ProofBundle {
    /// Vérifie tout le lot : format, engagement (forme, signataire, réseau,
    /// signature), identité de l'adresse, puis chaque preuve contre la racine
    /// de son actif.
    pub fn verify(
        &self,
        expect: &VerifyExpectations<'_>,
    ) -> Result<Vec<VerifiedBalance>, LiabilityError> {
        if self.format != PROOF_FORMAT {
            return Err(LiabilityError::WrongFormat);
        }
        if self.version != crate::SNAPSHOT_VERSION {
            return Err(LiabilityError::UnsupportedVersion);
        }
        self.commitment
            .verify(expect.coordinator_pk, expect.network_id)?;
        if let Some((block_id, published)) = expect.published {
            if self.block_id != block_id || &self.commitment != published {
                return Err(LiabilityError::NotPublished);
            }
        }
        if let Some(addr) = expect.address {
            if pms_types_transaction::address_identity(addr) != self.identity {
                return Err(LiabilityError::IdentityMismatch);
            }
        }
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(self.proofs.len());
        for p in &self.proofs {
            if !seen.insert(p.asset_id.clone()) {
                return Err(LiabilityError::DuplicateProof);
            }
            let ac = self
                .commitment
                .asset(p.asset_id.as_deref())
                .ok_or(LiabilityError::UnknownAsset)?;
            let amount = p.verify_against(ac, &self.identity)?;
            out.push(VerifiedBalance {
                asset_id: p.asset_id.clone(),
                amount,
                total: parse_amount(&ac.total)?,
            });
        }
        Ok(out)
    }
}
