//! Fichier de snapshot (JSON Lines versionné) et snapshot en mémoire.
//!
//! ```text
//! {"format":"pms-liabilities","version":1,"block_id":…,"salt":…,"commitment":{…}}
//! {"asset_id":null,"identity":"…","amount":"…"}
//! …
//! ```
//!
//! Une ligne par solde : le découpage en parts et les nonces ne sont pas
//! écrits, ils se recalculent depuis le sel. Le
//! fichier contient toutes les identités et tous les soldes ; il est aussi
//! privé que la base.

use crate::encoding::{decode32, parse_amount};
use crate::proof::PROOF_FORMAT;
use crate::{AssetTree, LiabilityCommitment, LiabilityError, ProofBundle, Salt};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

/// Marqueur de format du fichier.
pub const SNAPSHOT_FORMAT: &str = "pms-liabilities";

/// Version du fichier et des lots de preuves.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Première ligne du fichier.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// [`SNAPSHOT_FORMAT`].
    pub format: String,
    /// [`SNAPSHOT_VERSION`].
    pub version: u32,
    /// Bloc `ReserveSnapshot` qui ancre l'engagement.
    pub block_id: String,
    /// Sel du snapshot (64 hex).
    pub salt: String,
    /// Engagement signé.
    pub commitment: LiabilityCommitment,
}

/// Ligne de feuille lue.
#[derive(Debug, Deserialize)]
struct LeafLine {
    asset_id: Option<String>,
    identity: String,
    amount: String,
}

/// Ligne de feuille écrite : mêmes champs, empruntés (pas de copie par
/// feuille).
#[derive(Serialize)]
struct LeafLineRef<'a> {
    asset_id: Option<&'a str>,
    identity: &'a str,
    amount: &'a str,
}

/// Snapshot de passif complet : sel, engagement et un arbre par actif.
#[derive(Debug, Clone)]
pub struct LiabilitySnapshot {
    /// Bloc qui ancre l'engagement.
    pub block_id: String,
    /// Sel (privé à l'opérateur).
    pub salt: Salt,
    /// Engagement signé.
    pub commitment: LiabilityCommitment,
    /// Arbres, dans l'ordre de `commitment.assets`.
    pub trees: Vec<AssetTree>,
}

impl LiabilitySnapshot {
    /// Assemble un snapshot et vérifie que les arbres recalculent exactement
    /// l'engagement (actifs, racines, totaux, nombre de feuilles).
    pub fn new(
        block_id: String,
        salt: Salt,
        commitment: LiabilityCommitment,
        trees: Vec<AssetTree>,
    ) -> Result<Self, LiabilityError> {
        let recomputed: Vec<_> = trees.iter().map(AssetTree::commitment).collect();
        if recomputed != commitment.assets {
            return Err(LiabilityError::SnapshotMismatch(
                "trees do not recompute the commitment",
            ));
        }
        Ok(Self {
            block_id,
            salt,
            commitment,
            trees,
        })
    }

    /// Écrit le fichier JSON Lines.
    pub fn write_jsonl<W: Write>(&self, mut w: W) -> std::io::Result<()> {
        let header = SnapshotHeader {
            format: SNAPSHOT_FORMAT.to_string(),
            version: SNAPSHOT_VERSION,
            block_id: self.block_id.clone(),
            salt: hex::encode(self.salt),
            commitment: self.commitment.clone(),
        };
        serde_json::to_writer(&mut w, &header)?;
        w.write_all(b"\n")?;
        for tree in &self.trees {
            for (identity, amount) in tree.balances() {
                let amount = crate::canonical_amount(&amount);
                let line = LeafLineRef {
                    asset_id: tree.asset_id(),
                    identity,
                    amount: &amount,
                };
                serde_json::to_writer(&mut w, &line)?;
                w.write_all(b"\n")?;
            }
        }
        w.flush()
    }

    /// Recharge un fichier sans le moteur : reconstruit chaque arbre depuis
    /// les feuilles et le sel, puis exige qu'il recalcule l'engagement de
    /// l'en-tête. La signature n'est **pas** vérifiée ici (cf.
    /// [`LiabilityCommitment::verify`]).
    pub fn read_jsonl<R: BufRead>(r: R) -> Result<Self, LiabilityError> {
        let mut lines = r.lines();
        let header_line = lines
            .next()
            .ok_or_else(|| LiabilityError::MalformedSnapshot("empty file".into()))?
            .map_err(|e| LiabilityError::MalformedSnapshot(e.to_string()))?;
        let header: SnapshotHeader = serde_json::from_str(&header_line)
            .map_err(|e| LiabilityError::MalformedSnapshot(format!("header: {e}")))?;
        if header.format != SNAPSHOT_FORMAT {
            return Err(LiabilityError::WrongFormat);
        }
        if header.version != SNAPSHOT_VERSION {
            return Err(LiabilityError::UnsupportedVersion);
        }
        header.commitment.check_structure()?;
        let salt = decode32(&header.salt, "salt")?;

        let mut by_asset: BTreeMap<Option<String>, Vec<(String, Decimal)>> = BTreeMap::new();
        for (n, line) in lines.enumerate() {
            let line = line.map_err(|e| LiabilityError::MalformedSnapshot(e.to_string()))?;
            if line.is_empty() {
                continue;
            }
            let leaf: LeafLine = serde_json::from_str(&line)
                .map_err(|e| LiabilityError::MalformedSnapshot(format!("leaf line {}: {e}", n + 2)))?;
            let amount = parse_amount(&leaf.amount)?;
            by_asset
                .entry(leaf.asset_id)
                .or_default()
                .push((leaf.identity, amount));
        }
        let trees = by_asset
            .into_iter()
            .map(|(asset, balances)| AssetTree::build(asset, &salt, balances))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(header.block_id, salt, header.commitment, trees)
    }

    /// Lot de preuves de `identity` (vide si elle n'a aucune feuille).
    pub fn proof_bundle(&self, identity: &str) -> ProofBundle {
        ProofBundle {
            format: PROOF_FORMAT.to_string(),
            version: SNAPSHOT_VERSION,
            block_id: self.block_id.clone(),
            identity: identity.to_string(),
            commitment: self.commitment.clone(),
            proofs: self
                .trees
                .iter()
                .filter_map(|t| t.proof_for(identity, &self.salt))
                .flatten()
                .collect(),
        }
    }

    /// Nombre total de feuilles (de parts), tous actifs.
    pub fn leaf_count(&self) -> u64 {
        self.trees.iter().map(AssetTree::leaf_count).sum()
    }

    /// Nombre total de soldes non nuls (une identité par actif), tous actifs.
    pub fn holder_count(&self) -> u64 {
        self.trees.iter().map(AssetTree::holder_count).sum()
    }
}
