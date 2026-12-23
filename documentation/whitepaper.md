---
tags: [reference, architecture]
created: 2026-12-23
updated: 2026-12-23
version: v0.40.0
---

# PMS — Whitepaper (vue d'ensemble pour reprendre le fil)

> Ce document explique tout le projet en une seule lecture : ce qu'est PMS, sa
> cryptographie, son consensus, sa monnaie, ses fonctionnalités, et où il en
> est. Il ne remplace pas les fiches détaillées : chaque section renvoie à la
> fiche qui fait foi. Il décrit le logiciel, pas le droit : rien ici n'est un
> avis juridique.
>
> L'ancien `docs/WHITEPAPER.md` (anglais, février 2026) est une référence
> technique des crates, en grande partie périmée. Ce document-ci est la vue
> d'ensemble à jour.

---

## 1. PMS en une page

**PMS (Planetary Monetary System) est un registre monétaire privé, tenu par un
seul opérateur.** Ce n'est pas une blockchain publique. Il n'y a ni mineurs, ni
validateurs, ni vote entre nœuds. Une seule clé, celle du **Coordinator**,
signe chaque écriture du registre.

Ce que PMS emprunte aux cryptomonnaies, c'est la **forme du registre** :

- chaque écriture est un **bloc signé**, chaîné aux précédents (le **DAG**) ;
- les soldes sont des **UTXO**, comme dans Bitcoin ;
- chaque dépense porte la **signature du propriétaire** des fonds.

Le résultat se résume en une phrase : **l'opérateur peut faire défaut, mais il
ne peut pas mentir sans laisser de trace.** Tout ce qu'il fait (créer de la
monnaie, geler un compte, changer un frais) est un bloc signé et daté dans
l'historique.

Les usages visés sont les économies fermées : monnaie de jeu, wallets tenus par
une plateforme, comptabilité interne. Le premier usage réel est le jeu
**Edenite** (des cubes NFT que le joueur détruit pour gagner des EDN).

Quatre choses à retenir avant d'aller plus loin :

| Sujet | État réel |
|---|---|
| Qui décide | Un opérateur unique (le Coordinator) |
| Qui tient les clés des utilisateurs | Souvent le serveur : la plupart des routes d'écriture reçoivent la clé privée de l'utilisateur (§6.1) |
| Lien avec l'argent réel | Aucun au lancement : profil `closed_loop` (§8) |
| Tolérance aux pannes | Aucune : un seul serveur, un seul signataire (§11) |

---

## 2. La carte du projet

Le dossier `global-pms/` contient plusieurs dépôts. Un seul est le registre ;
les autres sont des services autour.

| Dépôt | Rôle | État |
|---|---|---|
| `dag-pms` | Le moteur : registre, consensus, API. Rust, Axum, RocksDB | En production sur le testnet |
| `edenite-pms` | Le service du jeu des cubes. Rust, Axum, Postgres | Déployé sur le testnet |
| `identity-pms` | Données descriptives des comptes (nom, email, KYC), hors du registre | Écrit, non branché |
| `pms-sdk` | SDK TypeScript (`@empereur-rouge/pms-sdk`) | Publié |
| `oracle-pms`, `amm-pms`, `orderbook-pms`, `staking-pms`, `lending-pms`, `domains-pms` | Services prévus | Un README chacun, pas de code |

Hors de ce dossier : le dashboard **Heshima Network** (React + un backend Rust
qui relaie vers le moteur).

La règle qui sépare le moteur des services est écrite dans
`global-pms-plan.md` : **« le service propose, le DAG dispose »**. Un service
calcule et propose. Le moteur garde les fonds et vérifie lui-même les
conditions. Pour chaque donnée, la question est : « si un attaquant la
contrôlait, pourrait-il prendre des fonds ? ». Si oui, elle va dans le moteur.

Le jeu en est l'exemple : le moteur ne connaît aucune règle de jeu.
`edenite-pms` calcule les gains et les envoie par lots signés ; le moteur les
accepte seulement sous un budget fixé par jour (§9.6).

---

## 3. Le registre : blocs, DAG, UTXO, actifs

### 3.1 Le bloc

Un **bloc** contient : la liste de ses parents, un contenu (le *payload*), un
nonce, la clé publique du signataire et sa signature.

