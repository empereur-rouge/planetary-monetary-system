use crate::EncryptedPayload;
use pms_config::{ConfigUpdate, GovernanceTier};
use pms_types_contract::Contract;
use pms_types_nft::NftAction;
use pms_types_transaction::{Transaction, TxInput, TxOutput};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PayloadEnvelope {
    Plain(PlainPayload),         // DEV / interne
    Encrypted(EncryptedPayload), // PROD privé
}

/// Un output chiffré individuellement pour son destinataire + coordinateur
/// Contient un TxOutput (address, amount) chiffré
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncryptedRewardOutput {
    /// Le payload chiffré contenant {address, amount}
    /// Recipients: [destinataire_x25519, coordinator_x25519]
    pub encrypted: EncryptedPayload,
}

/// Voie par laquelle un `PlainPayload::Mint` justifie le PMS **natif** qu'il
/// crée (0.35.0 A3). Sous le profil `closed_loop`, le consensus exige une voie
/// sur tout mint natif et applique la règle correspondante :
///
/// | Voie | Règle |
/// |---|---|
/// | `Genesis` | une seule fois, montant exact `[launch] genesis_supply` |
/// | `Baseline`, `TokenConversion` | consomme le budget de la période `epoch` |
/// | `FeeRecycle` | ne consomme rien, ne peut que remplir ce que les frais ont détruit |
/// | `OnRamp` | exige l'interrupteur `fiat_onramp` (interdit sous `closed_loop`) |
/// | `Faucet` | refusé sous `closed_loop` |
///
/// Les voies budgétées portent l'index de leur période (`epoch`, celui que le
/// gate a réservé) : la validation ne dépend pas de l'horloge du nœud qui
/// rejoue l'historique. Hors `closed_loop`, la voie est informative, sauf le
/// kill-switch `mint_enabled` qui refuse toute voie autre que `FeeRecycle`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MintClaim {
    /// Allocation initiale d'un réseau `closed_loop`, une seule fois.
    Genesis,
    /// Émission de base au taux cible (résidu du budget de la période).
    Baseline {
        /// Période dont le budget est consommé.
        epoch: u64,
    },
    /// Émission contre une preuve de paiement en monnaie réelle (voie A).
    OnRamp {
        /// Période dont le budget est consommé.
        epoch: u64,
    },
    /// Conversion token custom → PMS au taux du contrat (voie B, `MintNative`).
    TokenConversion {
        /// Période dont le budget est consommé.
        epoch: u64,
    },
    /// Faucet de développement (jamais sous `closed_loop`).
    Faucet,
    /// Redistribution de frais déjà collectés (supply-neutre sur le cycle).
    FeeRecycle,
}

