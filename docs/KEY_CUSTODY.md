# Garde des clés (B4) — note de conception

> Statut : conception validée par le propriétaire le 2026-12-20. Choix :
> **clé chaude + autorité froide**, passphrase lue dans un **fichier secret**
> (redémarrage automatique possible), **B4 complet** (refactor du signataire,
> backend PKCS#11, approbations M-of-N au consensus, exercice de restauration).
> Implémentation sur `feature/key-custody`, version cible **0.37.0**.
> Avancement : B4a (cette note), B4b (clé scellée, refus du clair, exercice de
> restauration), B4c (signataire abstrait, secrets du nœud séparés), B4d
> (signataire PKCS#11, testé contre SoftHSM2 dans Docker), B4e (autorité
> froide au consensus, cérémonie d'approbation en HTTP et en CLI) et B4f (revue
> de sécurité, deux contournements refermés : §6, §5.4) faits le 2026-12-20.

## 1. Objectif

Aujourd'hui **une seule clé secp256k1 fait tout** : elle signe chaque bloc, elle
est l'unique autorité de chaque payload privilégié, elle déchiffre (X25519) et
elle est la racine HKDF des adresses de frais. Quiconque la lit en clair détient
le réseau : il peut saisir, renverser, transférer un ledger, faire tourner la clé
vers lui-même et verrouiller l'opérateur dehors.

B4 vise trois choses, dans cet ordre :

1. **Ne plus avoir de copie en clair** de la clé sur le VPS ni dans les
   sauvegardes, sans perdre le redémarrage automatique.
2. **Borner ce que la clé chaude peut faire seule** : tout acte privilégié
   déclenché par un humain exige une **autorité froide M-of-N**, vérifiée **au
   consensus** (donc par tout suiveur et tout auditeur, pas seulement par le
   moteur qui forge).
3. **Rendre la clé chaude remplaçable par l'autorité froide** si elle fuit, et
   prouver qu'on sait restaurer l'état (exercice de restauration testé).

## 2. Constat (état au 0.36.1)

### 2.1 Une clé, tous les rôles

| Rôle | Où | Remarque |
|---|---|---|
| Signature de **tous** les blocs | `tx_helpers/block_ops.rs` `forge_and_sign_block` (≈ 20 appelants), appels `.sign()` directs (`token.rs`, `nft.rs`, `fee_distribution/distribute.rs`, `pms-bridge/src/engine.rs`) | single-writer : `persist.rs` `single_writer_gate` exige un signataire de `accepted_signer_keys` |
| Autorité des payloads privilégiés | `validations/authority.rs` `require_coordinator` | compare au **seul** `policy.coordinator_public_key` |
| Signature des unlocks | `api_fn/consolidation.rs` (nœud + shards) | |
| Authentification P2P | `server/peer.rs` `send_hello_auth` | |
| Déchiffrement X25519 | `nft.rs` `decrypt_nft_metadata_from_dag`, `blocks.rs` `extract_tx_fee` | `x25519_sk = HKDF(priv secp, "pms/x25519-sk/v1")` (`pms-wallet/src/wallet.rs`) |
| Racine des 2..256 adresses de frais | `pms-wallet/src/shard_derivation.rs`, appelé par `api/serve.rs` | `shard[i] = HKDF(salt, priv secp, "pms/coord-shard/v1/"‖i)` |

Le trait `SignerBackend` (`pms-wallet/src/types.rs`) expose
`encoded_private_key()` et `from_seed()` ; `Wallet.private_key_b64` est public.
Il n'existe aucun signataire qui ne détienne pas la clé brute.

### 2.2 Copies en clair

| Copie | Où | Pourquoi c'est un problème |
|---|---|---|
| `coordinator.key` | VPS `etc/pms/` (`deploy-mainnet.sh` `gen-coordinator`) | clé brute hex |
| `node.key` | VPS, `cp coordinator.key node.key` | 2ᵉ copie, celle que le moteur charge (`config.mainnet.toml` `node_identity_key_path`) |
| `coordinator.json` | VPS | contient `private_key_b64` **et la mnémonique** |
| `treasury-keys/treasury-N.json` | VPS (`treasury-generate`) | clés privées de trésorerie ; le moteur n'en lit que les adresses |
| Sauvegarde locale `pms-mainnet-*.json` | poste de l'opérateur | rapatrie tout ce qui précède en clair |
| `api_fn/supply.rs` | runtime | `Wallet::load_from_file(admin_wallet_file)` **à chaque requête** supply, pour n'en lire que l'adresse |

L'enveloppe chiffrée existe (v0.7.4 : Argon2id m=19 MiB/t=2/p=1 + AES-256-GCM,
AAD `pms/coordinator-key/v1`, `pms-wallet/src/key_encryption.rs`) et
`bin/src/main.rs` la charge si `node_identity_key_encrypted_path` existe, avec
la passphrase dans `PMS_COORDINATOR_KEY_PASSPHRASE`. Mais : rien n'oblige à
l'utiliser, le moteur retombe **silencieusement** sur `node.key` en clair, et une
variable d'environnement se lit dans `docker inspect` et `/proc/<pid>/environ`.