- L'**identifiant** du bloc est un SHA-256 de son contenu canonique. Le moteur
  le recalcule à la réception : un identifiant qui ne correspond pas est
  refusé.
- Le payload est soit **en clair**, soit **chiffré**. Dans les deux cas le bloc
  porte un engagement (`commitment`, le SHA-256 du texte clair), ce qui permet
  de calculer l'identifiant sans déchiffrer.

### 3.2 DAG, mais en pratique une chaîne

DAG veut dire « graphe orienté sans cycle » : un bloc peut avoir plusieurs
parents. Le code le permet. Mais en production le mode **single writer** impose
**exactement un parent** par bloc. Le registre est donc, de fait, **une chaîne
linéaire** signée par une seule clé. Le mot « DAG » désigne surtout la
structure de données.

### 3.3 Les types de blocs

Tout changement d'état est un bloc. C'est la règle de base du projet : jamais
d'écriture directe en base. L'enum `PlainPayload` compte aujourd'hui une
quarantaine de variantes. Par famille :

| Famille | Payloads | Sert à |
|---|---|---|
| Base | `Genesis`, `Mint`, `TxUtxo`, `TokenBurn`, `Milestone`, `ChainDay` | Créer, transférer, détruire ; marquer le jour du registre |
| Actifs | `TokenCreate`, `SftClassCreate`, `Nft`, `CustodialMint`, `RoyaltyUpdate`, `AssetTransferPolicySet` | Tokens, classes semi-fongibles, NFT |
| Marché | `MarketSettle` | Vente atomique avec royalty |
| Gaz | `SponsorPolicyUpdate`, `SponsorAllowlistUpdate`, `SponsorDeposit`, `SponsorSettle`, `SponsorWithdraw` | L'émetteur d'un token paie les frais de ses utilisateurs |
| Gouvernance | `ConfigUpdate`, `GovernanceProposal`, `GovernanceEnact`, `GovernanceCancel`, `AcceptorUpdate` | Changer les règles, avec préavis |
| Conformité | `Freeze`, `Unfreeze`, `Seize`, `Reverse` | Geler, saisir, annuler |
| Multi-ledger | `BridgeLock`, `BridgeMint`, `LedgerOwnershipTransfer` | Passer d'un ledger à l'autre |
| Clés | `CoordinatorKeyRotate` | Changer la clé de l'opérateur |
| Preuves | `ReserveSnapshot` | Photographier l'état et le passif |
| Jeu | `GameSettle` | Payer les gains d'un service de jeu |
| Récompenses | `Reward`, `EncryptedReward`, `HolderRewardPolicySet` | Distribution de frais ; récompenses aux détenteurs (en cours, §12) |
| Contrats | `ContractRegister`, `ContractUpdate` | Règles déclaratives |

Détail : [[block-payloads]] (la fiche date ; le code `crates/pms-types-payload/src/payload.rs` fait foi).

### 3.4 Les UTXO

Un solde n'est pas un nombre dans une case. C'est la somme de **sorties non
dépensées** (UTXO). Une transaction consomme des UTXO existants et en crée de
nouveaux. Une sortie porte : une adresse, un montant, un actif, et en option
une date de déblocage ou une condition de dépense.

Le moteur garde les UTXO en mémoire dans 256 compartiments indépendants, avec
RocksDB comme source de vérité. Détail : [[utxo-system]].

### 3.5 Trois sortes d'actifs

| Sorte | Description | Exemple |
|---|---|---|
| **Fongible** | Le PMS natif (8 décimales) et les tokens créés par `TokenCreate`, avec émetteur, plafond de supply et autorité de mint | PMS, EDN |
| **Semi-fongible (SFT)** | Une classe `collection:classe`, fongible à l'intérieur de la classe, avec des métadonnées publiques | 500 épées identiques, 1 000 billets |
| **NFT** | Un objet unique, aux métadonnées chiffrées | Un cube Edenite |

Les tokens et les SFT vivent dans les UTXO, donc ils héritent de toutes les
règles des UTXO. Les NFT ont leur propre registre de propriété. Fiches :
[[token-system]], [[semi-fungibles]], [[nft-system]].

### 3.6 Plusieurs ledgers dans un moteur

