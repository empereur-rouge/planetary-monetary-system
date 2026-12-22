//! Arbre de Merkle à somme, un par actif.
//!
//! ```text
//! nonce   = SHA-256("pms-liabilities-nonce-v1" ‖ sel ‖ lp(actif) ‖ lp(identité))
//! feuille = SHA-256("pms-liabilities-leaf-v1"  ‖ lp(actif) ‖ lp(identité) ‖ nonce ‖ lp(montant))
//! nœud    = SHA-256("pms-liabilities-node-v1"  ‖ h_g ‖ lp(somme_g) ‖ h_d ‖ lp(somme_d))
//! ```
//!
//! Les feuilles sont triées par hash ; à un niveau impair, le dernier nœud
//! monte tel quel.

use crate::encoding::{asset_bytes, canonical_amount, check_asset_id, hash_lp};
use crate::proof::{AssetProof, PathStep, Side};
use crate::{AssetCommitment, LiabilityError};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Sel d'un snapshot : 32 octets aléatoires, connus de l'opérateur seul.
pub type Salt = [u8; 32];

const NONCE_TAG: &[u8] = b"pms-liabilities-nonce-v1";
const LEAF_TAG: &[u8] = b"pms-liabilities-leaf-v1";
const NODE_TAG: &[u8] = b"pms-liabilities-node-v1";

/// Un nœud de l'arbre : son hash et la somme des feuilles qu'il couvre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    /// SHA-256 du nœud (ou de la feuille).
    pub hash: [u8; 32],
    /// Somme des montants couverts (≥ 0).
    pub sum: Decimal,
}

/// Nonce d'une feuille, dérivé du sel du snapshot.
pub fn leaf_nonce(salt: &Salt, asset_id: Option<&str>, identity: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(NONCE_TAG);
    h.update(salt);
    hash_lp(&mut h, asset_bytes(asset_id));
    hash_lp(&mut h, identity.as_bytes());
    h.finalize().into()
}

/// Hash d'une feuille.
pub fn leaf_hash(
    asset_id: Option<&str>,
    identity: &str,
    nonce: &[u8; 32],
    amount: &Decimal,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(LEAF_TAG);
    hash_lp(&mut h, asset_bytes(asset_id));
    hash_lp(&mut h, identity.as_bytes());
    h.update(nonce);
    hash_lp(&mut h, canonical_amount(amount).as_bytes());
    h.finalize().into()
}

/// Hash d'un nœud interne et sa somme. Échoue sur un débordement.
pub fn node_hash(left: &Node, right: &Node) -> Result<Node, LiabilityError> {
    let sum = left
        .sum
        .checked_add(right.sum)
        .ok_or(LiabilityError::Overflow)?;
    let mut h = Sha256::new();
    h.update(NODE_TAG);
    h.update(left.hash);
    hash_lp(&mut h, canonical_amount(&left.sum).as_bytes());
    h.update(right.hash);
    hash_lp(&mut h, canonical_amount(&right.sum).as_bytes());
    Ok(Node {
        hash: h.finalize().into(),
        sum,
    })
}

/// L'arbre d'un actif, gardé entier pour servir une preuve en `O(log n)`.
///
/// Mémoire : un [`Node`] (48 octets) par feuille et par niveau, soit environ
/// deux fois le nombre de feuilles, plus les identités.
#[derive(Debug, Clone)]
pub struct AssetTree {
    asset_id: Option<String>,
    /// `levels[0]` = feuilles (ordre de l'arbre), dernier niveau = racine.
    levels: Vec<Vec<Node>>,
    /// Identité de chaque feuille, dans l'ordre de l'arbre.
    identities: Vec<String>,
    /// Positions des feuilles triées par identité (recherche dichotomique).
    by_identity: Vec<u32>,
}

