//! Arbre de Merkle à somme, un par actif, dont chaque solde est découpé en
//! **parts**.
//!
//! ```text
//! parts   : 2 à 4, montants aléatoires (dérivés du sel) de somme exacte
//! nonce   = SHA-256("pms-liabilities-nonce-v1" ‖ sel ‖ lp(actif) ‖ lp(identité) ‖ part)
//! feuille = SHA-256("pms-liabilities-leaf-v1"  ‖ lp(actif) ‖ lp(identité) ‖ part ‖ parts ‖ nonce ‖ lp(montant))
//! nœud    = SHA-256("pms-liabilities-node-v1"  ‖ h_g ‖ lp(somme_g) ‖ h_d ‖ lp(somme_d))
//! ```
//!
//! Les feuilles sont triées par hash ; à un niveau impair, le dernier nœud
//! monte tel quel.
//!
//! **Pourquoi des parts.** Le frère d'une feuille, dans une preuve, révèle sa
//! somme. Avec un solde par feuille, chaque preuve montrait à son détenteur le
//! solde exact d'un autre utilisateur. Une part n'est qu'une fraction
//! aléatoire d'un solde, placée à une position pseudo-aléatoire : aucun
//! montant d'une preuve n'est le solde de quelqu'un, et le nombre de feuilles
//! ne donne pas le nombre de détenteurs.

use crate::encoding::{asset_bytes, canonical_amount, check_asset_id, exact_add, hash_lp};
use crate::proof::{AssetProof, PathStep, Side};
use crate::{AssetCommitment, LiabilityError};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Sel d'un snapshot : 32 octets aléatoires, connus de l'opérateur seul.
pub type Salt = [u8; 32];

/// Nombre maximal de parts d'un solde.
pub const MAX_SHARES: u32 = 4;

const NONCE_TAG: &[u8] = b"pms-liabilities-nonce-v1";
const LEAF_TAG: &[u8] = b"pms-liabilities-leaf-v1";
const NODE_TAG: &[u8] = b"pms-liabilities-node-v1";
const SPLIT_TAG: &[u8] = b"pms-liabilities-split-v1";
const CUT_TAG: &[u8] = b"pms-liabilities-cut-v1";
/// Échelle minimale des parts : 8 décimales (la précision du PMS).
const SHARE_SCALE: u32 = 8;
/// Plus grande mantisse d'un `Decimal` (96 bits).
const MAX_MANTISSA: u128 = (1u128 << 96) - 1;

/// Un nœud de l'arbre : son hash et la somme des feuilles qu'il couvre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    /// SHA-256 du nœud (ou de la feuille).
    pub hash: [u8; 32],
    /// Somme des montants couverts (≥ 0).
    pub sum: Decimal,
}

fn identity_hasher(tag: &[u8], salt: &Salt, asset_id: Option<&str>, identity: &str) -> Sha256 {
    let mut h = Sha256::new();
    h.update(tag);
    h.update(salt);
    hash_lp(&mut h, asset_bytes(asset_id));
    hash_lp(&mut h, identity.as_bytes());
    h
}

/// Nonce de la part `share` d'une identité, dérivé du sel du snapshot.
pub fn leaf_nonce(salt: &Salt, asset_id: Option<&str>, identity: &str, share: u32) -> [u8; 32] {
    let mut h = identity_hasher(NONCE_TAG, salt, asset_id, identity);
    h.update(share.to_be_bytes());
    h.finalize().into()
}

/// Hash de la feuille de la part `share` (sur `shares`) d'une identité.
pub fn leaf_hash(
    asset_id: Option<&str>,
    identity: &str,
    share: u32,
    shares: u32,
    nonce: &[u8; 32],
    amount: &Decimal,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(LEAF_TAG);
    hash_lp(&mut h, asset_bytes(asset_id));
    hash_lp(&mut h, identity.as_bytes());
    h.update(share.to_be_bytes());
    h.update(shares.to_be_bytes());
    h.update(nonce);
    hash_lp(&mut h, canonical_amount(amount).as_bytes());
    h.finalize().into()
}