Un moteur fait tourner plusieurs registres isolés (`main`, `eden`, …). Chacun a
sa chaîne, ses UTXO, sa config et son propriétaire. Ils partagent la même base
RocksDB, séparés par préfixe. Un **bridge interne** déplace des fonds d'un
ledger à l'autre : destruction d'un côté (`BridgeLock`), création de l'autre
(`BridgeMint`), avec protection contre le rejeu. Fiches : [[multi-ledger]],
[[bridge]].

---

## 4. La cryptographie

Aucune crypto « maison » : tout repose sur des bibliothèques Rust connues.

| Besoin | Algorithme | Bibliothèque |
|---|---|---|
| Signer blocs et transactions | ECDSA sur secp256k1 (la courbe de Bitcoin), hash SHA-256 | `k256` |
| Chiffrer un payload | X25519 (échange de clé) + AES-256-GCM | `x25519-dalek`, `aes-gcm` |
| Dériver des clés | HKDF-SHA256 | `hkdf` |
| Phrase de récupération | BIP-39, 24 mots | `bip39` |
| Wallets hiérarchiques | BIP-32 / BIP-44 | `bip32` |
| Encoder une adresse | Bech32m | `bech32` |
| Sceller la clé de l'opérateur | Argon2id + AES-256-GCM | — |
| Clé dans un HSM | PKCS#11 (option) | `cryptoki` |

### 4.1 Un wallet, deux clés

```
24 mots (BIP-39)
   └─ clé privée secp256k1 ──► signe
        └─ HKDF("pms/x25519-sk/v1") ─► clé privée X25519 ──► déchiffre
```

Une clé signe, l'autre chiffre. Les deux viennent du même secret.

### 4.2 L'adresse

`adresse = bech32m(préfixe, SHA-256(clé publique ECDSA)[0..20] ‖ clé publique X25519)`

L'adresse contient donc la clé de chiffrement du destinataire : on peut lui
envoyer un contenu chiffré sans échange préalable. Le préfixe par défaut est
`8e`.

**Piège historique.** Une même clé a deux écritures : la forme bech32m, et la
clé publique en hexadécimal (ce que produit le SDK). Des fonds envoyés à l'une
étaient invisibles depuis l'autre. Depuis, le moteur raisonne par **identité**
(les deux formes désignent le même titulaire), y compris pour le gel. Fiche :
[[address-forms-canonical]].

### 4.3 Signature d'une transaction

