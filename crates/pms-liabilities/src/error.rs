//! Erreurs de construction et de vérification.

use thiserror::Error;

/// Toute raison de refuser un arbre, un engagement, une preuve ou un fichier.
///
/// Les messages ne portent aucune identité ni aucun montant : ils peuvent
/// être affichés tels quels.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LiabilityError {
    /// Un montant n'est pas un décimal, ou n'est pas sous sa forme canonique
    /// (`"1.5"`, jamais `"1.50"` ni `"-0"`).
    #[error("amount is not a canonical decimal")]
    NonCanonicalAmount,
    /// Un montant ou une somme est négatif.
    #[error("negative amount or sum")]
    NegativeAmount,
    /// Une somme dépasse la capacité de `Decimal`.
    #[error("sum overflow")]
    Overflow,
    /// Un arbre sans feuille.
    #[error("an asset tree needs at least one leaf")]
    EmptyTree,
    /// Une feuille de solde nul (elles ne sont pas émises).
    #[error("a leaf must hold a positive balance")]
    ZeroLeaf,
    /// Deux feuilles pour la même identité dans un même arbre.
    #[error("duplicate identity in an asset tree")]
    DuplicateIdentity,
    /// Un `asset_id` vide (le natif s'écrit `None`).
    #[error("empty asset id")]
    EmptyAssetId,
    /// Une identité vide.
    #[error("empty identity")]
    EmptyIdentity,
    /// Un hash, un nonce ou un sel qui n'est pas en hex de la bonne longueur.
    #[error("malformed hex field: {0}")]
    MalformedHex(&'static str),
    /// Le chemin d'une preuve dépasse [`crate::MAX_PATH_STEPS`].
    #[error("proof path too long")]
    PathTooLong,
    /// La racine recalculée diffère de celle de l'engagement.
    #[error("recomputed root does not match the commitment")]
    RootMismatch,
    /// La somme recalculée diffère du total de l'engagement.
    #[error("recomputed total does not match the commitment")]
    TotalMismatch,
    /// L'engagement ne couvre pas l'actif de la preuve.
    #[error("asset not covered by the commitment")]
    UnknownAsset,
    /// Version d'engagement, de preuve ou de fichier non prise en charge.
    #[error("unsupported version")]
    UnsupportedVersion,
    /// Marqueur de format inattendu.
    #[error("unexpected format marker")]
    WrongFormat,
    /// Actifs non triés ou en double dans l'engagement.
    #[error("commitment assets must be sorted and unique")]
    UnsortedAssets,
    /// Le réseau de l'engagement n'est pas celui attendu.
    #[error("commitment is for another network")]
    WrongNetwork,
    /// La clé qui signe n'est pas celle attendue.
    #[error("commitment is not signed by the expected key")]
    WrongSigner,
    /// La signature de l'engagement est invalide (ou high-S).
    #[error("invalid commitment signature")]
    BadSignature,
    /// L'identité de la preuve n'est pas celle de l'adresse attendue.
    #[error("proof identity does not match the address")]
    IdentityMismatch,
    /// Le lot ne porte pas le bloc et l'engagement publiés.
    #[error("proof is not for the published commitment")]
    NotPublished,
    /// Les parts d'un solde sont incomplètes ou incohérentes (rang hors
    /// bornes, nombre de parts différent d'une preuve à l'autre, part
    /// manquante).
    #[error("proof shares are incomplete or inconsistent")]
    IncompleteShares,
    /// Deux preuves pour la même part dans un même lot.
    #[error("duplicate asset in a proof bundle")]
    DuplicateProof,
    /// Le fichier de snapshot ne recalcule pas l'engagement de son en-tête.
    #[error("snapshot does not match its commitment: {0}")]
    SnapshotMismatch(&'static str),
    /// Le fichier de snapshot est illisible (JSON, ligne manquante).
    #[error("malformed snapshot file: {0}")]
    MalformedSnapshot(String),
}