impl AssetTree {
    /// Construit l'arbre d'un actif depuis ses soldes `(identité, montant)`.
    ///
    /// Refuse : aucune feuille, identité vide ou en double, montant ≤ 0,
    /// `asset_id` vide, débordement de somme.
    pub fn build(
        asset_id: Option<String>,
        salt: &Salt,
        balances: Vec<(String, Decimal)>,
    ) -> Result<Self, LiabilityError> {
        check_asset_id(asset_id.as_deref())?;
        if balances.is_empty() {
            return Err(LiabilityError::EmptyTree);
        }
        if balances.len() > u32::MAX as usize {
            return Err(LiabilityError::Overflow);
        }
        let mut leaves: Vec<(Node, String)> = Vec::with_capacity(balances.len());
        for (identity, amount) in balances {
            if identity.is_empty() {
                return Err(LiabilityError::EmptyIdentity);
            }
            if amount.is_sign_negative() && !amount.is_zero() {
                return Err(LiabilityError::NegativeAmount);
            }
            if amount.is_zero() {
                return Err(LiabilityError::ZeroLeaf);
            }
            let nonce = leaf_nonce(salt, asset_id.as_deref(), &identity);
            let hash = leaf_hash(asset_id.as_deref(), &identity, &nonce, &amount);
            leaves.push((
                Node {
                    hash,
                    sum: amount.normalize(),
                },
                identity,
            ));
        }
        leaves.sort_unstable_by(|a, b| a.0.hash.cmp(&b.0.hash));

        let (level0, identities): (Vec<Node>, Vec<String>) = leaves.into_iter().unzip();
        let mut by_identity: Vec<u32> = (0..identities.len() as u32).collect();
        by_identity.sort_unstable_by(|&a, &b| identities[a as usize].cmp(&identities[b as usize]));
        if by_identity
            .windows(2)
            .any(|w| identities[w[0] as usize] == identities[w[1] as usize])
        {
            return Err(LiabilityError::DuplicateIdentity);
        }

        let mut levels = vec![level0];
        while levels.last().map(Vec::len).unwrap_or(0) > 1 {
            let below = levels.last().expect("non-empty");
            let mut above = Vec::with_capacity(below.len().div_ceil(2));
            for pair in below.chunks(2) {
                match pair {
                    [l, r] => above.push(node_hash(l, r)?),
                    [lone] => above.push(*lone),
                    _ => unreachable!("chunks(2)"),
                }
            }
            levels.push(above);
        }

        Ok(Self {
            asset_id,
            levels,
            identities,
            by_identity,
        })
    }

    /// Actif de l'arbre (`None` = natif du ledger).
    pub fn asset_id(&self) -> Option<&str> {
        self.asset_id.as_deref()
    }

    /// Racine : hash et total de l'actif.
    pub fn root(&self) -> Node {
        self.levels.last().expect("built tree has a root")[0]
    }

    /// Nombre de feuilles.
    pub fn leaf_count(&self) -> u64 {
        self.identities.len() as u64
    }

    /// Engagement de cet arbre (racine, total, nombre de feuilles).
    pub fn commitment(&self) -> AssetCommitment {
        let root = self.root();
        AssetCommitment {
            asset_id: self.asset_id.clone(),
            root: hex::encode(root.hash),
            total: canonical_amount(&root.sum),
            leaf_count: self.leaf_count(),
        }
    }

    /// Feuilles `(identité, montant)` dans l'ordre de l'arbre.
    pub fn leaves(&self) -> impl Iterator<Item = (&str, Decimal)> {
        self.identities
            .iter()
            .zip(self.levels[0].iter())
            .map(|(id, n)| (id.as_str(), n.sum))
    }

    fn position_of(&self, identity: &str) -> Option<usize> {
        self.by_identity
            .binary_search_by(|&p| self.identities[p as usize].as_str().cmp(identity))
            .ok()
            .map(|i| self.by_identity[i] as usize)
    }