/// Charges utiles en clair d'un bloc.
///
/// Le PMS natif et les actifs de ce moteur ne sont **pas remboursables** : aucune
/// variante ne paie vers l'extérieur (cf. [`PlainPayload::value_reach`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlainPayload {
    Genesis,
    Mint {
        outputs: Vec<TxOutput>,
        /// Voie revendiquée pour le PMS natif créé (cf. [`MintClaim`]). Absente
        /// des blocs antérieurs à 0.35.0 et non sérialisée quand absente : l'id
        /// d'un bloc existant ne change pas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claim: Option<MintClaim>,
    },
    TxUtxo(Transaction),
    /// Brûle des tokens : destruction permanente (la supply baisse). Le burner
    /// dépense ses UTXOs via `tx.inputs` (signés par ses `tx.unlocks`, comme
    /// `TxUtxo`) ; `tx.outputs` est le change (même asset, renvoyé à `owner`).
    /// `amount = Σ(inputs[asset_id]) − Σ(outputs[asset_id])` est DÉTRUIT (aucun
    /// output créé pour cette part → la supply baisse).
    ///
    /// **Owner-signé** (l'utilisateur brûle ses propres fonds — autorité comme
    /// `TxUtxo`, pas coordinator-only ; le bloc reste forgé/signé par le
    /// Coordinator en single-writer).
    ///
    /// **Payload PLAIN par choix** (pas chiffré comme les transferts) : un burn
    /// est public-by-design (proof-of-burn auditable, supply vérifiable), comme
    /// `BridgeLock`/`Seize`. Conséquence assumée : l'adresse du burner et le
    /// montant sont en clair on-DAG.
    ///
    /// **Destiné à déclencher les contrats `OnTokenBurn{asset_id}`** — le
    /// câblage event→listener→mint (voie B complète) arrive en phase suivante ;
    /// aujourd'hui le burn est inerte côté contrats (aucun mint déclenché).
    TokenBurn {
        /// Transaction portant les `inputs` (UTXOs consommés), le change
        /// (`outputs`), et les `unlocks` (signatures du owner).
        ///
        /// **INVARIANTS** (vérifiés par `validate_token_burn_async`) : `tx.fee`
        /// DOIT être `"0"` (un burn ne paie pas de frais) ; `tx.outputs` est
        /// UNIQUEMENT du change vers `owner` (pas de tiers, même `asset_id`).
        /// Ces contraintes sont structurellement absentes du type `Transaction`
        /// réutilisé — elles sont imposées à la validation, pas par le schéma.
        tx: Transaction,
        /// Asset brûlé (`None` = PMS natif). **Dérivation épinglée par le
        /// validateur** (cf. ci-dessous).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset_id: Option<String>,
        /// Montant détruit (= Σ inputs − Σ change, pour `asset_id`). Réduit la supply.
        amount: String,
        /// Adresse du burner (routage + trigger contrat + activité).
        ///
        /// **`owner`, `amount`, `asset_id` ne sont PAS couverts par la signature
        /// du burner** (`signing_message` ne commit que `{network_id, inputs,
        /// outputs, fee}`). Ce sont des dénormalisations de commodité (les
        /// chemins sans accès UTXO — classify, block_id — en ont besoin) que
        /// `validate_token_burn_async` RE-DÉRIVE et ÉPINGLE contre l'état signé +
        /// le UTXO set (tous les inputs/change appartiennent à `owner`, même
        /// asset, `amount == inputs − change`). Sûr UNIQUEMENT grâce à ce
        /// re-check ; ne jamais l'affaiblir.
        owner: String,
    },
    /// Règlement atomique d'une vente marketplace (protocole 2.7) avec **royalty
    /// de revente enforced au consensus**.
    ///
    /// Déclare une vente — l'item (`asset_sold`, `quantity`) passe du `seller` à
    /// l'`buyer`, le paiement (`price` en `price_asset`) de l'`buyer` au `seller`
    /// — et embarque la transaction UTXO `tx` **co-signée** par les deux parties
    /// (chaque input déverrouillé par son propriétaire, cf. `TxUtxo`). Le
    /// validateur RÉ-DÉRIVE la royalty depuis le registre de `asset_sold`
    /// ([`crate::TokenMetadata::effective_royalty`]) et EXIGE que `tx.outputs`
    /// respecte la forme (item→acheteur, `price×bps/10000`→bénéficiaire dans
    /// `price_asset`, reste→vendeur) — sinon le bloc est **rejeté**. Item ET
    /// paiement bougent dans le même bloc : atomicité tout-ou-rien.
    ///
    /// **Owner-signé** (autorité comme `TxUtxo` : pas coordinator-only ; le bloc
    /// reste forgé/signé par le Coordinator en single-writer). **Payload PLAIN**
    /// (la vente est publique-by-design : prix, parties, royalty auditables).
    ///
    /// Fonctionne pour **tout token / toute classe SFT / tout ledger**, la
    /// royalty étant versée dans l'**asset de paiement** (pas forcément PMS).
    MarketSettle {
        /// Transaction UTXO co-signée portant les mouvements atomiques (inputs
        /// vendeur+acheteur, outputs item/royalty/net/change, `fee` gas brûlé).
        /// Validée par la MÊME `validate_plain_txutxo` que `TxUtxo` (signatures,
        /// ownership, conservation par-asset, compliance) AVANT le gate royalty.
        tx: Transaction,
        /// Asset vendu (token `asset_id` OU classe SFT `"collection:class"`).
        /// Porte la politique royalty. Jamais le PMS natif (on ne « vend » pas
        /// du PMS comme item).
        asset_sold: String,
        /// Quantité de l'item transférée à l'acheteur (décimal string > 0).
        quantity: String,
        /// Asset de paiement (`None` = PMS natif, `Some(x)` = token/SFT). DOIT
        /// différer de `asset_sold`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        price_asset: Option<String>,
        /// Prix total payé par l'acheteur au vendeur, AVANT split royalty (> 0).
        price: String,
        /// Adresse du vendeur (propriétaire actuel de l'item). Ré-vérifiée contre
        /// les propriétaires d'inputs par le validateur (binding de rôle).
        seller: String,
        /// Adresse de l'acheteur (reçoit l'item, paie le prix). Ré-vérifiée idem.
        buyer: String,
    },
    Milestone {
        approved: Vec<String>,
        /// Si true, distribue le pool de fees aux nœuds proportionnellement à leurs blocs
        #[serde(default)]
        distribute_node_rewards: bool,
    },
    /// Action NFT (Mint, Transfer, Use, Burn)
    Nft(NftAction),
    /// Mise à jour de configuration (Coordinator seulement)
    ConfigUpdate(ConfigUpdate),
    /// Proposition de gouvernance (plan §4) : **annonce** un changement de config
    /// timelocké, ancré DAG. N'applique RIEN — le timelock court jusqu'à
    /// `enact_after_ms` (= `announced_at_ms + durée(tier)`). Coordinator-only.
    /// Le changement réel est appliqué par un `GovernanceEnact` après expiration.
    GovernanceProposal {
        /// `SHA-256(update + tier + announced_at)` — déterministe.
        proposal_id: String,
        /// Le changement de config à appliquer à l'enact.
        update: ConfigUpdate,
        /// Palier d'impact (→ durée du timelock).
        tier: GovernanceTier,
        /// Justification publique.
        reason: String,
        /// Horodatage de l'annonce (ms).
        announced_at_ms: u64,
        /// Effet autorisé à partir de cet instant (ms). **Invariant timelock**.
        enact_after_ms: u64,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// **Applique** une proposition après expiration du timelock — exécute son
    /// `ConfigUpdate`. REJETÉ si `now < enact_after` (timelock non écoulé) ou si
    /// la proposition n'est pas `Pending`. Coordinator-only.
    GovernanceEnact {
        proposal_id: String,
        reason: String,
    },
    /// **Annule** une proposition `Pending` (avant effet). Coordinator-only.
    GovernanceCancel {
        proposal_id: String,
        reason: String,
    },
    /// Distribution de récompenses (fees + block rewards) - VERSION PLAIN (dev only)
    /// Créé automatiquement par le serveur après chaque transaction
    Reward {
        /// Outputs de distribution des fees (treasury, creator, parents)
        fee_outputs: Vec<TxOutput>,
        /// Outputs de block reward (creator, treasury)
        reward_outputs: Vec<TxOutput>,
        /// Montant brûlé (deflationary)
        #[serde(default)]
        burned: String,
        /// ID du bloc de transaction associé
        tx_block_id: String,
    },
    /// Distribution de récompenses CHIFFRÉES (pour production)
    /// Chaque output est chiffré individuellement pour son destinataire + coordinator
    EncryptedReward {
        /// Outputs chiffrés individuellement
        encrypted_outputs: Vec<EncryptedRewardOutput>,
        /// Montant brûlé (public, pas de destinataire)
        #[serde(default)]
        burned: String,
        /// ID du bloc de transaction associé
        tx_block_id: String,
    },
    /// Enregistrement d'un nouveau token (Coordinator seulement)
    TokenCreate(TokenMetadata),
    /// Enregistrement d'une nouvelle **classe semi-fongible** (SFT, façon
    /// ERC-1155 — `pms-spec-semi-fungibles.md`). Coordinator seulement. La classe
    /// est un asset fongible (`asset_id = "collection:class"`) porté par le moteur
    /// UTXO, avec des métadonnées riches PUBLIQUES. Mint/transfert/burn réutilisent
    /// `Mint`/`TxUtxo`/`TokenBurn`.
    SftClassCreate(SftClass),
    /// Met à jour la **politique royalty de revente** d'un asset déjà enregistré
    /// (token OU classe SFT) — protocole 2.7. **Autorisé par la SIGNATURE du
    /// bénéficiaire ACTUEL** (co-signature), PAS par le coordinateur/admin.
    ///
    /// La royalty étant résolue depuis le registre **au moment du settlement**
    /// (pas figée dans l'item au mint), écraser ici `royalty_bps` /
    /// `royalty_beneficiary` fait payer le NOUVEAU bénéficiaire par toutes les
    /// ventes futures. N'affecte AUCUNE vente passée. Les deux champs sont les
    /// nouvelles valeurs ABSOLUES à écrire (mêmes sémantiques que sur
    /// [`TokenMetadata`]/[`SftClass`] : `royalty_bps = None` ⇒ plus de royalty,
    /// `royalty_beneficiary = None` ⇒ défaut = `creator`).
    ///
    /// # Autorité (consensus)
    /// Le validateur EXIGE que `auth_signature_b64` soit une signature valide de
    /// `auth_pubkey_hex` sur [`royalty_update_signing_message`], ET que
    /// `auth_pubkey_hex` dérive l'adresse du **bénéficiaire courant** de l'asset
    /// (ou du `creator` si aucun bénéficiaire explicite). Le bloc reste forgé par
    /// le Coordinator (single-writer) mais le Coordinator NE PEUT PAS rediriger la
    /// royalty sans cette signature. Anti-replay : l'autorisateur devant être le
    /// bénéficiaire *courant*, une signature rejouée après un changement échoue.
    RoyaltyUpdate {
        /// Asset ciblé : `asset_id` d'un token OU `"collection:class"` d'une classe SFT.
        asset_id: String,
        /// Nouveau taux en bps (`None` = plus de royalty). Validé `≤ 10_000`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        royalty_bps: Option<u32>,
        /// Nouveau bénéficiaire Bech32 (`None` = défaut = créateur). Non-vide si présent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        royalty_beneficiary: Option<String>,
        /// Clé publique secp256k1 (hex sec1) de l'AUTORISATEUR = bénéficiaire courant.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) de l'autorisateur sur
        /// [`royalty_update_signing_message`]`(network_id, asset_id, royalty_bps,
        /// royalty_beneficiary)`.
        auth_signature_b64: String,
    },
    /// Met à jour la **politique de sponsorisation du gaz** d'un asset déjà
    /// enregistré (token OU classe SFT) — protocole 2.9. **Autorisé par la
    /// SIGNATURE du `creator`**, PAS par le coordinateur/admin.
    ///
    /// L'autorisateur est le `creator` et non le `mint_authority` : la politique
    /// engage l'argent du pool de sponsorisation, qui appartient à celui qui l'a
    /// approvisionné, pas à celui qui a le droit d'émettre des unités. Les deux
    /// rôles sont volontairement dissociables (un opérateur custodial peut
    /// détenir le `mint_authority` sans pouvoir toucher à la trésorerie).
    ///
    /// Les trois champs sont les nouvelles valeurs **ABSOLUES** à écrire, mêmes
    /// sémantiques que sur [`TokenMetadata`] (`None` ⇒ champ effacé, donc
    /// `gas_sponsor_mode: None` ⇒ retour à [`GasSponsorMode::Disabled`] et
    /// `sponsor_limits: None` ⇒ **plus aucun garde-fou**).
    ///
    /// # Autorité (consensus)
    /// Le validateur EXIGE que `auth_signature_b64` soit une signature valide de
    /// `auth_pubkey_hex` sur [`sponsor_policy_update_signing_message`], ET que
    /// `auth_pubkey_hex` dérive l'adresse `creator` de l'asset. Le bloc reste
    /// forgé par le Coordinator (single-writer) mais le Coordinator NE PEUT PAS
    /// modifier la politique sans cette signature. Anti-replay : la signature
    /// commit à `sponsor_version`, qui avance à chaque application.
    SponsorPolicyUpdate {
        /// Asset ciblé : `asset_id` d'un token OU `"collection:class"` d'une classe SFT.
        asset_id: String,
        /// Nouveau mode (`None` ⇒ `Disabled`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gas_sponsor_mode: Option<GasSponsorMode>,
        /// Nouveau prix d'une unité en PMS (`None` ⇒ pas de composante
        /// proportionnelle). Borné par le couloir gouverné.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gas_rate: Option<String>,
        /// Nouveaux garde-fous (`None` ⇒ aucune limite).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sponsor_limits: Option<SponsorLimits>,
        /// Clé publique secp256k1 (hex sec1) de l'AUTORISATEUR = `creator`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) de l'autorisateur sur
        /// [`sponsor_policy_update_signing_message`].
        auth_signature_b64: String,
    },
    /// Grave la politique de transfert **restreinte** d'un actif (protocole
    /// 2.10 P4) — opération à sens unique, une seule fois par actif.
    ///
    /// C'est la voie de migration des actifs créés avant 2.10 : ils naissent
    /// [`TransferPolicy::Open`] et doivent être gravés **explicitement**. Rien ne
    /// bascule automatiquement — un actif déjà en circulation ne change pas de
    /// nature dans le dos de ses porteurs.
    ///
    /// # Pourquoi le payload ne porte pas la politique cible
    ///
    /// Parce qu'il n'y en a qu'une possible. Ne pas exposer de champ, c'est
    /// rendre le desserrage **non représentable** plutôt que le refuser par un
    /// contrôle qu'un refactor pourrait perdre.
    ///
    /// # Autorité (consensus)
    ///
    /// Signature du `creator` de l'actif sur
    /// [`asset_transfer_policy_signing_message`], re-vérifiée au persist — même
    /// modèle que `RoyaltyUpdate`. Pas de compteur anti-replay : l'opération est
    /// idempotente-par-refus, un rejeu tombe sur « déjà gravé ».
    AssetTransferPolicySet {
        /// Asset ciblé : `asset_id` d'un token OU `"collection:class"` d'une classe SFT.
        asset_id: String,
        /// Clé publique secp256k1 (hex sec1) de l'autorisateur = `creator`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) du `creator` sur le message canonique.
        auth_signature_b64: String,
    },

    /// Inscrit ou retire des **accepteurs du réseau** (protocole 2.10 P3).
    ///
    /// En [mode restreint](pms_config::RuntimeConfig::restricted_mode), un
    /// transfert ne peut aller que vers une adresse inscrite ici : c'est la règle
    /// qui distingue une monnaie de boucle fermée d'un moyen de paiement
    /// librement transmissible.
    ///
    /// # Autorité (consensus)
    ///
    /// **Coordinator-only**, comme `Freeze`/`Seize`/`ConfigUpdate`. C'est
    /// l'opérateur qui contracte avec ses accepteurs : il n'existe pas de tiers
    /// dont la signature aurait un sens ici. Le contrôle vit dans
    /// `validate_payload_authority`.
    ///
    /// # Pourquoi pas de timelock de gouvernance
    ///
    /// Inscrire un accepteur sous contrat est un acte d'exploitation courant —
    /// imposer 45 jours rendrait le produit inutilisable. Ce qui est gouverné,
    /// c'est **l'existence de la règle** (`restricted_mode`), pas la composition
    /// de la liste. L'auditabilité est assurée autrement : chaque mouvement est un
    /// bloc DAG signé et horodaté, donc la composition du réseau à toute date
    /// passée est reconstructible, et une expansion massive est visible.
    ///
    /// Les deux champs sont appliqués `remove` **après** `add` : une même identité
    /// présente dans les deux listes finit retirée (choix fail-closed).
    AcceptorUpdate {
        /// Adresses à INSCRIRE. Formes acceptées : bech32m, pubkey hex compressée
        /// ou non — le consensus normalise en identité avant d'écrire, pour qu'un
        /// accepteur inscrit sous une forme soit reconnu sous les autres.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<String>,
        /// Adresses à RETIRER, mêmes formes acceptées.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },

    /// Inscrit ou retire des adresses de l'**allowlist de sponsorisation** d'un
    /// asset (protocole 2.9 P4b). **Autorisé par la SIGNATURE du `creator`**,
    /// comme [`PlainPayload::SponsorPolicyUpdate`].
    ///
    /// L'allowlist ne mord que si `sponsor_limits.allowlist_only == true` ; on
    /// peut donc pré-inscrire une population puis basculer le drapeau en une
    /// seule transaction, sans fenêtre pendant laquelle personne n'est éligible.
    ///
    /// # Pourquoi un bloc DAG et pas un simple write CF
    /// L'allowlist décide qui dépense l'argent de la réserve. C'est une mutation
    /// d'état persistante engageant des fonds : elle DOIT être auditable dans le
    /// DAG (`CLAUDE.md`, traçabilité). L'ancien `gas_pools`, lui, écrivait
    /// directement en base — c'est précisément ce que 2.9 corrige.
    ///
    /// # Autorité (consensus)
    /// Signature de `auth_pubkey_hex` sur
    /// [`sponsor_allowlist_update_signing_message`], et `auth_pubkey_hex` doit
    /// dériver l'adresse `creator` de l'asset. Anti-replay : la signature commit
    /// au `sponsor_version` courant, qui avance à chaque application — une
    /// autorisation capturée sur-DAG est morte dès l'application suivante.
    SponsorAllowlistUpdate {
        /// Asset ciblé : `asset_id` d'un token OU `"collection:class"` d'une classe SFT.
        asset_id: String,
        /// Adresses à INSCRIRE. Formes acceptées : bech32m, pubkey hex
        /// compressée ou non — le consensus normalise en identité avant
        /// d'écrire, pour qu'un utilisateur inscrit sous une forme soit reconnu
        /// sous les autres.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<String>,
        /// Adresses à RETIRER, mêmes formes acceptées.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
        /// Clé publique secp256k1 (hex sec1) de l'AUTORISATEUR = `creator`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) de l'autorisateur sur
        /// [`sponsor_allowlist_update_signing_message`].
        auth_signature_b64: String,
    },
    /// Approvisionne la **réserve de gaz** d'un asset custom (protocole 2.9).
    ///
    /// `tx` est une transaction UTXO **normale** : le déposant signe ses propres
    /// inputs et `validate_transaction_full` s'applique intégralement. Le montant
    /// crédité est la somme des outputs NATIFS adressés à
    /// [`sponsor_pool_address`]`(asset_id)` — le consensus le re-dérive, il ne
    /// fait jamais confiance à un montant déclaré.
    ///
    /// # Autorité
    /// **Aucune signature détachée n'est requise et c'est délibéré** : les inputs
    /// sont déjà signés par leur propriétaire, donc personne ne peut déposer
    /// l'argent d'un tiers. N'importe qui peut en revanche abonder le pool d'un
    /// asset dont il n'est pas le créateur — c'est un cadeau, et un cadeau que le
    /// donateur ne peut pas reprendre (seul le `creator` retire, cf.
    /// `SponsorWithdraw`). Sponsoriser le token d'autrui n'est pas une attaque.
    ///
    /// # Ce que le consensus refuse
    /// Un output natif qui n'est ni la réserve ni le change du déposant : sans ce
    /// garde, un `SponsorDeposit` pourrait dissimuler un transfert ordinaire et
    /// contourner la facturation du gaz.
    SponsorDeposit {
        /// Asset dont la réserve est approvisionnée. DOIT être un asset
        /// enregistré (token OU classe SFT) — résolution fail-closed.
        asset_id: String,
        /// Transaction UTXO signée par le déposant, dont au moins un output natif
        /// adresse la réserve de l'asset.
        tx: Transaction,
    },
    /// Brûle depuis la réserve d'un asset ce que ses utilisateurs ont déjà
    /// consommé en gaz sponsorisé (protocole 2.9 §5.4). **Coordinator seulement.**
    ///
    /// # Pourquoi un règlement différé plutôt qu'un burn par transaction
    ///
    /// Si chaque transaction sponsorisée dépensait un UTXO de la réserve,
    /// l'adresse deviendrait un point chaud et deux transactions concurrentes du
    /// même token se disputeraient le même UTXO. La consommation n'est donc
    /// qu'un compteur ; ce payload solde périodiquement la dette accumulée en UN
    /// bloc, exactement comme la distribution des frais règle le `FeePool`.
    ///
    /// # Autorité
    /// Comme [`PlainPayload::BridgeLock`], les `inputs` sont dépensés **sans
    /// `unlocks`** : personne ne détient la clé d'une adresse `spool1…`, donc
    /// aucune signature ne pourrait exister. La seule autorité est que le bloc
    /// soit signé par le Coordinator — et le consensus **re-dérive lui-même** le
    /// montant à brûler depuis `SponsorPool::settleable()`, il ne lit aucun
    /// montant déclaré.
    SponsorSettle {
        /// Asset dont la réserve est soldée.
        asset_id: String,
        /// UTXOs de la réserve consommés. DOIVENT tous appartenir à
        /// `sponsor_pool_address(asset_id)`.
        inputs: Vec<TxInput>,
        /// Change re-créé sur la réserve. La différence `Σ inputs − Σ outputs`
        /// est le montant BRÛLÉ, et le consensus exige qu'elle soit égale à la
        /// dette courante.
        outputs: Vec<TxOutput>,
    },
    /// Retire du PMS de la réserve d'un asset vers une adresse choisie par son
    /// **`creator`** (protocole 2.9 §5.2).
    ///
    /// # La brique sans précédent direct — et pourquoi elle en est la composition
    ///
    /// Rien dans le protocole ne permettait jusqu'ici à la signature d'un tiers
    /// d'autoriser une **dépense** d'UTXOs : `RoyaltyUpdate` et
    /// `SponsorPolicyUpdate` mutent le registre, `CustodialMint` crée des
    /// outputs, aucun ne dépense. Ce payload compose deux mécanismes existants :
    ///
    /// - la **dépense sans `unlocks`** de [`PlainPayload::BridgeLock`] — obligée
    ///   ici, puisque personne ne détient la clé d'une adresse `spool1…` ;
    /// - la **signature détachée à compteur monotone** de
    ///   [`PlainPayload::RoyaltyUpdate`] — c'est elle qui porte l'autorité, le
    ///   Coordinator ne pouvant PAS retirer l'argent d'un émetteur sans elle.
    ///
    /// # Autorité (consensus)
    /// 1. `auth_signature_b64` doit être une signature valide de
    ///    `auth_pubkey_hex` sur [`sponsor_withdraw_signing_message`], à la
    ///    version COURANTE du pool (anti-rejeu) ;
    /// 2. `auth_pubkey_hex` doit dériver l'adresse `creator` de l'asset — **pas**
    ///    le `mint_authority` : c'est l'argent de celui qui a approvisionné, pas
    ///    de celui qui a le droit d'émettre des unités ;
    /// 3. le montant retiré ne peut excéder `SponsorPool::withdrawable()`, qui se
    ///    calcule sur `consumed` et jamais sur `settled` — sinon le créateur
    ///    retirerait, entre deux règlements, du PMS que ses utilisateurs ont déjà
    ///    dépensé.
    SponsorWithdraw {
        /// Asset dont la réserve est ponctionnée.
        asset_id: String,
        /// UTXOs de la réserve consommés. Tous doivent lui appartenir.
        inputs: Vec<TxInput>,
        /// Sorties : le montant retiré vers l'adresse choisie, plus le change
        /// qui DOIT retourner à la réserve.
        outputs: Vec<TxOutput>,
        /// Destinataire du retrait.
        to: String,
        /// Montant retiré (le change est déduit des `outputs`).
        amount: String,
        /// Clé publique secp256k1 (hex sec1) de l'AUTORISATEUR = `creator`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) sur [`sponsor_withdraw_signing_message`].
        auth_signature_b64: String,
    },
    /// Mint d'un asset custom (token fongible OU classe SFT) autorisé par la
    /// **signature du wallet `mint_authority`** embarquée — PAS par le token admin
    /// du DAG (protocole 2.8, provisionnement custodial). Modèle exact de
    /// [`PlainPayload::RoyaltyUpdate`] : le Coordinator forge/signe le bloc
    /// (single-writer intact) mais NE PEUT PAS minter la classe/le token d'un
    /// créateur sans la signature de son `mint_authority`.
    ///
    /// Permet à N opérateurs custodiaux indépendants (chacun détenant les clés de
    /// SES créateurs) de minter leurs éditions capées SANS partager l'admin du DAG.
    /// Chaque opérateur mint uniquement les assets dont il détient le
    /// `mint_authority` ; la sur-émission reste bornée par `max_supply` au consensus.
    ///
    /// # Autorité (consensus, `do_persist_block_internal`)
    /// 1. `asset_id` DOIT résoudre à une entrée de registre (token OU classe SFT) —
    ///    résolution **fail-closed** ([`crate::TokenMetadata`] via
    ///    `resolve_asset_metadata_strict`) ; un asset non-enregistré ou natif
    ///    (`asset_id = None` en output) est rejeté. Le gate coordinateur global du
    ///    `Mint` classique NE s'applique PAS ici (payload distinct) — l'autorité
    ///    dérive ENTIÈREMENT de la signature `mint_authority`.
    /// 2. `auth_signature_b64` DOIT être une signature valide de `auth_pubkey_hex`
    ///    sur [`custodial_mint_signing_message`], ET `auth_pubkey_hex` DOIT dériver
    ///    l'adresse `mint_authority` enregistrée (`unlock_matches_address` — gère
    ///    pubkey-hex ET bech32m).
    /// 3. **Anti-replay** : `mint_nonce` (unique, choisi par le créateur) est
    ///    consommé une seule fois par asset (CF `custodial_mint_consumed` +
    ///    claim RAM atomique, comme `BridgeMint`). Un payload signé rejoué dans un
    ///    nouveau bloc (block-id différent) est rejeté.
    /// 4. **Cap** : `circulating + Σ(outputs) ≤ max_supply` re-vérifié sous un lock
    ///    per-asset tenu jusqu'à l'apply (anti-TOCTOU d'inflation multi-opérateurs).
    /// 5. **Compliance** : rejet si une adresse d'output est gelée.
    CustodialMint {
        /// Asset minté : `asset_id` d'un token OU `"collection:class"` d'une classe
        /// SFT. Tous les `outputs` DOIVENT porter exactement cet `asset_id`.
        asset_id: String,
        /// UTXOs créés (mêmes champs qu'un `Mint` : address, amount, asset_id,
        /// time-lock, spend-condition). `created_at` est écrasé par le système.
        outputs: Vec<TxOutput>,
        /// Clé publique secp256k1 (hex sec1) de l'AUTORISATEUR = `mint_authority`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) de l'autorisateur sur
        /// [`custodial_mint_signing_message`]`(network_id, asset_id, outputs, mint_nonce)`.
        auth_signature_b64: String,
        /// Nonce unique choisi par le créateur (anti-replay). Consommé une seule
        /// fois par `(asset_id, mint_nonce)`.
        mint_nonce: String,
    },
    /// Verrouille des UTXOs sur ce ledger pour un transfert cross-ledger.
    /// `amount` quitte le ledger source (il est re-créé sur la destination par
    /// le `BridgeMint`), `change` revient à l'émetteur, et le reste des inputs
    /// (`Σ inputs − amount − Σ change`) est le frais brûlé. Coordinator
    /// seulement.
    BridgeLock {
        /// UTXOs consommés (même format que TxUtxo inputs)
        inputs: Vec<TxInput>,
        /// Montant total verrouillé
        amount: String,
        /// Asset transféré (None = PMS natif)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset_id: Option<String>,
        /// ID du ledger destination
        dest_ledger_id: String,
        /// Adresse du destinataire sur le ledger destination
        dest_address: String,
        /// Rendu de monnaie, recréé sur CE ledger pour le propriétaire des
        /// inputs, dans l'actif du transfert, sans verrou ni condition. Absent
        /// de la sérialisation quand il est vide : les blocs antérieurs gardent
        /// leur id.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        change: Vec<TxOutput>,
    },
    /// Crée des UTXOs sur ce ledger en référençant un BridgeLock source.
    /// Coordinator seulement.
    BridgeMint {
        /// Outputs créés sur ce ledger
        outputs: Vec<TxOutput>,
        /// ID du bloc BridgeLock sur le ledger source (preuve)
        lock_block_id: String,
        /// ID du ledger source
        source_ledger_id: String,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// Gèle un compte : bloque toutes les transactions entrantes et sortantes.
    /// Coordinator seulement. Réversible via Unfreeze.
    Freeze {
        address: String,
        reason: String,
    },
    /// Dégèle un compte précédemment gelé. Coordinator seulement.
    Unfreeze {
        address: String,
        reason: String,
        freeze_block_id: String,
    },
    /// Saisit des UTXOs et les transfère au treasury. Coordinator seulement.
    Seize {
        from_address: String,
        inputs: Vec<TxInput>,
        outputs: Vec<TxOutput>,
        reason: String,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// Inverse une transaction si ses outputs n'ont pas été dépensés.
    /// Coordinator seulement.
    Reverse {
        original_block_id: String,
        inputs: Vec<TxInput>,
        outputs: Vec<TxOutput>,
        reason: String,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// Enregistrement d'un contrat déclaratif. Coordinator seulement.
    /// Le contrat est stocké dans RocksDB et évalué par le ContractEngine.
    ContractRegister(Contract),
    /// Activation/désactivation d'un contrat existant. Coordinator seulement.
    ContractUpdate {
        contract_id: String,
        enabled: bool,
        reason: String,
    },
    /// Transfert d'ownership d'un ledger, enregistré dans le DAG pour traçabilité.
    ///
    /// Le contenu sensible (new_owner_pubkey) est chiffré via X25519+AES-256-GCM.
    /// Seuls le propriétaire actuel et le coordinateur peuvent le déchiffrer.
    /// Le `ledger_id` reste en clair pour le routage et la validation.
    ///
    /// # Sécurité
    /// - Coordinator seulement (signature requise).
    /// - Le bloc constitue une preuve immuable du changement d'ownership dans le DAG.
    /// - Conforme à la règle : toute mutation d'état DOIT passer par le DAG.
    LedgerOwnershipTransfer {
        /// ID du ledger concerné (cleartext — nécessaire pour validation et routage).
        ledger_id: String,
        /// Données de transfert chiffrées : `OwnershipTransferData` sérialisé en JSON.
        /// Recipients: \[owner_x25519 (si connu), coordinator_x25519\]
        encrypted_transfer: EncryptedPayload,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// Rotation de la clé Coordinator (audit item 8, v0.7.4).
    ///
    /// Permet de remplacer la clé secp256k1 qui signe les blocs sans
    /// arrêter le réseau. Le bloc DOIT être signé par `old_pk`, qui
    /// DOIT être la clé Coordinator courante au moment du persist
    /// (bootstrap config OU dernier `new_pk` d'une rotation antérieure
    /// qui a déjà été appliquée). Une fois persisté :
    ///   - `new_pk` devient la clé "courante".
    ///   - `old_pk` reste un signataire valide pendant
    ///     `grace_window_seconds` secondes après le timestamp du bloc
    ///     (si `0`, la révocation est immédiate / atomic rotation).
    ///
    /// Le bloc est tracé dans le CF `coordinator_key_history` et
    /// rejoué au boot pour reconstruire l'ensemble des clés acceptées.
    CoordinatorKeyRotate {
        /// Clé qui signe ce bloc — DOIT être la coordinator key courante.
        old_pk: String,
        /// Nouvelle clé Coordinator qui prendra le relais.
        new_pk: String,
        /// Fenêtre de tolérance pendant laquelle `old_pk` reste valide.
        /// `0` révoque l'ancienne clé immédiatement après ce bloc.
        grace_window_seconds: u64,
        /// Approbations de l'autorité froide (0.37.0 B4e) — exigées au consensus
        /// quand le ledger a un ensemble d'approbateurs. Absent du JSON si `None` :
        /// les blocs historiques gardent leur id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<crate::AuthorityAuthorization>,
    },
    /// Preuve de réserves ancrée (protocole 2.6) — snapshot périodique de
    /// l'état agrégé du ledger, signé Coordinator.
    ///
    /// `state_root` = SHA-256 de l'itération ORDONNÉE (ordre des clés
    /// RocksDB, vue point-in-time consistante) de tous les UTXOs non dépensés
    /// (clé + valeur stockée), domain-séparé `pms-reserves-v1`. Tout
    /// vérificateur disposant du même état peut recomputer le root et
    /// comparer ; un mismatch prouve une divergence d'état.
    ///
    /// Le bloc constitue la preuve immuable on-DAG (conformément à la règle :
    /// toute donnée d'audit passe par le DAG) ; un pointeur de commodité vers
    /// le dernier snapshot est indexé hors-DAG pour `GET /v1/reserves/latest`.
    ReserveSnapshot {
        /// Racine d'état des UTXOs (64 hex chars, SHA-256).
        state_root: String,
        /// Supply totale par asset au moment du snapshot :
        /// `(asset_id, montant)` — `None` = natif du ledger.
        total_supply: Vec<(Option<String>, String)>,
        /// Nombre d'UTXOs non dépensés couverts par le root.
        utxo_count: u64,
        /// Horodatage du calcul (UNIX ms), informatif.
        computed_at_ms: u64,
        /// Engagement de passif (0.39.0 B5) : racine d'un arbre de Merkle à
        /// somme par actif, signée par le Coordinator
        /// ([`pms_liabilities::LiabilityCommitment`], `docs/LIABILITIES_B5.md`).
        ///
        /// Absent du JSON si `None` : les snapshots ancrés avant 0.39.0 gardent
        /// leur id. Quand il est présent, le consensus (DAG 3.37.0) exige des
        /// totaux égaux à `total_supply`, le réseau du bloc et une signature du
        /// signataire du bloc.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        liabilities: Option<pms_liabilities::LiabilityCommitment>,
    },
    /// **Jour du DAG** (0.35.0 A6) : le Coordinator annonce que le jour UTC
    /// `day` (jours depuis l'époque Unix) a commencé. Coordinator seulement.
    ///
    /// Un bloc ne porte pas d'horodatage signé ; les limites de transfert
    /// journalières (`pms_config::TransferLimits`) comptent donc les transferts
    /// sur CE jour-là, lu dans l'état du DAG, et non sur l'horloge du nœud qui
    /// valide — rejouer l'historique plus tard donne le même verdict.
    ///
    /// Règle de consensus : `day` est strictement supérieur au jour courant du
    /// ledger, et ne dépasse pas le jour de l'horloge du validateur plus 5 min
    /// (`pms_config::latest_admissible_chain_day`) : personne ne peut avancer
    /// le jour plus vite que le temps réel. Ne crée ni ne déplace aucune valeur.
    ChainDay {
        /// Jour UTC qui commence (`unix_ms / 86_400_000`).
        day: u64,
    },
    /// Règlement d'un lot de gains de jeu (0.36.0 B1) : crée `outputs` dans
    /// l'actif custom `asset_id`, sous la politique gouvernée
    /// (`RuntimeConfig.game_settlement[asset_id]`).
    ///
    /// L'autorité du payload est `service_signature_b64`, signature de
    /// `service_pubkey_hex` (une clé de service de la politique) sur
    /// [`game_settle_signing_message`]. Le bloc reste signé par le Coordinator.
    /// Le consensus vérifie l'interrupteur `game_settlement`, la clé, la
    /// signature, le jour du DAG, l'unicité de `(service_pubkey_hex,
    /// batch_id)`, les plafonds par paiement, par lot et par identité et par
    /// jour, le budget du jour et le `max_supply` de l'actif.
    GameSettle {
        /// Actif custom créé (jamais le PMS natif).
        asset_id: String,
        /// Identifiant du lot, choisi par le service (≤ 64 caractères).
        batch_id: String,
        /// Jour du DAG du lot.
        day: u64,
        /// Paiements : actif `asset_id`, montant > 0, sans verrou ni condition.
        outputs: Vec<TxOutput>,
        /// Clé publique secp256k1 (hex SEC1) du service signataire.
        service_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) de `service_pubkey_hex` sur
        /// [`game_settle_signing_message`].
        service_signature_b64: String,
    },
    /// Inscrit (`Some`) ou retire (`None`) la **politique de récompense aux
    /// détenteurs** d'un actif custom (0.40.0 B3, cf.
    /// [`pms_config::HolderRewardPolicy`]). **Autorisé par la SIGNATURE du
    /// `creator`** de l'actif, comme [`PlainPayload::SponsorPolicyUpdate`] :
    /// le Coordinator forge le bloc mais ne peut pas fixer la politique d'un
    /// actif qui n'est pas le sien.
    ///
    /// # Règles (consensus)
    /// - l'interrupteur `holder_rewards` du ledger est allumé (donc pas sous
    ///   `closed_loop`) et `day` est le jour courant du DAG du ledger ;
    /// - la politique a sa forme ([`pms_config::HolderRewardPolicy::validate`])
    ///   et tient dans le couloir du ledger
    ///   ([`pms_config::HolderRewardCorridor::admits`], supply en circulation
    ///   de l'actif) ;
    /// - `auth_signature_b64` est une signature de `auth_pubkey_hex` sur
    ///   [`holder_reward_policy_signing_message`] à la version COURANTE du
    ///   calendrier de l'actif (anti-rejeu), et `auth_pubkey_hex` dérive le
    ///   `creator` ;
    /// - `day ≤ valid_until_day` (l'autorisation n'a pas expiré) ;
    /// - l'effet est au début de la période suivante comptée depuis `day`
    ///   ([`pms_config::HolderRewardSchedule::with_change`]).
    HolderRewardPolicySet {
        /// Actif custom (`asset_id` d'un token ou `"collection:class"`) —
        /// jamais le PMS natif, gouverné par le ledger main.
        asset_id: String,
        /// Jour du DAG de l'inscription, posé par le Coordinator : le jour
        /// d'effet est une fonction du bloc seul, identique sur tout nœud
        /// qui le rejoue, quel que soit l'ordre d'un `ChainDay` frère.
        day: u64,
        /// Dernier jour du DAG où l'autorisation vaut (signé) : au-delà, elle
        /// est morte, même si la version n'a pas avancé.
        valid_until_day: u64,
        /// Nouvelle politique ; `None` = l'arrêter à la fin de la période.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        policy: Option<pms_config::HolderRewardPolicy>,
        /// Clé publique secp256k1 (hex SEC1) de l'autorisateur = `creator`.
        auth_pubkey_hex: String,
        /// Signature ECDSA (base64 DER) sur
        /// [`holder_reward_policy_signing_message`].
        auth_signature_b64: String,
    },
    /// Versement des récompenses dues pour une période clôturée (0.40.0 B3d) :
    /// crée `lines[i].output` pour le blocage `(txid, index)`, dans l'actif
    /// `asset_id` (`None` = PMS natif).
    ///
    /// # Règles (consensus)
    /// Coordinator seulement : les montants ne se choisissent pas, ils sont
    /// recalculés par chaque nœud à la clôture (`ChainDay`). Chaque ligne doit
    /// correspondre exactement à un dû non réglé de `(asset_id, start_day)` :
    /// même adresse, même montant, output sans verrou ni condition, dans
    /// l'actif. Interrupteur `holder_rewards` allumé, pas `closed_loop`,
    /// `mint_enabled`, aucun destinataire gelé, `max_supply` de l'actif tenu.
    /// Un dû réglé ne peut plus l'être (anti-rejeu par le registre des dus).
    HolderRewardPayout {
        /// Actif versé (`None` = PMS natif).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset_id: Option<String>,
        /// Premier jour de la période clôturée.
        start_day: u64,
        /// Lignes : au plus [`MAX_HOLDER_REWARD_PAYOUT_LINES`].
        lines: Vec<HolderRewardPayoutLine>,
    },
}

/// Plus de lignes d'un `HolderRewardPayout` : un payload reste sous 64 Kio
/// (≈ 250 octets par ligne).
pub const MAX_HOLDER_REWARD_PAYOUT_LINES: usize = 250;

/// Une ligne d'un [`PlainPayload::HolderRewardPayout`] : le blocage récompensé
/// et l'output qui le paie.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HolderRewardPayoutLine {
    /// Bloc du blocage récompensé.
    pub txid: String,
    /// Index du blocage dans ce bloc.
    pub index: u32,
    /// Output créé (adresse du blocage, montant dû).
    pub output: TxOutput,
}

impl HolderRewardPayoutLine {
    /// Les outputs créés par `lines`, dans leur ordre (celui de leurs index).
    pub fn outputs(lines: &[Self]) -> Vec<TxOutput> {
        lines.iter().map(|l| l.output.clone()).collect()
    }
}

/// Données de transfert d'ownership d'un ledger, sérialisées en JSON
/// puis chiffrées dans le champ `encrypted_transfer` de `LedgerOwnershipTransfer`.
///
/// Seuls le propriétaire actuel et le coordinateur peuvent déchiffrer ces données.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwnershipTransferData {
    /// Nouvelle clé publique du propriétaire.
    /// `None` = retour à admin-owned (pas de propriétaire spécifique).
    pub new_owner_pubkey: Option<String>,
    /// Raison du transfert (audit trail).
    pub reason: String,
    /// Clé X25519 du nouveau propriétaire (0.37.0 B4e), absente des blocs
    /// antérieurs : le transfert approuvé par l'autorité froide est appliqué
    /// depuis le bloc lui-même (`/admin/authority/submit`), qui doit donc porter
    /// la paire complète.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_owner_x25519_pubkey: Option<String>,
}

impl PayloadEnvelope {
    /// True iff the payload is wrapped in (or itself wraps) an encrypted
    /// envelope the server cannot decrypt. Used by webhook delivery and
    /// the multi-address SSE to flag events whose detail the server can't
    /// surface — the SaaS must use the per-wallet activity stream
    /// (which has the recipient X25519 key) for full detail.
    pub fn is_encrypted(&self) -> bool {
        matches!(
            self,
            PayloadEnvelope::Encrypted(_)
                | PayloadEnvelope::Plain(PlainPayload::EncryptedReward { .. })
        )
    }
}

/// Jusqu'où une charge utile peut porter de la valeur (0.35.0 A4).
///
/// **Le PMS n'est pas remboursable.** Aucune charge utile ne paie, ne rachète
/// ni ne convertit des avoirs en monnaie réelle ou vers une chaîne extérieure :
/// la valeur reste dans ce ledger, ou passe dans un AUTRE ledger interne de ce
/// moteur par le bridge (dont le consensus vérifie que la destination est un
/// ledger enregistré). Il n'existe volontairement pas de troisième catégorie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueReach {
    /// La valeur reste dans ce ledger.
    WithinLedger,
    /// La valeur passe dans un autre ledger interne de ce moteur (bridge).
    OtherInternalLedger,
}

impl PlainPayload {
    /// The cold-authority approvals of a privileged payload (B4e), if any.
    pub fn authorization(&self) -> Option<&crate::AuthorityAuthorization> {
        match self {
            PlainPayload::GovernanceProposal { authorization, .. }
            | PlainPayload::AcceptorUpdate { authorization, .. }
            | PlainPayload::BridgeMint { authorization, .. }
            | PlainPayload::Seize { authorization, .. }
            | PlainPayload::Reverse { authorization, .. }
            | PlainPayload::LedgerOwnershipTransfer { authorization, .. }
            | PlainPayload::CoordinatorKeyRotate { authorization, .. } => authorization.as_ref(),
            _ => None,
        }
    }

    /// Mutable slot of the approvals — `None` for payloads that cannot carry any.
    pub fn authorization_slot(&mut self) -> Option<&mut Option<crate::AuthorityAuthorization>> {
        match self {
            PlainPayload::GovernanceProposal { authorization, .. }
            | PlainPayload::AcceptorUpdate { authorization, .. }
            | PlainPayload::BridgeMint { authorization, .. }
            | PlainPayload::Seize { authorization, .. }
            | PlainPayload::Reverse { authorization, .. }
            | PlainPayload::LedgerOwnershipTransfer { authorization, .. }
            | PlainPayload::CoordinatorKeyRotate { authorization, .. } => Some(authorization),
            _ => None,
        }
    }

    /// The kind of a privileged payload — the ones that may carry approvals
    /// (B4e) — or `None`. A pure `match`: cheap enough for every block.
    pub fn approval_kind(&self) -> Option<&'static str> {
        Some(match self {
            PlainPayload::GovernanceProposal { .. } => "GovernanceProposal",
            PlainPayload::AcceptorUpdate { .. } => "AcceptorUpdate",
            PlainPayload::BridgeMint { .. } => "BridgeMint",
            PlainPayload::Seize { .. } => "Seize",
            PlainPayload::Reverse { .. } => "Reverse",
            PlainPayload::LedgerOwnershipTransfer { .. } => "LedgerOwnershipTransfer",
            PlainPayload::CoordinatorKeyRotate { .. } => "CoordinatorKeyRotate",
            _ => return None,
        })
    }

    /// `(kind, subject)` the approvers sign for a privileged payload
    /// ([`crate::approval_message`]), `None` for any other payload. The
    /// subject is the payload without its authorization, except for a
    /// governance proposal: its decision ([`crate::ProposalDecision`]).
    pub fn approval_subject(&self) -> Option<(&'static str, serde_json::Value)> {
        let kind = self.approval_kind()?;
        if let PlainPayload::GovernanceProposal {
            update,
            tier,
            reason,
            ..
        } = self
        {
            let decision = crate::ProposalDecision {
                update: update.clone(),
                tier: *tier,
                reason: reason.clone(),
            };
            return Some((kind, serde_json::to_value(decision).ok()?));
        }
        // Externally tagged: `{kind: {...}}`; `authorization` is the only field
        // left out (absent when `None`, the same JSON as a bare payload).
        let mut subject = serde_json::to_value(self).ok()?;
        if let Some(fields) = subject.get_mut(kind).and_then(|v| v.as_object_mut()) {
            fields.remove("authorization");
        }
        Some((kind, subject))
    }

    /// Classe chaque charge utile selon [`ValueReach`]. Le `match` est
    /// exhaustif et SANS bras générique : ajouter une variante oblige à la
    /// classer ici, donc à décider explicitement qu'elle ne fait pas sortir de
    /// valeur du moteur — une charge utile de rachat ou de paiement externe ne
    /// peut pas être ajoutée sans passer par ce point de revue. C'est une
    /// décision forcée par le compilateur, documentée dans le code — pas une
    /// preuve : la règle de consensus du bridge reste la garde.
    pub fn value_reach(&self) -> ValueReach {
        match self {
            PlainPayload::BridgeLock { .. } | PlainPayload::BridgeMint { .. } => {
                ValueReach::OtherInternalLedger
            }
            PlainPayload::AcceptorUpdate { .. }
            | PlainPayload::AssetTransferPolicySet { .. }
            | PlainPayload::ChainDay { .. }
            | PlainPayload::ConfigUpdate { .. }
            | PlainPayload::ContractRegister { .. }
            | PlainPayload::ContractUpdate { .. }
            | PlainPayload::CoordinatorKeyRotate { .. }
            | PlainPayload::CustodialMint { .. }
            | PlainPayload::EncryptedReward { .. }
            | PlainPayload::Freeze { .. }
            | PlainPayload::GameSettle { .. }
            | PlainPayload::Genesis
            | PlainPayload::GovernanceCancel { .. }
            | PlainPayload::GovernanceEnact { .. }
            | PlainPayload::GovernanceProposal { .. }
            | PlainPayload::HolderRewardPolicySet { .. }
            | PlainPayload::HolderRewardPayout { .. }
            | PlainPayload::LedgerOwnershipTransfer { .. }
            | PlainPayload::MarketSettle { .. }
            | PlainPayload::Milestone { .. }
            | PlainPayload::Mint { .. }
            | PlainPayload::Nft { .. }
            | PlainPayload::ReserveSnapshot { .. }
            | PlainPayload::Reverse { .. }
            | PlainPayload::Reward { .. }
            | PlainPayload::RoyaltyUpdate { .. }
            | PlainPayload::Seize { .. }
            | PlainPayload::SftClassCreate { .. }
            | PlainPayload::SponsorAllowlistUpdate { .. }
            | PlainPayload::SponsorDeposit { .. }
            | PlainPayload::SponsorPolicyUpdate { .. }
            | PlainPayload::SponsorSettle { .. }
            | PlainPayload::SponsorWithdraw { .. }
            | PlainPayload::TokenBurn { .. }
            | PlainPayload::TokenCreate { .. }
            | PlainPayload::TxUtxo { .. }
            | PlainPayload::Unfreeze { .. } => ValueReach::WithinLedger,
        }
    }

    /// Returns the outputs created by this payload, in the same order as
    /// they're indexed when forming `OutputId.index`. Used by every site
    /// that needs to resolve a UTXO to its `(address, amount, asset_id)` —
    /// `transaction_lookup`, UTXO indexer at persist time, balance scanner.
    /// Returns `None` for payload variants that create no UTXOs (Milestone,
    /// ConfigUpdate, ContractRegister, …).
    ///
    /// **Reward** : `fee_outputs` come first, then `reward_outputs` —
    /// matches how `persist_block` builds the `UtxoDelta`. Don't reorder
    /// without auditing every caller (UTXO indexing, lookup, balance).
    ///
    /// **Seize / Reverse** : returned even though they're coordinator-only
    /// — payment-rail watchers may need to display compliance reversals.
    pub fn outputs(&self) -> Option<Vec<TxOutput>> {
        match self {
            PlainPayload::TxUtxo(t) => Some(t.outputs.clone()),
            PlainPayload::Mint { outputs, .. } => Some(outputs.clone()),
            // CustodialMint = create only (no inputs), like Mint. The minted UTXOs
            // MUST be visible to the indexer / lookup / balance scanner.
            PlainPayload::CustodialMint { outputs, .. } => Some(outputs.clone()),
            PlainPayload::Reward {
                fee_outputs,
                reward_outputs,
                ..
            } => {
                let mut all = fee_outputs.clone();
                all.extend(reward_outputs.clone());
                Some(all)
            }
            PlainPayload::BridgeMint { outputs, .. } => Some(outputs.clone()),
            // BridgeLock: `amount` leaves this ledger (nothing created for it),
            // but the change (0.35.0 A8) IS created here, for the sender.
            PlainPayload::BridgeLock { change, .. } if !change.is_empty() => Some(change.clone()),
            // GameSettle (0.36.0 B1): create only, like Mint.
            PlainPayload::GameSettle { outputs, .. } => Some(outputs.clone()),
            // Versement des récompenses (0.40.0 B3d) : création seule, comme Mint.
            PlainPayload::HolderRewardPayout { lines, .. } => Some(HolderRewardPayoutLine::outputs(lines)),
            PlainPayload::Seize { outputs, .. } => Some(outputs.clone()),
            PlainPayload::Reverse { outputs, .. } => Some(outputs.clone()),
            // TokenBurn: only the CHANGE outputs are created UTXOs; the burned
            // amount creates nothing (supply drops). Indexer/balance must see change.
            PlainPayload::TokenBurn { tx, .. } => Some(tx.outputs.clone()),
            // MarketSettle: the wrapped tx moves item + payment; all its outputs
            // are created UTXOs (item→buyer, royalty→beneficiary, net→seller, change).
            PlainPayload::MarketSettle { tx, .. } => Some(tx.outputs.clone()),
            // SponsorDeposit: les outputs créent les UTXOs de la RÉSERVE (+ le
            // change du déposant). Les omettre rendrait le solde de l'adresse de
            // réserve invisible à l'indexeur — donc la preuve de réserve fausse.
            PlainPayload::SponsorDeposit { tx, .. } => Some(tx.outputs.clone()),
            // SponsorSettle: le change recréé sur la réserve EST un UTXO créé —
            // l'omettre ferait disparaître le reliquat aux yeux de l'indexeur,
            // et donc de la preuve de réserve.
            PlainPayload::SponsorSettle { outputs, .. } => Some(outputs.clone()),
            // SponsorWithdraw: les fonds rendus au créateur ET le change de la
            // réserve sont des UTXOs créés — l'indexeur doit voir les deux.
            PlainPayload::SponsorWithdraw { outputs, .. } => Some(outputs.clone()),
            // Aucune création d'UTXO. Liste exhaustive, sans `_` : une nouvelle
            // variante qui crée des UTXOs doit être classée ici, sinon l'indexeur
            // et l'historique ne la verraient pas (le `change` du `BridgeLock`
            // est resté invisible ainsi, 0.35.0 A8 → corrigé en 0.36.0 B1).
            PlainPayload::BridgeLock { .. }
            | PlainPayload::AcceptorUpdate { .. }
            | PlainPayload::AssetTransferPolicySet { .. }
            | PlainPayload::ChainDay { .. }
            | PlainPayload::ConfigUpdate { .. }
            | PlainPayload::ContractRegister { .. }
            | PlainPayload::ContractUpdate { .. }
            | PlainPayload::CoordinatorKeyRotate { .. }
            | PlainPayload::EncryptedReward { .. }
            | PlainPayload::Freeze { .. }
            | PlainPayload::Genesis
            | PlainPayload::GovernanceCancel { .. }
            | PlainPayload::GovernanceEnact { .. }
            | PlainPayload::GovernanceProposal { .. }
            | PlainPayload::HolderRewardPolicySet { .. }
            | PlainPayload::LedgerOwnershipTransfer { .. }
            | PlainPayload::Milestone { .. }
            | PlainPayload::Nft { .. }
            | PlainPayload::ReserveSnapshot { .. }
            | PlainPayload::RoyaltyUpdate { .. }
            | PlainPayload::SftClassCreate { .. }
            | PlainPayload::SponsorAllowlistUpdate { .. }
            | PlainPayload::SponsorPolicyUpdate { .. }
            | PlainPayload::TokenCreate { .. }
            | PlainPayload::Unfreeze { .. } => None,
        }
    }

    /// Every amount the payload writes **outside** its created outputs (see
    /// [`Self::outputs`]): the fee of a wrapped transaction, a burned, locked or
    /// withdrawn amount, a price and its item quantity. A snapshot's
    /// `total_supply` is a sum, not an amount moved: it is checked against the
    /// supply exactly instead. With [`Self::outputs`] it covers every amount a payload
    /// carries, so the consensus amount bound (0.40.0) can check them all in one
    /// place.
    ///
    /// Exhaustive `match` with no catch-all arm: a new variant that carries an
    /// amount has to be listed here, or its amounts escape the bound.
    pub fn scalar_amounts(&self) -> Vec<&str> {
        match self {
            PlainPayload::TxUtxo(tx) | PlainPayload::SponsorDeposit { tx, .. } => vec![&tx.fee],
            PlainPayload::TokenBurn { tx, amount, .. } => vec![&tx.fee, amount],
            PlainPayload::MarketSettle { tx, price, quantity, .. } => vec![&tx.fee, price, quantity],
            PlainPayload::SponsorWithdraw { amount, .. } | PlainPayload::BridgeLock { amount, .. } => {
                vec![amount]
            }
            PlainPayload::Reward { burned, .. } | PlainPayload::EncryptedReward { burned, .. } => {
                vec![burned]
            }
            // Les montants d'une politique (0.40.0 B3) ne déplacent rien, mais
            // bornent ce qui sera créé : même borne, en plus de `validate`.
            PlainPayload::HolderRewardPolicySet { policy, .. } => policy
                .as_ref()
                .map(|p| vec![p.period_budget.as_str(), p.min_lock_amount.as_str()])
                .unwrap_or_default(),
            PlainPayload::AcceptorUpdate { .. }
            | PlainPayload::AssetTransferPolicySet { .. }
            | PlainPayload::BridgeMint { .. }
            | PlainPayload::ChainDay { .. }
            | PlainPayload::ConfigUpdate { .. }
            | PlainPayload::ContractRegister { .. }
            | PlainPayload::ContractUpdate { .. }
            | PlainPayload::CoordinatorKeyRotate { .. }
            | PlainPayload::CustodialMint { .. }
            | PlainPayload::Freeze { .. }
            | PlainPayload::GameSettle { .. }
            | PlainPayload::Genesis
            | PlainPayload::GovernanceCancel { .. }
            | PlainPayload::GovernanceEnact { .. }
            | PlainPayload::GovernanceProposal { .. }
            | PlainPayload::HolderRewardPayout { .. }
            | PlainPayload::LedgerOwnershipTransfer { .. }
            | PlainPayload::Milestone { .. }
            | PlainPayload::Mint { .. }
            | PlainPayload::Nft { .. }
            | PlainPayload::ReserveSnapshot { .. }
            | PlainPayload::Reverse { .. }
            | PlainPayload::RoyaltyUpdate { .. }
            | PlainPayload::Seize { .. }
            | PlainPayload::SftClassCreate { .. }
            | PlainPayload::SponsorAllowlistUpdate { .. }
            | PlainPayload::SponsorPolicyUpdate { .. }
            | PlainPayload::SponsorSettle { .. }
            | PlainPayload::TokenCreate { .. }
            | PlainPayload::Unfreeze { .. } => Vec::new(),
        }
    }

    /// Every address the payload names as a future owner **outside** its
    /// created outputs: the recipient of a `BridgeLock`, whose `BridgeMint`
    /// will create the output on the destination ledger. With
    /// [`Self::outputs`] it lets the consensus refuse, at the source, an
    /// address no key can spend (0.40.0).
    ///
    /// Exhaustive `match` with no catch-all arm, like [`Self::scalar_amounts`].
    pub fn scalar_addresses(&self) -> Vec<&str> {
        match self {
            PlainPayload::BridgeLock { dest_address, .. } => vec![dest_address],
            PlainPayload::AcceptorUpdate { .. }
            | PlainPayload::AssetTransferPolicySet { .. }
            | PlainPayload::BridgeMint { .. }
            | PlainPayload::ChainDay { .. }
            | PlainPayload::ConfigUpdate { .. }
            | PlainPayload::ContractRegister { .. }
            | PlainPayload::ContractUpdate { .. }
            | PlainPayload::CoordinatorKeyRotate { .. }
            | PlainPayload::CustodialMint { .. }
            | PlainPayload::EncryptedReward { .. }
            | PlainPayload::Freeze { .. }
            | PlainPayload::GameSettle { .. }
            | PlainPayload::Genesis
            | PlainPayload::GovernanceCancel { .. }
            | PlainPayload::GovernanceEnact { .. }
            | PlainPayload::GovernanceProposal { .. }
            | PlainPayload::HolderRewardPolicySet { .. }
            | PlainPayload::HolderRewardPayout { .. }
            | PlainPayload::LedgerOwnershipTransfer { .. }
            | PlainPayload::MarketSettle { .. }
            | PlainPayload::Milestone { .. }
            | PlainPayload::Mint { .. }
            | PlainPayload::Nft { .. }
            | PlainPayload::ReserveSnapshot { .. }
            | PlainPayload::Reverse { .. }
            | PlainPayload::Reward { .. }
            | PlainPayload::RoyaltyUpdate { .. }
            | PlainPayload::Seize { .. }
            | PlainPayload::SftClassCreate { .. }
            | PlainPayload::SponsorAllowlistUpdate { .. }
            | PlainPayload::SponsorDeposit { .. }
            | PlainPayload::SponsorPolicyUpdate { .. }
            | PlainPayload::SponsorSettle { .. }
            | PlainPayload::SponsorWithdraw { .. }
            | PlainPayload::TokenBurn { .. }
            | PlainPayload::TokenCreate { .. }
            | PlainPayload::TxUtxo { .. }
            | PlainPayload::Unfreeze { .. } => Vec::new(),
        }
    }

    /// Returns the inner UTXO [`Transaction`] for the payloads that wrap one —
    /// `TxUtxo`, `TokenBurn`, `MarketSettle` — else `None`. Single accessor so
    /// call sites that need the wrapped `inputs`/`outputs`/`fee` (tx lookup, fee
    /// extraction) don't hand-enumerate these variants and can't silently omit
    /// one (mirrors [`Self::outputs`]).
    pub fn tx(&self) -> Option<&Transaction> {
        match self {
            PlainPayload::TxUtxo(tx)
            | PlainPayload::TokenBurn { tx, .. }
            | PlainPayload::MarketSettle { tx, .. }
            | PlainPayload::SponsorDeposit { tx, .. } => Some(tx),
            _ => None,
        }
    }
}