### 2.3 Autorité et rotation

- `CoordinatorKeyRotate` doit être signé par la clé **courante** : une clé
  volée peut tourner vers une clé de l'attaquant ; une clé **perdue** ne peut
  plus tourner du tout.
- `AppState::is_coordinator` et la vérification de signature de la trésorerie
  (`serve.rs`) lisent la clé **statique** du TOML, pas la clé tournée [inféré].
- M-of-N n'existe que pour les conditions de dépense UTXO
  (`conditions.rs` `check_input_spend_condition`, `Unlock.cosigners`).
  `verify_detached_signature` (`validations/signature.rs`) est réutilisable.

### 2.4 Ce qui borne déjà la clé chaude

- **Mint natif** : au consensus, sous `closed_loop`, voie obligatoire, budget de
  la période et plafond de supply (`persist.rs`, vérification 4,
  `check_native_mint`). `Reward` / `EncryptedReward` / `Milestone` distributeur
  sont refusés sous `closed_loop`. Une clé volée mint au plus le budget courant.
- **Config brute** : un `ConfigUpdate` sans annonce n'est admis que s'il
  **resserre** (`persist.rs` 1.z). Tout desserrage passe par proposition +
  timelock du palier.
- **Gouvernance** : palier minimum par paramètre, direction calculée par le
  protocole, `enact_after == announced_at + durée`. Mais le commentaire de
  `persist.rs` le dit : « la garantie *pas de back-dating* repose sur la
  transparence » — le Coordinator choisit `announced_at`.

## 3. Pourquoi pas « la clé dans un HSM » tout court

Faits fournisseurs (vérifiés le 2026-12-20) :

| Option | secp256k1 | Débit | Coût | Source |
|---|---|---|---|---|
| YubiHSM 2 | oui (`eck256`, **désactivé en mode FIPS**) ; PKCS#11 2.40/3.0, `CKM_ECDSA` mappé sur l'OID secp256k1 dans `yubihsm-shell` | ECDSA-P256 ≈ **73 ms** à vide (≈ 13–14 sig/s, lien USB Full Speed) ; aucun chiffre k256 publié | matériel USB | data sheet Yubico ; `pkcs11/util_pkcs11.c` |
| AWS KMS | oui (`ECC_SECG_P256K1`, `ECDSA_SHA_256`) | quota **1 000 req/s** par défaut (partagé Sign+Verify ECC du compte/région, ajustable) ; latence non publiée | **0,15 $ / 10 000** signatures + 1 $/clé/mois | docs AWS KMS (key spec, quotas, pricing) |
| GCP Cloud KMS | oui (`EC_SIGN_SECP256K1_SHA256`), niveau **HSM uniquement** | — | — | docs Cloud KMS algorithms |
| SoftHSM v2 | **confirmé** (Debian trixie, 2.6.1) : génération de paires secp256k1, `CKM_ECDSA` sur condensat → `r‖s` 64 octets ; `CKM_ECDSA_SHA256` **non offert** | **682 sig/s** mesurés (une session, conteneur arm64) | gratuit (Debian `softhsm2` 2.6.1) | `scripts/test-pkcs11.sh` |

Conséquences :

- **Par bloc, c'est infaisable à notre débit.** La cible est plusieurs milliers
  de blocs/s ; un YubiHSM fait ~14 sig/s. KMS plafonne à 1 000 req/s et coûterait
  à 4 000 tx/s environ 0,06 $/s, soit **≈ 5 000 $/jour**, avec un aller-retour
  réseau par bloc dans le chemin critique.