    /// Preuve d'inclusion de `identity`, ou `None` si elle n'a pas de
    /// feuille dans cet arbre (solde nul au snapshot).
    pub fn proof_for(&self, identity: &str, salt: &Salt) -> Option<AssetProof> {
        let mut pos = self.position_of(identity)?;
        let leaf = self.levels[0][pos];
        let mut path = Vec::with_capacity(self.levels.len());
        for level in &self.levels[..self.levels.len() - 1] {
            let sibling = if pos % 2 == 1 {
                Some((Side::Left, level[pos - 1]))
            } else if pos + 1 < level.len() {
                Some((Side::Right, level[pos + 1]))
            } else {
                None // nœud monté seul : pas d'étape
            };
            if let Some((side, node)) = sibling {
                path.push(PathStep {
                    side,
                    hash: hex::encode(node.hash),
                    sum: canonical_amount(&node.sum),
                });
            }
            pos /= 2;
        }
        Some(AssetProof {
            asset_id: self.asset_id.clone(),
            amount: canonical_amount(&leaf.sum),
            nonce: hex::encode(leaf_nonce(salt, self.asset_id.as_deref(), identity)),
            path,
        })
    }
}

/// Agrège les soldes par `(actif, identité)` pendant une passe sur les UTXOs,
/// puis construit un arbre par actif.
///
/// # Examples
///
/// ```
/// use pms_liabilities::LiabilityBuilder;
/// use rust_decimal::Decimal;
/// let mut b = LiabilityBuilder::default();
/// b.add(None, "alice", Decimal::new(1, 0)).unwrap();
/// b.add(None, "alice", Decimal::new(2, 0)).unwrap();
/// b.add(Some("gold"), "bob", Decimal::new(5, 0)).unwrap();
/// let trees = b.finish(&[0u8; 32]).unwrap();
/// assert_eq!(trees.len(), 2);
/// assert_eq!(trees[0].root().sum, Decimal::new(3, 0)); // natif d'abord
/// ```
#[derive(Debug, Default)]
pub struct LiabilityBuilder {
    /// Soldes du natif du ledger, par identité.
    native: HashMap<String, Decimal>,
    /// Soldes des autres actifs : clés `String` pour chercher par `&str`
    /// sans allouer (une passe touche chaque UTXO).
    assets: HashMap<String, HashMap<String, Decimal>>,
}

impl LiabilityBuilder {
    /// Ajoute `amount` au solde de `identity` pour `asset_id`.
    pub fn add(
        &mut self,
        asset_id: Option<&str>,
        identity: &str,
        amount: Decimal,
    ) -> Result<(), LiabilityError> {
        check_asset_id(asset_id)?;
        if identity.is_empty() {
            return Err(LiabilityError::EmptyIdentity);
        }
        if amount.is_sign_negative() && !amount.is_zero() {
            return Err(LiabilityError::NegativeAmount);
        }
        let per_asset = match asset_id {
            None => &mut self.native,
            Some(a) => match self.assets.get_mut(a) {
                Some(m) => m,
                None => self.assets.entry(a.to_owned()).or_default(),
            },
        };
        match per_asset.get_mut(identity) {
            Some(bal) => *bal = bal.checked_add(amount).ok_or(LiabilityError::Overflow)?,
            None => {
                per_asset.insert(identity.to_owned(), amount);
            }
        }
        Ok(())
    }

    /// Construit les arbres, triés par actif (natif d'abord). Les soldes nuls
    /// sont omis ; un actif sans solde positif n'a pas d'arbre.
    pub fn finish(self, salt: &Salt) -> Result<Vec<AssetTree>, LiabilityError> {
        let mut assets: Vec<(Option<String>, HashMap<String, Decimal>)> = self
            .assets
            .into_iter()
            .map(|(a, m)| (Some(a), m))
            .collect();
        assets.push((None, self.native));
        assets.sort_by(|a, b| a.0.cmp(&b.0));
        let mut trees = Vec::with_capacity(assets.len());
        for (asset_id, balances) in assets {
            let positive: Vec<(String, Decimal)> =
                balances.into_iter().filter(|(_, a)| !a.is_zero()).collect();
            if positive.is_empty() {
                continue;
            }
            trees.push(AssetTree::build(asset_id, salt, positive)?);
        }
        Ok(trees)
    }
}
