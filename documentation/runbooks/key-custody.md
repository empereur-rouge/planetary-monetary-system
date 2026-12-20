---
tags: [reference, operations, security]
created: 2026-12-20
updated: 2026-12-20
version: v0.37.0
---

# Runbook — garde de la clé Coordinator (mainnet)

Conception : `docs/KEY_CUSTODY.md`. Depuis 0.37.0 (B4b), **la clé Coordinator
mainnet n'existe sur le VPS que scellée** : une enveloppe Argon2id + AES-256-GCM
(`etc/pms/node.key.enc`) et sa passphrase dans un fichier séparé
(`secrets/coordinator-key-passphrase`, monté en lecture seule dans le moteur).

Le moteur mainnet **refuse de démarrer** si :

| Situation | Message (extrait) |
|---|---|
| pas de `[secrets].node_identity_key_encrypted_path` | `mainnet refuses a plain-text node key` |
| l'enveloppe configurée n'existe pas | `does not exist — refusing to fall back to the plain-text key` |
| un `node.key` en clair existe à côté | `a copy of the node key … exists next to … — delete it` |
| clé en token PKCS#11 et une copie logicielle (même `node.key.enc`) à côté des secrets du nœud | `… no software copy may stay on the host` |
| passphrase passée par `PMS_COORDINATOR_KEY_PASSPHRASE` | `the passphrase must come from a file` |
| enveloppe ou passphrase lisible par le groupe/le monde | `has permissive mode 644; expected 0600 / 0400` |
| mauvaise passphrase | `wrong passphrase or corrupt envelope` |

Ce que la passphrase en fichier protège : l'enveloppe **seule** (sauvegardes,
copies, `docker inspect`, `/proc/<pid>/environ`). Ce qu'elle ne protège pas :
un attaquant qui lit **tout** le disque du VPS lit aussi le fichier. Contre
celui-là, c'est l'autorité froide (B4e) qui borne ce que la clé permet.

## 1. Premier déploiement

`scripts/deploy-mainnet.sh`, réponse **Y** à « Initialize Coordinator » :

1. **Sur ton poste** : les clés de trésorerie sont générées dans
   `$PMS_KEY_BACKUP_DIR/pms-mainnet-keys-<date>/` (0600). Seule la liste
   d'adresses `treasury-wallets.json` part sur le VPS.
2. **Sur le VPS** (`scripts/lib/mainnet-key-init.sh`) :
   - passphrase aléatoire de 32 octets dans `secrets/coordinator-key-passphrase`
     (créée une fois, jamais écrasée), 0600, propriétaire uid 1000 (= user
     `pms` du conteneur ; le script refuse sinon) ;
   - `tools-cli gen-coordinator --sealed` : enveloppe `etc/pms/node.key.enc`,
     `coordinator.json` **public** (adresse, clés publiques), config mise à jour ;
   - `tools-cli export-node-secrets` : clé X25519 + graines des shards scellées à
     part dans `etc/pms/node-secrets.enc` (même passphrase, B4c) ;
   - la liste de trésorerie est signée avec l'enveloppe ;
   - toute copie claire d'un déploiement antérieur (`node.key`,
     `coordinator.key`, `treasury-keys/`) est supprimée.
3. **Sauvegarde** rapatriée : `pms-mainnet-<date>.json` (enveloppe scellée,
   jeton admin) **et**, à part, `pms-mainnet-<date>.passphrase`.
   → **Déplace le `.passphrase` sur un autre support** (gestionnaire de mots de
   passe, ou parts SLIP-39, `docs/KEY_CUSTODY.md` §9) puis supprime-le du
   dossier de sauvegarde : enveloppe + passphrase côte à côte = clé en clair.
4. Les clés de trésorerie restent sur ton poste : sauvegarde-les hors ligne.

Une ré-initialisation **sans** « Clean Reset » est refusée tant qu'une
enveloppe existe (`refusing to replace the Coordinator key in service`) :
écraser la seule copie d'une clé en service la détruit.