/// Message canonique qu'un bénéficiaire de royalty signe pour AUTORISER un
/// changement de politique (protocole 2.7). Bound au `network_id` (anti-replay
/// cross-chain) + domaine dédié. Renvoie le SHA-256 hex du JSON canonique
/// `{domain, network_id, asset_id, royalty_bps, royalty_beneficiary}` — **source
/// UNIQUE** partagée par le signeur (endpoint/SDK) ET le validateur consensus.
///
/// Anti-replay : la signature commit à l'asset, au `network_id`, à la NOUVELLE
/// politique exacte, ET à la **version courante** de la royalty (`current_version`,
/// compteur monotone). Une signature capturée sur-DAG ne peut pas être rejouée :
/// après tout changement, `royalty_version` avance, donc la version signée ne
/// correspond plus à la version courante et la signature est invalide. Combiné au
/// check « autorisateur == bénéficiaire courant », c'est une autorisation
/// **à usage unique**, liée à l'état exact qu'elle remplace.
pub fn royalty_update_signing_message(
    network_id: &str,
    asset_id: &str,
    royalty_bps: Option<u32>,
    royalty_beneficiary: Option<&str>,
    current_version: u64,
) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        royalty_bps: Option<u32>,
        royalty_beneficiary: Option<&'a str>,
        current_version: u64,
    }
    let canon = Canon {
        domain: "pms-royalty-update-v1",
        network_id,
        asset_id,
        royalty_bps,
        royalty_beneficiary,
        current_version,
    };
    // Sérialisation d'une struct à champs `&str`/`u32`/`u64` : infaillible et
    // déterministe (ordre de déclaration). `.expect` plutôt qu'un fail-open vers
    // un hash constant (audit : ne jamais dégrader silencieusement un message
    // de sécurité).
    let bytes = serde_json::to_vec(&canon).expect("canonical royalty message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message canonique que le `creator` signe pour **graver** la politique de
/// transfert restreinte d'un actif (protocole 2.10 P4).
///
/// Pas de compteur de version, contrairement à
/// [`royalty_update_signing_message`] : l'opération est à sens unique et
/// n'arrive qu'une fois. Un rejeu de la signature tombe sur « déjà gravé » au
/// consensus, donc il n'y a rien à protéger contre le rejeu — la seconde
/// application n'existe pas.
///
/// Le domaine est distinct de tous les autres : une signature de royalty ou de
/// politique de sponsorisation ne peut pas être détournée pour graver un actif.
pub fn asset_transfer_policy_signing_message(network_id: &str, asset_id: &str) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        /// Écrit en dur : la seule transition représentable. Le champ existe pour
        /// que le message soit auto-descriptif dans un audit de signature.
        policy: &'a str,
    }
    let canon = Canon {
        domain: "pms-asset-transfer-policy-v1",
        network_id,
        asset_id,
        policy: "AcceptorsOnly",
    };
    let bytes =
        serde_json::to_vec(&canon).expect("canonical transfer policy message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Domaine de dérivation de l'adresse de réserve d'un pool de sponsorisation.
const SPONSOR_POOL_DOMAIN_TAG: &[u8] = b"pms-sponsor-pool-v1";
/// Préfixe des adresses de réserve. Ne collisionne ni avec bech32m (`pms1…`,
/// `8e1…`) ni avec une pubkey hex ni avec `msig1…`.
pub const SPONSOR_POOL_PREFIX: &str = "spool1";

/// Adresse de la réserve PMS d'un asset sponsorisé (protocole 2.9 §4.1).
///
/// Dérivée déterministiquement de l'`asset_id`, sur le modèle exact de
/// `multisig_address` (domaine + préfixe + 20 premiers octets du SHA-256).
///
/// # Propriétés — c'est là que tient toute la sécurité de la réserve
///
/// - **Publiquement dérivable** : n'importe qui calcule l'adresse et vérifie le
///   solde on-chain. Un dépôt est adressable sans lookup, et la preuve de
///   réserve est une somme d'UTXOs que tout auditeur peut refaire.
/// - **Aucune clé privée n'existe pour cette adresse.** `unlock_matches_address`
///   ne peut donc JAMAIS l'autoriser : ni la forme pubkey-hex (ce n'est pas une
///   pubkey), ni la forme bech32m (ce n'est pas un bech32m valide). Un `TxUtxo`
///   normal ne peut structurellement pas dépenser la réserve. C'est un trou noir
///   — sauf pour les deux payloads coordinator-only dont le consensus re-dérive
///   lui-même le montant légal (`SponsorSettle`, `SponsorWithdraw`, phase 3).
/// - `address_identity` la classe `nonkey:` : elle n'est jamais confondue avec
///   l'identité d'une vraie partie dans la comptabilité des flux.
///
/// # Examples
///
/// ```
/// # use pms_types_payload::{sponsor_pool_address, SPONSOR_POOL_PREFIX};
/// let addr = sponsor_pool_address("edenite");
/// assert!(addr.starts_with(SPONSOR_POOL_PREFIX));
/// // Déterministe : deux appels donnent la même adresse.
/// assert_eq!(addr, sponsor_pool_address("edenite"));
/// // Et deux assets distincts ne partagent jamais de réserve.
/// assert_ne!(addr, sponsor_pool_address("edenit"));
/// ```
pub fn sponsor_pool_address(asset_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(SPONSOR_POOL_DOMAIN_TAG);
    // Longueur préfixée : sans elle, `("ab", "c")` et `("a", "bc")` — deux
    // asset_id concaténables — pourraient dériver la même réserve. Ici il n'y a
    // qu'un champ, mais la discipline évite d'introduire la faille en ajoutant
    // un second champ plus tard.
    hasher.update((asset_id.len() as u64).to_be_bytes());
    hasher.update(asset_id.as_bytes());
    let digest = hasher.finalize();
    format!("{SPONSOR_POOL_PREFIX}{}", hex::encode(&digest[..20]))
}

/// Message canonique que le `creator` d'un asset signe pour AUTORISER un
/// **retrait de sa réserve** de sponsorisation (protocole 2.9 §5.2).
///
/// Même contrat que les autres messages d'autorisation : domaine dédié, bound au
/// `network_id`, source UNIQUE partagée par le signeur et le validateur, et
/// commit à la version COURANTE du pool — une signature capturée sur-DAG est
/// morte dès qu'un retrait a atterri.
///
/// Commit au **destinataire ET au montant** : sans le destinataire, un
/// intermédiaire rejouerait l'autorisation vers sa propre adresse ; sans le
/// montant, il la rejouerait pour vider la réserve.
pub fn sponsor_withdraw_signing_message(
    network_id: &str,
    asset_id: &str,
    amount: &str,
    to: &str,
    current_version: u64,
) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        amount: &'a str,
        to: &'a str,
        current_version: u64,
    }
    let canon = Canon {
        domain: "pms-sponsor-withdraw-v1",
        network_id,
        asset_id,
        amount,
        to,
        current_version,
    };
    let bytes = serde_json::to_vec(&canon).expect("canonical withdraw message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message canonique que le `creator` d'un asset signe pour AUTORISER un
/// changement de **politique de sponsorisation du gaz** (protocole 2.9).
///
/// Même contrat que [`royalty_update_signing_message`] : domaine dédié, bound au
/// `network_id` (anti-replay cross-chain), **source UNIQUE** partagée par le
/// signeur (endpoint/SDK) et le validateur consensus, et commit à la version
/// COURANTE (`current_version` = `sponsor_version`) — une signature capturée
/// sur-DAG est morte dès qu'un changement a atterri.
///
/// La signature commit aux TROIS champs de politique, garde-fous compris : sans
/// ça, un intermédiaire pourrait rejouer une autorisation de changement de mode
/// en y greffant des `sponsor_limits` vides et ouvrir le pool au spam.
pub fn sponsor_policy_update_signing_message(
    network_id: &str,
    asset_id: &str,
    gas_sponsor_mode: Option<GasSponsorMode>,
    gas_rate: Option<&str>,
    sponsor_limits: Option<&SponsorLimits>,
    current_version: u64,
) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        gas_sponsor_mode: Option<GasSponsorMode>,
        gas_rate: Option<&'a str>,
        sponsor_limits: Option<&'a SponsorLimits>,
        current_version: u64,
    }
    let canon = Canon {
        domain: "pms-sponsor-policy-v1",
        network_id,
        asset_id,
        gas_sponsor_mode,
        gas_rate,
        sponsor_limits,
        current_version,
    };
    // Infaillible et déterministe : champs scalaires / `&str` / struct à ordre
    // de déclaration fixe. `.expect` plutôt qu'un fail-open vers un hash
    // constant (ne jamais dégrader silencieusement un message de sécurité).
    let bytes = serde_json::to_vec(&canon).expect("canonical sponsor message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message canonique que le `creator` d'un asset signe pour AUTORISER une
/// modification de son **allowlist de sponsorisation** (protocole 2.9 P4b).
///
/// Même contrat que [`sponsor_policy_update_signing_message`] : domaine dédié,
/// bound au `network_id`, source UNIQUE partagée par le signeur et le
/// validateur, et commit à la version COURANTE.
///
/// Les deux listes sont liées VERBATIM, dans l'ordre où elles sont soumises :
/// sans ça, un intermédiaire pourrait réordonner, tronquer `remove` ou allonger
/// `add` sur une autorisation par ailleurs valide — donc inscrire ses propres
/// adresses aux frais de l'émetteur. Le consensus normalise les adresses en
/// identités APRÈS avoir vérifié la signature, jamais avant : normaliser d'abord
/// ferait signer une chose et vérifier une autre.
pub fn sponsor_allowlist_update_signing_message(
    network_id: &str,
    asset_id: &str,
    add: &[String],
    remove: &[String],
    current_version: u64,
) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        add: &'a [String],
        remove: &'a [String],
        current_version: u64,
    }
    let canon = Canon {
        domain: "pms-sponsor-allowlist-v1",
        network_id,
        asset_id,
        add,
        remove,
        current_version,
    };
    let bytes = serde_json::to_vec(&canon).expect("canonical sponsor message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message canonique que le `mint_authority` d'un asset signe pour AUTORISER un
/// mint custodial (protocole 2.8). Bound au `network_id` (anti-replay cross-chain)
/// + domaine dédié. Renvoie le SHA-256 hex du JSON canonique
/// `{domain, network_id, asset_id, outputs, mint_nonce}` — **source UNIQUE**
/// partagée par le signeur (endpoint/SDK) ET le validateur consensus.
///
/// Les `outputs` sont sérialisés VERBATIM sauf `created_at`, normalisé à `None` :
/// ce champ est assigné par le système au persist (anti-antidatage, 2.5), donc
/// toute valeur cliente est ignorée et NE DOIT PAS entrer dans le message. Tous
/// les AUTRES champs d'output (`address`, `amount`, `asset_id`, `locked_until`,
/// `spend_condition`) SONT liés : sans ça, le Coordinator pourrait injecter un
/// time-lock ou une condition de dépense hors-signature sur les UTXOs mintés.
///
/// Anti-replay : la signature commit au `mint_nonce` (unique par asset). Combiné
/// à la consommation one-shot `(asset_id, mint_nonce)` au consensus (CF
/// `custodial_mint_consumed`), une signature capturée sur-DAG ne peut jamais être
/// rejouée pour minter deux fois.
pub fn custodial_mint_signing_message(
    network_id: &str,
    asset_id: &str,
    outputs: &[TxOutput],
    mint_nonce: &str,
) -> String {
    use sha2::{Digest, Sha256};
    // Normalise `created_at` à None (assigné par le système au persist). Les
    // autres champs optionnels d'output gardent leur `skip_serializing_if` →
    // forme canonique déterministe et identique côté SDK.
    let normalized: Vec<TxOutput> = outputs
        .iter()
        .map(|o| TxOutput {
            created_at: None,
            ..o.clone()
        })
        .collect();
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        asset_id: &'a str,
        outputs: &'a [TxOutput],
        mint_nonce: &'a str,
    }
    let canon = Canon {
        domain: "pms-custodial-mint-v1",
        network_id,
        asset_id,
        outputs: &normalized,
        mint_nonce,
    };
    // Sérialisation déterministe (ordre de déclaration + serde de TxOutput). Comme
    // pour la royalty : `.expect` plutôt qu'un fail-open vers un hash constant —
    // ne jamais dégrader silencieusement un message de sécurité.
    let bytes = serde_json::to_vec(&canon).expect("canonical custodial mint message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message signé par la clé de service d'un lot [`PlainPayload::GameSettle`]
/// (0.36.0 B1) : SHA-256 hex du JSON canonique `{domain:
/// "pms-game-settle-v1", network_id, ledger_id, asset_id, batch_id, day,
/// outputs}`.
///
/// `ledger_id` lie le lot à SON ledger (un lot d'`eden` ne vaut rien sur
/// `main`) ; `day` au jour du DAG ; `batch_id` à l'anti-rejeu. Les outputs sont
/// liés verbatim sauf `created_at` (assigné par le système au persist), comme
/// pour [`custodial_mint_signing_message`].
pub fn game_settle_signing_message(
    network_id: &str,
    ledger_id: &str,
    asset_id: &str,
    batch_id: &str,
    day: u64,
    outputs: &[TxOutput],
) -> String {
    use sha2::{Digest, Sha256};
    let normalized: Vec<TxOutput> = outputs
        .iter()
        .map(|o| TxOutput {
            created_at: None,
            ..o.clone()
        })
        .collect();
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        ledger_id: &'a str,
        asset_id: &'a str,
        batch_id: &'a str,
        day: u64,
        outputs: &'a [TxOutput],
    }
    let canon = Canon {
        domain: "pms-game-settle-v1",
        network_id,
        ledger_id,
        asset_id,
        batch_id,
        day,
        outputs: &normalized,
    };
    let bytes = serde_json::to_vec(&canon).expect("canonical game settle message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Message canonique que le `creator` d'un actif signe pour inscrire ou retirer
/// sa **politique de récompense aux détenteurs** (0.40.0 B3).
///
/// Même contrat que [`sponsor_policy_update_signing_message`] : domaine dédié,
/// source UNIQUE partagée par le signeur (route, SDK) et le consensus, liée au
/// `network_id` ET au ledger (une signature d'un ledger ne vaut pas sur un
/// autre où le même `creator` aurait un actif homonyme), et à la version
/// COURANTE du calendrier de l'actif (`current_version`) : une autorisation
/// capturée sur le DAG est morte dès qu'un changement a été inscrit — et au
/// plus tard après `valid_until_day`, dernier jour du DAG où elle vaut. La
/// politique entière est signée ; `None` (retrait) est signé comme tel.
pub fn holder_reward_policy_signing_message(
    network_id: &str,
    ledger_id: &str,
    asset_id: &str,
    policy: Option<&pms_config::HolderRewardPolicy>,
    valid_until_day: u64,
    current_version: u64,
) -> String {
    use sha2::{Digest, Sha256};
    #[derive(Serialize)]
    struct Canon<'a> {
        domain: &'a str,
        network_id: &'a str,
        ledger_id: &'a str,
        asset_id: &'a str,
        policy: Option<&'a pms_config::HolderRewardPolicy>,
        valid_until_day: u64,
        current_version: u64,
    }
    let canon = Canon {
        domain: "pms-holder-reward-policy-v1",
        network_id,
        ledger_id,
        asset_id,
        policy,
        valid_until_day,
        current_version,
    };
    let bytes = serde_json::to_vec(&canon).expect("canonical holder reward message is infallible");
    hex::encode(Sha256::digest(bytes))
}

/// Clé de consommation anti-replay d'un mint custodial (protocole 2.8) : couple
/// `(asset_id, mint_nonce)`. **Source UNIQUE** partagée par le claim RAM +
/// early-reject (pms-core, arm `CustodialMint`) ET l'écriture durable (pms-storage,
/// CF `custodial_mint_consumed`), pour que les deux ne puissent JAMAIS diverger.
/// Le séparateur `\0` ne peut apparaître ni dans un `asset_id`
/// (`[a-z0-9_:-]`) ni dans un `mint_nonce` (hex) → aucune collision de clé.
/// Consommée une seule fois `(asset_id, mint_nonce)`.
pub fn custodial_mint_consumed_key(asset_id: &str, mint_nonce: &str) -> String {
    format!("{asset_id}\u{0}{mint_nonce}")
}

/// Validates the resale-royalty policy fields shared by [`TokenMetadata`] and
/// [`SftClass`] (protocole 2.7): `royalty_bps ≤ 10_000` (a money-rule cap), and —
/// when `royalty_bps > 0` — a **required, non-empty `royalty_beneficiary`**.
///
/// The explicit-beneficiary requirement (audit B2) prevents a footgun: without
/// it, `effective_royalty` falls back to `creator`, which for admin-created
/// assets is a raw secp256k1 public key (sec1 hex), NOT a Bech32 address — so the
/// `MarketSettle` royalty `TxOutput` would be addressed by a pubkey hex, invisible
/// to balance-by-address indexing and awkward to spend. Requiring an explicit
/// payout address closes that.
///
/// **Single source of truth** — both the token registry (`register_token`) and
/// the SFT-class persist path call this, so the rule can never drift.
pub fn validate_royalty_fields(
    royalty_bps: Option<u32>,
    royalty_beneficiary: Option<&str>,
) -> Result<(), String> {
    let bps = royalty_bps.unwrap_or(0);
    if bps > 10_000 {
        return Err(format!("royalty_bps must be <= 10000, got {bps}"));
    }
    let beneficiary = royalty_beneficiary.map(str::trim).filter(|s| !s.is_empty());
    if royalty_beneficiary.is_some() && beneficiary.is_none() {
        return Err("royalty_beneficiary cannot be empty".into());
    }
    if bps > 0 && beneficiary.is_none() {
        return Err("royalty_beneficiary is required when royalty_bps > 0".into());
    }
    Ok(())
}

/// Mode de sponsorisation du gaz d'un asset custom (protocole 2.9).
///
/// Détermine QUI paie le frais de protocole — toujours libellé en PMS — quand
/// une transaction porte cet asset. Le PMS natif (`asset_id = None`) n'est
/// jamais sponsorisé.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum GasSponsorMode {
    /// L'utilisateur paie en PMS, sinon la transaction est refusée. Défaut —
    /// comportement historique, et le seul qui ne coûte rien à l'émetteur.
    #[default]
    Disabled,
    /// L'utilisateur paie s'il détient du PMS, sinon le pool de l'émetteur paie.
    /// Migration douce d'une base d'utilisateurs déjà pourvue en PMS.
    Preferred,
    /// Le pool de l'émetteur paie toujours ; l'utilisateur ne touche jamais de
    /// PMS. Cible « UX sans crypto visible » d'un token d'entreprise.
    Required,
}

/// Garde-fous anti-vidange du pool de sponsorisation (protocole 2.9 §8).
///
/// Sans limites, un pool sponsorisé est **vidable** : un attaquant détenant une
/// seule unité du token spamme des transferts de poussière et brûle les PMS de
/// l'émetteur. C'est le problème classique des paymasters ERC-4337 — les
/// limites ne sont pas un confort, elles sont ce qui rend la sponsorisation
/// déployable sur un réseau ouvert.
///
/// Montants en decimal string (jamais de `f64` : [`TokenMetadata`] dérive `Eq`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SponsorLimits {
    /// Plafond de dépense du pool sur une fenêtre glissante de 24 h, en PMS.
    /// `None` = pas de plafond. **Durable** (compté dans la CF du pool) : c'est
    /// de l'argent, il ne doit pas se réinitialiser au redémarrage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_cap_pms: Option<String>,
    /// Quota de transactions sponsorisées par adresse et par 24 h. `None` = pas
    /// de quota. Compté **en RAM** : une écriture CF par transaction et par
    /// adresse serait une amplification d'écriture inacceptable dans le chemin
    /// chaud. Perdre le compteur au redémarrage est acceptable pour un rate
    /// limit — l'exposition résiduelle reste bornée par `daily_cap_pms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_address_daily_tx: Option<u32>,
    /// Montant de transfert minimum, en unités du token, pour être éligible à
    /// la sponsorisation. Tue le spam de poussière. `None` = pas de minimum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_transfer_amount: Option<String>,
    /// Frais maximum sponsorisé pour UNE transaction, en PMS. Borne
    /// l'exposition du pool au multiplicateur de congestion. `None` = pas de
    /// borne.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fee_per_tx_pms: Option<String>,
    /// Si `true`, seules les adresses inscrites par l'émetteur sont
    /// sponsorisées. Le mode le plus restrictif, pour un token dont les
    /// utilisateurs sont connus (employés, clients enrôlés).
    #[serde(default)]
    pub allowlist_only: bool,
}