/// Hash d'un nœud interne et sa somme. Échoue sur un débordement, et sur
/// une somme que `rust_decimal` arrondirait ([`exact_add`]).
pub fn node_hash(left: &Node, right: &Node) -> Result<Node, LiabilityError> {
    let sum = exact_add(left.sum, right.sum).ok_or(LiabilityError::Overflow)?;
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

/// Mantisse de `d` à l'échelle `scale` (≥ celle de `d`), si elle tient sur
/// 96 bits.
fn mantissa_at(d: Decimal, scale: u32) -> Option<u128> {
    let d = d.normalize();
    let up = scale.checked_sub(d.scale())?;
    (d.mantissa() as u128)
        .checked_mul(10u128.checked_pow(up)?)
        .filter(|m| *m <= MAX_MANTISSA)
}

/// Échelle des parts d'un arbre : `max(échelle la plus fine des soldes, 8)`,
/// réduite (jamais sous l'échelle la plus fine des soldes) tant que le total
/// de l'arbre ne tient pas sur 96 bits à cette échelle.
///
/// Toutes les parts d'un arbre sont à cette échelle : toute somme de nœud,
/// au plus le total, est donc exacte. Sans cette borne, un actif de grande
/// supply (≥ 7,9 × 10²⁰ à 8 décimales) ferait arrondir les sommes, et le total
/// de l'arbre ne serait plus égal à la supply (revue de sécurité B5).
///
/// Refuse des soldes dont la somme ne serait pas exacte.
pub fn share_scale(balances: &[(String, Decimal)]) -> Result<u32, LiabilityError> {
    let finest = balances.iter().map(|(_, b)| b.normalize().scale()).max().unwrap_or(0);
    let total = balances
        .iter()
        .try_fold(Decimal::ZERO, |acc, (_, b)| exact_add(acc, *b))
        .ok_or(LiabilityError::Overflow)?;
    let mut scale = finest.max(SHARE_SCALE);
    while scale > finest && mantissa_at(total, scale).is_none() {
        scale -= 1;
    }
    mantissa_at(total, scale).ok_or(LiabilityError::Overflow)?;
    Ok(scale)
}

/// Découpe un solde (> 0) en 2 à [`MAX_SHARES`] parts > 0 de somme exacte, à
/// l'échelle `scale` de l'arbre ([`share_scale`]).
///
/// - Unités `U` : le solde en entiers à l'échelle `scale`.
/// - Nombre de parts : `2 + h[0] mod 3`, avec
///   `h = SHA-256("pms-liabilities-split-v1" ‖ sel ‖ lp(actif) ‖ lp(identité))`,
///   au plus le nombre d'unités (un solde d'une unité a une seule part).
/// - Coupures : `n − 1` valeurs distinctes dans `[1, U − 1]`, la j-ième
///   candidate valant `u128(SHA-256("pms-liabilities-cut-v1" ‖ sel ‖ lp(actif)
///   ‖ lp(identité) ‖ j)[..16]) mod (U − 1) + 1`.
///
/// Déterministe pour un sel donné : le fichier du snapshot ne stocke que les
/// soldes, et le découpage se recalcule.
///
/// # Examples
///
/// ```
/// use pms_liabilities::split_balance;
/// use rust_decimal::Decimal;
/// let parts = split_balance(&[7u8; 32], None, "alice", Decimal::new(150, 0), 8).unwrap();
/// assert!((2..=4).contains(&parts.len()));
/// assert_eq!(parts.iter().sum::<Decimal>(), Decimal::new(150, 0));
/// assert!(parts.iter().all(|p| *p > Decimal::ZERO));
/// ```
pub fn split_balance(
    salt: &Salt,
    asset_id: Option<&str>,
    identity: &str,
    balance: Decimal,
    scale: u32,
) -> Result<Vec<Decimal>, LiabilityError> {
    if balance <= Decimal::ZERO {
        return Err(LiabilityError::ZeroLeaf);
    }
    let units = mantissa_at(balance, scale).ok_or(LiabilityError::Overflow)?;

    let h: [u8; 32] = identity_hasher(SPLIT_TAG, salt, asset_id, identity).finalize().into();
    let n = (2 + u128::from(h[0] % 3)).min(units) as usize;
    let mut cuts: Vec<u128> = Vec::with_capacity(n);
    let mut j: u32 = 0;
    while cuts.len() + 1 < n {
        let mut c = identity_hasher(CUT_TAG, salt, asset_id, identity);
        c.update(j.to_be_bytes());
        let d: [u8; 32] = c.finalize().into();
        let v = u128::from_be_bytes(d[..16].try_into().expect("16 bytes")) % (units - 1) + 1;
        if !cuts.contains(&v) {
            cuts.push(v);
        }
        j += 1;
    }
    cuts.sort_unstable();
    let mut parts = Vec::with_capacity(n);
    let mut prev = 0u128;
    for c in cuts.into_iter().chain(std::iter::once(units)) {
        let part = Decimal::try_from_i128_with_scale((c - prev) as i128, scale)
            .map_err(|_| LiabilityError::Overflow)?;
        parts.push(part.normalize());
        prev = c;
    }
    Ok(parts)
}

/// Une feuille : `(index de l'identité, part, nombre de parts)`.
#[derive(Debug, Clone, Copy)]
struct LeafOwner {
    identity: u32,
    share: u8,
    shares: u8,
}

/// L'arbre d'un actif, gardé entier pour servir une preuve en `O(log n)`.
///
/// Mémoire : un [`Node`] (48 octets) par feuille et par niveau (≈ 2 par
/// feuille), 12 octets d'index par feuille, et chaque identité une fois.
#[derive(Debug, Clone)]
pub struct AssetTree {
    asset_id: Option<String>,
    /// `levels[0]` = feuilles (ordre de l'arbre), dernier niveau = racine.
    levels: Vec<Vec<Node>>,
    /// Propriétaire de chaque feuille, dans l'ordre de l'arbre.
    owners: Vec<LeafOwner>,
    /// Identités, triées et uniques.
    identities: Vec<String>,
    /// Solde de chaque identité (somme de ses parts).
    balances: Vec<Decimal>,
    /// Positions des feuilles de l'identité `i`, par part :
    /// `positions[starts[i]..starts[i + 1]]`.
    positions: Vec<u32>,
    starts: Vec<u32>,
}

impl AssetTree {
    /// Construit l'arbre d'un actif depuis ses soldes `(identité, montant)`.
    ///
    /// Refuse : aucune feuille, identité vide ou en double, montant ≤ 0,
    /// `asset_id` vide, débordement de somme.
    pub fn build(
        asset_id: Option<String>,
        salt: &Salt,
        mut balances: Vec<(String, Decimal)>,
    ) -> Result<Self, LiabilityError> {
        check_asset_id(asset_id.as_deref())?;
        if balances.is_empty() {
            return Err(LiabilityError::EmptyTree);
        }
        balances.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if balances.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(LiabilityError::DuplicateIdentity);
        }
        if balances.iter().any(|(_, a)| a.is_sign_negative() && !a.is_zero()) {
            return Err(LiabilityError::NegativeAmount);
        }
        let scale = share_scale(&balances)?;
        let mut leaves: Vec<(Node, LeafOwner)> = Vec::with_capacity(balances.len() * 3);
        let mut identities = Vec::with_capacity(balances.len());
        let mut amounts = Vec::with_capacity(balances.len());
        for (idx, (identity, amount)) in balances.into_iter().enumerate() {
            if identity.is_empty() {
                return Err(LiabilityError::EmptyIdentity);
            }
            if amount.is_sign_negative() && !amount.is_zero() {
                return Err(LiabilityError::NegativeAmount);
            }
            if amount.is_zero() {
                return Err(LiabilityError::ZeroLeaf);
            }
            let idx = u32::try_from(idx).map_err(|_| LiabilityError::Overflow)?;
            let parts = split_balance(salt, asset_id.as_deref(), &identity, amount, scale)?;
            let shares = parts.len() as u32;
            for (i, part) in parts.into_iter().enumerate() {
                let i = i as u32;
                let nonce = leaf_nonce(salt, asset_id.as_deref(), &identity, i);
                let hash = leaf_hash(asset_id.as_deref(), &identity, i, shares, &nonce, &part);
                leaves.push((
                    Node { hash, sum: part },
                    LeafOwner {
                        identity: idx,
                        share: i as u8,
                        shares: shares as u8,
                    },
                ));
            }
            identities.push(identity);
            amounts.push(amount.normalize());
        }
        if leaves.len() > u32::MAX as usize {
            return Err(LiabilityError::Overflow);
        }
        leaves.sort_unstable_by(|a, b| a.0.hash.cmp(&b.0.hash));
        let (level0, owners): (Vec<Node>, Vec<LeafOwner>) = leaves.into_iter().unzip();

        // Index identité → positions de ses parts (CSR, par part).
        let mut starts = vec![0u32; identities.len() + 1];
        for o in &owners {
            starts[o.identity as usize + 1] += 1;
        }
        for i in 0..identities.len() {
            starts[i + 1] += starts[i];
        }
        let mut positions = vec![0u32; owners.len()];
        for (pos, o) in owners.iter().enumerate() {
            positions[(starts[o.identity as usize] + u32::from(o.share)) as usize] = pos as u32;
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
            owners,
            identities,
            balances: amounts,
            positions,
            starts,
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

    /// Nombre de feuilles (de parts, pas de détenteurs).
    pub fn leaf_count(&self) -> u64 {
        self.owners.len() as u64
    }

    /// Nombre de détenteurs à solde non nul.
    pub fn holder_count(&self) -> u64 {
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

    /// Soldes `(identité, montant)`, triés par identité (une ligne du fichier
    /// de snapshot chacun).
    pub fn balances(&self) -> impl Iterator<Item = (&str, Decimal)> {
        self.identities
            .iter()
            .zip(self.balances.iter())
            .map(|(id, b)| (id.as_str(), *b))
    }

    /// Preuves d'inclusion de toutes les parts de `identity`, ou `None` si
    /// elle n'a pas de solde dans cet arbre.
    pub fn proof_for(&self, identity: &str, salt: &Salt) -> Option<Vec<AssetProof>> {
        let idx = self
            .identities
            .binary_search_by(|id| id.as_str().cmp(identity))
            .ok()?;
        let range = self.starts[idx] as usize..self.starts[idx + 1] as usize;
        Some(
            self.positions[range]
                .iter()
                .map(|&pos| self.share_proof(pos as usize, identity, salt))
                .collect(),
        )
    }

    fn share_proof(&self, leaf_pos: usize, identity: &str, salt: &Salt) -> AssetProof {
        let owner = self.owners[leaf_pos];
        let leaf = self.levels[0][leaf_pos];
        let mut pos = leaf_pos;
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
        let share = u32::from(owner.share);
        AssetProof {
            asset_id: self.asset_id.clone(),
            share,
            shares: u32::from(owner.shares),
            amount: canonical_amount(&leaf.sum),
            nonce: hex::encode(leaf_nonce(salt, self.asset_id.as_deref(), identity, share)),
            path,
        }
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
/// assert_eq!(trees[0].holder_count(), 1);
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
            Some(bal) => *bal = exact_add(*bal, amount).ok_or(LiabilityError::Overflow)?,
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