`scripts/upgrade-mainnet.sh` vérifie avant tout redémarrage du moteur que
l'enveloppe et la passphrase sont là et qu'aucune clé claire ne traîne ; sinon
il s'arrête sans rien couper.

## 2. Sceller une clé existante (migration)

Pour un nœud qui tourne encore sur un `node.key` en clair :

```bash
cd /opt/pms
umask 077
head -c 32 /dev/urandom | base64 | tr -d '\n' > secrets/coordinator-key-passphrase
docker compose -f docker-compose.mainnet.yml run --rm -T \
  --entrypoint /usr/local/bin/tools-cli pms-engine \
  encrypt-coordinator-key /home/pms/config/pms/node.key /home/pms/config/pms/node.key.enc
# vérifie que l'enveloppe rouvre sur la même clé (le CLI le fait), puis
# exporte la clé X25519 et les graines des shards à part (B4c) :
docker compose -f docker-compose.mainnet.yml run --rm -T \
  --entrypoint /usr/local/bin/tools-cli pms-engine \
  export-node-secrets /home/pms/config/pms/node.key.enc /home/pms/config/pms/node-secrets.enc
rm etc/pms/node.key etc/pms/coordinator.key
```

Puis `[secrets]` de `config.mainnet.toml` : `node_identity_key_encrypted_path`,
`node_secrets_encrypted_path`, `strict_key_permissions = true`, sans
`node_identity_key_path` (c'est la config livrée depuis 0.37.0). Les adresses
ne changent pas : c'est la même clé, et `export-node-secrets` vérifie que les
secrets exportés reproduisent sa clé X25519 et ses shards. Le moteur refuse
des secrets dont la clé X25519 diffère de `coordinator_x25519_public_key`.

## 3. Exercice de restauration (avant le lancement, puis chaque trimestre)

**Automatisé** (à relancer après toute modification du stockage ou du chargement
de clé) :

```bash
cargo test --release -p pms-server --test recovery_drill -- --ignored --nocapture
bash scripts/test-mainnet-key-init.sh
```

Le premier prend un checkpoint par la fonction de production, le recopie dans
un dossier vide, compare `state_root` / totaux / UTXOs / blocs, redémarre un
moteur dessus avec la clé rechargée depuis son enveloppe, et lui fait écrire un
bloc. Le second rejoue l'initialisation mainnet et démarre le vrai binaire en
mode mainnet.

**Sur le VPS** (le vrai exercice, sur une copie) :

1. Noter l'empreinte courante : `POST /admin/reserves/snapshot` (bloc
   `ReserveSnapshot`, `state_root`), `GET /v1/supply`, et 3 soldes témoins.
2. Choisir le dernier checkpoint (`/home/pms/data/backups/pms/rocks-*` dans le
   volume des données ; 3 copies gardées, intervalle 1 h).
3. Arrêter le moteur, mettre la base de côté, recopier le checkpoint à la place :
   ```bash
   docker compose -f docker-compose.mainnet.yml stop pms-engine
   docker compose -f docker-compose.mainnet.yml run --rm -T --entrypoint /bin/bash pms-engine -c \
     'mv /home/pms/data/rocks /home/pms/data/rocks.before-drill && \
      cp -a /home/pms/data/backups/pms/rocks-<date> /home/pms/data/rocks'
   docker compose -f docker-compose.mainnet.yml up -d pms-engine
   ```