/// Valide le **format** des champs de sponsorisation partagés par
/// [`TokenMetadata`] et [`SftClass`] (protocole 2.9).
///
/// **Source unique** : appelée par le registre token (`validate_token_metadata`)
/// ET par l'arm consensus `SponsorPolicyUpdate`, pour que la règle ne puisse pas
/// diverger entre création et mise à jour.
///
/// Ne vérifie QUE ce qui est invariant : décimales parseables, positives, au plus
/// 8 décimales, quotas non nuls. Le **couloir gouverné** sur `gas_rate`
/// (`[gas_rate_min, gas_rate_max]` de la `RuntimeConfig`) est vérifié séparément
/// là où la config runtime est disponible — c'est un paramètre de gouvernance,
/// pas un invariant de format, et il peut bouger sans invalider le registre.
/// Précision maximale d'un montant de sponsorisation. Doit rester égale à
/// `pms_token::Amount::DECIMALS` — la valeur est recopiée ici plutôt
/// qu'importée pour ne pas faire dépendre le crate de types du crate monétaire ;
/// le test `sponsor_decimals_match_amount_precision` (pms-token) verrouille
/// l'égalité.
pub const SPONSOR_DECIMALS: u32 = 8;

/// Renvoie le `gas_rate` **déjà parsé** quand il est présent, pour que l'appelant
/// n'ait pas à re-parser une chaîne qu'on vient de valider. C'est ce
/// re-parsing qui avait fait diverger les deux vérifications de couloir : l'une
/// échouait proprement, l'autre substituait `0` via `unwrap_or_default()`.
pub fn validate_sponsor_fields(
    gas_rate: Option<&str>,
    sponsor_limits: Option<&SponsorLimits>,
) -> Result<Option<rust_decimal::Decimal>, String> {
    /// Un montant de sponsorisation : décimal, > 0, ≤ [`SPONSOR_DECIMALS`].
    fn check_positive_decimal(field: &str, raw: &str) -> Result<rust_decimal::Decimal, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(format!("{field} cannot be empty"));
        }
        let d = rust_decimal::Decimal::from_str_exact(s)
            .map_err(|e| format!("{field} is not a valid decimal: {e}"))?;
        if d <= rust_decimal::Decimal::ZERO {
            return Err(format!("{field} must be > 0, got {s}"));
        }
        if d.scale() > SPONSOR_DECIMALS {
            return Err(format!(
                "{field} exceeds {SPONSOR_DECIMALS} decimals, got {s}"
            ));
        }
        Ok(d)
    }

    let parsed_rate = match gas_rate {
        Some(rate) => Some(check_positive_decimal("gas_rate", rate)?),
        None => None,
    };

    if let Some(limits) = sponsor_limits {
        if let Some(v) = limits.daily_cap_pms.as_deref() {
            check_positive_decimal("daily_cap_pms", v)?;
        }
        if let Some(v) = limits.min_transfer_amount.as_deref() {
            check_positive_decimal("min_transfer_amount", v)?;
        }
        if let Some(v) = limits.max_fee_per_tx_pms.as_deref() {
            check_positive_decimal("max_fee_per_tx_pms", v)?;
        }
        if limits.per_address_daily_tx == Some(0) {
            // Un quota de 0 interdirait TOUTE sponsorisation en gardant le mode
            // affiché comme actif — piège de configuration. `None` est la façon
            // d'exprimer « pas de quota », `Disabled` celle de tout couper.
            return Err("per_address_daily_tx must be > 0 (use None for no quota)".into());
        }
    }

    Ok(parsed_rate)
}

