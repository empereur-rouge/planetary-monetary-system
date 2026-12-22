---
tags: [security, governance, trust-model]
created: 2026-04-25
updated: 2026-12-22
version: v0.39.0
---

# Trust Model — PMS Engine

> Ce document décrit le **modèle de confiance** sur lequel le réseau PMS opère
> aujourd'hui. Il est destiné aux opérateurs, aux utilisateurs finaux, et aux
> régulateurs. Il répond à une seule question : **à qui dois-tu faire confiance,
> et pour quoi exactement ?**
>
> **Règle d'entretien** : ce document est une déclaration opposable, pas une
> intention. Toute affirmation ici DOIT être vérifiable dans le code à la
> ligne près. Une affirmation qui ne l'est plus est un défaut de sévérité
> maximale — cf. l'historique ci-dessous.

---

## Résumé en une phrase

PMS est un **moteur monétaire centralisé sur un seul opérateur (le Coordinator)**
dont les actes sont **vérifiables** dans un DAG signé — publiquement en profil
`open` ; sous `closed_loop` (0.35.0 A5), par l'opérateur et les auditeurs munis
d'une clé `ledger_read`, seules les annonces de gouvernance, les accepteurs et
l'**empreinte de l'engagement de passif signé** restant publiques (aucun
wallet, solde, total ni nombre de détenteurs). Sous ce profil, chaque détenteur
vérifie seul que son solde est compté dans le total publié (preuve de passif,
0.39.0 B5 : [[liabilities-proof]]). Ce n'est pas
une blockchain décentralisée : le Coordinator peut faire défaut, mais il ne peut
pas mentir sans laisser de trace. **La majorité de la surface API est
custodiale** : le client y transmet sa clé privée et le serveur signe pour lui
(section suivante).

---

## Custody — la surface API est majoritairement custodiale

> **Correctif d'audit du 2026-07-25.** Jusqu'à cette date, ce document affirmait
> que « le Coordinator ne peut pas signer à la place de l'utilisateur ». C'était
> **faux** : 73 champs `private_key_b64` / `private_key_hex` traversent 6 fichiers
> de handlers de production, et le SDK exporte activement la clé du wallet pour
> la placer dans le corps HTTP. L'affirmation a été supprimée. Cette section la
> remplace.

Le point décisif n'est pas « qui produit le bloc » mais **qui détient le moyen
d'accès aux fonds**. Sur PMS, il faut distinguer trois familles de chemins.

### Famille 1 — Custodiale obligatoire (la clé privée est un champ requis)

L'appel est **impossible sans transmettre la clé privée** au serveur. Le champ
est un `String`, pas un `Option<String>` : il n'existe aucune voie alternative.