Le propriétaire signe un message canonique qui contient les entrées, les
sorties, le frais **et l'identifiant du réseau**. Une transaction signée pour
le testnet ne passe donc pas sur le mainnet. Le moteur refuse les signatures
« high-S » (la jumelle malléable d'une signature ECDSA).

### 4.4 Chiffrement d'un payload

1. Une clé aléatoire (DEK) chiffre le contenu en AES-256-GCM.
2. Une clé X25519 éphémère est tirée pour ce message.
3. Pour chaque destinataire, la DEK est emballée avec une clé dérivée de
   l'échange X25519.
4. Le bloc porte `commitment = SHA-256(texte clair)`, vérifié au déchiffrement.

En production, les transactions des utilisateurs (`/wallet/tx/send`) sont
chiffrées : seuls les participants et le Coordinator les lisent. Fiche :
[[wallet-encryption]].

### 4.5 Conditions de dépense

Une sortie peut exiger autre chose qu'une simple signature :

- **`MultiSig{m, clés}`** : m signatures parmi n ;
- **`HashLock`** : révéler la préimage d'un hash ;
- **`locked_until`** : indépensable avant une date.

Ce sont les briques des séquestres, du vesting et des blocages. Fiche :
[[protocol-primitives]].

### 4.6 La clé de l'opérateur

Sur le mainnet, la clé du Coordinator n'existe sur le serveur que **scellée**
(Argon2id + AES-256-GCM), avec une passphrase lue dans un fichier. Le moteur
refuse de démarrer sur une clé en clair. Option : la clé dans un HSM. Runbook :
[[runbooks/key-custody]].

---

## 5. Le consensus

### 5.1 Un seul signataire

Il n'y a pas d'algorithme de consensus entre nœuds. La règle est : **un bloc
est valide s'il est signé par la clé du Coordinator et s'il respecte toutes les
règles.** Si la liste des signataires autorisés est vide, tout est refusé
(sauf en mode développement).

Un champ de preuve de travail (nonce) existe, mais la difficulté est à zéro en
testnet comme en mainnet. Il ne joue aucun rôle.

### 5.2 Ce que le moteur vérifie

« Au consensus » veut dire : dans `persist_block`, le point de passage unique
de tout bloc, quelle que soit sa source (API, bloc brut envoyé à
`/submit/block`, bloc reçu d'un autre nœud). Une règle placée là ne peut pas
être contournée en évitant l'API.

Dans l'ordre, du moins coûteux au plus coûteux :

1. bon réseau, bonne version de protocole ;
2. signature du bloc valide, signataire autorisé ;
3. identifiant du bloc recalculé ;
4. droit du signataire pour ce type de payload ;
5. taille, parents (un seul, existant) ;
6. pour une transaction : une signature par entrée, **la clé qui signe est bien
   celle du propriétaire de l'UTXO**, l'UTXO existe et n'est pas déjà dépensé ;
7. **conservation** : aucune valeur créée. Pour un token, entrées = sorties.
   Pour le PMS natif, sorties ≤ entrées, et l'écart est le frais ;
8. bornes : 64 entrées et 64 sorties au plus, montants ≤ 10^18, sorties vers
   une adresse qu'une clé peut dépenser ;
9. gel, limites de transfert, profil de lancement, budget d'émission.

Ces règles sont couvertes par des tests qui **échouent quand on retire la
garde** (`scripts/prove-guards-red.sh`). Fiche : [[validation-consensus]] ;
audit : `docs/SECURITY_B7.md`.

**Limite assumée.** Une transaction chiffrée n'est vérifiée que par le
Coordinator, sur le texte clair, avant chiffrement. Un nœud suiveur ne voit que
le chiffré : il fait confiance au Coordinator pour ces blocs.

### 5.3 Finalité

Avec un seul signataire, il n'y a pas de fourche à départager. Deux mécanismes
marquent tout de même un bloc comme définitif : les **milestones** (le
Coordinator approuve un ensemble de blocs) et la **profondeur k** (un bloc
suivi de k descendants). Fiche : [[milestones-finality]].

« Définitif » ne veut pas dire « irréversible par l'opérateur » : il peut
toujours écrire un `Reverse`, qui annule l'effet d'un bloc sans l'effacer.

### 5.4 Les autres nœuds

D'autres nœuds peuvent suivre le registre par un protocole pair-à-pair (lignes
JSON sur TCP/TLS, annonce puis demande des blocs). Ils **rejouent et
vérifient** ; ils ne produisent rien. Sous `closed_loop`, un pair doit figurer
dans une liste de clés autorisées et prouver qu'il détient sa clé. Liste vide =
aucun pair. Fiche : [[p2p-network]].

Leur utilité : un suiveur honnête refuse un bloc qui viole les règles, même
signé par le Coordinator. C'est ce qui donne du poids aux règles « au
consensus ».

---

## 6. Le modèle de confiance

La fiche [[trust-model]] est la déclaration qui fait foi. En voici l'essentiel.

### 6.1 La garde des clés (custody)

C'est le point le plus important à garder en tête. Les routes d'écriture se
rangent en trois familles :

| Famille | Ce qui se passe | Exemples |
|---|---|---|
| 1 — custodiale | La clé privée de l'utilisateur est **envoyée au serveur**, qui signe pour lui | `send-simple`, burn de token ou de NFT, `market/settle`, création de wallet |
| 2 — duale | Au choix : envoyer la clé, ou envoyer une signature faite chez soi | politique de sponsor, mint SFT/token |
| 3 — non custodiale | Le serveur renvoie un message à signer ; la clé ne quitte jamais le client | routes `*/prepare`, `/v1/tx/prepare` + `/wallet/tx/send` |

Sur la famille 1, l'opérateur a techniquement accès aux fonds de l'adresse,
sans limite de montant ni de durée. Le SDK utilise cette voie par défaut.

### 6.2 Ce que l'opérateur peut faire

- créer de la monnaie (borné par le budget sous `closed_loop`, §7.3) ;
- **geler** une adresse, **saisir** des fonds, **annuler** une transaction ;
- changer les frais et les règles, par la gouvernance (§6.4) ;
- refuser d'inclure une transaction, ou arrêter le service.

### 6.3 Ce qu'il ne peut pas faire

- signer à la place d'un utilisateur **dont il n'a pas la clé** ;
- lire un contenu chiffré dont il n'est pas destinataire ;
- réécrire ou effacer l'historique sans que cela se voie.

### 6.4 La gouvernance à préavis

Un paramètre gouverné ne change pas d'un coup. Le cycle est :
**proposition → délai → application**, chaque étape étant un bloc.

- Trois paliers de délai : **7 jours** (Operator), **15 jours** (Policy),
  **45 jours** (Constitution).
- **Asymétrie** : resserrer une règle est immédiat ; la desserrer attend le
  délai complet.
- Le délai est vérifié au consensus : le moteur refuse une application
  prématurée, même signée par le Coordinator.
- Les propositions en attente sont publiques (`GET /v1/governance/pending`).

Fiche : [[gouvernance-timelock]].

### 6.5 L'autorité froide

La clé du Coordinator vit sur le serveur (clé « chaude »). Pour qu'un vol de
cette clé ne suffise pas, un ledger peut installer un **ensemble
d'approbateurs** : m signatures parmi n clés tenues par des personnes, hors du
serveur.

Une fois installé, le consensus exige ces approbations pour : saisir, annuler,
changer la clé du Coordinator, transférer un ledger, livrer un mint de bridge,
desserrer la gouvernance, ajouter des accepteurs.

La clé chaude ne garde que le frein d'urgence : geler, resserrer, couper le
mint. **Une clé volée peut gêner, pas prendre.** Si la clé chaude est perdue,
les approbateurs la remplacent. Installer cet ensemble est le premier acte du
lancement mainnet. Fiche : [[cold-authority]].

### 6.6 La preuve de passif

Sous `closed_loop`, le registre n'est pas public. Pour qu'un détenteur puisse
tout de même vérifier qu'il est compté :

- chaque `ReserveSnapshot` porte, par actif, la racine d'un **arbre de Merkle à
  somme** signée par l'opérateur ;
- chaque solde est coupé en 2 à 4 parts aléatoires, pour qu'une preuve ne
  révèle le solde de personne d'autre ;
- le consensus vérifie que le total de l'arbre égale la supply de l'actif ;
- le public ne voit qu'une empreinte ; le détenteur obtient sa preuve et la
  vérifie hors ligne avec l'outil `pms-liabilities-verify`.

Fiche : [[liabilities-proof]].

---

## 7. La monnaie et son économie

### 7.1 Les frais

- Le frais d'un transfert de PMS est de **3 %** par défaut (`fee_rate_bps =
  300`) plus un fixe minuscule. Un barème par paliers peut le remplacer.
- Dans la transaction, le frais est l'écart entre entrées et sorties : il est
  **détruit**.
- Un distributeur recrée ensuite périodiquement ces frais vers le Coordinator
  et la trésorerie (65 % / 35 % par défaut), sans jamais recréer plus que ce
  qui a été détruit. Une part réglable (`burn_rate_bps`) peut rester détruite
  pour de bon.
- Options, toutes éteintes par défaut : frais qui montent avec la charge, frais
  au kilo-octet stocké, multiplicateur sur le bridge.

Fiches : [[economics]], [[fee-distribution]].

### 7.2 Le gaz des tokens, payé par l'émetteur

Le frais est libellé en PMS. Un joueur qui n'a que des EDN ne pourrait donc
rien transférer. Solution : **l'émetteur du token paie**. Il déclare un taux
(« une unité de mon token vaut X PMS »), dans un couloir gouverné, et alimente
une réserve en PMS. Réserve vide = transferts refusés, jamais offerts. Fiche :
[[gas-sponsorship]].

### 7.3 L'émission de PMS

Toutes les voies qui créent du PMS natif puisent dans **un seul budget par
période** :

`budget = supply × taux (borné entre plancher et plafond) × fraction d'année`

- Valeurs par défaut : cible 3 % par an, plafond dur 10 %.
- Relever le couloir demande 45 jours de préavis.
- Sous `closed_loop`, la règle est vérifiée **au consensus** : la supply ne
  peut pas dépasser la supply à l'entrée dans le profil plus les émissions
  budgétées depuis. Le faucet et l'entrée d'argent réel sont refusés.
- Un interrupteur d'arrêt (`mint_enabled`) coupe tout mint immédiatement.

Fiche : [[budget-emission]].

### 7.4 Outils monétaires par actif

- **Plafond de supply** et **autorité de mint**, vérifiés au consensus ;
- **mint collatéralisé** : un actif ne se crée que si une réserve bloquée le
  couvre ;
- **demurrage** : décote par jour de détention, au choix de l'émetteur ;
- **politique de transfert `AcceptorsOnly`** : gravée dans l'actif, sans retour
  possible (§8.2).

---

## 8. Les garde-fous de lancement

Deux mécanismes distincts, qui se cumulent. Ils se ressemblent par le nom, pas
par l'effet.

### 8.1 Le profil `closed_loop` — actif au lancement

**La monnaie circule entre wallets, mais rien ne la relie à l'extérieur.**

| Refusé par le moteur | Comment |
|---|---|
| Créer du PMS contre un paiement réel | Interrupteur `fiat_onramp` interdit |
| Reverser un solde en argent réel, ou vers une autre chaîne | Aucun code ne le fait ; le bridge ne vise qu'un ledger du même moteur |
| Un prix de marché entre deux monnaies | La marketplace ne vend que des **objets** (SFT, NFT), pas de token fongible contre PMS |
| Pools de prix automatiques | `market_pools` interdit (non construit) |
| Rémunérer la détention | `holder_rewards` interdit |
| Votes qui lient l'opérateur ou pesés par les avoirs | `binding_votes`, `weighted_votes` interdits (non construits) |

Ce qui reste permis : détenir, envoyer, vendre des objets contre du PMS avec
royalty, passer d'un ledger à l'autre, et les **gains de jeu** (interrupteur
`game_settlement`, après 15 jours de préavis).

Ce qui le maintient en place :

- le profil est écrit dans le registre, pas dans un fichier ;
- en sortir demande **45 jours** de préavis public ;
- au démarrage, le moteur compare son fichier de config au registre et
  **refuse de démarrer** s'ils diffèrent ;
- la liste des interrupteurs interdits est une constante du code.

Sous ce profil, les données ne sont pas publiques : blocs bruts pour
l'opérateur et les auditeurs munis d'une clé `ledger_read` ; chacun lit son
propre compte en signant sa demande.

Page publique : `docs/CLOSED_LOOP.md`. Fiche : [[launch-profile]].

### 8.2 Le mode restreint — éteint au lancement

Plus strict, pour un autre besoin : **les porteurs ne peuvent payer que des
accepteurs inscrits**, pas se payer entre eux. Il ferme aussi toutes les routes
custodiales et le bridge. L'activer est immédiat, le lever demande 45 jours.

Variante sans retour : la politique `AcceptorsOnly` gravée dans un actif. Aucun
chemin du protocole ne la retire. Fiche : [[restricted-mode]].

### 8.3 Les limites de transfert

Trois limites facultatives, vérifiées au consensus, **par adresse** (pas par
personne) : montant maximum par transfert, nombre de transferts par jour, délai
avant qu'une adresse neuve puisse envoyer. Le « jour » est celui du registre
(blocs `ChainDay`), pas l'horloge du serveur. Valeurs prévues pour le mainnet :
10 000 PMS par transfert, 100 transferts par jour, 1 jour de délai. Fiche :
[[transfer-limits]].

---

## 9. Les fonctionnalités

### 9.1 Wallets et intégration

- création et restauration de wallets, envoi en un appel ([[wallet-factory]]) ;
- N adresses de dépôt depuis une seule graine ([[hd-wallet-bip32]]) ;
- lecture pour un SaaS de paiement : état, estimation de frais, recherche de
  transaction, parcours de blocs ([[payment-rail-integration]]) ;
- notifications : flux temps réel et webhooks signés ([[webhook-delivery]],
  [[streaming-api]]) ;
- historique lisible par adresse ([[activity-system]]) ;
- clés API à périmètres ([[api-key-authentication]]).

### 9.2 Marketplace et royalties

Une vente déplace l'objet et le paiement **dans un seul bloc**. La royalty du
créateur est prélevée au consensus : impossible de la sous-payer. Fiche :
[[marketplace-royalty]].

### 9.3 Création par les créateurs

Un créateur crée et émet ses tokens ou classes avec **sa propre clé**, sans le
jeton d'administration du moteur. Plusieurs opérateurs peuvent ainsi partager
un moteur sans se donner les pleins pouvoirs. Fiche :
[[custodial-provisioning]].

### 9.4 Conformité

Gel, dégel, saisie, annulation : chacun est un bloc signé avec un motif. Le gel
vise le titulaire sous toutes ses formes d'adresse, y compris à travers un
MultiSig dont il est membre. Fiche : [[compliance]].

### 9.5 Contrats déclaratifs

Pas de code arbitraire. Un contrat est une règle « quand X, faire Y » parmi une
liste fermée : frais de transfert sur un token, conversion d'un token détruit
en PMS à taux fixe. Fiche : [[smart-contracts]].

### 9.6 Gains de jeu

Un service de jeu enregistré envoie des lots de paiements signés. Le moteur
crée les unités, mais sous un **budget par jour et par actif**, avec un plafond
par joueur et par paiement, et un seul règlement par lot. Fiche :
[[game-settlement]] ; conception : `docs/GAME_SETTLEMENT.md`.

**Le jeu Edenite** : le service émet des cubes NFT ; le joueur les détruit avec
sa clé ; le service calcule `EDN = poids × taille × densité / 13 700` et règle
par lots. La rareté des cubes est seulement visuelle.

---

## 10. Les services autour du moteur

| Service | Ce qu'il calcule | Ce que le moteur garde | Rang prévu |
|---|---|---|---|
| identity | Nom, email, KYC (effaçables, RGPD) | Clés, seuils, statut du compte | 1 |
| oracle | Collecte des prix | Attestation de prix signée et datée (**nouveau payload à créer**) | 2 |
| staking | Calcul des récompenses | Fonds bloqués par `locked_until`, versements | 4 |
| amm | Courbe de prix, routage | Le pool, chaque échange | 5 |
| orderbook | Appariement des ordres | Fonds des ordres en séquestre, règlement | 6 |
| lending | Risque, intérêts | Collatéral, liquidation liée à un prix d'oracle | 7 |
| domains | Recherche, affichage | Registre nom → adresse (**à créer**) | 8 |

Attention : AMM, staking rémunéré et marché de tokens sont **interdits sous
`closed_loop`**. Ces services ne peuvent servir qu'un réseau ou un ledger en
profil `open`. Source : `global-pms-plan.md`.

---

## 11. Exploitation

### 11.1 Architecture

```
Client / SDK ─► Caddy (TLS) ─► Gateway (limitation de débit) ─► Engine ─► RocksDB
                                                    Prometheus ─► métriques, alertes
```

Seul le gateway est exposé. Le moteur n'écoute pas sur Internet. Fiches :
[[server-engine]], [[gateway]], [[storage-rocksdb]], [[deployment-operations]].

### 11.2 Performance mesurée

Sur la machine de développement (pas sur le VPS), le 2026-12-22 :

| Mesure | Résultat |
|---|---|
| Moteur seul | ≈ 25 000 tx/s |
| Chemin HTTP complet | ≈ 14 500 tx/s |
| 4 000 tx/s soutenus | tenus sur tous les chemins |

Le vrai plafond d'un débit soutenu est **le disque** : environ 4,1 Ko par
transfert, jamais élagué. À 4 000 tx/s, cela fait 1,4 To par jour. Rapport :
`docs/PERF_B6.md`.

### 11.3 Sécurités de fonctionnement

- **Mode lecture seule automatique** : si la mémoire, le disque ou RocksDB
  saturent, les écritures renvoient 503 et les lectures continuent.
- Points de sauvegarde RocksDB toutes les heures, les 3 derniers gardés.
- Codes d'erreur numériques stables, avec des messages publics volontairement
  vagues sur les chemins sensibles ([[api/error-codes]]).

### 11.4 Faiblesses connues

- **Un seul serveur.** Pas de bascule automatique.
- **Sauvegardes sur le même disque** que la base ; aucune copie hors du serveur
  n'est automatisée. Perdre le serveur, c'est perdre le registre (sauf suiveur
  à jour).
- **Perte de la clé du Coordinator sans autorité froide installée** : le réseau
  s'arrête pour de bon.
- **Le disque** se remplit sans élagage.

---

## 12. Où en est le projet

État au 2026-12-23. Les dates de déploiement viennent de mes notes de session
et sont à confirmer sur le serveur.

| Version | Contenu | État |
|---|---|---|
| 0.33.0 | Gaz payé par l'émetteur | Fusionnée |
| 0.34.0 | Mode restreint | Fusionnée |
| 0.35.0 | Profil `closed_loop` (phases A0→A8) | Fusionnée |
| 0.36.0 | Gains de jeu hors du moteur, service `edenite-pms` (B1) | **Déployée sur le testnet** |
| 0.37.0 | Garde des clés, HSM, autorité froide (B4) | Fusionnée, non déployée |
| 0.38.0 | Audit de sécurité (B7) | Fusionnée, non déployée |
| 0.39.0 | Preuve de passif (B5), performance (B6) | Fusionnée, non déployée |
| 0.40.0 | Fin de l'audit (B7h), récompenses aux détenteurs (B3) | **En cours**, branche `feature/holder-rewards-b3` |

**B3, en cours.** Un détenteur bloque des avoirs et reçoit une récompense par
période, calculée au consensus, à un taux gouverné par l'émetteur de l'actif.
Livré éteint : interdit sous `closed_loop`. Conception :
`docs/HOLDER_REWARDS_B3.md`.

**Mainnet.** Config et scripts sont prêts ; aucun serveur n'est provisionné.
La liste de contrôle est dans `CLAUDE.md` (« Checklist pre-launch »).

**Ce qui reste ouvert, par importance :**

1. Retirer pour de bon les clés privées des requêtes (la famille 1 n'est
   fermée qu'en mode restreint).
2. Copie automatique des sauvegardes hors du serveur.
3. Un second serveur, au moins en lecture.
4. Élagage ou archivage du disque.
5. Installer l'autorité froide avant tout lancement mainnet.
6. Les services `oracle`, `staking`, `amm`, `orderbook`, `lending`, `domains` :
   rien n'est écrit.

Les cinq numéros de version (logiciel, protocole DAG, schéma de base, P2P,
API) sont tenus dans [[MOC]].

---

## 13. Glossaire

| Terme | Sens |
|---|---|
| **Coordinator** | L'opérateur ; la clé qui signe tous les blocs |
| **DAG** | Le registre de blocs chaînés. En pratique, une chaîne |
| **Single writer** | Un seul signataire de blocs |
| **UTXO** | Sortie non dépensée ; un solde est une somme d'UTXO |
| **Payload** | Le contenu d'un bloc |
| **Ledger** | Un registre isolé dans le moteur (`main`, `eden`) |
| **Mint / burn** | Créer / détruire des unités |
| **Au consensus** | Vérifié dans `persist_block`, donc pour tout bloc, de toute source |
| **Custodial** | Le serveur détient ou reçoit la clé de l'utilisateur |
| **Timelock** | Délai imposé avant qu'un changement ou une dépense soit possible |
| **Palier** | Niveau de préavis d'un paramètre : 7, 15 ou 45 jours |
| **Clé chaude / autorité froide** | Clé sur le serveur / approbateurs hors ligne |
| **`closed_loop`** | Profil où la monnaie ne sort pas du réseau |
| **Mode restreint** | Paiements limités aux accepteurs inscrits |
| **Accepteur** | Adresse inscrite autorisée à recevoir un paiement en mode restreint |
| **`ChainDay`** | Bloc qui inscrit le jour courant dans le registre |
| **SFT** | Actif semi-fongible : fongible dans sa classe |
| **Gaz** | Le frais de protocole, en PMS |
| **bps** | Point de base : 1 bps = 0,01 % |
| **Demurrage** | Décote d'un actif avec le temps de détention |
| **Preuve de passif** | Preuve que la somme des soldes égale la supply publiée |
| **EDN** | Le token du jeu Edenite, sur le ledger `eden` |

---

## 14. Pour aller plus loin

| Question | Lire |
|---|---|
| À qui fait-on confiance, pour quoi ? | [[trust-model]] |
| Que vérifie le moteur ? | [[validation-consensus]], `docs/SECURITY_B7.md` |
| Que permet le lancement ? | `docs/CLOSED_LOOP.md`, [[launch-profile]] |
| Comment les règles changent-elles ? | [[gouvernance-timelock]], [[cold-authority]] |
| Comment la monnaie est-elle créée ? | [[budget-emission]], [[fee-distribution]] |
| Comment garder les clés ? | [[runbooks/key-custody]], `docs/KEY_CUSTODY.md` |
| Toutes les fiches | [[MOC]] |
| L'historique complet | `CHANGELOG.md` |
