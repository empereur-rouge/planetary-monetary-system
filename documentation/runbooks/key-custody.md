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
| un `node.key` en clair existe à côté | `a plain-text key file … exists next to the encrypted envelope — delete it` |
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

Planifiée, ou clé chaude suspectée compromise (B4e ajoutera la rotation par
l'autorité froide sans l'ancienne clé).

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
   et la soumettre à `POST /v1/submit/block`, **puis sur chaque ledger custom**
   via `POST /l/<ledger>/v1/submit/block` : chaque ledger garde son propre
   historique de rotation.
4. Remplacer `node.key.enc` par la nouvelle enveloppe, **re-signer la liste de
   trésorerie** avec elle (`tools-cli treasury-sign`) — depuis 0.37.0 le moteur
   la vérifie contre la clé **en vigueur** et refuse une liste signée par
   l'ancienne — puis redémarrer le moteur.
5. Ne pas modifier `coordinator_public_key` dans le TOML : c'est la clé de
   démarrage dont l'historique de rotation part.

## Interactions

[[deployment-operations]] · [[wallet-encryption]] · `docs/KEY_CUSTODY.md`