| Endpoint | Struct de requête | Champ |
|---|---|---|
| `POST /v1/wallet/send-simple` | `SendSimpleRequest` ([wallet_factory.rs:288](../crates/pms-server/src/api_fn/wallet_factory.rs#L288)) | `private_key_b64` |
| `POST /v1/wallet/token/burn` | [token_burn.rs:47](../crates/pms-server/src/api_fn/token_burn.rs#L47) | `private_key_b64` |
| `POST /v1/nft/burn-simple` | `BurnNftSimpleRequest` ([nft.rs:923](../crates/pms-server/src/api_fn/nft.rs#L923)) | `private_key_b64` |
| `POST /v1/nft/burn-batch-simple` | `BurnNftBatchSimpleRequest` ([nft.rs:932](../crates/pms-server/src/api_fn/nft.rs#L932)) | `private_key_b64` |
| `POST /v1/market/settle` | [market.rs:44-46](../crates/pms-server/src/api_fn/market.rs#L44-L46) | `seller_private_key_b64` **ET** `buyer_private_key_b64` — les deux parties |
| `POST /v1/sft/classes`, `POST /v1/tokens/create` | [custodial.rs:79](../crates/pms-server/src/api_fn/custodial.rs#L79), [:161](../crates/pms-server/src/api_fn/custodial.rs#L161) | `creator_private_key_b64` |
| `POST /v1/sponsor/deposit` | [sponsor.rs:346](../crates/pms-server/src/api_fn/sponsor.rs#L346) | `depositor_private_key_b64` |
| `POST /v1/wallet/canonical-address` | `CanonicalAddressRequest` ([wallet_factory.rs:109](../crates/pms-server/src/api_fn/wallet_factory.rs#L109)) | `private_key_b64` **ou** `private_key_hex` (l'un des deux requis) |

Deux endpoints vont plus loin et font **circuler le secret dans les deux sens** :

| Endpoint | Comportement |
|---|---|
| `POST /v1/wallet/create` | Le **serveur génère** la clé privée de l'utilisateur et la renvoie dans la réponse (`WalletCreateResponse`, [wallet_factory.rs:33](../crates/pms-server/src/api_fn/wallet_factory.rs#L33)) |
| `POST /admin/wallet/restore/mnemonic` | Le client transmet sa **mnémonique BIP39** (secret long terme) ; le serveur la renvoie avec les clés dérivées (`RestoreMnemonicRequest/Response`, [wallet_factory.rs:177](../crates/pms-server/src/api_fn/wallet_factory.rs#L177)). Admin-gated (audit H-5). |

### Famille 2 — Duale (clé custodiée **ou** signature détachée)

Le champ est un `Option<String>`. L'appelant choisit : soit il confie sa clé au
serveur, soit il fournit une signature qu'il a calculée lui-même, et **le
Coordinator ne voit jamais la clé**. Source unique :
[`resolve_authorization`](../crates/pms-server/src/api_fn/market.rs#L147).

- `POST /v1/sponsor/policy` ([sponsor.rs:191](../crates/pms-server/src/api_fn/sponsor.rs#L191))
- `POST /v1/sponsor/withdraw` ([sponsor.rs:559](../crates/pms-server/src/api_fn/sponsor.rs#L559))
- `POST /v1/sponsor/allowlist` ([sponsor.rs:733](../crates/pms-server/src/api_fn/sponsor.rs#L733))
- Mutation de royalty ([market.rs:554](../crates/pms-server/src/api_fn/market.rs#L554))
- `POST /v1/sft/mint`, `POST /v1/tokens/mint` ([custodial.rs:265](../crates/pms-server/src/api_fn/custodial.rs#L265))

### Famille 3 — Non-custodiale (le secret ne quitte jamais le client)

Les endpoints `*/prepare` renvoient un `message_hex` que le client signe hors du
serveur : `/v1/sponsor/{policy,withdraw,allowlist}/prepare`,
`/v1/{sft,tokens}/mint/prepare`. C'est la seule famille où l'affirmation
« le Coordinator ne peut pas signer à ta place » est vraie.

### Ce que cela implique, sans euphémisme

- Sur les familles 1 et 2-en-mode-custodial, **le Coordinator peut signer
  n'importe quelle transaction au nom de l'utilisateur**, pour le montant et le
  destinataire de son choix, pendant toute la durée où il détient la clé.
- Une clé privée transmise une fois doit être considérée comme **compromise de
  façon permanente** : rien dans le protocole ne la périme, il n'existe ni
  portée, ni plafond, ni expiration attachés à cette transmission.
- Le SDK TypeScript **exporte délibérément** la clé pour la placer dans le corps
  HTTP (`toBase64(fromHex(wallet.exportPrivateKey()))`) — ce n'est pas un usage
  détourné, c'est le chemin nominal documenté.
- **Conséquence réglementaire** : détenir le moyen d'accès aux crypto-actifs
  d'un tiers correspond à la définition de la conservation pour compte de tiers
  (MiCA art. 3(1)(17)). Ce document ne tranche pas la qualification, mais il ne
  doit plus servir à soutenir l'inverse.

### Ce que le mode restreint (protocole 2.10) change, famille par famille

Depuis v0.34.0, le réseau peut être basculé en **boucle fermée** — cf.
[[restricted-mode]]. L'état du drapeau se lit publiquement dans
`GET /v1/acceptors` et `GET /v1/config`.

| Famille | Mode OUVERT (défaut) | Mode RESTREINT |
|---|---|---|
| **1 — custodiale obligatoire** | **12** endpoints acceptent la clé privée (dont les deux `/admin/wallet/restore/*`) | **Fermés** : `403` + code `3072`. Remplacés par `/v1/tx/prepare` + `/wallet/tx/send` |
| **2 — duale** | Clé privée **ou** signature détachée | Route ouverte, **branche clé privée refusée** — seule la voie pré-signée subsiste |
| **3 — non-custodiale** | Inchangée | Inchangée — c'est la voie de remplacement |

Autrement dit : **en mode restreint, aucune clé privée d'utilisateur n'atteint le
serveur.** L'affirmation « le Coordinator ne peut pas signer à ta place » redevient
vraie *pour toutes les familles* — mais **uniquement dans ce mode**, et il faut le
dire ainsi. En mode ouvert, tout ce qui est écrit plus haut reste exact.

Deux autres restrictions viennent avec, et elles ne portent pas sur la custody :

- **Transferts limités aux accepteurs inscrits**, appliqué au **consensus**
  (`validate_plain_txutxo`), donc ni `/submit/block` ni l'ingestion P2P ne le
  contournent. Un utilisateur peut payer un accepteur ; il ne peut pas payer un
  autre utilisateur.
- **Bridge fermé, y compris à l'opérateur** — sortir de la boucle est ce que le
  mode interdit, et c'est justement l'opérateur qu'il contraint.

### Deux écarts trouvés par la revue, refermés en P5

Ils sont conservés ici parce que **ce document est la déclaration opposable** :
savoir ce qui a été corrigé et pourquoi fait partie de ce qu'un tiers doit pouvoir
vérifier.

- **Le préavis de 45 j ne bornait PAS l'élargissement du registre d'accepteurs.**
  `AcceptorUpdate` étant hors gouvernance, l'opérateur pouvait inscrire tous les
  porteurs instantanément pendant que `restricted_mode` affichait toujours `true`
  — l'engagement se serait affiché comme tenu, sa substance disparue. Refermé par
  `max_acceptors`, plafond **gouverné au palier `Constitution`** : le hausser ou
  le retirer coûte 45 jours de préavis public.
- **Les transferts NFT échappaient à la règle des accepteurs.** Leur registre
  d'ownership ne traverse pas `validate_plain_txutxo`. Refermé par un second
  point d'application dans la branche `NftAction::Transfer`. La règle vit donc à
  **deux endroits, un par registre d'ownership**.

### Correctif « fonds piégés » NFT (v3.26.0)

`validate_nft_action` comparait le signataire au propriétaire **en chaîne brute**,
pas par identité d'adresse — contrairement au market settle et au token burn
depuis v3.16.0. Un NFT minté vers la forme bech32m était donc **définitivement
immobile** si son propriétaire signait depuis la forme pubkey-hex, celle que
produit le SDK. Classe « fonds piégés », corrigée ailleurs, encore ouverte ici :
trouvée en écrivant les tests du mode restreint.

Les 8 comparaisons de propriété (Mint, Transfer, Use, Burn, BatchBurn) passent par
`address_identity` / `unlock_matches_address`. Desserrage **pur** : tout ce qui
était accepté l'est encore, et un tiers reste refusé — le test le vérifie
explicitement, sans quoi « accepter plus de formes » aurait pu vouloir dire
« accepter n'importe qui ».

### Ce que le mode restreint ne change PAS

`Seize`, `Freeze`, `Reverse` et le `Mint` arbitraire **restent intacts**. Le mode
restreint retire la détention des clés et la libre cessibilité ; il ne retire
aucun pouvoir du Coordinator sur le registre. Un solde reste saisissable.

### Atténuations réellement en place

- Les corps de requête portant un secret ne sont **jamais loggés** (garde
  documentée au-dessus de chaque struct concernée).
- La famille 2 offre une **sortie non-custodiale** à qui la demande, et le
  consensus **re-vérifie** la signature dans tous les cas (défense en profondeur).
- `/admin/wallet/restore/*` est derrière `require_local_or_admin`, pas exposé
  aux porteurs de clé API.

Aucune de ces atténuations ne change la famille 1 : là, la custody est le
protocole, pas un mode dégradé.

---

## Ce que le Coordinator **peut** faire

Le Coordinator détient la clé privée ECDSA secp256k1 qui signe tous les blocs du
DAG. En conséquence il a **autorité unique** sur les opérations suivantes, **sauf
celles que borne l'autorité froide** (ci-dessous) une fois installée sur le ledger.

### Ce que borne l'autorité froide (v0.37.0)

Un ledger peut avoir un **ensemble d'approbateurs** `{m, clés}` gouverné
(`ConfigUpdate::SetAuthority`, palier Constitution). Ces clés sont détenues par
des personnes, hors du VPS (YubiHSM ou enveloppe hors ligne). Une fois
l'ensemble installé, **le consensus** (`persist_block`, donc le primaire, chaque
suiveur et tout rejeu) refuse les actes suivants s'ils ne portent pas les
signatures de `m` approbateurs, sur le message exact de l'acte (réseau, ledger,
contenu, identifiant à usage unique) :

| Acte | Quand |
|---|---|
| `Seize`, `Reverse` | toujours |
| `CoordinatorKeyRotate` | toujours |
| `LedgerOwnershipTransfer` | toujours ; inscrit sur `main` seulement, sous l'ensemble de `main` |
| `BridgeMint` | toujours |
| `GovernanceProposal` | s'il desserre ; et l'enact d'un desserrage exige que l'ensemble **en vigueur** l'ait approuvé à l'annonce |
| `AcceptorUpdate` | s'il ajoute des accepteurs |

La clé chaude garde seule le **frein d'urgence** : resserrer, geler, couper le
mint, annuler une proposition. Une clé volée peut donc **gêner**, pas
**prendre**. Avant l'installation de l'ensemble, la clé chaude est l'autorité
complète. L'installer est donc le premier acte du lancement mainnet. Une
proposition annoncée avant l'installation ne peut ensuite plus rien desserrer.
Limite assumée : l'autorité froide est garantie **par le protocole** ; un
attaquant maître de l'hôte peut remplacer le binaire du primaire, mais pas faire
accepter ses actes par un suiveur honnête (`docs/KEY_CUSTODY.md` §4.5).

### Sur la monnaie native (PMS)

- **Minter** des PMS (`PlainPayload::Mint`). **En profil `open`**, il peut créer
  la quantité qu'il veut, à n'importe quelle adresse, à n'importe quel moment (le
  budget d'émission ne borne que ses propres handlers). **En profil
  `closed_loop`** (v0.35.0), le consensus le borne : tout mint de PMS natif doit
  déclarer sa voie ; l'émission consomme le budget de la période, le recyclage de
  frais ne peut rendre que ce que les frais ont détruit, faucet et on-ramp sont
  refusés, et `Reward` / `Milestone` distributeur aussi. La supply native ne peut
  pas dépasser la supply à l'entrée en boucle plus les émissions budgétées depuis —
  même par un bloc qu'il signe lui-même. Il garde le pouvoir de fixer le couloir
  par la gouvernance (préavis 45 j pour toute hausse).
- **Inverser une transaction** (`PlainPayload::Reverse`) — déplacer rétroactivement
  des UTXOs déjà créés, par exemple en cas de fraude détectée ou d'erreur
  identifiée. Avec un ensemble installé : sur approbation de l'autorité froide.
- **Geler une adresse** (`PlainPayload::Freeze`) — empêcher cette adresse
  d'envoyer ou de recevoir des fonds. Le freeze peut être levé via `Unfreeze`.
- **Saisir des fonds** (`PlainPayload::Seize`) — transférer des UTXOs d'une
  adresse vers une adresse de la trésorerie. Avec un ensemble installé : sur
  approbation de l'autorité froide.
- **Modifier la politique de frais** (`fee_rate_bps`, `treasury_fee_bps`,
  `coordinator_fee_bps`, le seuil PoW, etc.) — **uniquement par la gouvernance**
  : `GovernanceProposal` annoncée, timelock (7/15/45 j selon le palier), puis
  `GovernanceEnact`. Depuis v0.35.0 (phase A1), un bloc `PlainPayload::ConfigUpdate`
  **brut** n'est accepté au consensus que s'il **resserre** (couper le mint,
  fermer la boucle, baisser un plafond) ; tout desserrage brut est rejeté par
  `persist_block`, donc aussi via `/submit/block` et le P2P. Avant cette version,
  la clé Coordinator pouvait appliquer n'importe quel changement instantanément
  par un bloc brut, timelock compris.
- **Distribuer ou retenir les frais** — `perform_fee_distribution` est piloté
  par le Coordinator. Il peut, en théorie, ne jamais déclencher la distribution
  et accumuler les frais indéfiniment.
- **Émettre des récompenses** aux nœuds (`PlainPayload::Reward`) — le montant et
  les destinataires sont à sa discrétion (via `NodeRegistry`).
- **Inscrire ou retirer des accepteurs** (`PlainPayload::AcceptorUpdate`, 2.10) —
  en mode restreint, c'est lui qui décide qui peut recevoir un paiement. Pas de
  timelock : c'est un acte d'exploitation. Mais chaque mouvement est un bloc DAG
  signé et horodaté, donc la composition du réseau à toute date est publiquement
  reconstructible (`GET /v1/acceptors`).

### Sur les ledgers custom (Edenite, etc.)

- **Créer** un ledger custom et fixer son owner via `LedgerOwnershipTransfer`
  (chiffré X25519+AES-256-GCM, mais c'est lui qui forge le bloc).
- **Transférer** la propriété d'un ledger custom — l'owner courant signe le
  transfert, mais le bloc est inséré au DAG par le Coordinator, qui peut donc
  refuser de l'inclure.
- **Frapper** des tokens custom (Edenite, etc.) selon la politique du ledger.

### Sur les NFTs

- **Forcer** des transferts NFT (les actions `NftAction::*` sont autorisées si
  le signataire est le Coordinator OU le propriétaire actuel).
- **Brûler** des NFTs avec ou sans le consentement du propriétaire.

### Sur la disponibilité

- **Censurer** : refuser d'inclure un bloc soumis par un client. Le client
  reçoit alors `503` ou un timeout — il n'a aucun recours en réseau.
- **Arrêter** le service : éteindre le serveur, perdre la clé, ne plus signer.
  Conséquence : le réseau s'arrête. Pas de tolérance aux pannes.

---

## Ce que le Coordinator **ne peut pas** faire

Même avec la clé de signature des blocs, certains invariants sont
**mathématiquement** hors de portée du Coordinator. **Attention à la portée
exacte** : ces garanties valent tant que le Coordinator n'a pas la clé de
l'utilisateur — ce qui n'est vrai que sur la **famille 3** ci-dessus, et sur la
famille 2 en mode pré-signé.

- **Forger une signature utilisateur *sans détenir la clé correspondante***. La
  clé de bloc du Coordinator ne lui donne aucun pouvoir sur les UTXOs d'un
  tiers : chaque dépense est signature-bound à l'owner. Sur les chemins
  non-custodiaux, il ne peut donc que refuser d'inclure une tx.
  ⚠️ **Cette garantie ne s'applique pas aux endpoints de la famille 1**, où la
  clé lui est transmise par construction : là, il signe légitimement au nom de
  l'utilisateur, et rien ne borne ce pouvoir dans le temps.
- **Déchiffrer un payload chiffré sans la bonne clé X25519**. Les payloads
  `LedgerOwnershipTransfer`, les transferts NFT avec re-encryption, et les
  transactions encryptées utilisent une clé éphémère + DEK ; seul le destinataire
  prévu peut lire. (NB : le Coordinator a sa propre clé X25519 pour les flux où
  il est destinataire de routage, comme le wrap des frais — c'est documenté dans
  [[features/block-payloads]].)
- **Réécrire l'historique**. Une fois qu'un bloc `B` est diffusé et copié par
  les opérateurs / utilisateurs (via SDK / dashboard), changer son contenu
  romprait la signature et serait visible. Il peut ajouter un `Reverse(B)` qui
  annule économiquement `B`, mais `B` reste dans le DAG comme preuve écrite.
- **Falsifier rétroactivement** sans laisser de trace. Toute modification d'état
  passe par un bloc DAG signé et horodaté ; un audit du DAG complet permet de
  reconstruire la chaîne d'évènements.

### Ce que le moteur vérifie sur chaque transaction (v0.38.0, B7)

Ces règles sont prouvées par des tests qui échouent quand on retire la garde
(`scripts/prove-guards-red.sh`, 25 gardes). Le détail est dans
`docs/SECURITY_B7.md`.

- **Aucune valeur n'est créée par une transaction.** PMS natif : les sorties
  ne dépassent pas les entrées, et la différence est le frais brûlé. Token :
  égalité stricte. Aucun actif n'apparaît sans entrée, aucune entrée n'est
  comptée deux fois. Des tests de propriétés le vérifient au consensus et sur
  le chemin chiffré, sur des centaines de transactions générées, par l'état
  réel (supply par actif, soldes).
- **Un gel vise le titulaire, pas une écriture.** Toutes les formes d'une
  adresse (bech32m, clé publique hex) partagent le gel. Un ledger dont les gels
  ne se lisent pas refuse de démarrer, et le mode restreint refuse un transfert
  si sa config est illisible.
- **Signatures** : seule la forme basse (low-S) d'une signature ECDSA est
  acceptée, partout. La jumelle malléable est refusée.
- **Tailles** : 64 entrées et 64 sorties au plus par transaction, au
  consensus. Sur le chemin chiffré, la taille est bornée avant toute
  vérification de signature.
- **P2P** : la liste blanche (TCP et TLS) et le plafond de connexions
  s'appliquent avant tout octet lu. Un pair ne fait pas lire plus de 512 blocs
  ni plus de 128 tips par demande.

**Limite assumée — le chemin chiffré.** Une transaction chiffrée
(`/wallet/tx/send`) n'est validée que par le handler du Coordinator, sur le
texte clair, avant chiffrement. Le consensus, et donc un nœud suiveur, ne voit
que le chiffré : il ne peut pas revérifier la conservation de ce bloc. C'est
cohérent avec le mode single-writer, où seul le Coordinator produit ces blocs.
Un nœud suiveur fait donc confiance au Coordinator pour ces transactions.

---

## Single Point of Failure (SPOF)

PMS aujourd'hui tourne sur **un seul VPS** (IONOS). Toutes les
clés critiques y vivent. Cela définit nos points de rupture :

| Évènement | Impact | Recovery time objective (RTO) | Recovery point objective (RPO) |
|-----------|--------|-------------------------------|--------------------------------|
| **Crash process** | Service down | < 1 min (Docker restart) | 0 (RocksDB WAL atomique) |
| **Crash VPS (panne hardware)** | Service down jusqu'au redéploiement | ~30 min **si** une copie hors du VPS existe | Dernière copie hors VPS (aucune n'est automatisée, voir « Backups ») |
| **Perte de la clé Coordinator** | Plus aucun bloc signé jusqu'à la rotation. | Avec un ensemble installé : **rotation de récupération** — un `CoordinatorKeyRotate` signé par la nouvelle clé et approuvé par le quorum (runbook key-custody §6.4). Sans ensemble : jamais, nouveau réseau. | 0 (l'historique est intact) |
| **Fuite de la clé Coordinator** | Avec un ensemble installé : l'attaquant peut **gêner** (geler, resserrer, annuler, censurer) et minter dans les bornes du profil (budget de période sous `closed_loop`), pas saisir, inverser, desserrer ni tourner la clé. Sans ensemble : il peut minter / saisir / geler. | Rotation de récupération par l'autorité froide, grâce nulle (l'ancienne clé est révoquée au bloc même). | N/A |
| **Corruption RocksDB** | Service down | ~1 h (restore d'un checkpoint local + replay) | ≤ intervalle de checkpoint (1 h en testnet/mainnet), si le checkpoint lui-même est sain |
| **Disque plein** | Persist queue stalle, `/healthz` passe en 503 | < 30 min (extension volume ou purge backups) | 0 (back-pressure préserve les blocs) |

### Pourquoi un seul VPS ?

Le projet est en phase de **lancement précommercial**. Un seul VPS = un seul
budget, un seul point de configuration, un seul plan d'incident à maintenir.
Ajouter un secondaire failover demande :

- Une réplication RocksDB (logical or physical replication) → non implémentée.
- Un protocole de bascule (qui devient maître ?) → non spécifié.
- Une gestion des clés hot/cold → délicat pour la clé Coordinator.

Une migration vers une architecture **2 VPS + Caddy round-robin + sync RocksDB**
est dans la roadmap post-lancement (voir « Hors scope » dans le plan de
production hardening).

---

## Backups et recovery

### Snapshots RocksDB

- Fréquence : `[rocks] checkpoint_interval_secs` — **1 h** dans
  `config.{mainnet,testnet}.toml`, 24 h si la clé est absente. C'est la tâche de
  maintenance de l'engine (`spawn_background_maintenance`), pas un cron.
  **Avant 0.35.0, la clé n'était pas lue** : tout engine déployé avant cette
  version fait un checkpoint toutes les 24 h, quel que soit son TOML.
- Mécanisme : `RocksStore::create_checkpoint()` (atomic hard-link checkpoint
  via `rocksdb::checkpoint::Checkpoint`). Voir
  [[features/storage-rocksdb#Checkpoints]].
- Destination : `<parent de db_path>/backups/pms` (ou `PMS_BACKUP_ROOT`) — le
  **même volume** que la base. Une panne du disque ou du VPS emporte les
  checkpoints avec la base.
- Rétention : les **3 derniers** checkpoints (`CHECKPOINTS_KEPT`), soit
  environ 3 h d'historique à 1 h d'intervalle (3 jours avant 0.35.0).
- **Copie hors du VPS : non automatisée.** Aucun script du repo ne copie un
  checkpoint ailleurs. Tant que l'opérateur ne le fait pas, la perte du VPS est
  la perte du ledger (hors suiveurs P2P à jour).

### Clé Coordinator — protection au repos (v0.37.0)

- **Mainnet : la clé n'existe sur le VPS que scellée** (`node.key.enc`,
  Argon2id + AES-256-GCM). Le moteur mainnet refuse de démarrer sur une clé en
  clair, sur une copie claire laissée à côté de l'enveloppe, ou sur une
  passphrase passée par variable d'environnement.
- **Passphrase** : lue dans un fichier 0600 (`PMS_COORDINATOR_KEY_PASSPHRASE_FILE`,
  secret Docker monté en lecture seule). Elle est sauvegardée sur un **autre
  support** que l'enveloppe. Elle protège l'enveloppe seule (sauvegardes,
  copies). Un attaquant qui lit tout le disque du VPS lit aussi le fichier : ce
  qui borne alors la clé, c'est l'autorité froide.
- **Option HSM** (PKCS#11, feature `pkcs11`) : la clé est générée ou importée
  dans un token et n'en sort pas. Aucune copie logicielle n'est alors tolérée.
  Pour la clé chaude, il faut un HSM réseau à fort débit (un YubiHSM 2 ≈ 14 sig/s
  sert aux approbateurs).
- **Secrets dérivés à part** : la clé X25519 et les graines des shards sont dans
  leur propre enveloppe (`node-secrets.enc`), liée à la clé publique du
  signataire. Une rotation ne change ni les shards ni la clé X25519.
- Procédures : runbook `documentation/runbooks/key-custody.md` (premier
  déploiement, migration, exercice de restauration trimestriel, rotation, HSM,
  cérémonie de l'autorité froide). Conception : `docs/KEY_CUSTODY.md`.

### Procédure de restauration

En cas de perte du VPS (mais clé Coordinator préservée) :

1. Provisionner un nouveau VPS avec le même OS (Debian 12).
2. `scripts/deploy-testnet.sh <nouvelle_IP>` — restore depuis backup automatique.
3. Vérifier `GET /healthz` → tous les checks ok.
4. Vérifier la dernière transaction du DAG (`/v1/dag/recent`) correspond bien à
   ce que les utilisateurs ont vu juste avant la panne. Acceptable : perte des
   tx des dernières secondes (RPO < 1 jour, en pratique < 1 min via WAL).

En cas de perte de la clé Coordinator, **avec un ensemble d'approbateurs
installé** : rotation de récupération (runbook key-custody §6.4). Les
approbateurs approuvent un `CoordinatorKeyRotate` vers une nouvelle clé, qui le
signe elle-même. Le réseau continue, historique intact.

Sans ensemble installé (catastrophe absolue) :

1. **Annoncer publiquement** que le réseau est arrêté définitivement.
2. Lancer un nouveau réseau (nouveau `network_id`, nouvelle clé) avec genesis.
3. Migrer les balances utilisateurs depuis le snapshot final, signer un Mint
   d'ouverture avec la nouvelle clé.

C'est inévitablement une **rupture de service** : il n'y a aucune autre clé
capable de continuer la chaîne signée.

---

## Différence avec Bitcoin / Ethereum

| Aspect | PMS | Bitcoin / Ethereum |
|--------|-----|--------------------|
| **Producteur de blocs** | Coordinator unique | Mineurs / validators (milliers) |
| **Consensus** | Signature du Coordinator | PoW (Bitcoin) / PoS (Ethereum) |
| **Tolérance aux pannes** | 0 (single writer) | Byzantine Fault Tolerance |
| **Censure** | Possible par le Coordinator | Coûteuse (faut posséder la majorité) |
| **Mint arbitraire** | Possible par le Coordinator en profil `open` ; sous `closed_loop`, borné au consensus par le budget d'émission (A3) | Impossible (règle de consensus) |
| **Clés utilisateur** | **Transmises au serveur** sur la majorité des endpoints (familles 1 et 2) | Ne quittent jamais le wallet |
| **Auditabilité** | En profil `open`, tout le DAG signé est public ; sous `closed_loop`, il n'est lisible que par l'opérateur et les détenteurs d'une clé `ledger_read` (A5) | Toute la chaîne est publique |
| **Compliance (freeze/seize)** | Native, signée par le Coordinator | Pas dans le protocole (USDC le fait au niveau du contrat) |
| **Frais transactions** | Configurables, distribués/burnés selon politique | Marché libre (gas / mempool) |
| **Performance** | 10K+ TPS prouvée en local | 7 TPS (Bitcoin) / 15-30 TPS (Ethereum L1) |
| **Consommation énergie** | Ordre du watt | Térawatts (Bitcoin) / kilowatt (Ethereum) |
| **Cas d'usage cible** | Backend de jeu, banking interne, programmes de fidélité | Réserve de valeur, smart contracts publics |

PMS est **plus proche d'un système bancaire fermé que d'une crypto publique**.
Le DAG sert à rendre les actes du Coordinator **vérifiables a posteriori**, pas
à le remplacer par un consensus distribué.

---

## Pour l'utilisateur final (résumé pour CGV)

> ⚠️ **Avant réutilisation dans des CGV** : ce paragraphe engage juridiquement
> l'éditeur. Il doit être relu à chaque changement de la surface API, et validé
> par un conseil avant publication. La version antérieure au 2026-07-25 omettait
> la transmission des clés privées — la republier en l'état exposerait à une
> qualification de pratique commerciale trompeuse (art. L.121-2 C. conso.).

> Le réseau PMS est opéré par un **opérateur unique** (l'éditeur du jeu, ci-après
> « le Coordinator »). Le Coordinator détient l'autorité de créer des EDN, de
> distribuer les frais, de geler ou saisir des comptes en cas de fraude
> détectée, et d'inverser une transaction erronée. Tous ses actes sont
> enregistrés dans un journal cryptographique (le DAG) signé : un utilisateur
> peut donc à tout moment **vérifier** ce qui a été fait sur son compte, mais
> doit **faire confiance** au Coordinator pour ne pas en abuser.
> *(Profil `open` : le journal est public. Profil `closed_loop` : le journal
> n'est lisible que par l'opérateur et les auditeurs qu'il désigne ; chaque
> utilisateur lit son propre compte en signant sa demande avec sa clé. Choisir
> la variante qui correspond au profil réellement actif — à faire relire par un
> conseil, cf. l'avertissement ci-dessus.)*
>
> **Détention de vos clés.** *(Ce paragraphe décrit le mode OUVERT. Si le réseau
> est exploité en mode restreint, aucune clé n'est transmise — adapter le texte,
> et ne jamais publier la version qui ne correspond pas au mode réellement actif.)*
> Sur la plupart des opérations (envoi de fonds,
> destruction de jetons ou de NFT, achat et revente sur la marketplace,
> approvisionnement d'une réserve de gaz), l'application **transmet votre clé
> privée aux serveurs du Coordinator**, qui signe l'opération à votre place.
> Pendant et après cette transmission, le Coordinator dispose techniquement du
> moyen d'accès à l'intégralité des fonds de l'adresse concernée, sans limite de
> montant ni de durée. Vos avoirs ne sont donc **pas** sous votre contrôle
> exclusif : ils s'apparentent à un solde tenu par l'opérateur, et non à des
> actifs que vous seriez seul à pouvoir déplacer. Certaines opérations avancées
> offrent une voie alternative où votre clé ne quitte pas votre appareil ; elles
> sont identifiées dans la documentation technique.
>
> Si le Coordinator perd l'accès à ses serveurs, **les transactions cessent**
> jusqu'à restauration. Si le Coordinator perd sa clé secrète, **le réseau
> s'arrête définitivement** et les soldes en EDN ne peuvent plus être
> déplacés. L'éditeur s'engage à conserver des sauvegardes chiffrées
> quotidiennes ; il ne s'engage **pas** à offrir une garantie de disponibilité
> au niveau d'une banque traditionnelle.

---

## Roadmap pour réduire la dépendance

Ces évolutions sont **possibles mais non implémentées** au moment de v0.7.4
(sauf indication contraire) :

- ✅ **Rotation de la clé Coordinator** (item 8 du sprint hardening, livrée
  v0.7.4) : changement de clé sans redémarrer le réseau via le bloc
  `CoordinatorKeyRotate` signé par l'ancienne clé.
- ✅ **Sub-address sharding du Coordinator** (audit follow-up post-v0.7.4) :
  N sous-adresses dérivées HKDF pour borner l'accumulation d'UTXOs et
  garder le throughput plat sous charge sustainée. Voir section dédiée
  ci-dessus.
- ✅ **Sortie de la custody sur la famille 1** — livrée v0.34.0, mais **sous
  condition** : la surface custodiale n'est fermée que quand le mode restreint
  est actif. Le code des endpoints existe toujours et redevient joignable si le
  mode est levé (45 jours de préavis public). Le retrait DÉFINITIF des champs
  `private_key_*` reste à faire :
  généraliser le motif `*/prepare` + signature détachée déjà en place sur la
  famille 3, retirer les champs `private_key_*` des corps de requête, et déplacer
  la signature dans le SDK (qui sait déjà signer). C'est le seul changement qui
  modifie la **nature** du service plutôt que son degré de fiabilité — les autres
  items de cette liste réduisent le risque opérationnel, celui-ci change qui
  détient les fonds.
- ✅ **HSM** (v0.37.0, B4d) : signataire PKCS#11, la clé ne quitte jamais le
  token. Pour la clé chaude, il faut un HSM réseau à fort débit. Pour les
  approbateurs de l'autorité froide, un YubiHSM suffit.
- ✅ **Autorité froide M-of-N** (v0.37.0, B4e) : les actes privilégiés exigent
  `m` approbations vérifiées au consensus, et une clé chaude perdue ou volée
  est remplacée sans elle. Ce n'est pas un multi-Coordinator : un seul
  signataire de blocs, et ce qui peut « prendre » exige le quorum.
- **Secondaire en lecture** : un VPS qui se synchronise sur le DAG en mode
  read-only, pour permettre les requêtes balance / history même quand le
  primary est down.
- **Multi-Coordinator avec quorum** : plusieurs clés, signature M-of-N requise
  pour qu'un bloc soit valide. Réduit le risque de fuite (un seul leak ne
  donne plus l'autorité unique). Demande une vraie refonte du protocole de
  consensus.
- **Byzantine Fault Tolerance** (HotStuff, Tendermint…) : on devient une vraie
  blockchain. C'est un projet à part entière (6+ mois) et change la nature du
  produit.

---

## Sub-address sharding du Coordinator (post-v0.7.4)

Le Coordinator peut être configuré pour utiliser **N sous-adresses dérivées**
au lieu d'une seule adresse pour recevoir les fees de transaction. Activé via
`[fees].coord_shard_count` dans la config (défaut `0` = sharding désactivé,
comportement legacy). Valeurs valides : `0` ou `2..=256`.

### Pourquoi

À grande échelle, la centralisation des fees sur une seule adresse fait
exploser son set de UTXOs : sous test mesuré à 5K TPS, l'adresse coord
accumulait ~17 000 UTXOs/s, et le throughput d'écriture du moteur chutait
de 50% en 90 secondes (le HashSet par-adresse rehashait en boucle).
Diviser les fees sur N shards garde chaque set borné — N=32 maintient ~530
UTXOs/s par shard, soit dans la zone saine pour un DashMap interne.

### Comment

À chaque transaction qui paie un fee, le serveur choisit la destination via
`AppState::next_coord_shard_address` qui round-robine sur `coord_shard_wallets`
via un compteur atomique partagé. Quand `shard_count = 0`, fallback sur la
liste legacy (`settings.admin.wallet_addresses` puis `treasury_addresses`).

### Dérivation des sous-adresses

Chaque shard est un wallet PMS standard dont la clé privée secp256k1 est
HKDF-dérivée du `node_wallet` master :

```
shard_priv[i] = HKDF-SHA256(
    master.priv_bytes,
    salt = "pms/coord-shard-salt/v1",
    info = "pms/coord-shard/v1/" + i_be:4
)[..32]
```

Constantes invariantes du protocole v1. Changer le salt invaliderait toutes
les sous-adresses précédemment dérivées — bumper en `v2`/`v3` lors de toute
révision. Le domain separator dans `info` empêche toute collision avec
les autres dérivations HKDF du wallet (notamment `pms/x25519-sk/v1`).

L'opérateur n'a pas besoin de sauvegarder N clés privées : seul le
`node.key` master est sauvegardé, les N shards sont reproductibles à
chaque boot via la même dérivation.

### Procédure d'audit (anyone)

1. `GET /v1/coordinator/info` retourne :
   - `coord_shard_count: u32`
   - `shards: [{ index, secp256k1_pubkey, x25519_pubkey, address }]` (ou absent
     si `count = 0`).
2. Pour chaque entry du tableau, l'auditeur appelle `GET /v1/balance/{address}`.
3. La somme = balance totale du coordinator.

Les shard pubkeys sont publiques mais leurs **clés privées sont inaccessibles**
— HKDF est one-way, il faut le master pour dériver. Donc l'audit ne donne
aucun pouvoir supplémentaire à un attaquant.

### Rotation de clé et sharding

Quand `CoordinatorKeyRotate` (item 8 v0.7.4) change la clé master, les N
shards changent **automatiquement** car ils sont HKDF-dérivés du nouveau
master au prochain boot. Conséquences opérationnelles :

- **Avant rotation** : les fees s'accumulent sur les anciens shards
  (dérivés de l'ancien master).
- **Après rotation + restart** : les nouveaux fees vont sur les nouveaux
  shards (dérivés du nouveau master).
- Les UTXOs sur les **anciens shards** ne sont pas perdus mais deviennent
  *non utilisables par l'engine actuel* — pour les unlocker il faut leurs
  clés privées, qui sont dérivées de l'ancien master. L'engine ne charge
  que le master courant, donc il ne sait pas signer pour les anciens
  shards.

→ **Correction (0.37.0)** : la procédure publiée ici recommandait
`/admin/consolidate-utxos` pour « vider les shards vers l'admin master ».
C'est faux : la consolidation fusionne les UTXOs d'une adresse **sur
elle-même**, elle ne déplace pas les fonds d'un shard. Les fees
pré-rotation restent donc sur les anciens shards et ne sont dépensables
qu'avec l'ancienne clé : (a) garder l'ancienne enveloppe, (b) re-dériver
les anciens shards, (c) signer les unlocks vers le nouveau master,
(d) soumettre ces blocs. Procédure à jour : `documentation/runbooks/key-custody.md`
§4. **Depuis 0.37.0 (B4c)**, un nœud configuré avec
`[secrets].node_secrets_encrypted_path` (défaut mainnet) lit les graines des
shards et sa clé X25519 dans ce fichier, pas dans la clé : une rotation ne
change plus ni les shards ni la clé X25519 (`docs/KEY_CUSTODY.md` §7.2).

---

## Périmètre d'authentification de l'API (durcissement v0.30.1)

Audit de la surface HTTP suivant la classe du hijack `/v1/register` : *un endpoint
qui touche l'état ou les fonds mais dont le groupe de routes est mergé sans layer
d'authentification*. Corrections :

| Surface | Avant | Après (v0.30.1) |
|---|---|---|
| `POST /v1/nft/mint` (API-key) | create-or-overwrite ; n'importe quelle clé API | **create-only** (409 si le token existe) + **signature d'un émetteur autorisé** (coordinateur / admin-signer / owner du ledger). Chemin admin `/admin/nft/mint` de confiance. |
| `POST /v1/register`, `/v1/heartbeat` | anonymes | **auth crypto** dans le handler : token admin OU signature de `node_pk` (preuve de possession) + anti-rejeu (fraîcheur ±5 min + monotonie `ts_ms`) + cap anti-DoS. Un pair s'auto-inscrit sans le token opérateur. |
| `POST /v1/peers/connect` | anonyme | `require_local_or_admin` — opérateur-only (primitive SSRF, pas de self-service). Les READ `/v1/nodes`,`/v1/peers` restent publics. |
| `/internal/*` | mergé dans le routeur **public** | servi **uniquement** sur le port dédié `internal_api_addr` (gateway) |
| `require_api_key` avec store vide | fail-**open** partout | fail-**closed** en `Mainnet` (permissif Dev/Testnet) |

**Invariant de dérivation autoritaire (fee distribution)** : la part producteur
du coordinateur et de l'owner d'un ledger custom est résolue depuis des données
que le moteur contrôle (sa propre clé / la def durable du ledger), **jamais**
depuis le `node_registry` (table non authentifiée, TTL 24 h) — cf. [[fee-distribution]].

**Note loopback** : `require_local_or_admin` autorise une connexion **loopback**
sans token (convenance dev). L'engine NE DOIT PAS être bindé en clair sur une
interface publique ; il siège derrière un proxy de confiance (Caddy/gateway) qui
le joint via le réseau Docker (IP non-loopback → token requis). Invariant de
déploiement à préserver.

**Surfaces vérifiées saines** (audit v0.30.1) : custody — au sens **consensus**
uniquement : chaque dépense est signature-bound à l'owner de l'UTXO, et aucun
tiers ne peut dépenser sans la clé. ⚠️ Cela ne dit **rien** de la question de
savoir *qui détient la clé* : sur la famille 1 (cf. « Custody » en tête de
document), c'est le serveur. Les deux énoncés sont compatibles et il ne faut pas
citer celui-ci pour répondre à celui-là. Autres surfaces : bridge (anti-replay durable +
réconciliation cross-ledger), compliance (admin + coordinateur), royalty
(signature du bénéficiaire courant + version monotone anti-replay), market
settle (égalités de comptes exactes), token/SFT mint authority
(`signer == mint_authority` au consensus), ingestion P2P (même chokepoint
`validate_payload_authority` que le HTTP — aucun bypass).

**Bridge — durcissement pré-exposition hors-admin (v0.30.1)** : un `BridgeLock`
détruit les UTXOs de `from_address` sans `unlocks`, donc l'engine ne peut pas
vérifier la propriété des fonds. `BridgeEngine::execute_transfer` prend désormais
un paramètre `authorized` **obligatoire** (fail-closed sinon) ; `BridgeAuth::
can_transfer` est neutralisé (admin-only — la propriété du ledger n'autorise PAS
à déplacer les fonds d'un `from_address` arbitraire) ; et une future route
non-custodiale doit prouver le contrôle de `from_address` via
`from_address_control_proven` (la clé dérive vers `from_address` + signature du
message canonique + fraîcheur). Le bridge reste **admin-only** aujourd'hui.

---

## Liens

- [[server-engine]] — boot et chargement de la clé Coordinator.
- [[features/wallet-encryption]] — détails cryptographiques (signatures, X25519, AES-GCM).
- [[features/block-payloads]] — chaque type de payload, qui peut le forger.
- [[features/storage-rocksdb]] — checkpoints, recovery, layout.
- [[features/compliance]] — freeze/seize/reverse en détail.
- [[features/multi-ledger]] — ledgers custom et leur ownership.