/// Vue **pré-parsée** de la politique de sponsorisation d'un asset, telle que
/// le chemin de facturation la consomme (protocole 2.9).
///
/// # Pourquoi un type distinct de [`TokenMetadata`]
///
/// Le registre stocke chaque montant en `String` — c'est le bon choix pour la
/// persistance (pas de perte de précision, format stable sur le fil). Mais le
/// chemin de facturation lit ces valeurs à CHAQUE transaction sponsorisée : les
/// re-parser à chaque fois, c'est un `serde_json::from_slice` du
/// `TokenMetadata` entier plus quatre `Decimal::from_str_exact`, sur un moteur
/// qui tient 10k TPS. Cette struct est ce qu'on met en cache — parsé une fois,
/// invalidé à l'écriture du registre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAssetPolicy {
    /// Qui paie le gaz des transactions portant cet asset.
    pub mode: GasSponsorMode,
    /// Prix déclaré d'une unité, en PMS. `None` ⇒ pas de composante
    /// proportionnelle, seul le plancher réseau s'applique.
    pub gas_rate: Option<rust_decimal::Decimal>,
    /// `creator` de l'asset — l'autorisateur des mutations de politique et de
    /// pool. Recopié ici pour éviter une seconde lecture de registre.
    pub creator: String,
    /// Plafond de dépense du pool sur 24 h glissantes.
    pub daily_cap_pms: Option<rust_decimal::Decimal>,
    /// Quota de transactions sponsorisées par adresse et par 24 h.
    pub per_address_daily_tx: Option<u32>,
    /// Montant de transfert minimum, en unités du token, pour être éligible.
    pub min_transfer_amount: Option<rust_decimal::Decimal>,
    /// Frais maximum sponsorisé pour une transaction, en PMS.
    pub max_fee_per_tx_pms: Option<rust_decimal::Decimal>,
    /// Seules les adresses inscrites par l'émetteur sont sponsorisées.
    pub allowlist_only: bool,
}