4. Le moteur doit démarrer sur l'enveloppe (`[node-key] loaded from encrypted
   envelope` dans les logs), `/v1/coordinator/info` → `is_coordinator: true`,
   soldes témoins égaux à ceux du checkpoint, et un nouveau bloc doit passer.
5. Remettre la base d'origine si l'exercice était sur la prod
   (`rocks.before-drill`), ou la supprimer si l'exercice a servi de restauration.

Consigner la date, le checkpoint utilisé et les empreintes dans le journal
d'exploitation.

## 4. Rotation de la clé Coordinator

Planifiée, ou clé chaude suspectée compromise. Une fois l'autorité froide
installée (§6), toute rotation exige ses approbations ; si l'ancienne clé est
perdue ou volée, c'est la **rotation de récupération** (§6.4).

1. **Vérifier que le nœud a ses secrets à part** (`etc/pms/node-secrets.enc`,
   `[secrets].node_secrets_encrypted_path` — défaut mainnet depuis 0.37.0 B4c).
   Avec eux, la clé X25519 et les 32 adresses de frais (shards) **ne changent
   pas** à la rotation : seule `node.key.enc` est remplacée. Sans eux (nœud
   antérieur), les shards dérivent de la clé : après rotation leurs fonds ne
   sont dépensables qu'avec l'ancienne clé — exporter d'abord les secrets
   (§2), la consolidation (`POST /admin/consolidate-utxos`) ne vide pas un
   shard, elle fusionne ses UTXOs sur lui-même.
2. Générer la nouvelle clé scellée **avec la même passphrase** :
   `tools-cli gen-coordinator --sealed node.key.new.enc coordinator.new.json`.
3. Forger la rotation (les deux clés peuvent être des enveloppes) :
   ```bash
   PMS_COORDINATOR_KEY_PASSPHRASE_FILE=/run/secrets/coordinator_key_passphrase \
   tools-cli rotate-coordinator-key --old-key node.key.enc --new-key node.key.new.enc \
     --parent <tip> --grace 0 --network-id pms-mainnet-v1 --out rotate.json
   ```
   (avec un ensemble d'approbateurs installé : d'abord `--request-out r.json`
   au lieu de `--parent/--out`, les approbations (§6.2), puis la même commande
   avec `--approvals r.json`) et la soumettre à `POST /v1/submit/block`,
   **puis sur chaque ledger custom**
   via `POST /l/<ledger>/v1/submit/block` : chaque ledger garde son propre
   historique de rotation.
4. Remplacer `node.key.enc` par la nouvelle enveloppe, **re-signer la liste de
   trésorerie** avec elle (`tools-cli treasury-sign`) — depuis 0.37.0 le moteur
   la vérifie contre la clé **en vigueur** et refuse une liste signée par
   l'ancienne — puis redémarrer le moteur.
5. Ne pas modifier `coordinator_public_key` dans le TOML : c'est la clé de
   démarrage dont l'historique de rotation part.

## 5. Clé dans un HSM (PKCS#11, 0.37.0 B4d)

Le moteur sait signer par un token PKCS#11 (`[secrets.pkcs11]`). La clé ne quitte
jamais le token : le moteur tient une session et un handle. Prérequis :

- une image moteur construite avec le support : `docker build --build-arg
  CARGO_FEATURES="--features bin/pkcs11,tools-cli/pkcs11" .` (sans lui, le
  moteur refuse une config `[secrets.pkcs11]` : `rebuild with --features pkcs11`) ;
- le module PKCS#11 du fournisseur (`.so`) monté dans le conteneur ;
- le PIN utilisateur dans un fichier 0600 nommé par `PMS_PKCS11_PIN_FILE`.

**Scripts** : `deploy-mainnet.sh` gère le backend *enveloppe* et refuse une config
`[secrets.pkcs11]` (mise en place manuelle). `upgrade-mainnet.sh` lit le backend
dans la config déployée : en PKCS#11 il exige `node-secrets.enc` + la passphrase et
refuse toute copie logicielle de la clé (y compris `node.key.enc`) — comme le
moteur, qui refuse de démarrer dans ce cas. Monter le module `.so` et le fichier
de PIN par un `docker-compose.override.yml` propre au VPS, et construire l'image
avec `CARGO_FEATURES` (un redéploiement sans la feature donne un moteur qui refuse
de démarrer).

**Débit** : un HSM USB (YubiHSM 2 ≈ 14 sig/s) ne tient pas la signature de
chaque bloc — c'est un usage pour l'autorité froide (B4e). Pour la clé chaude, il
faut un HSM réseau à fort débit (CloudHSM, Luna) : mesurer avant la mise en
service (`signing_throughput_on_this_token`, `scripts/test-pkcs11.sh`).

### 5.1 Migrer la clé existante (adresses inchangées)

1. `tools-cli export-node-secrets node.key.enc node-secrets.enc` **d'abord** :
   une fois la clé dans le token, plus rien ne peut dériver sa clé X25519 ni ses
   shards.
2. Écrire `[secrets.pkcs11]` dans la config du moteur (étape 3), puis
   `PMS_PKCS11_PIN_FILE=… tools-cli pkcs11-import config.mainnet.toml node.key.enc` :
   l'outil lit le token dans **la même config que le moteur**, la clé entre non
   extractible et sensible, il vérifie que le token rend la même clé publique.
   Un second import sous le même label est refusé ; un import qui échoue ne
   laisse rien dans le token.
3. `[secrets]` : retirer `node_identity_key_encrypted_path`, ajouter
   ```toml
   node_secrets_encrypted_path = "/home/pms/config/pms/node-secrets.enc"
   [secrets.pkcs11]
   module_path = "/usr/lib/<vendor>/libpkcs11.so"
   token_label = "<token>"
   key_label = "node"
   ```
   Une seule clé de signature est acceptée : enveloppe **ou** PKCS#11.
4. Détruire toutes les copies logicielles de la clé (enveloppe comprise) une fois
   le démarrage vérifié : journal `[node-key] loaded from PKCS#11 key … ;
   signer=pkcs11 ; node secrets file …`, `/v1/coordinator/info` inchangé.

### 5.2 Nouvelle clé générée dans le token

`tools-cli pkcs11-keygen config.mainnet.toml node-secrets.enc` (PIN + passphrase
des secrets ; si le scellement échoue, la clé générée est détruite) : la clé privée n'existe que dans le token, la clé X25519 et les shards
sont **nouveaux** (aucune dérivation possible sans clé brute). C'est une nouvelle
clé Coordinator : genèse neuve, ou rotation (§4).

## 6. Autorité froide (0.37.0 B4e)

L'ensemble d'approbateurs `{m, clés}` d'un ledger est la seule autorité qui
desserre, saisit, inverse, transfère un ledger, tourne la clé, ajoute des
accepteurs et livre un mint de bridge (`docs/KEY_CUSTODY.md` §4.2). Le frein
d'urgence (resserrer, geler, couper le mint) reste à la clé chaude.

### 6.1 Préparer les approbateurs

Chaque approbateur a **sa** clé, hors du VPS :

- **YubiHSM / token PKCS#11** (recommandé) : un fichier `approbateur.toml`
  ```toml
  [pkcs11]
  module_path = "/usr/lib/<vendor>/libpkcs11.so"
  token_label = "<token>"
  key_label = "approver"
  ```
  puis `PMS_PKCS11_PIN_FILE=… tools-cli pkcs11-keygen approbateur.toml approbateur-secrets.enc`.
  L'outil génère la clé dans le token et affiche sa clé publique
  (`coordinator_public_key = "04…"`). Le fichier de secrets qu'il écrit ne sert
  pas à un approbateur : le supprimer. Le CLI doit être construit avec
  `--features pkcs11`.
- **Enveloppe scellée** sur un poste hors ligne : `tools-cli gen-coordinator
  --sealed approbateur.key.enc approbateur.json`. La clé publique est dans
  `approbateur.json`, la passphrase vient de `PMS_COORDINATOR_KEY_PASSPHRASE_FILE`.

Choisir `m ≤ n − 1` : une clé perdue ne doit pas tout bloquer. Au plus 16 clés.

### 6.2 La cérémonie (tout acte privilégié)

1. L'opérateur appelle la route habituelle (exemple : une saisie) :
   ```bash
   curl -sk -X POST https://127.0.0.1:8080/admin/compliance/seize \
     -H "Authorization: Bearer $(cat etc/pms/admin_token)" -H 'content-type: application/json' \
     -d '{"address":"8e1…","reason":"décision n° …"}'
   # → 409 {"code":3078,"request_id":"<id>","message":"cold authority approval required: …"}
   ```
2. Il récupère le document : `curl … /admin/authority/requests/<id> > request.json`
   (lisible 7 jours ; `GET /admin/authority/requests` liste les demandes ouvertes).
3. Le fichier passe à chaque approbateur, qui lance sur son poste :
   `tools-cli authority-approve request.json --pkcs11 approbateur.toml`
   (ou `--key approbateur.key.enc`). L'outil affiche réseau, ledger, acte et
   contenu, et demande confirmation avant de signer. **Relire l'acte** : c'est
   la seule protection contre une clé chaude compromise qui préparerait un
   autre acte. Pour un transfert de ledger, le nouveau propriétaire est
   chiffré : le confirmer hors bande.
4. Une fois le quorum atteint : `curl -sk -X POST …/admin/authority/submit -H … -d @request.json`.
   La réponse `200` donne `block_id`, ou `201` pour un mint de bridge. Un
   `422 {"code":3079}` donne la raison du consensus : quorum non atteint, clé
   étrangère, signature invalide, demande déjà utilisée.

Un fichier d'approbations non utilisé vaut **exactement** l'acte approuvé : le
détruire s'il ne sert plus. Un redémarrage du moteur pendant la cérémonie ne
perd rien : le fichier se soumet tel quel.

### 6.3 Installer l'ensemble (premier acte du lancement mainnet)

```bash
curl … /admin/governance/propose -d '{"update":{"SetAuthority":{"authority":{"threshold":2,
  "approvers":["04…","04…","04…"]}}},"tier":"Constitution","reason":"approbateurs mainnet"}'