- **Sur un VPS IONOS, pas de port USB** : un YubiHSM ne s'y branche pas.
- Un HSM **réseau** à fort débit (type CloudHSM/Luna) parle PKCS#11 : c'est la
  seule voie matérielle crédible pour la clé chaude, et c'est pourquoi le
  backend PKCS#11 est générique (§7) — mais nous n'en avons aucun chiffre
  secp256k1 confirmé.

D'où la séparation : la clé chaude reste logicielle (chiffrée au repos, jamais
en clair sur disque), et **ce qu'elle peut faire seule est borné par le
protocole** ; l'autorité qui compte vraiment est froide, rare, M-of-N, et peut
vivre dans un YubiHSM sur un poste hors ligne — 14 sig/s suffisent largement
pour quelques actes par mois.

## 4. Architecture : clé chaude + autorité froide

### 4.1 Les deux rôles

- **Clé chaude** (= clé Coordinator actuelle, `node_wallet`). Signe tous les
  blocs, les tâches automatiques, les unlocks, le P2P. Inchangée dans son rôle
  opérationnel : aucun impact sur le débit.
- **Autorité froide** : un **ensemble d'approbateurs** `{m, pubkeys}` par
  ledger, gouverné (§5). Chaque approbateur est une clé secp256k1 détenue par une
  personne, hors du VPS (YubiHSM, ou enveloppe chiffrée sur un poste hors
  ligne). Elle ne signe **pas** de blocs : elle signe des **approbations**
  embarquées dans le payload, que le consensus vérifie.

Tant qu'aucun ensemble n'est installé sur un ledger, le comportement est
exactement celui d'aujourd'hui (compatibilité, et ledgers de dev/test).

### 4.2 Ce qui exige l'autorité froide (une fois l'ensemble installé)

| Payload | Condition | Pourquoi |
|---|---|---|
| `GovernanceProposal` | si le protocole classe le changement **Loosen** | desserrer = augmenter un risque pour les détenteurs |
| `CoordinatorKeyRotate` | toujours | une clé volée ne doit pas pouvoir tourner vers l'attaquant |
| `LedgerOwnershipTransfer` | toujours | change qui gouverne un ledger |
| `Seize`, `Reverse` | toujours | déplacent des fonds hors du contrôle du détenteur |
| `BridgeMint` | toujours | crée de la supply hors budget (déjà interdit sous `closed_loop`) |
| `AcceptorUpdate` | si `add` non vide | inscrire un accepteur élargit la boucle ; retirer resserre |

### 4.3 Ce que la clé chaude garde seule (et ses bornes)

| Acte | Borne |
|---|---|
| Blocs de transactions, frais, consolidation | règles de validation ordinaires (signatures des détenteurs, conservation) |
| Mint natif (inflation, budget) | budget de période + plafond de supply au consensus |
| `GameSettle` | autorité = clé du service de jeu, budgets `GamePolicy` |
| `Reward`, `SponsorSettle`, `ChainDay`, `ReserveSnapshot` | tâches automatiques, refusées/bornées au consensus |
| `GovernanceProposal` **Tighten**, `ConfigUpdate` brut, `GovernanceEnact`, `GovernanceCancel` | ne peuvent que resserrer, ou exécuter/annuler une proposition déjà ancrée |
| `Freeze`, `Unfreeze`, `AcceptorUpdate` en retrait seul | ne déplacent aucun fonds |
| `TokenCreate`, `SftClassCreate` | ne créent pas de PMS natif |

**Choix délibéré** : le frein d'urgence (couper le mint, geler, resserrer une
limite) reste instantané et à la main de la clé chaude. Une clé volée peut
donc **gêner** (resserrer, geler, annuler une proposition), pas **prendre**.
Tout ce qu'elle gêne se défait par l'autorité froide.

### 4.4 Rotation de récupération

Si la clé chaude fuit ou se perd, l'autorité froide la remplace **sans elle** :
un `CoordinatorKeyRotate` signé par **`new_pk`** (et non par la clé courante)
est admis si et seulement si :