impl TokenMetadata {
    /// Projette les champs de sponsorisation en leur forme pré-parsée.
    ///
    /// Un montant illisible est traité comme **absent**, pas comme zéro : le
    /// registre valide déjà le format à l'écriture (`validate_sponsor_fields`,
    /// appelé par `put_token` et `put_sft_class`), donc ce cas n'arrive que sur
    /// une base corrompue — et une limite absente est le repli SÛR (on refuse de
    /// sponsoriser plutôt que d'inventer une borne à zéro qui bloquerait tout,
    /// ou une borne infinie qui ouvrirait le pool).
    pub fn resolve_sponsor_policy(&self) -> ResolvedAssetPolicy {
        let dec = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .and_then(|v| rust_decimal::Decimal::from_str_exact(v).ok())
        };
        let limits = self.sponsor_limits.as_ref();
        ResolvedAssetPolicy {
            mode: self.effective_sponsor_mode(),
            gas_rate: dec(&self.gas_rate),
            creator: self.creator.clone(),
            daily_cap_pms: limits.and_then(|l| dec(&l.daily_cap_pms)),
            per_address_daily_tx: limits.and_then(|l| l.per_address_daily_tx),
            min_transfer_amount: limits.and_then(|l| dec(&l.min_transfer_amount)),
            max_fee_per_tx_pms: limits.and_then(|l| dec(&l.max_fee_per_tx_pms)),
            allowlist_only: limits.is_some_and(|l| l.allowlist_only),
        }
    }
}

/// Métadonnées d'un token enregistré dans le DAG.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenMetadata {
    /// Identifiant unique du token (ex: "edenite")
    pub asset_id: String,
    /// Symbole court (ex: "EDEN")
    pub symbol: String,
    /// Nom complet (ex: "Edenite Token")
    pub name: String,
    /// Nombre de décimales (ex: 8)
    pub decimals: u8,
    /// Supply maximum (None = illimité)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_supply: Option<String>,
    /// Adresse du créateur
    pub creator: String,
    /// Clé publique autorisée à mint ce token
    pub mint_authority: String,
    /// Demurrage opt-in (protocole 2.5) : décote en basis points par JOUR
    /// PLEIN écoulé depuis la création de l'UTXO (`floor((now - created_at)
    /// / 24h)`). `None` ou `0` = pas de demurrage (comportement historique).
    ///
    /// La valeur effective d'un UTXO à la dépense est
    /// `amount - amount × bps × jours / 10_000` (plancher 0). La conservation
    /// devient `sum(outputs) <= sum(effective_inputs)` pour cet asset — la
    /// décote est brûlée implicitement (réduction de la supply circulante).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demurrage_bps_per_day: Option<u32>,
    /// Mint collatéralisé (protocole 2.3 v2) : adresse de réserve sur le MÊME
    /// ledger. Quand définie, tout mint de cet asset exige que
    /// `(circulating + minted) × collateral_ratio_bps / 10_000` soit couvert
    /// par la somme des UTXOs de `collateral_asset_id` détenus à cette
    /// adresse ET encore time-lockés (`locked_until > now`, protocole 2.1).
    ///
    /// Invariant CONTINU re-vérifié à chaque mint : l'émission totale ne peut
    /// jamais dépasser la réserve actuellement verrouillée — pas de référence
    /// d'UTXO dans le payload, donc pas de double-comptage possible d'une
    /// même réserve entre plusieurs mints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collateral_address: Option<String>,
    /// Asset du collatéral (`None` = natif du ledger). Lu seulement si
    /// `collateral_address` est défini.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collateral_asset_id: Option<String>,
    /// Ratio de couverture en basis points (10_000 = 1:1 numérique entre
    /// montant minté et collatéral verrouillé). OBLIGATOIRE quand
    /// `collateral_address` est défini (validé au registry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collateral_ratio_bps: Option<u32>,
    /// Royalty de revente (marketplace, protocole 2.7) : part en **basis points**
    /// du PRIX d'une vente [`PlainPayload::MarketSettle`] reversée au
    /// `royalty_beneficiary`. `None`/`0` = pas de royalty. Invariant : `≤ 10_000`
    /// (100 %). Lue au consensus quand cet asset est l'`asset_sold` d'un settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub royalty_bps: Option<u32>,
    /// Bénéficiaire de la royalty (Bech32). `None` ⇒ défaut = `creator`. Reversé
    /// dans l'asset de PAIEMENT (pas forcément PMS). Modifiable via `RoyaltyUpdate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub royalty_beneficiary: Option<String>,
    /// Compteur monotone **anti-replay** des changements de royalty (protocole
    /// 2.7). Incrémenté à chaque `RoyaltyUpdate` appliqué ; la signature
    /// d'autorisation commit à la version COURANTE via
    /// [`royalty_update_signing_message`] → une signature capturée sur-DAG ne peut
    /// jamais être rejouée (la version aura avancé). `0` = jamais modifiée.
    #[serde(default)]
    pub royalty_version: u64,
    /// Prix déclaré d'UNE unité de cet asset, en PMS (protocole 2.9). Sert
    /// d'unique pont entre un montant libellé en unités du token et le frais de
    /// protocole, qui est toujours libellé en PMS : le moteur ne connaît aucun
    /// prix de marché.
    ///
    /// `None` ⇒ pas de composante proportionnelle : seul le plancher réseau
    /// s'applique. Borné par le couloir gouverné `[gas_rate_min, gas_rate_max]`
    /// — sous-déclarer léserait le réseau (le plancher couvre ce cas), mais
    /// sur-déclarer ferait brûler le PMS des utilisateurs eux-mêmes en mode
    /// `Disabled`/`Preferred`, où c'est l'utilisateur qui paie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_rate: Option<String>,
    /// Qui paie le gaz des transactions portant cet asset. `None` ⇒
    /// [`GasSponsorMode::Disabled`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    /// Garde-fous anti-vidange du pool. `None` ⇒ aucune limite — à ne PAS
    /// laisser tel quel sur un réseau ouvert, cf. [`SponsorLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sponsor_limits: Option<SponsorLimits>,
    /// Compteur monotone **anti-replay** des changements de politique de
    /// sponsorisation (protocole 2.9). Même mécanique que `royalty_version` :
    /// la signature d'autorisation commit à la version COURANTE via
    /// [`sponsor_policy_update_signing_message`], donc une signature capturée
    /// sur-DAG est morte dès qu'un changement a atterri. Compteur **distinct**
    /// de `royalty_version` : les deux politiques ont des autorisateurs
    /// différents (bénéficiaire courant vs créateur) et ne doivent pas
    /// s'invalider mutuellement.
    #[serde(default)]
    pub sponsor_version: u64,
    /// Politique de transfert **de cet actif** (protocole 2.10 P4).
    ///
    /// Gravée à l'enregistrement, ou une fois pour toutes par
    /// [`PlainPayload::AssetTransferPolicySet`] — et **jamais réversible** :
    /// aucun payload ne permet de revenir à [`TransferPolicy::Open`]. Voir
    /// [`TransferPolicy`] pour le raisonnement.
    #[serde(default)]
    pub transfer_policy: TransferPolicy,
}

/// Politique de transfert d'un actif (protocole 2.10 P4).
///
/// # Pourquoi elle existe alors que `restricted_mode` existe déjà
///
/// `restricted_mode` est un paramètre **du réseau**, gouverné : il se lève au
/// terme d'un préavis public de 45 jours. C'est un engagement crédible, mais un
/// régulateur qui demande « pouvez-vous rouvrir ? » obtient « oui, en 45 jours ».
///
/// Cette politique-ci est portée par **l'actif**. Une fois gravée, aucun chemin
/// du protocole ne la retire — la réponse devient « non, jamais, pour les unités
/// déjà émises ». C'est la différence entre un engagement et une propriété.
///
/// # L'irréversibilité est structurelle, pas vérifiée
///
/// Il n'existe **aucune** opération qui écrit `Open`. `AssetTransferPolicySet`
/// ne sait que graver `AcceptorsOnly`, et refuse un actif déjà gravé. Il n'y a
/// donc pas de contrôle « interdit de desserrer » qu'un futur refactor pourrait
/// contourner : le desserrage n'est pas représentable.
///
/// # Vouloir du fongible plus tard
///
/// Créer un **nouvel actif** en `Open`. L'ancien reste ce qu'il était — ce qui
/// est précisément l'intérêt : on n'a pas menti sur le premier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TransferPolicy {
    /// Librement transmissible entre toutes adresses. Comportement historique et
    /// défaut : un actif créé avant 2.10, ou créé sans déclaration, est `Open`.
    ///
    /// Reste soumis au `restricted_mode` **global** : « ouvert » décrit l'actif,
    /// pas le réseau.
    #[default]
    Open,
    /// Ne peut aller que vers un accepteur inscrit, l'émetteur lui-même (rendu
    /// de monnaie) ou une adresse de frais — **quel que soit l'état du
    /// `restricted_mode` global**, et pour toujours.
    AcceptorsOnly,
}

impl TransferPolicy {
    /// L'actif impose-t-il la règle des accepteurs à lui seul ?
    pub fn is_acceptors_only(self) -> bool {
        matches!(self, TransferPolicy::AcceptorsOnly)
    }
}

impl TokenMetadata {
    /// Mode de sponsorisation **effectif** : `None` ⇒ [`GasSponsorMode::Disabled`].
    /// Source unique partagée par le chemin de facturation serveur ET le
    /// validateur consensus.
    pub fn effective_sponsor_mode(&self) -> GasSponsorMode {
        self.gas_sponsor_mode.unwrap_or_default()
    }

    /// Résout la politique royalty **effective** de cet asset pour un settlement
    /// marketplace : `Some((bps, beneficiary))` si `royalty_bps > 0`, sinon
    /// `None`. Le bénéficiaire est `royalty_beneficiary` s'il est non-vide, à
    /// défaut le `creator` de l'asset. Source UNIQUE partagée par le builder
    /// serveur ET le validateur consensus (aucune divergence possible).
    pub fn effective_royalty(&self) -> Option<(u32, String)> {
        match self.royalty_bps {
            Some(bps) if bps > 0 => {
                let beneficiary = self
                    .royalty_beneficiary
                    .as_ref()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| self.creator.clone());
                Some((bps, beneficiary))
            }
            _ => None,
        }
    }
}

