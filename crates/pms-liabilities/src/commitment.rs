//! Engagement signé : les racines et totaux d'un snapshot.

use crate::encoding::{check_asset_id, decode32, parse_amount};
use crate::{AssetTree, LiabilityError};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use k256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde::{Deserialize, Serialize};

/// Version de l'engagement et du message signé.
pub const COMMITMENT_VERSION: u32 = 1;

/// Première ligne du message signé (séparation de domaine).
pub const COMMITMENT_SIGNING_TAG: &str = "pms-liabilities-commitment-v1";

/// Engagement sur l'arbre d'un actif.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetCommitment {
    /// Actif (`None` = natif du ledger).
    pub asset_id: Option<String>,
    /// Hash de la racine, 64 hex minuscules.
    pub root: String,
    /// Total de l'actif (somme de la racine), décimal canonique.
    pub total: String,
    /// Nombre de feuilles (≥ 1).
    pub leaf_count: u64,
}

/// Engagement d'un snapshot de passif, signé par le Coordinator.
///
/// Porté par le bloc `ReserveSnapshot` (champ optionnel `liabilities`) et
/// recopié dans chaque preuve. La signature couvre
/// [`LiabilityCommitment::signing_message`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiabilityCommitment {
    /// [`COMMITMENT_VERSION`].
    pub version: u32,
    /// Réseau (`pms-testnet-v1`, …).
    pub network_id: String,
    /// Ledger du snapshot (`main`, ou un ledger custom).
    pub ledger_id: String,
    /// Horodatage du calcul (UNIX ms).
    pub computed_at_ms: u64,
    /// Un engagement par actif, triés (natif d'abord), uniques.
    pub assets: Vec<AssetCommitment>,
    /// Clé publique secp256k1 (SEC1 hex) qui signe.
    pub signer_pk: String,
    /// Signature ECDSA (base64, DER ou r‖s) de [`Self::signing_message`].
    pub signature: String,
}

impl LiabilityCommitment {
    /// Engagement non signé de `trees` (signature vide) : la signature se
    /// pose avec [`Self::signing_message`] par le signataire du nœud.
    pub fn unsigned(
        network_id: &str,
        ledger_id: &str,
        computed_at_ms: u64,
        signer_pk: &str,
        trees: &[AssetTree],
    ) -> Self {
        Self {
            version: COMMITMENT_VERSION,
            network_id: network_id.to_string(),
            ledger_id: ledger_id.to_string(),
            computed_at_ms,
            assets: trees.iter().map(AssetTree::commitment).collect(),
            signer_pk: signer_pk.to_string(),
            signature: String::new(),
        }
    }

    /// Message signé. Chaque chaîne libre est en hex : aucun caractère ne
    /// peut simuler un séparateur.
    ///
    /// ```text
    /// pms-liabilities-commitment-v1
    /// network=<hex>
    /// ledger=<hex>
    /// signer=<pk hex minuscule>
    /// computed_at_ms=<n>
    /// assets=<n>
    /// asset=<hex ou ->;root=<hex>;total=<décimal>;leaves=<n>
    /// ```
    pub fn signing_message(&self) -> String {
        let mut m = String::with_capacity(160 + self.assets.len() * 120);
        m.push_str(COMMITMENT_SIGNING_TAG);
        m.push('\n');
        m.push_str(&format!("network={}\n", hex::encode(&self.network_id)));
        m.push_str(&format!("ledger={}\n", hex::encode(&self.ledger_id)));
        m.push_str(&format!("signer={}\n", self.signer_pk.to_ascii_lowercase()));
        m.push_str(&format!("computed_at_ms={}\n", self.computed_at_ms));
        m.push_str(&format!("assets={}\n", self.assets.len()));
        for a in &self.assets {
            let asset = a
                .asset_id
                .as_deref()
                .map(hex::encode)
                .unwrap_or_else(|| "-".to_string());
            m.push_str(&format!(
                "asset={};root={};total={};leaves={}\n",
                asset,
                a.root.to_ascii_lowercase(),
                a.total,
                a.leaf_count
            ));
        }
        m
    }

    /// Empreinte de l'engagement : SHA-256 (hex) de [`Self::signing_message`].
    ///
    /// C'est ce que publie `GET /v1/liabilities/latest` : elle engage tous les
    /// champs signés (racines, totaux, nombre de feuilles, réseau, signataire)
    /// sans en révéler aucun.
    pub fn id(&self) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(self.signing_message().as_bytes()))
    }

    /// Règles de forme : version, racines en hex, totaux canoniques > 0,
    /// `leaf_count ≥ 1`, actifs triés et uniques, aucun `asset_id` vide.
    pub fn check_structure(&self) -> Result<(), LiabilityError> {
        if self.version != COMMITMENT_VERSION {
            return Err(LiabilityError::UnsupportedVersion);
        }
        for a in &self.assets {
            check_asset_id(a.asset_id.as_deref())?;
            // 32 octets (`decode32`), en hex minuscule : une seule écriture
            // par racine.
            if a.root.bytes().any(|b| b.is_ascii_uppercase()) {
                return Err(LiabilityError::MalformedHex("root"));
            }
            decode32(&a.root, "root")?;
            let total = parse_amount(&a.total)?;
            if total.is_zero() || a.leaf_count == 0 {
                return Err(LiabilityError::EmptyTree);
            }
        }
        if self
            .assets
            .windows(2)
            .any(|w| w[0].asset_id >= w[1].asset_id)
        {
            return Err(LiabilityError::UnsortedAssets);
        }
        Ok(())
    }

    /// Vérifie la signature contre `signer_pk` (DER ou r‖s ; high-S refusée
    /// par `k256`).
    pub fn verify_signature(&self) -> Result<(), LiabilityError> {
        let pk = hex::decode(&self.signer_pk).map_err(|_| LiabilityError::BadSignature)?;
        let vk = VerifyingKey::from_sec1_bytes(&pk).map_err(|_| LiabilityError::BadSignature)?;
        let raw = B64
            .decode(&self.signature)
            .map_err(|_| LiabilityError::BadSignature)?;
        let sig = Signature::from_der(&raw)
            .or_else(|_| Signature::from_slice(&raw))
            .map_err(|_| LiabilityError::BadSignature)?;
        vk.verify(self.signing_message().as_bytes(), &sig)
            .map_err(|_| LiabilityError::BadSignature)
    }

    /// Vérification complète : forme, signataire attendu (comparaison hex
    /// insensible à la casse), réseau attendu, signature.
    pub fn verify(
        &self,
        expected_signer: &str,
        expected_network: Option<&str>,
    ) -> Result<(), LiabilityError> {
        self.check_structure()?;
        if !self.signer_pk.eq_ignore_ascii_case(expected_signer) {
            return Err(LiabilityError::WrongSigner);
        }
        if let Some(net) = expected_network {
            if self.network_id != net {
                return Err(LiabilityError::WrongNetwork);
            }
        }
        self.verify_signature()
    }

    /// Engagement de l'actif `asset_id`, s'il est couvert.
    pub fn asset(&self, asset_id: Option<&str>) -> Option<&AssetCommitment> {
        self.assets.iter().find(|a| a.asset_id.as_deref() == asset_id)
    }
}
