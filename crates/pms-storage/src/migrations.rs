//! pms-stockage/src/migrations.rs
//!
//! Mécanisme **simple** de migrations de schéma Redis pour le DAG.
//! - Version stockée sous la clé `pms:ver` (entier croissant).
//! - `ensure_schema()` lit la version et applique en chaîne les migrations manquantes.
//! - Chaque migration est **idempotente** (sûre à relancer).
//!
//! Bonnes pratiques :
//! - Incrémentez `CURRENT_VER` quand vous ajoutez une nouvelle étape.
//! - Ajoutez une fonction `mig_<n>_to_<n+1>()` et référencez‑la dans `ensure_schema()`.
//! - Visez des opérations atomiques/commutatives côté Redis (SADD/ZADD/HSET…), ou
//!   structurez votre code pour supporter les relances (idempotence).

use thiserror::Error;

/// Version logique du schéma attendu par ce binaire.
/// Incrémentez lorsqu'une nouvelle migration est introduite.
pub const CURRENT_VER: i64 = 18;

/// Version du protocole DAG (SemVer).
/// - MAJOR : changement incompatible (refus de démarrer, migration manuelle requise)
/// - MINOR : nouvelles fonctionnalités backward-compatible (migration auto)
/// - PATCH : correctifs (migration auto)
/// v3.0.0 (audit sécurité 2026-06-11) : règles de validation BREAKING —
/// les unlocks de transaction sont vérifiés (signature + ownership,
/// appariement input[i]↔unlock[i]) et le block id doit être le hash
/// canonique du contenu. Des blocs acceptés sous 2.x (unlocks invalides,
/// ids forgés) sont rejetés sous 3.x ; un re-sync depuis zéro peut refuser
/// un historique 2.x → wipe testnet requis.
/// v3.8.0 (semi-fongibles, demurrage) : champ additif `demurrage_bps_per_day` sur
/// `SftClass` (payload `SftClassCreate`) — une classe SFT peut décoter ses UTXO par
/// le même mécanisme que les tokens (protocole 2.5). Additif (serde default) → MINOR,
/// pas de wipe.
/// v3.7.0 (semi-fongibles, `pms-spec-semi-fungibles.md`) : nouvelle variante
/// `PlainPayload::SftClassCreate` (registre de classes SFT façon ERC-1155 ;
/// soldes portés par le moteur UTXO existant, `asset_id = "collection:class"`).
/// Additif : les blocs/CFs existants restent valides, nouveau CF `sft_classes`
/// (CURRENT_VER 11→12, auto-migrating). MINOR → pas de wipe. (Mixed-version P2P :
/// un nœud 3.6.0 ne sait pas désérialiser un `SftClassCreate`.)
/// v3.6.0 (plan §4 gouvernance, P3) : nouvelle variante `ConfigUpdate::SetEmissionCorridor`
/// (couloir d'émission gouverné — ceiling/floor/target/epoch en bps). Additive : un
/// nœud à jour parse le nouveau variant ; les anciens blocs/configs restent valides.
/// MINOR → migration auto, pas de wipe. (Mixed-version P2P : un nœud 3.5.0 ne sait pas
/// désérialiser un `SetEmissionCorridor`.)
/// v3.5.0 (plan §4 gouvernance, P2) : règles de validation des `GovernanceProposal`
/// renforcées — palier MINIMUM par paramètre (table param→tier) et asymétrie
/// tighten/loosen (`enact_after == announced_at + durée(direction)`). Une
/// proposition au palier trop bas ou au timelock incohérent est rejetée. Pas de
/// changement de format de bloc → MINOR, migration auto, pas de wipe. (Mixed-version
/// P2P : un nœud 3.5.0 valide plus strictement que 3.4.0.)
/// v3.4.0 (plan §4 gouvernance) : nouvelles variantes `PlainPayload::Governance{Proposal,Enact,Cancel}`
/// (changements de config timelockés + ancrés DAG). Additif backward-compatible →
/// migration auto, pas de wipe.
/// v3.3.0 (plan §3.1 voie B) : nouvelle variante `PlainPayload::TokenBurn`
/// (burn de token owner-signé, la supply baisse, trigger des contrats
/// `OnTokenBurn`). Backward-compatible : les blocs existants parsent toujours ;
/// un nœud à jour accepte le nouveau type. MINOR → migration auto, pas de wipe.
///
/// v3.9.0 (audit rang 2 — frais brûlés à la source) : la conservation du PMS
/// natif passe de l'égalité stricte (`in == out`) à `out ≤ in` — le frais de gas
/// est la différence `in − out`, détruite (modèle UTXO standard). Anciens blocs
/// (`in == out`) toujours valides ; nouveaux blocs (`in > out`) acceptés. MINOR
/// → migration auto, pas de wipe. (Mixed-version P2P : un nœud 3.8.0 REJETTE un
/// bloc 3.9.0 qui brûle un frais — mise à niveau coordonnée requise.)
///
/// v3.10.0 (audit rang 3 — B3) : anti-replay durable des `BridgeMint`. Chaque
/// `lock_block_id` (BridgeLock source) ne peut être minté QU'UNE FOIS sur le
/// ledger destination — marqueur durable dans la CF `bridge_consumed` écrit dans
/// le MÊME batch atomique que le bloc mint ; un BridgeMint rejouant un lock déjà
/// consommé est rejeté à la persistance. Règle additive : anciens blocs valides,
/// le 1er mint d'un lock toujours accepté. MINOR → migration auto, pas de wipe.
/// (Mixed-version P2P : un nœud 3.9.0 ré-appliquerait un BridgeMint rejoué — mise
/// à niveau coordonnée requise pour fermer l'inflation par replay.)
///
/// v3.11.0 (audit rang 3 — B3 réconciliation cross-ledger) : un `BridgeMint` est
/// réconcilié avec son `BridgeLock` source — montant total == verrouillé, asset
/// identique, destinataire == `dest_address` du lock, et le lock doit être
/// destiné à CE ledger. Un mint qui sur-émet (inflation), paie le mauvais
/// destinataire (vol), référence un lock inexistant, ou est appliqué sur le
/// mauvais ledger destination est rejeté. Règle additive : un mint légitime
/// (montant == lock) reste accepté. MINOR → migration auto, pas de wipe.
/// (Mixed-version P2P : un nœud 3.10.0 ne réconcilie pas les montants — upgrade
/// coordonné requis pour fermer l'inflation par mint mal formé.)
// 3.11.0 → 3.12.0 : nouveau payload `PlainPayload::MarketSettle` (règlement
// atomique marketplace + royalty de revente enforced consensus, protocole 2.7).
// Règle ADDITIVE : les blocs existants restent valides, seul un nouveau variant
// s'ajoute → MINOR, migration auto, pas de wipe. (Mixed-version P2P : un nœud
// 3.11.x ne sait pas désérialiser un bloc MarketSettle — upgrade coordonné requis
// avant d'émettre des ventes.)
// 3.12.0 → 3.13.0 : nouveau payload `PlainPayload::RoyaltyUpdate` (redirection de
// la royalty de revente d'un asset existant, protocole 2.7). Additif → MINOR.
// 3.13.0 → 3.14.0 : `RoyaltyUpdate` porte désormais l'AUTORISATION du bénéficiaire
// courant (`auth_pubkey_hex` + `auth_signature_b64`, co-signature) — le format du
// payload change, mais 3.13.0 étant Unreleased (aucun bloc RoyaltyUpdate déployé),
// c'est additif en pratique → MINOR, migration auto.
// 3.14.0 → 3.15.0 (protocole 2.8, provisionnement custodial) : nouveau payload
// `PlainPayload::CustodialMint` — mint d'un token OU d'une classe SFT autorisé par
// la SIGNATURE du `mint_authority` embarquée (PAS l'admin du DAG), borné par
// `max_supply`, anti-replay par nonce consommé une fois (CF `custodial_mint_consumed`),
// + ownership de collection anti-squat (CF `sft_collections`). Additif : blocs/CFs
// existants valides, deux nouveaux CFs (CURRENT_VER 12→13, auto-migrating). MINOR →
// pas de wipe. (Mixed-version P2P : un nœud 3.14.x ne sait pas désérialiser un
// `CustodialMint` — upgrade coordonné requis AVANT tout mint custodial.)
// 3.15.0 → 3.16.0 : `validate_settlement` (MarketSettle) ET `validate_token_burn_async`
// (TokenBurn) attribuent désormais les flux/la propriété par IDENTITÉ d'adresse
// (`ownership::address_identity`) et non plus par string brute — les formes
// équivalentes d'une même clé (pubkey secp hex « forme SDK » et bech32m)
// collapsent. Un item/paiement/token minté vers la pubkey hex redevient
// vendable/brûlable (régression « fonds piégés » #1a). LOOSENING pur : aucun bloc
// existant ne devient invalide (le format des payloads/CFs est inchangé,
// CURRENT_VER reste 13) → MINOR, migration auto, pas de wipe. (Mixed-version P2P :
// un nœud 3.15.x REJETTE un settlement/burn hex-form qu'un 3.16.x accepte →
// divergence consensus ; upgrade coordonné requis avant d'émettre de tels blocs.)
// 3.16.0 → 3.17.0 (protocole 2.9 phase 1, sponsorisation du gaz) : nouveau payload
// `PlainPayload::SponsorPolicyUpdate` — politique de sponsorisation (mode, `gas_rate`,
// garde-fous) d'un token/classe SFT, autorisée par la SIGNATURE du `creator`
// embarquée (PAS l'admin du DAG), anti-replay par compteur monotone
// `sponsor_version` porté par l'entrée de registre. Quatre champs additifs sur
// `TokenMetadata`/`SftClass`, tous `#[serde(default)]` : un JSON de registre
// pré-2.9 se relit à l'identique et vaut `Disabled` (pas de sponsorisation). Aucun
// nouveau CF en phase 1. Additif → MINOR, migration auto, pas de wipe. (La phase 2
// porte CURRENT_VER 13→14 pour le CF `sponsor_pools` — cf. `mig_13_to_14`, qui
// purge au passage les soldes `gas_pools`, non adossés à du PMS réel.)
// (Mixed-version P2P : un nœud 3.16.x ne sait pas désérialiser un
// `SponsorPolicyUpdate` — upgrade coordonné requis AVANT d'émettre une politique.)
// 3.17.0 → 3.18.0 (protocole 2.9 phase 2, réserve de gaz) : nouveau payload
// `PlainPayload::SponsorDeposit` — verrouille du PMS sur l'adresse de réserve
// d'un asset, owner-signé (les inputs de sa `tx` sont déverrouillés par le
// déposant), montant crédité RE-DÉRIVÉ des outputs au consensus. Nouveau CF
// `sponsor_pools` → CURRENT_VER 13→14 (cf. `mig_13_to_14`). Additif → MINOR,
// migration auto, pas de wipe. (Mixed-version P2P : un nœud 3.17.x ne sait pas
// désérialiser un `SponsorDeposit` — upgrade coordonné requis AVANT tout dépôt.)
// 3.18.0 → 3.19.0 (protocole 2.9 phase 3, règlement des réserves) : nouveau
// payload `PlainPayload::SponsorSettle` — brûle depuis la réserve d'un asset la
// dette de gaz que ses utilisateurs ont consommée. Coordinator-only, dépense
// SANS `unlocks` (personne ne détient la clé d'une adresse `spool1…`, donc
// aucune signature ne pourrait exister — même modèle que `BridgeLock`), montant
// RE-DÉRIVÉ au consensus depuis `SponsorPool::settleable()`. Additif → MINOR,
// migration auto, pas de wipe. (Mixed-version P2P : un nœud 3.18.x ne sait pas
// désérialiser un `SponsorSettle` — upgrade coordonné requis.)
// 3.19.0 → 3.20.0 (protocole 2.9 phase 3b, retrait de réserve) : nouveau payload
// `PlainPayload::SponsorWithdraw` — rend au `creator` ce qu'il a déposé et que
// ses utilisateurs n'ont pas consommé. Composition de deux mécanismes existants :
// dépense SANS `unlocks` (`BridgeLock`, obligée puisque nul ne détient la clé
// d'une adresse `spool1…`) + signature détachée à compteur monotone
// (`RoyaltyUpdate`, qui porte l'autorité). Additif → MINOR, migration auto, pas
// de wipe. (Mixed-version P2P : un nœud 3.19.x ne sait pas désérialiser un
// `SponsorWithdraw` — upgrade coordonné requis avant tout retrait.)
// 3.21.0 → 3.22.0 (protocole 2.10 phase 1, mode restreint) : nouvelle variante
// `ConfigUpdate::SetRestrictedMode { enabled }`, transportée par les payloads de
// gouvernance existants (`GovernanceProposal`/`Enact`) — aucun nouveau payload,
// aucun nouveau CF. Le champ `RuntimeConfig::restricted_mode` est `#[serde(default)]`
// : une config persistée avant 2.10 se relit en mode OUVERT (prouvé par
// `legacy_config_without_the_field_deserializes_open`), donc **CURRENT_VER reste
// 16** — pas de migration RocksDB. Additif → MINOR, migration auto, pas de wipe.
// (Mixed-version P2P : un nœud 3.21.x ne sait pas désérialiser un
// `SetRestrictedMode` — upgrade coordonné requis AVANT toute proposition.)
// 3.22.0 → 3.23.0 (protocole 2.10 phase 3, registre d'accepteurs) : nouveau
// payload `PlainPayload::AcceptorUpdate { add, remove }`, coordinator-only, et
// nouveau CF `acceptors` (CURRENT_VER 16→17, `mig_16_to_17`, auto-migrating).
// Nouvelle RÈGLE DE CONSENSUS : quand `restricted_mode` est actif, une sortie de
// TxUtxo doit viser un accepteur inscrit, une identité émettrice (rendu de
// monnaie) ou une adresse de frais du protocole — sinon le bloc est rejeté au
// persist. La règle est INERTE tant que `restricted_mode = false` (le défaut),
// donc aucun bloc existant ne devient invalide. Additif → MINOR, migration auto,
// pas de wipe. (Mixed-version P2P : un nœud 3.22.x ne sait pas désérialiser un
// `AcceptorUpdate` ET n'applique pas la règle — en mode restreint il ACCEPTERAIT
// des blocs qu'un 3.23.x rejette, donc divergence de consensus : upgrade
// coordonné OBLIGATOIRE avant d'activer le mode restreint.)
// 3.23.0 → 3.24.0 (protocole 2.10 phase 4, politique de transfert par actif) :
// nouveau payload `PlainPayload::AssetTransferPolicySet` (gravure à SENS UNIQUE,
// signée par le `creator`, refusée si l'actif est déjà gravé) et champ additif
// `transfer_policy` sur `TokenMetadata`/`SftClass` (serde default = `Open`, donc
// tout actif existant se relit OUVERT — pas de bump de CURRENT_VER, qui reste 17).
// Nouvelle règle de consensus : une sortie portant un actif GRAVÉ doit viser un
// accepteur, un émetteur (rendu) ou une adresse de frais, **quel que soit l'état
// du `restricted_mode` global** — c'est ce qui rend la restriction irréversible
// alors que le mode réseau, lui, se lève en 45 jours. Additif → MINOR, migration
// auto, pas de wipe. (Mixed-version P2P : un nœud 3.23.x n'applique pas la
// politique par actif — upgrade coordonné requis AVANT toute gravure.)
// 3.26.0 → 3.27.0 (0.35.0 phase A1, fermeture du contournement du timelock) :
// nouvelle RÈGLE DE CONSENSUS — un `PlainPayload::ConfigUpdate` BRUT n'est admis
// que s'il RESSERRE (`governance_policy::direction == Tighten` : couper le mint,
// fermer la boucle, baisser un plafond). Tout desserrage doit passer par
// `GovernanceProposal` → timelock → `GovernanceEnact`. Aucun payload ni CF
// nouveau (CURRENT_VER reste 17). Le serveur ne forge plus de `ConfigUpdate` brut
// depuis v0.16.0 (`/admin/config` → propose/enact) et, avant, les changements de
// config ne passaient pas par le DAG : aucun bloc brut de desserrage n'est attendu
// dans un historique existant. MINOR, pas de wipe. (Mixed-version P2P : un nœud
// 3.26.x ACCEPTERAIT un desserrage brut qu'un 3.27.x rejette — upgrade coordonné.)
// 3.27.0 → 3.28.0 (0.35.0 phase A2, profil de lancement) : deux variantes de
// `ConfigUpdate` — `SetLaunchProfile { profile }` et `SetFeature { feature,
// enabled }` — et deux champs `RuntimeConfig` (`launch_profile`, `features`),
// `#[serde(default)]` : une config persistée avant 3.28 se relit en profil
// `open` avec les interrupteurs par défaut (CURRENT_VER reste 17, aucun CF).
// Nouvelle RÈGLE DE CONSENSUS : sous `closed_loop`, aucune mise à jour (brute,
// enact ou batch) ne peut allumer un interrupteur interdit
// (`RuntimeConfig::apply_update`), et une proposition qui le ferait est refusée
// dès l'annonce. Inerte tant que le profil est `open` (le défaut). MINOR, pas de
// wipe. (Mixed-version P2P : un nœud 3.27.x ne désérialise pas ces variantes —
// upgrade coordonné AVANT d'entrer en `closed_loop`.)
// 3.28.0 → 3.29.0 (0.35.0 phase A3, émission de PMS natif au consensus) :
// champ additif `claim: Option<MintClaim>` sur `PlainPayload::Mint`
// (`#[serde(default, skip_serializing_if = "Option::is_none")]` : un bloc
// existant se relit sans voie et garde son id). Nouvelles RÈGLES DE CONSENSUS :
// (1) tous profils — une voie budgétée est refusée si `mint_enabled = false` ;
// (2) sous `closed_loop` — tout mint natif doit déclarer sa voie, l'émission
// consomme le budget de la période et le recyclage ne peut rendre que ce que les
// frais ont détruit (`ClosedLoopSupply`, clé `closed_loop_supply` du CF
// `node_fee_pool` : CURRENT_VER reste 17) ; `Reward`, `EncryptedReward` et le
// `Milestone` distributeur sont refusés ; (3) un `ContractRegister` avec refund en
// PMS natif est refusé. Le plafond par bloc de mint devient
// `RuntimeConfig::max_mint_per_block` (défaut identique, 1 000 000). Inerte hors
// `closed_loop` sauf (1) et (3). MINOR, pas de wipe. (Mixed-version P2P : un nœud
// 3.28.x ne connaît pas `claim` et accepterait des mints qu'un 3.29.x refuse —
// upgrade coordonné.)
// 3.29.0 → 3.30.0 (0.35.0 phase A4, garde-fous de boucle fermée) : deux
// RÈGLES DE CONSENSUS, aucun format changé. (1) Tous profils — la destination
// d'un `BridgeLock` doit être un AUTRE ledger interne enregistré
// (`BridgeLockResolver::is_internal_bridge_destination`) ; sans registre câblé,
// rejet. (2) Interrupteur `fungible_market` éteint (toujours sous `closed_loop`)
// — un `MarketSettle` ne vend qu'une classe SFT (item). CURRENT_VER reste 17. MINOR, pas de wipe.
// (Mixed-version P2P : un nœud 3.29.x accepterait ces blocs qu'un 3.30.x refuse
// — upgrade coordonné.)
// 3.30.0 → 3.31.0 (0.35.0, les ledgers custom suivent `closed_loop`) : chaque
// ledger porte son profil dans SON DAG (le Coordinator y forge la même
// proposition + enact que pour le main) ; nouvelle RÈGLE DE CONSENSUS : sous
// `closed_loop`, un mint `Genesis` n'est admis que sur le ledger main (sinon un
// `SetLaunchProfile` brut avec `genesis_supply` sur un ledger custom ouvrirait un
// mint hors budget, porté au main par le bridge). Aucun format changé,
// CURRENT_VER reste 17. MINOR, pas de wipe, upgrade coordonné.
// 3.31.0 → 3.32.0 (0.35.0 phase A6, limites de transfert) : nouveau payload
// `PlainPayload::ChainDay { day }` (Coordinator seulement, jour strictement
// croissant, jamais en avance de plus de 5 min sur l'horloge du validateur) et
// variante `ConfigUpdate::SetTransferLimits`. Nouveau CF `transfer_limits`
// (CURRENT_VER 17→18, `mig_17_to_18`, additif). Nouvelle RÈGLE DE CONSENSUS :
// quand `RuntimeConfig::transfer_limits` est actif, un transfert (TxUtxo clair ou
// chiffré, MarketSettle, SponsorDeposit, BridgeLock) qui dépasse le plafond par
// transfert, le nombre de transferts du jour du DAG ou le délai d'adresse neuve
// est rejeté au persist. Inerte tant qu'aucune limite n'est posée (le défaut) :
// aucun bloc existant ne devient invalide. MINOR, pas de wipe. (Mixed-version
// P2P : un nœud 3.31.x ne désérialise pas `ChainDay` et n'applique pas la règle —
// upgrade coordonné AVANT de poser une limite.)
//
// 3.33.0 (0.35.0 phase A8) : nouvelle RÈGLE DE CONSENSUS sous `closed_loop` —
// un `Seize` ou un `Reverse` ne dépense que des UTXOs existants (une fois
// chacun, hors réserves de sponsorisation), liés au payload (`from_address` /
// `original_block_id`), et conserve la valeur par actif (valeur effective pour
// un actif à démurrage) ; ses outputs passent `validate_output_conditions`.
// Avant, un `Seize` brut pouvait verser plus qu'il ne prenait (mint hors
// budget). Inerte en profil `open` : un historique testnet qui contient une
// inversion rendant les frais brûlés (ancien handler) se rejoue à l'identique.
// Même version, même phase : `BridgeLock` porte un rendu de monnaie
// (`change`, omis vide — les blocs antérieurs gardent leur id), créé par le
// delta UTXO ; sous `closed_loop` ou dès qu'il y a un rendu, le lock passe la
// conservation canonique (valeur effective pour le démurrage, égalité pour un
// token), n'accepte que des inputs déverrouillés et simples, et un rendu sans
// verrou ni condition. Un nœud 3.32.x recalcule l'id du bloc depuis un payload
// sans `change` : id différent, bloc refusé, le suiveur cale — upgrade
// coordonné avant d'utiliser le bridge.
// MINOR, pas de wipe, CURRENT_VER inchangé.
//
// 3.34.0 (0.36.0 phase B1) : nouveau payload `PlainPayload::GameSettle` et sa
// règle de consensus (politique de jeu gouvernée `RuntimeConfig.game_settlement`,
// clé de service et signature, jour du DAG, anti-rejeu du lot, plafonds par
// paiement / lot / identité et jour, budget du jour, `max_supply`) ; nouvelle
// variante `ConfigUpdate::SetGamePolicy`. CURRENT_VER inchangé : l'état vit
// sous de nouveaux préfixes du CF `transfer_limits`. Aucun bloc existant ne
// change de verdict. MINOR,
// pas de wipe ; un nœud 3.33.x ne désérialise pas `GameSettle` : upgrade
// coordonné avant d'allumer `game_settlement`.
//
// 3.35.0 (0.37.0 phase B4e) : autorité froide au consensus. Champ optionnel
// `authorization` (approbations M-of-N) sur `GovernanceProposal`,
// `CoordinatorKeyRotate`, `LedgerOwnershipTransfer`, `Seize`, `Reverse`,
// `BridgeMint`, `AcceptorUpdate` — absent du JSON s'il est vide, donc aucun id
// de bloc historique ne change ; `ConfigUpdate::SetAuthority` (palier
// Constitution, jamais en `ConfigUpdate` brut) ; quorum vérifié dans
// `persist_block` (`validations::cold_authority`) ; anti-rejeu des
// `request_id` sous un nouveau préfixe du CF `transfer_limits` (CURRENT_VER
// inchangé) ; rotation de récupération signée par `new_pk`. Revue de
// sécurité (B4f) : l'enact d'un desserrage exige que l'ensemble EN VIGUEUR
// l'ait approuvé à l'annonce (`GovernanceProposalRecord.approved_under`), et un
// `LedgerOwnershipTransfer` n'est valide que sur `main`. Sans ensemble
// installé, aucun bloc ne change de verdict (sauf `SetAuthority` brut, refusé).
// MINOR, pas de wipe ; un nœud 3.34.x ignore les approbations : upgrade
// coordonné avant d'installer un ensemble.
//
// 3.36.0 (0.38.0 phase B7c) : le gel porte sur l'IDENTITÉ d'une adresse
// (`address_identity` : les formes bech32m et pubkey hex d'une même clé
// partagent les mêmes UTXO). Une identité gelée ne reçoit ni ne dépense plus
// sous aucune de ses formes ; geler une seconde forme d'une identité gelée est
// refusé, dégeler une forme dégèle l'identité. Le mode restreint global refuse
// un transfert quand la config gouvernée est illisible (au lieu de l'ouvrir).
// MINOR, pas de wipe, pas de changement de schéma (la CF `compliance_frozen`
// reste indexée par la forme gelée). Un bloc historique qui aurait dépensé
// depuis l'autre forme d'une identité gelée serait refusé au rejeu : upgrade
// coordonné. B7d : une `TxUtxo` de plus de `max_inputs` inputs ou
// `max_outputs` outputs (64 dans toutes les configs livrées) est refusée au
// consensus (le plafond n'était appliqué que par le validateur hérité).
// B7g (revue de sécurité) : la dépense d'une sortie pubkey-hex ne retire plus
// qu'UN préfixe `0x`/`0X`, comme `address_identity` (`strip_hex_prefix`). Une
// sortie `0x0x<pk>` n'appartient plus à `pk` (sinon une identité gelée s'y
// faisait payer puis la dépensait) ; une sortie `0X<pk>`, jusque-là
// indépensable, revient à `pk`. Aucun wallet ni SDK ne produit ces formes.
//
// 3.37.0 (0.39.0 phase B5) : `ReserveSnapshot` porte un champ optionnel
// `liabilities` (engagement de passif : racine d'un arbre de Merkle à somme par
// actif, `pms-liabilities`). Absent, le bloc est inchangé (même id, même
// verdict). Présent, le consensus exige : forme valide, réseau du bloc,
// signature par le signataire du bloc, et des totaux par actif égaux à
// `total_supply` (actifs à supply nulle exclus). MINOR, pas de wipe, pas de
// changement de schéma ; un nœud 3.36.x ignore le champ : upgrade coordonné
// avant d'activer `[reserves] liabilities` sur un réseau à plusieurs nœuds.
//
// 3.38.0 (0.40.0, restes de B7 §5) : trois règles de plus, toutes des refus.
// (1) Tout montant écrit par un payload clair (outputs créés, frais, montant
// brûlé, bloqué, retiré, prix, quantité) et par la transaction déchiffrée du
// chemin chiffré est borné par 10^18. (2) Tout output créé va vers une adresse
// qu'une clé dépense (bech32m, pubkey secp256k1 hex à un préfixe `0x` au plus,
// `msig1…` sous sa condition MultiSig, réserve `spool1…`), et le destinataire
// d'un `BridgeLock` aussi. (3) Le gel couvre chaque clé d'un ensemble MultiSig
// et chaque clé qui signe une dépense (HashLock compris). MINOR, pas de wipe,
// pas de changement de schéma : un bloc refusé par 3.38.0 l'était déjà par les
// routes HTTP, aucun producteur du moteur n'en écrit ; un nœud 3.37.x accepte
// davantage, upgrade coordonné sur un réseau à plusieurs nœuds.
//
// 3.39.0 (0.40.0 phase B3b) : récompenses aux détenteurs, politiques.
// `PlainPayload::HolderRewardPolicySet` (politique d'un actif custom signée par
// son `creator`, sous le couloir du ledger, effet au début de la période
// suivante) et deux `ConfigUpdate` palier Constitution :
// `SetHolderRewardCorridor` et `SetNativeHolderRewardPolicy` (ledger main,
// refusée sous `closed_loop`). Calendrier par actif sous le préfixe `h` du CF
// `transfer_limits` (pas de CF neuf : `CURRENT_VER` inchangé). MINOR, pas de
// wipe : un nœud 3.38.x refuse le nouveau payload (variante inconnue) et ne
// connaît pas les deux mises à jour — upgrade coordonné avant d'en émettre.
pub const DAG_VERSION: &str = "3.39.0";

/// Erreurs possibles lors des migrations.
#[derive(Error, Debug)]
pub enum MigError {
    /// Une version inconnue a été rencontrée (binaire trop ancien / données plus récentes).
    #[error("unexpected version {0}")]
    Unexpected(i64),
    /// Wrapper générique pour erreurs Anyhow.
    #[error(transparent)]
    Any(#[from] anyhow::Error),
}