/// Métadonnées **publiques** d'une classe semi-fongible (SFT, façon ERC-1155 —
/// `pms-spec-semi-fungibles.md`).
///
/// Une classe est un asset **fongible à l'intérieur de la classe** (quantité par
/// détenteur, divisible selon `decimals`) et **distincte entre classes**. Son
/// `asset_id` est `"{collection_id}:{class_id}"` — le `:` garantit qu'il ne peut
/// jamais entrer en collision avec un token (dont l'`asset_id` ne contient PAS `:`) ni avec
/// le PMS natif (`asset_id = None`). Les soldes vivent dans le moteur UTXO, donc
/// la classe hérite gratuitement du time-lock, du demurrage et des spend-conditions.
///
/// Contrairement aux [`pms_types_nft::NftMetadata`] (par-instance, chiffrées), les
/// métadonnées de classe sont **un catalogue partagé par N détenteurs** → en clair.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SftClass {
    /// Identifiant complet de la classe = `"{collection_id}:{class_id}"`. C'est
    /// l'`asset_id` porté par les UTXO et la clé du registre `sft_classes`.
    pub asset_id: String,
    /// Collection (regroupe plusieurs classes), `[a-z0-9-]{1,32}`.
    pub collection_id: String,
    /// Classe au sein de la collection, `[a-z0-9-]{1,32}`.
    pub class_id: String,
    /// Nom affichable (ex: "Épée de fer"). Non vide, ≤ 128.
    pub name: String,
    /// URI vers l'asset (image, fichier). Optionnel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    /// Attributs de jeu libres (JSON sérialisé). Optionnel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<String>,
    /// Décimales : `0` = items entiers (1 épée), `>0` = divisible. ≤ 18.
    pub decimals: u8,
    /// Supply maximum de la classe (None = illimité). Decimal string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_supply: Option<String>,
    /// Demurrage opt-in (protocole 2.5) : décote en basis points par JOUR PLEIN
    /// écoulé depuis la création de l'UTXO. `None`/`0` = pas de demurrage. Identique
    /// au champ homonyme de [`TokenMetadata`] — les soldes SFT étant des UTXO, la
    /// décote s'applique par le MÊME mécanisme (≤ 10000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demurrage_bps_per_day: Option<u32>,
    /// Adresse/pubkey du créateur (immuable).
    pub creator: String,
    /// Clé publique autorisée à mint cette classe.
    pub mint_authority: String,
    /// Royalty de revente (marketplace, protocole 2.7) : part en **basis points**
    /// du PRIX d'une vente [`PlainPayload::MarketSettle`] de cette classe reversée
    /// au `royalty_beneficiary`. `None`/`0` = pas de royalty. `≤ 10_000`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub royalty_bps: Option<u32>,
    /// Bénéficiaire de la royalty (Bech32). `None` ⇒ défaut = `creator`. Reversé
    /// dans l'asset de PAIEMENT du settlement (pas forcément PMS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub royalty_beneficiary: Option<String>,
    /// Compteur monotone anti-replay des changements de royalty (cf. champ homonyme
    /// de [`TokenMetadata`]). `0` = jamais modifiée.
    #[serde(default)]
    pub royalty_version: u64,
    /// Prix déclaré d'une unité de la classe, en PMS (cf. champ homonyme de
    /// [`TokenMetadata`]). Une classe SFT est un asset fongible pour le moteur
    /// UTXO : sa sponsorisation obéit exactement aux mêmes règles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_rate: Option<String>,
    /// Qui paie le gaz des transactions portant cette classe. `None` ⇒
    /// [`GasSponsorMode::Disabled`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    /// Garde-fous anti-vidange du pool (cf. [`SponsorLimits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sponsor_limits: Option<SponsorLimits>,
    /// Compteur monotone anti-replay des changements de politique de
    /// sponsorisation (cf. champ homonyme de [`TokenMetadata`]).
    #[serde(default)]
    pub sponsor_version: u64,
    /// Politique de transfert de cette classe (protocole 2.10 P4). Gravée à
    /// l'enregistrement ou une fois pour toutes par
    /// [`PlainPayload::AssetTransferPolicySet`], jamais réversible. Reprise
    /// telle quelle par [`SftClass::to_token_metadata`] : le moteur applique la
    /// même règle aux tokens et aux classes SFT.
    #[serde(default)]
    pub transfer_policy: TransferPolicy,
}

impl SftClass {
    /// Vue `TokenMetadata` d'une classe SFT, pour réutiliser **telle quelle** la
    /// validation de mint contraint des assets custom (`mint_authority`,
    /// `max_supply`, granularité `decimals` — plan 2.3/2.4). Une classe SFT est,
    /// pour le moteur UTXO, un asset fongible : ses contraintes de mint sont les
    /// mêmes qu'un token. Le demurrage est repris tel quel ; pas de collatéral en v1.
    pub fn to_token_metadata(&self) -> TokenMetadata {
        TokenMetadata {
            asset_id: self.asset_id.clone(),
            symbol: self.class_id.clone(),
            name: self.name.clone(),
            decimals: self.decimals,
            max_supply: self.max_supply.clone(),
            creator: self.creator.clone(),
            transfer_policy: self.transfer_policy,
            mint_authority: self.mint_authority.clone(),
            demurrage_bps_per_day: self.demurrage_bps_per_day,
            collateral_address: None,
            collateral_asset_id: None,
            collateral_ratio_bps: None,
            royalty_bps: self.royalty_bps,
            royalty_beneficiary: self.royalty_beneficiary.clone(),
            royalty_version: self.royalty_version,
            // La sponsorisation du gaz (2.9) est reprise telle quelle : une
            // classe SFT est un asset fongible pour le moteur UTXO, donc son
            // gaz se facture et se sponsorise par le MÊME chemin qu'un token.
            gas_rate: self.gas_rate.clone(),
            gas_sponsor_mode: self.gas_sponsor_mode,
            sponsor_limits: self.sponsor_limits.clone(),
            sponsor_version: self.sponsor_version,
        }
    }
}

#[cfg(test)]
mod royalty_tests {
    use super::*;

    pub(super) fn base_meta() -> TokenMetadata {
        TokenMetadata {
            transfer_policy: Default::default(),
            asset_id: "tkn".into(),
            symbol: "TKN".into(),
            name: "Token".into(),
            decimals: 8,
            max_supply: None,
            creator: "pms1creator".into(),
            mint_authority: "pms1creator".into(),
            demurrage_bps_per_day: None,
            collateral_address: None,
            collateral_asset_id: None,
            collateral_ratio_bps: None,
            royalty_bps: None,
            royalty_beneficiary: None,
            royalty_version: 0,
            gas_rate: None,
            gas_sponsor_mode: None,
            sponsor_limits: None,
            sponsor_version: 0,
        }
    }

    #[test]
    /// Vecteurs GOLDEN de [`asset_transfer_policy_signing_message`] (2.10 P4).
    ///
    /// **Pourquoi des valeurs en dur et pas un re-calcul.** Les deux seuls
    /// appelants de cette fonction sont du code de production : le handler
    /// `prepare` qui émet le message, et le consensus qui le recalcule. Ils
    /// appellent la MÊME fonction — donc un réordonnancement des champs de
    /// `Canon`, ou un changement de la valeur `policy`, resterait vert au
    /// consensus tout en invalidant d'un coup toutes les signatures déjà
    /// produites par un SDK. C'est la tautologie `f(x) == f(x)` que le
    /// `CLAUDE.md` interdit. Les hashes ci-dessous ont été calculés
    /// indépendamment (JSON compact, ordre de déclaration, SHA-256 hex).
    #[test]
    fn asset_transfer_policy_signing_message_golden() {
        // JSON attendu (vecteur 1) :
        //   {"domain":"pms-asset-transfer-policy-v1","network_id":"pms-dev-v1",
        //    "asset_id":"loyalty","policy":"AcceptorsOnly"}
        let token = asset_transfer_policy_signing_message("pms-dev-v1", "loyalty");
        println!("token  → {token}");
        assert_eq!(
            token, "b9f736867cf842ab7549b0b6d0160f4e8170b5c5bc348314d95436e06cb8036c",
            "le message canonique a changé : TOUTE signature déjà émise devient invalide"
        );

        // Une classe SFT (`collection:class`) est un `asset_id` comme un autre.
        let sft = asset_transfer_policy_signing_message("pms-dev-v1", "studio:ticket");
        println!("sft    → {sft}");
        assert_eq!(
            sft,
            "5bf6e9ef194abf5888223f6b7311952c3533c0ca7f9873106b8c3588783014d5"
        );

        // Séparation de domaine : le network_id ET l'asset_id entrent dans le
        // hash, donc un message signé pour un réseau ou un actif ne vaut pas
        // pour un autre.
        assert_ne!(
            token,
            asset_transfer_policy_signing_message("pms-mainnet-v1", "loyalty"),
            "le network_id doit séparer les domaines"
        );
        assert_ne!(token, sft, "l'asset_id doit séparer les domaines");

        // Et le domaine diffère de celui de la royalty : une signature de
        // royalty ne peut pas être détournée pour graver un actif.
        assert_ne!(
            token,
            royalty_update_signing_message("pms-dev-v1", "loyalty", None, None, 0),
            "domaines de signature distincts"
        );
    }

    #[test]
    fn royalty_signing_message_golden() {
        // Vecteurs GOLDEN pour la parité cross-implémentation (SDK TypeScript).
        // Le SDK DOIT produire le MÊME JSON compact (ordre = déclaration, sans
        // espaces, `None`→`null`, `Some(x)`→`x`, u64 en nombre) puis SHA-256 hex.
        // JSON attendu (vecteur 1) :
        //   {"domain":"pms-royalty-update-v1","network_id":"pms-dev-v1",
        //    "asset_id":"studio:ticket","royalty_bps":2000,
        //    "royalty_beneficiary":"8e1abc","current_version":0}
        let v1 = royalty_update_signing_message(
            "pms-dev-v1",
            "studio:ticket",
            Some(2000),
            Some("8e1abc"),
            0,
        );
        // JSON attendu (vecteur 2, cas None) :
        //   {"domain":"pms-royalty-update-v1","network_id":"pms-dev-v1",
        //    "asset_id":"col:cls","royalty_bps":null,
        //    "royalty_beneficiary":null,"current_version":3}
        let v2 = royalty_update_signing_message("pms-dev-v1", "col:cls", None, None, 3);
        println!("GOLDEN v1 = {v1}");
        println!("GOLDEN v2 = {v2}");
        // Golden hardcodés (indépendants de la formule) — toute divergence côté SDK
        // OU tout changement du format de message casse ce test (bien voulu).
        assert_eq!(
            v1, "5ef3ba01105c96e4e1ab07a702ee4b2ccb2e21aa15f4243956261bd4ebbaeb4e",
            "PIN v1"
        );
        assert_eq!(
            v2, "4ae5830ef7f4ce6d8a966fc3fd19053cc3b40094e3e5930c813621b9dec5880f",
            "PIN v2"
        );
    }

    #[test]
    fn sponsor_signing_messages_golden() {
        // Vecteurs GOLDEN pour la parité SDK (protocole 2.9). Le SDK DOIT
        // produire le MÊME JSON compact — ordre des clés = ordre de DÉCLARATION
        // de `Canon`, champs `Option` ABSENTS quand `None` (jamais `null`, sauf
        // là où le champ n'est pas `skip_serializing_if`) — puis SHA-256 hex.
        //
        // Ces valeurs sont volontairement HARDCODÉES et non re-dérivées : un
        // golden re-calculé avec la même formule ne prouverait rien (cf. règle
        // anti-faux-tests n°4). Toute divergence côté SDK, ou tout changement du
        // format de message, casse ce test — c'est exactement ce qu'on veut,
        // parce qu'un message qui diverge rend TOUTES les signatures invalides.

        // ── 1) Politique ────────────────────────────────────────────────────
        // JSON attendu :
        //   {"domain":"pms-sponsor-policy-v1","network_id":"pms-dev-v1",
        //    "asset_id":"edenite","gas_sponsor_mode":"Required",
        //    "gas_rate":"0.00040000","sponsor_limits":{"daily_cap_pms":"50",
        //    "per_address_daily_tx":20,"allowlist_only":true},"current_version":7}
        let limits = SponsorLimits {
            daily_cap_pms: Some("50".into()),
            per_address_daily_tx: Some(20),
            min_transfer_amount: None,
            max_fee_per_tx_pms: None,
            allowlist_only: true,
        };
        let p1 = sponsor_policy_update_signing_message(
            "pms-dev-v1",
            "edenite",
            Some(GasSponsorMode::Required),
            Some("0.00040000"),
            Some(&limits),
            7,
        );
        // Tout à None. ATTENTION au piège : dans `Canon`, les trois champs
        // optionnels n'ont PAS de `skip_serializing_if`, donc ils sortent en
        // `null` — alors qu'À L'INTÉRIEUR de `SponsorLimits` les champs absents
        // sont OMIS et `allowlist_only` est toujours présent. Les deux règles
        // coexistent dans le même message ; un SDK qui applique la même à tous
        // les niveaux produit un hash différent et TOUTES ses signatures sont
        // rejetées. JSON attendu :
        //   {"domain":"pms-sponsor-policy-v1","network_id":"pms-dev-v1",
        //    "asset_id":"edenite","gas_sponsor_mode":null,"gas_rate":null,
        //    "sponsor_limits":null,"current_version":0}
        let p2 =
            sponsor_policy_update_signing_message("pms-dev-v1", "edenite", None, None, None, 0);

        // ── 2) Allowlist ────────────────────────────────────────────────────
        // Les listes sont liées VERBATIM, dans l'ordre soumis : réordonner
        // change le hash, donc un intermédiaire ne peut pas permuter les
        // adresses d'une autorisation par ailleurs valide.
        let a1 = sponsor_allowlist_update_signing_message(
            "pms-dev-v1",
            "edenite",
            &["8e1alice".to_string(), "8e1bob".to_string()],
            &["8e1carol".to_string()],
            3,
        );
        // Ordre inversé sur `add` → hash DIFFÉRENT (prouve le verbatim).
        let a2 = sponsor_allowlist_update_signing_message(
            "pms-dev-v1",
            "edenite",
            &["8e1bob".to_string(), "8e1alice".to_string()],
            &["8e1carol".to_string()],
            3,
        );

        // ── 3) Retrait ──────────────────────────────────────────────────────
        let w1 = sponsor_withdraw_signing_message("pms-dev-v1", "edenite", "12.5", "8e1creator", 4);

        println!("GOLDEN sponsor_policy    v1 = {p1}");
        println!("GOLDEN sponsor_policy    v2 = {p2}");
        println!("GOLDEN sponsor_allowlist v1 = {a1}");
        println!("GOLDEN sponsor_allowlist v2 = {a2}  (ordre inversé)");
        println!("GOLDEN sponsor_withdraw  v1 = {w1}");

        assert_ne!(a1, a2, "l'ordre des adresses est LIÉ à la signature");
        assert_ne!(p1, p2, "les champs de politique sont LIÉS à la signature");

        assert_eq!(
            p1, "05cbeba7c4854e60bc6965f3e31afe87f9f9c83b0d087411128961004778edb8",
            "PIN politique v1"
        );
        assert_eq!(
            p2, "fa7e7bde6a450f7970349473f8e7b259d537ab4dc9e685c46c11fa43a11f878d",
            "PIN politique v2"
        );
        assert_eq!(
            a1, "b5a80a4ec72768fa0106703478ad2e8bccf9527ffd8481bca2113f4bce19c204",
            "PIN allowlist v1"
        );
        assert_eq!(
            a2, "a7f28a8b6528f9da697ff7d8e437cb4a348a4e4016a3cb3e4f8b7f25c5ad0b83",
            "PIN allowlist v2 (ordre inversé)"
        );
        assert_eq!(
            w1, "842dc9544adb81e85ed930adcee93360ab410fdfca4dccaca6afc8e5ea6dc7ef",
            "PIN retrait v1"
        );
    }

    #[test]
    fn custodial_mint_signing_message_golden() {
        // Vecteurs GOLDEN pour la parité SDK. Le SDK DOIT produire le MÊME JSON
        // compact (ordre = déclaration, outputs sérialisés comme TxOutput, champs
        // optionnels absents si None, `created_at` toujours normalisé à None) puis
        // SHA-256 hex.
        //
        // Vecteur 1 — output simple (aucun champ optionnel). JSON attendu :
        //   {"domain":"pms-custodial-mint-v1","network_id":"pms-dev-v1",
        //    "asset_id":"studio:ticket",
        //    "outputs":[{"address":"8e1recipient","amount":"100","asset_id":"studio:ticket"}],
        //    "mint_nonce":"nonce-abc"}
        let out1 = TxOutput::new("8e1recipient", "100", Some("studio:ticket".into()));
        let v1 =
            custodial_mint_signing_message("pms-dev-v1", "studio:ticket", &[out1], "nonce-abc");
        // Vecteur 2 — output TIME-LOCKÉ (prouve que `locked_until` est lié à la
        // signature). JSON attendu :
        //   {"domain":"pms-custodial-mint-v1","network_id":"pms-dev-v1","asset_id":"col:cls",
        //    "outputs":[{"address":"8e1locked","amount":"50","asset_id":"col:cls","locked_until":1893456000000}],
        //    "mint_nonce":"n2"}
        let out2 = TxOutput::new_locked("8e1locked", "50", Some("col:cls".into()), 1893456000000);
        let v2 = custodial_mint_signing_message("pms-dev-v1", "col:cls", &[out2], "n2");
        // Vecteur 3 — MÊME output que v1 mais `created_at` renseigné : DOIT donner
        // le MÊME hash que v1 (le système écrase created_at → hors signature).
        let out3 = TxOutput {
            created_at: Some(1700000000000),
            ..TxOutput::new("8e1recipient", "100", Some("studio:ticket".into()))
        };
        let v3 =
            custodial_mint_signing_message("pms-dev-v1", "studio:ticket", &[out3], "nonce-abc");
        println!("GOLDEN cmint v1 = {v1}");
        println!("GOLDEN cmint v2 = {v2}");
        println!("cmint v3 (created_at ignoré) = {v3}");
        // Golden hardcodés (indépendants de la formule) — toute divergence SDK OU
        // tout changement du format casse ce test (bien voulu).
        assert_eq!(
            v1, "277ed5cc66c76ac6256dd4c84a9ce715fc0f8d386308c49876f2344ef143bfe1",
            "PIN cmint v1"
        );
        assert_eq!(
            v2, "7918974d7df75273dbd07982d644d99cd967a3cd3e94b66b29fadaaff3a6c5b3",
            "PIN cmint v2"
        );
        assert_eq!(
            v3, v1,
            "created_at NE DOIT PAS entrer dans le message signé"
        );
    }