# → 409/3078 : l'installation exige un quorum du NOUVEL ensemble (preuve de possession)
```

Puis la cérémonie (§6.2) avec les nouveaux approbateurs. La soumission
répond `"instant": true` (installer resserre), puis l'installation prend
effet avec `POST /admin/governance/enact/<proposal_id>`. Vérifier
`GET /admin/config` → `authority`. Recommencer pour chaque ledger custom par
`/l/<ledger>/admin/governance/propose`. La soumission passe toujours par
`/admin/authority/submit` : le document nomme son ledger.

Changer ou retirer l'ensemble est un **desserrage** : il faut le quorum de
l'ensemble courant **et** celui du nouveau, et il garde le timelock
Constitution (45 jours).

Après l'installation, `GET /v1/governance/pending` peut encore lister des
propositions annoncées avant elle. Un desserrage parmi elles ne s'appliquera
jamais : l'enact exige l'approbation de l'ensemble en vigueur, et l'auto-enact
ne le retente pas. L'annuler (`POST /admin/governance/cancel/<id>`), ou le
re-proposer et passer par la cérémonie.

### 6.4 Rotation de récupération (clé chaude perdue ou volée)

Le moteur ne peut plus préparer la demande : elle se fait hors ligne.

```bash
tools-cli rotate-coordinator-key --old-pk <clé en vigueur> --new-key node.key.new.enc \
  --recovery --network-id pms-mainnet-v1 --request-out rotation.json
# approbations : tools-cli authority-approve rotation.json … (quorum)
tools-cli rotate-coordinator-key --old-pk <clé en vigueur> --new-key node.key.new.enc \
  --recovery --network-id pms-mainnet-v1 --approvals rotation.json --parent <tip> --out rotate.json
```

Le bloc est signé par la **nouvelle** clé, avec une grâce nulle : l'ancienne clé
est révoquée au bloc même. Le soumettre par `POST /v1/submit/block` (et par
ledger custom avec `--ledger-id` et `/l/<ledger>/v1/submit/block`), puis
installer la nouvelle enveloppe et re-signer la trésorerie (§4, étapes 4–5).

## Interactions

[[deployment-operations]] · [[wallet-encryption]] · [[cold-authority]] · `docs/KEY_CUSTODY.md`