- un ensemble d'approbateurs est installé et le payload porte un quorum valide ;
- `old_pk` est la clé courante (la rotation reste chaînée) ;
- `grace_window_seconds == 0` (l'ancienne clé est révoquée au bloc même).

Le portail single-writer admet ce seul bloc signé par `new_pk` ; dès son
application `new_pk` devient la clé courante, et l'ancienne n'est plus acceptée
pour aucun bloc. Les suiveurs rejouent la même règle.

### 4.5 Limite assumée

L'autorité froide est vérifiée **par le protocole** : le moteur primaire, chaque
suiveur, et tout auditeur qui rejoue le DAG. Un attaquant qui contrôle **l'hôte**
peut remplacer le binaire du primaire et lui faire accepter n'importe quoi ;
ce qu'il ne peut pas, c'est produire un DAG qu'un suiveur honnête accepte. La
garantie est donc « tout acte privilégié non approuvé est **détectable et
rejeté** par un nœud honnête », pas « impossible sur un hôte compromis ». D'où
l'intérêt du secondaire (§10).

## 5. Format des approbations

### 5.1 Embarquées dans le payload

Les six variantes du §4.2 reçoivent un champ optionnel :

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
authorization: Option<AuthorityAuthorization>,

pub struct AuthorityAuthorization {
    /// 16 octets aléatoires hex — anti-rejeu (registre au consensus).
    pub request_id: String,
    /// Plancher d'horodatage : pour une proposition, `announced_at_ms >= not_before_ms`.
    pub not_before_ms: u64,
    pub approvals: Vec<AuthorityApproval>,
}
pub struct AuthorityApproval { pub pubkey_hex: String, pub signature_b64: String }
```

Le commitment d'un payload clair est `SHA-256(JSON(payload))`
(`pms-utils/src/block_id.rs`) : un champ `None` absent du JSON laisse **tous
les ids de blocs historiques inchangés**. Le champ est dans le payload, donc
couvert par l'id du bloc et la signature de la clé chaude.

### 5.2 Ce que signent les approbateurs

```
digest = SHA-256( "pms/authority-approval/v1" ‖ 0x00 ‖ network_id ‖ 0x00 ‖ ledger_id
                  ‖ 0x00 ‖ JSON({ kind, subject, request_id, not_before_ms }) )
```

`subject` est le contenu **décidé par les humains**, par type :

| Payload | `subject` |
|---|---|
| `GovernanceProposal` | `{ update, tier, reason }` — **pas** `announced_at_ms` / `enact_after_ms` / `proposal_id`, que le Coordinator fixe à l'annonce |
| autres | le payload entier, `authorization` retiré |

Pour une proposition, `announced_at_ms >= not_before_ms` est exigé au
consensus : le Coordinator ne peut plus antidater une proposition approuvée pour
raccourcir son timelock — il peut seulement la retarder. Le contrôle compare
deux champs du bloc, pas l'horloge : il est déterministe au rejeu et au sync
(même raison que l'absence de contrôle `announced_at ≈ now` dans `persist.rs`).

Signature : ECDSA secp256k1 SHA-256, base64 DER, vérifiée par
`verify_detached_signature`. Domaine, `network_id` et `ledger_id` empêchent le
rejeu entre réseaux, entre ledgers, et avec toute autre signature du système.

### 5.3 Vérification au consensus (persist, avant application)

1. L'ensemble du ledger est lu dans la config gouvernée courante.
2. Les approbations sont dédupliquées par clé normalisée ; seules comptent les
   clés de l'ensemble ; chaque signature doit être valide (une signature
   invalide **rejette** le bloc, elle n'est pas ignorée) ; il en faut `>= m`.
3. `request_id` ne doit pas être déjà consommé ; il est inscrit dans le même
   batch RocksDB que le bloc (clé `r ‖ request_id` du CF `transfer_limits`,
   sans nouveau CF ni changement de schéma), et un verrou RAM couvre les blocs
   en vol. Le registre est petit (quelques actes par mois) et sans expiration.
4. Pas d'expiration temporelle des approbations : comparer à l'horloge du
   validateur casserait le rejeu. Un paquet d'approbations non utilisé vaut
   **exactement l'acte approuvé** ; on le détruit s'il ne sert plus.

### 5.4 Flux opérateur

1. L'opérateur appelle la route admin habituelle de l'acte (`propose`,
   `compliance/seize`, `ledgers/{id}/transfer-ownership`, `bridge/transfer`…).
   Le moteur forge le bloc, le consensus le refuse (`cold authority: approval
   required`), et la route répond `409 {"code": 3078, "request_id": …}`. La
   route a déjà fait le travail de préparation (sélection des UTXO d'une
   saisie, chiffrement d'un transfert de ledger, lock du bridge), donc le
   sujet approuvé est exactement l'acte refusé.
2. `GET /admin/authority/requests/{id}` sert le **document** : réseau,
   ledger, `kind`, `subject`, `request_id`, `not_before_ms` (l'heure de la
   demande), les ensembles requis et le message.
3. Chaque approbateur, hors ligne : `tools-cli authority-approve request.json
   --key <fichier> | --pkcs11 <approbateur.toml>`. L'outil **recalcule** le
   message depuis le sujet (il refuse un fichier dont le `message` diffère :
   il ne signe jamais ce qu'il ne peut pas relire), affiche l'acte, demande
   confirmation, signe, vérifie sa signature et l'**ajoute au fichier**. Le
   fichier passe d'un approbateur à l'autre.
4. `POST /admin/authority/submit` avec le fichier complété. Le moteur
   reconstruit l'acte depuis le sujet et forge le bloc avec les approbations,
   puis le consensus vérifie. Pour une proposition, l'acte est annoncé à la
   soumission (`announced_at_ms = max(now, not_before_ms)`). Un `BridgeMint`
   passe par la relance du bridge, qui relit le lock.

La soumission ne dépend d'aucun état du moteur. Le cache RAM des demandes
(7 jours, 256 au plus) ne sert que le `GET` : un redémarrage pendant la
cérémonie ne coûte rien si le fichier est déjà sorti. Les codes sont `3078`
(approbation requise) et `3079` (approbations refusées : quorum, clé
étrangère, signature invalide, demande déjà utilisée).

**Rotation de récupération** (§4.4) : la clé chaude est perdue ou volée, donc
le moteur ne peut pas préparer la demande. `tools-cli rotate-coordinator-key
--old-pk <clé courante> --new-key <fichier> --recovery --request-out r.json`
l'écrit hors ligne. Les approbateurs la signent, puis `… --approvals r.json
--parent <tip> --out bloc.json` forge le bloc **signé par la nouvelle clé**,
qu'on soumet par `/v1/submit/block`.

**Ancrage du transfert de ledger** (revue de sécurité B4f) : la propriété d'un
ledger custom est inscrite sur `main`, sous l'ensemble de `main`. Le
consensus d'un autre ledger refuse tout `LedgerOwnershipTransfer`, et la
soumission refuse un document qui n'est pas ancré sur `main`. Sans cette
règle, un ensemble installé sur un ledger quelconque, ou sur un ledger tout
juste créé par l'opérateur, approuverait le transfert d'un autre ledger sans
le quorum de `main`.

**Limite assumée (transfert de ledger)** : le nouveau propriétaire est
chiffré dans le payload (X25519, destinataires : le nouveau propriétaire et le
Coordinator). Les approbateurs signent donc ce chiffré sans pouvoir le relire.
Ils confirment le nouveau propriétaire hors bande et le vérifient après coup
(`GET /admin/ledgers/{id}`). Un transfert vers une mauvaise clé se défait par
un autre transfert approuvé.

## 6. Installer et changer l'ensemble d'approbateurs

Nouveau paramètre gouverné `ConfigUpdate::SetAuthority { authority: Option<AuthoritySet> }`,
palier **Constitution**.

- `None → Some` : **Tighten** (on ajoute une exigence) ⇒ instantané. La
  proposition doit porter un quorum **du nouvel ensemble** : preuve de
  possession, sinon une faute de frappe sur une clé rendrait tout desserrage
  impossible pour toujours.
- `Some → Some'` ou `Some → None` : **Loosen** ⇒ 45 jours, quorum de
  l'ensemble **courant** (règle du §4.2) **et** quorum du nouvel ensemble
  (preuve de possession), dans la même autorisation.
- Invariants : `1 <= m <= n`, `n <= 16`, clés distinctes et valides,
  `m <= n - 1` recommandé (une clé perdue ne doit pas tout bloquer — c'est un
  avertissement de l'outil, pas une règle du protocole).

**Avant cette installation, la clé chaude est l'autorité complète** : installer
l'ensemble est le premier acte du lancement mainnet (checklist). Une clé
chaude volée *avant* l'installation peut installer son propre ensemble : ce
n'est pas pire que l'état actuel, et une fois l'ensemble légitime installé,
elle ne peut plus le remplacer.

**L'enact relit l'autorité en vigueur** (revue de sécurité B4f). Sans cette
règle, une proposition annoncée *avant* l'installation contournerait l'ensemble.
Elle reste en attente, son préavis s'écoule, et elle s'appliquerait après
l'installation sans approbation : retirer l'ensemble (`SetAuthority{None}`
resserre quand aucun ensemble n'existe), le remplacer par celui de l'attaquant
(preuve de possession faite avec ses propres clés), ou desserrer n'importe quel
paramètre. Le registre de la proposition retient donc l'ensemble dont le quorum
a été vérifié à l'annonce (`approved_under`). L'enact d'un **desserrage**, sur
un ledger qui a un ensemble, exige que ce soit l'ensemble **en vigueur**
(`cold_authority::enact_authorized`, sous le verrou d'écriture de la config).
Une proposition d'avant l'installation reste listée : l'annuler, ou la
re-proposer avec les approbations. La tâche d'auto-enact ne la retente pas.

Si `m` approbateurs sont perdus, plus aucun desserrage n'est possible sur ce
ledger ; le resserrage reste possible. D'où la sauvegarde SLIP-39 par
approbateur (§9).

## 7. Secrets au repos et backend de signature

### 7.1 Passphrase et refus du clair (B4b)

- `PMS_COORDINATOR_KEY_PASSPHRASE_FILE` : chemin d'un fichier (secret Docker
  monté en lecture seule, 0400, propriétaire = uid du moteur). Prioritaire sur
  la variable directe ; les deux à la fois = refus (ambiguïté). Lecture une
  fois au boot, contenu effacé de la mémoire après dérivation (`zeroize`).
- **Mainnet refuse de démarrer sur une clé en clair** : `node_identity_key_path`
  n'est plus accepté en mode `mainnet` ; seule l'enveloppe chiffrée l'est. Le
  repli silencieux disparaît : enveloppe configurée mais absente = refus.
- `deploy-mainnet.sh` génère la clé, la chiffre immédiatement, supprime toute
  copie claire du VPS, et ne garde de `coordinator.json` qu'une version publique
  (adresse, clés publiques). Les clés de trésorerie partent dans la sauvegarde
  de l'opérateur puis sont effacées du VPS ; la sauvegarde locale contient
  l'enveloppe chiffrée, jamais la clé brute.
- `supply.rs` lit l'adresse admin dans la config, plus jamais un fichier de clé.
- `is_coordinator` et la vérification de trésorerie suivent la clé **tournée**.

### 7.2 Séparer les secrets dérivés (B4c)

Un HSM ne sait pas faire `HKDF(clé privée)` : tant que X25519 et les shards
dérivent de la clé brute, aucune clé ne peut quitter le logiciel. Nouveau
fichier de secrets du nœud (même enveloppe, AAD `pms/node-secrets/v1`) :

```
NodeSecrets { version: 1, signer_pk: [u8; 65], x25519_sk: [u8; 32], shard_seeds: [[u8; 32]; 256] }
```

- **Migration sans changement d'adresse** : `tools-cli export-node-secrets`
  calcule ces valeurs **avec les dérivations v1 actuelles** depuis la clé
  existante. Clé X25519 publique et 256 adresses de shards identiques ; aucune
  consolidation nécessaire (une rotation de clé, elle, ne change plus les
  shards : c'est un bénéfice).
- Sans fichier de secrets, le moteur dérive comme aujourd'hui (compatibilité) ;
  avec un signataire matériel, le fichier est obligatoire.

### 7.3 Signataire sans clé brute (B4c/B4d)

```rust
pub trait BlockSigner: Send + Sync {
    fn public_key_hex(&self) -> &str;           // SEC1 non compressé
    fn sign(&self, message: &str) -> Result<String, SignError>; // b64 DER, low-S
    fn backend_name(&self) -> &'static str;     // "software", "pkcs11"
}
```

- `SoftwareSigner` : clé k256 en mémoire, chargée depuis l'enveloppe.
- `Pkcs11Signer` (`cryptoki` 0.12, MSRV 1.77, module chargé par chemin) :
  `SHA-256` local puis `CKM_ECDSA` sur le condensat, conversion `r‖s` → DER,
  **normalisation low-S** (un HSM ne garantit pas le s bas), vérification de la
  signature produite contre la clé publique au démarrage (auto-test). PIN lu
  dans un fichier secret, comme la passphrase. Testé contre SoftHSM2 ; la clé
  secp256k1 existante peut être **importée** dans le token (adresses
  inchangées) ou générée dedans.
- `AppState.node_wallet` devient une identité de nœud
  `{ signer: Arc<dyn BlockSigner>, public_key_hex, x25519, shards }` ; plus
  aucun chemin du serveur ne lit `private_key_b64` de la clé du nœud.

## 8. Exercice de restauration

Ce qui doit être prouvé : à partir d'un checkpoint RocksDB et de la seule
enveloppe chiffrée + passphrase, un moteur neuf repart avec **le même état**.

- **Test automatisé** : sandbox → transactions → checkpoint → ouverture du
  checkpoint dans un **dossier vide** → comparaison du `state_root` (même calcul
  que `ReserveSnapshot`), des soldes, de la supply et des tips ; puis le moteur
  restauré accepte et persiste un nouveau bloc signé par la clé rechargée depuis
  l'enveloppe.
- **Runbook** `documentation/runbooks/key-custody.md` : restauration d'un
  checkpoint, rechargement de la clé, rotation de récupération par l'autorité
  froide (§4.4), vérifications après coup. À rejouer avant le lancement mainnet
  puis à chaque trimestre.

## 9. Sauvegarde SLIP-39 (décrite, non implémentée)

SLIP-0039 (SatoshiLabs) découpe un secret maître en parts mnémoniques par
partage de Shamir, M-of-N, avec groupes, passphrase et sommes de contrôle.

- **Pas de crate Rust mature** : `sssmc39` 0.0.3 (« very work-in-progress »,
  2020), `slip39` d'Internet-of-People (GPL-3.0, CLI, 2020). On n'embarque pas
  de crypto immature dans le moteur.
- Procédure retenue : sur un poste hors ligne, l'implémentation de référence
  Python (`trezor/python-shamir-mnemonic`) découpe **chaque clé d'approbateur**
  et **la passphrase de l'enveloppe chaude** (pas la clé chaude elle-même, qui
  est remplaçable par rotation) en parts 2-of-3, distribuées physiquement.
- Restauration testée sur papier lors de l'exercice trimestriel.

## 10. Secondaire en lecture « warm standby » (décrit, non implémenté)

- RocksDB `open_secondary` (aujourd'hui utilisé par la CLI seulement) permet à
  un second processus de suivre la base primaire en lecture, sur le **même
  hôte**. Sur un autre hôte, la voie est un suiveur P2P (déjà existant) qui
  rejoue le DAG et **revalide** chaque bloc — c'est lui qui rend l'autorité
  froide effective (§4.5).
- Bascule : le secondaire n'a pas la clé chaude. Promouvoir = lui livrer
  l'enveloppe + la passphrase, ou effectuer une rotation de récupération vers
  une clé générée sur lui. Pas de bascule automatique (le single-writer exclut
  deux écrivains).

## 11. Découpage et versions

| Phase | Contenu | Versions touchées |
|---|---|---|
| **B4a** | cette note | — |
| **B4b** | passphrase par fichier, refus du clair en mainnet, fin des copies claires (scripts, `supply.rs`), `is_coordinator` sur clé tournée, exercice de restauration (test + runbook) | logiciel |
| **B4c** | `BlockSigner`, `NodeSecrets` (export v1 sans changement d'adresse), identité de nœud dans `AppState` | logiciel |
| **B4d** | `Pkcs11Signer` (`cryptoki`), tests SoftHSM2 | logiciel |
| **B4e** | `AuthorityAuthorization`, `SetAuthority`, vérification au consensus, registre des `request_id` (CF `transfer_limits`), rotation de récupération, routes `GET /admin/authority/requests/{id}` / `POST /admin/authority/submit`, CLI `authority-approve` et `rotate-coordinator-key --request-out/--approvals/--recovery` | logiciel, `DAG_VERSION` 3.35.0, `API_VERSION` 67 (`CURRENT_VER` inchangé) |
| **B4f** | docs (trust-model, fiches, MOC), CHANGELOG, `/simplify`, revue de sécurité, tests sur le vrai chemin | — |

Chaque phase est un commit qui compile et dont les tests passent.