    #[test]
    fn effective_royalty_none_when_absent_or_zero() {
        let mut m = base_meta();
        assert_eq!(m.effective_royalty(), None, "no royalty_bps → None");
        m.royalty_bps = Some(0);
        assert_eq!(m.effective_royalty(), None, "royalty_bps=0 → None");
        println!("effective_royalty absent/zero → None: OK");
    }

    #[test]
    fn effective_royalty_defaults_beneficiary_to_creator() {
        let mut m = base_meta();
        m.royalty_bps = Some(2000);
        let got = m.effective_royalty();
        println!("royalty 2000 bps, no beneficiary → {got:?}");
        assert_eq!(got, Some((2000, "pms1creator".to_string())));
    }

    #[test]
    fn effective_royalty_uses_explicit_beneficiary() {
        let mut m = base_meta();
        m.royalty_bps = Some(500);
        m.royalty_beneficiary = Some("pms1studio".into());
        let got = m.effective_royalty();
        println!("royalty 500 bps → {got:?}");
        assert_eq!(got, Some((500, "pms1studio".to_string())));
    }

    #[test]
    fn effective_royalty_blank_beneficiary_falls_back_to_creator() {
        let mut m = base_meta();
        m.royalty_bps = Some(1000);
        m.royalty_beneficiary = Some("   ".into());
        let got = m.effective_royalty();
        println!("royalty 1000 bps, blank beneficiary → {got:?}");
        assert_eq!(
            got,
            Some((1000, "pms1creator".to_string())),
            "blank → creator"
        );
    }

    #[test]
    fn sft_class_carries_royalty_into_token_metadata() {
        let class = SftClass {
            transfer_policy: Default::default(),
            asset_id: "col:cls".into(),
            collection_id: "col".into(),
            class_id: "cls".into(),
            name: "Item".into(),
            uri: None,
            attributes: None,
            decimals: 0,
            max_supply: Some("10".into()),
            demurrage_bps_per_day: None,
            creator: "pms1artist".into(),
            mint_authority: "pms1coord".into(),
            royalty_bps: Some(1500),
            royalty_beneficiary: None,
            royalty_version: 0,
            gas_rate: None,
            gas_sponsor_mode: None,
            sponsor_limits: None,
            sponsor_version: 0,
        };
        let tm = class.to_token_metadata();
        println!(
            "SFT class royalty → token_metadata: {:?}",
            tm.effective_royalty()
        );
        // Beneficiary defaults to the class CREATOR (the artist), not the mint_authority.
        assert_eq!(
            tm.effective_royalty(),
            Some((1500, "pms1artist".to_string()))
        );
    }
}


#[cfg(test)]
mod sponsor_tests {
    use super::*;

    fn limits() -> SponsorLimits {
        SponsorLimits {
            daily_cap_pms: Some("50".into()),
            per_address_daily_tx: Some(20),
            min_transfer_amount: Some("0.5".into()),
            max_fee_per_tx_pms: Some("0.01".into()),
            allowlist_only: false,
        }
    }

    #[test]
    fn sponsor_policy_signing_message_golden() {
        // Vecteurs GOLDEN pour la parité cross-implémentation (SDK TypeScript).
        // Le SDK DOIT produire le MÊME JSON compact (ordre = déclaration, sans
        // espaces, `None`→`null`, enum en string, champs optionnels de
        // SponsorLimits ABSENTS si None) puis SHA-256 hex.
        //
        // Vecteur 1 — politique minimale. JSON attendu :
        //   {"domain":"pms-sponsor-policy-v1","network_id":"pms-dev-v1",
        //    "asset_id":"edenite","gas_sponsor_mode":"Required",
        //    "gas_rate":"0.0004","sponsor_limits":null,"current_version":0}
        let v1 = sponsor_policy_update_signing_message(
            "pms-dev-v1",
            "edenite",
            Some(GasSponsorMode::Required),
            Some("0.0004"),
            None,
            0,
        );
        // Vecteur 2 — tout à None (politique effacée), version avancée.
        let v2 =
            sponsor_policy_update_signing_message("pms-dev-v1", "col:cls", None, None, None, 7);
        // Vecteur 3 — avec garde-fous complets.
        let l = limits();
        let v3 = sponsor_policy_update_signing_message(
            "pms-dev-v1",
            "edenite",
            Some(GasSponsorMode::Preferred),
            Some("0.0004"),
            Some(&l),
            2,
        );
        println!("GOLDEN sponsor v1 = {v1}");
        println!("GOLDEN sponsor v2 = {v2}");
        println!("GOLDEN sponsor v3 = {v3}");
        assert_eq!(
            v1, "f4aceb306cad5a4586f5974b2c75203b8ee3dd1908b74ddbd0fefac45945c529",
            "PIN sponsor v1"
        );
        assert_eq!(
            v2, "c86324e719556fd72d0d81210eb8cebe4692b5b53b802ce901df2fbf2d8d0154",
            "PIN sponsor v2"
        );
        assert_eq!(
            v3, "2e35a393dd555c3b2d79a53726e6f76bf6b7236360683f3d2f45724ab8af5003",
            "PIN sponsor v3"
        );
    }

    #[test]
    fn every_policy_field_is_bound_to_the_signature() {
        // Si un champ n'entrait PAS dans le message signé, un intermédiaire
        // pourrait rejouer une autorisation en le modifiant — typiquement vider
        // les garde-fous et ouvrir le pool au spam. Chaque variation DOIT donner
        // un hash différent.
        let l = limits();
        let base = sponsor_policy_update_signing_message(
            "pms-dev-v1",
            "edenite",
            Some(GasSponsorMode::Required),
            Some("0.0004"),
            Some(&l),
            1,
        );

        let mut no_cap = limits();
        no_cap.daily_cap_pms = None;
        let mut allowlist = limits();
        allowlist.allowlist_only = true;

        let variants = [
            (
                "mode",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Preferred),
                    Some("0.0004"),
                    Some(&l),
                    1,
                ),
            ),
            (
                "gas_rate",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0005"),
                    Some(&l),
                    1,
                ),
            ),
            (
                "limits absents",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    None,
                    1,
                ),
            ),
            (
                "daily_cap effacé",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    Some(&no_cap),
                    1,
                ),
            ),
            (
                "allowlist_only",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    Some(&allowlist),
                    1,
                ),
            ),
            (
                "version",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    Some(&l),
                    2,
                ),
            ),
            (
                "network_id",
                sponsor_policy_update_signing_message(
                    "pms-main-v1",
                    "edenite",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    Some(&l),
                    1,
                ),
            ),
            (
                "asset_id",
                sponsor_policy_update_signing_message(
                    "pms-dev-v1",
                    "other",
                    Some(GasSponsorMode::Required),
                    Some("0.0004"),
                    Some(&l),
                    1,
                ),
            ),
        ];
        println!("base            = {base}");
        for (label, h) in &variants {
            println!("{label:<16} = {h}");
            assert_ne!(
                *h, base,
                "le champ « {label} » n'est PAS lié à la signature — rejouable"
            );
        }
    }

    #[test]
    fn validate_sponsor_fields_rejects_bad_amounts() {
        let cases: [(&str, Option<&str>, Option<SponsorLimits>); 5] = [
            ("gas_rate négatif", Some("-1"), None),
            ("gas_rate zéro", Some("0"), None),
            ("gas_rate 9 décimales", Some("0.000000001"), None),
            ("gas_rate vide", Some("  "), None),
            (
                "quota à 0",
                None,
                Some(SponsorLimits {
                    per_address_daily_tx: Some(0),
                    ..Default::default()
                }),
            ),
        ];
        for (label, rate, lim) in cases {
            let err = validate_sponsor_fields(rate, lim.as_ref())
                .expect_err(&format!("« {label} » aurait dû être rejeté"));
            println!("{label:<22} → rejeté : {err}");
        }

        // Cas valides : rien, un taux plausible, des limites complètes.
        let l = limits();
        for (label, rate, lim) in [
            ("aucune politique", None, None),
            ("taux seul", Some("0.0004"), None),
            ("taux + limites", Some("0.0004"), Some(&l)),
        ] {
            validate_sponsor_fields(rate, lim).unwrap_or_else(|e| panic!("« {label} » : {e}"));
            println!("{label:<22} → accepté");
        }
    }

    #[test]
    fn sft_class_carries_sponsor_policy_into_token_metadata() {
        // Une classe SFT est un asset fongible pour le moteur UTXO : sa politique
        // de sponsorisation DOIT traverser la projection, sinon le chemin de
        // facturation (qui ne voit qu'un TokenMetadata) la perdrait silencieusement.
        let l = limits();
        let class = SftClass {
            transfer_policy: Default::default(),
            asset_id: "col:cls".into(),
            collection_id: "col".into(),
            class_id: "cls".into(),
            name: "Item".into(),
            uri: None,
            attributes: None,
            decimals: 0,
            max_supply: Some("10".into()),
            demurrage_bps_per_day: None,
            creator: "pms1artist".into(),
            mint_authority: "pms1coord".into(),
            royalty_bps: None,
            royalty_beneficiary: None,
            royalty_version: 0,
            gas_rate: Some("0.0004".into()),
            gas_sponsor_mode: Some(GasSponsorMode::Required),
            sponsor_limits: Some(l.clone()),
            sponsor_version: 5,
        };
        let tm = class.to_token_metadata();
        println!("classe SFT → TokenMetadata :");
        println!("  mode    : {:?}", tm.effective_sponsor_mode());
        println!("  gas_rate: {:?}", tm.gas_rate);
        println!("  limites : {:?}", tm.sponsor_limits);
        println!("  version : {}", tm.sponsor_version);
        assert_eq!(tm.effective_sponsor_mode(), GasSponsorMode::Required);
        assert_eq!(tm.gas_rate.as_deref(), Some("0.0004"));
        assert_eq!(tm.sponsor_limits, Some(l));
        assert_eq!(
            tm.sponsor_version, 5,
            "la version doit traverser, sinon le rejeu redevient possible"
        );
    }

    #[test]
    fn absent_mode_means_disabled() {
        // Le défaut DOIT être « personne ne sponsorise » : un asset créé avant
        // 2.9 (champ absent du JSON) ne doit pas se mettre à puiser dans un pool.
        let mut meta = super::royalty_tests::base_meta();
        meta.gas_sponsor_mode = None;
        println!(
            "mode effectif sans champ : {:?}",
            meta.effective_sponsor_mode()
        );
        assert_eq!(meta.effective_sponsor_mode(), GasSponsorMode::Disabled);

        // Et la désérialisation d'un JSON pré-2.9 doit donner exactement ça.
        let legacy = r#"{"asset_id":"tkn","symbol":"TKN","name":"Token","decimals":8,
            "creator":"pms1creator","mint_authority":"pms1creator"}"#;
        let parsed: TokenMetadata = serde_json::from_str(legacy).expect("JSON pré-2.9 lisible");
        println!(
            "TokenMetadata pré-2.9 → mode {:?}, version {}",
            parsed.effective_sponsor_mode(),
            parsed.sponsor_version
        );
        assert_eq!(parsed.effective_sponsor_mode(), GasSponsorMode::Disabled);
        assert_eq!(parsed.sponsor_version, 0);
        assert!(parsed.gas_rate.is_none());
    }
}

#[cfg(test)]
mod holder_reward_tests {
    use super::*;

    fn policy() -> pms_config::HolderRewardPolicy {
        pms_config::HolderRewardPolicy {
            rate_bps: 100,
            period_days: 7,
            period_budget: "1000".into(),
            min_lock_amount: "10".into(),
        }
    }

    /// Vecteurs GOLDEN (parité SDK) : SHA-256 hex du JSON compact, champs dans
    /// l'ordre de déclaration, `None` → `null`. Les valeurs attendues ont été
    /// calculées hors de Rust (Python `hashlib.sha256`) sur ces JSON exacts :
    ///
    /// v1 = `{"domain":"pms-holder-reward-policy-v1","network_id":"pms-dev-v1",
    ///   "ledger_id":"main","asset_id":"edenite","policy":{"rate_bps":100,
    ///   "period_days":7,"period_budget":"1000","min_lock_amount":"10"},
    ///   "valid_until_day":20817,"current_version":0}`
    ///
    /// v2 = `{"domain":"pms-holder-reward-policy-v1","network_id":"pms-dev-v1",
    ///   "ledger_id":"eden","asset_id":"col:cls","policy":null,
    ///   "valid_until_day":5,"current_version":3}`
    #[test]
    fn holder_reward_policy_signing_message_golden() {
        let p = policy();
        let v1 = holder_reward_policy_signing_message("pms-dev-v1", "main", "edenite", Some(&p), 20817, 0);
        let v2 = holder_reward_policy_signing_message("pms-dev-v1", "eden", "col:cls", None, 5, 3);
        println!("GOLDEN holder_reward_policy v1 = {v1}");
        println!("GOLDEN holder_reward_policy v2 = {v2}");
        assert_eq!(v1, "8169df0b69223fb29066e74c277ed4ae6ac56877fb7f649338b51b9758e19530");
        assert_eq!(v2, "695d0bea8d9141cde94fa9a7be14e9a1372380e6d78ceffd342cb4457f883cfe");
    }

    /// Chaque champ lié change le message : réseau, ledger, actif, expiration,
    /// version, retrait, et chacun des quatre champs de la politique.
    #[test]
    fn holder_reward_policy_message_binds_every_field() {
        let p = policy();
        let base = holder_reward_policy_signing_message("n", "main", "a", Some(&p), 9, 0);
        let with = |f: &dyn Fn(&mut pms_config::HolderRewardPolicy)| {
            let mut q = policy();
            f(&mut q);
            holder_reward_policy_signing_message("n", "main", "a", Some(&q), 9, 0)
        };
        let variants = [
            ("network", holder_reward_policy_signing_message("n2", "main", "a", Some(&p), 9, 0)),
            ("ledger", holder_reward_policy_signing_message("n", "eden", "a", Some(&p), 9, 0)),
            ("asset", holder_reward_policy_signing_message("n", "main", "b", Some(&p), 9, 0)),
            ("valid until", holder_reward_policy_signing_message("n", "main", "a", Some(&p), 10, 0)),
            ("version", holder_reward_policy_signing_message("n", "main", "a", Some(&p), 9, 1)),
            ("removal", holder_reward_policy_signing_message("n", "main", "a", None, 9, 0)),
            ("rate", with(&|q| q.rate_bps = 101)),
            ("period", with(&|q| q.period_days = 8)),
            ("budget", with(&|q| q.period_budget = "1001".into())),
            ("min lock", with(&|q| q.min_lock_amount = "11".into())),
        ];
        for (label, m) in variants {
            println!("{label:8} → {m}");
            assert_ne!(m, base, "{label} must change the message");
        }
    }

    /// Les deux montants de la politique passent la borne des montants du
    /// consensus (`scalar_amounts`) ; un retrait n'en porte aucun.
    #[test]
    fn holder_reward_policy_amounts_are_scalar_amounts() {
        let payload = |policy| PlainPayload::HolderRewardPolicySet {
            asset_id: "a".into(),
            day: 1,
            valid_until_day: 1,
            policy,
            auth_pubkey_hex: String::new(),
            auth_signature_b64: String::new(),
        };
        let (set, removal) = (payload(Some(policy())), payload(None));
        println!("set → {:?} ; removal → {:?}", set.scalar_amounts(), removal.scalar_amounts());
        assert_eq!(set.scalar_amounts(), vec!["1000", "10"]);
        assert!(removal.scalar_amounts().is_empty());
        assert!(set.outputs().is_none() && set.scalar_addresses().is_empty());
        assert_eq!(set.value_reach(), ValueReach::WithinLedger);
        // `policy: None` est absent du JSON (forme compacte des blocs).
        let json = serde_json::to_string(&removal).unwrap();
        println!("{json}");
        assert!(!json.contains("policy"));
    }
}
