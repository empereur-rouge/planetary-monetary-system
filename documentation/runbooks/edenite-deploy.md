---
tags: [reference, operations]
created: 2026-12-20
updated: 2026-12-20
version: v0.36.0
---

# Runbook — déployer le service de jeu `edenite-pms` (testnet)

Le jeu des cubes vit dans le dépôt frère `global-pms/edenite-pms` (0.36.0 B1).
Sur le testnet il tourne dans la stack Docker, à côté du moteur :

| Service compose | Conteneur | Rôle |
|---|---|---|
| `edenite-postgres` | `edenite-postgres-testnet` | base du service (volume `edenite_pg_testnet_data`) |
| `edenite-pms` | `edenite-pms-testnet` | API de jeu (port 8095, non publié) + worker de règlement |
| `pms-simulator` | `pms-simulator-testnet` | ses agents jouent par `http://edenite-pms:8095` |

Config sans secret : `etc/edenite/edenite.testnet.toml` (versionnée).
Secrets : `/opt/pms/etc/edenite/` sur le VPS, **jamais dans git** (le
`.gitignore` exclut tout `etc/edenite/` sauf la config).

## Prérequis

- Le moteur tourne en **0.36.0** ou plus (payload `GameSettle`, gouvernance
  `/l/{id}/admin/governance/*`). `GET /v1/version` → `software_version`.
- Le dépôt `edenite-pms` est cloné à côté de `dag-pms` (ou `EDENITE_PMS_DIR`).

## 1. Image (depuis le Mac)

```bash
scripts/upgrade-testnet.sh <IP>      # répondre Y à « Upgrade game service »
```

Le script construit `edenite-pms:testnet` (linux/amd64), l'envoie, copie la
config. **Tant que les secrets de l'étape 2 manquent, il ne démarre ni le
service ni le simulateur** (message explicite) : l'image est seulement chargée.

## 2. Secrets (une fois, sur le VPS)

```bash
cd /opt/pms && mkdir -p etc/edenite && chmod 700 etc/edenite
umask 077
openssl rand -hex 32 > etc/edenite/postgres-password
printf 'postgres://edenite:%s@edenite-postgres:5432/edenite' "$(cat etc/edenite/postgres-password)" > etc/edenite/database-url
openssl rand -hex 32 > etc/edenite/game-token      # clients de jeu (simulateur)
openssl rand -hex 32 > etc/edenite/admin-token     # opérateur du service
docker run --rm --user "$(id -u):$(id -g)" -v /opt/pms/etc/edenite:/out \
  edenite-pms:testnet keygen --out /out/service.key
```

`keygen` affiche `public_key`, `x25519_public_key` et `address` de la clé du
service : les noter (pas secrets).

> **Poser les six fichiers AVANT tout `docker compose up`.** Docker crée un
> point de montage manquant comme un **répertoire appartenant à root**, qu'on
> ne peut plus remplacer sans sudo. Le script d'upgrade vérifie que chaque
> secret est un fichier non vide avant de démarrer le service. Un `up` manuel
> doit aussi exporter `PMS_HOST_UID=$(id -u) PMS_HOST_GID=$(id -g)` (le
> conteneur lit les secrets 0600 sous l'uid de l'hôte).

## 3. Le ledger `eden` du testnet appartient au Coordinator

Le simulateur d'avant B1e avait créé `eden` avec le Coordinator pour
propriétaire. L'amorçage **refuse** de prendre un ledger possédé par une autre
clé. Le transférer d'abord à la clé du service (bloc
`LedgerOwnershipTransfer`, token admin du moteur) :

```bash
curl -sk -X POST https://127.0.0.1:8080/admin/ledgers/eden/transfer-ownership \
  -H "Authorization: Bearer $(cat etc/pms/admin_token)" -H 'content-type: application/json' \
  -d '{"new_owner_pubkey":"<public_key>","new_owner_x25519_pubkey":"<x25519_public_key>","reason":"edenite-pms takes over the game"}'
```

Effet : la clé du service devient l'émetteur autorisé des cubes sur `eden` et
reçoit la part « propriétaire » des frais d'`eden`.

## 4. Amorçage (une fois)

`bootstrap.toml` (hors git) :

```toml
engine_base_url = "https://pms-engine:8080"
accept_invalid_certs = true
ledger_id = "eden"
ledger_network_id = "eden-net"
ledger_prefix = "eden"
ledger_symbol = "EDN"
address_hrp = "8e"
[token]
asset_id = "edenite"
symbol = "EDN"
name = "Edenite"
max_supply = "10000000"     # obligatoire ; si `edenite` existe déjà (testnet), il est réutilisé
[policy]
daily_budget = "100"
max_per_output = "30"
max_outputs_per_batch = 50
max_per_wallet_per_day = "40"
```

```bash
docker run --rm --user "$(id -u):$(id -g)" --network pms_pms-testnet-internal \
  -v /opt/pms/etc/edenite:/run/edenite -v "$PWD/bootstrap.toml:/app/bootstrap.toml:ro" \
  -e EDENITE_SERVICE_KEY_FILE=/run/edenite/service.key \
  -e EDENITE_ENGINE_ADMIN_TOKEN_FILE=/run/edenite/engine-admin-token \
  edenite-pms:testnet bootstrap --file /app/bootstrap.toml --api-key-out /run/edenite/engine-api-key
```

(Copier d'abord `etc/pms/admin_token` en `etc/edenite/engine-admin-token`, puis
le **supprimer** après l'amorçage : le service en fonctionnement n'a pas le
token admin.) Le nom exact du réseau se lit avec `docker network ls`.

L'amorçage est idempotent. Il écrit la clé API du service
(`engine-api-key`, 0600) et annonce deux propositions sur le DAG d'`eden`
(`SetFeature game_settlement` et `SetGamePolicy`, palier Policy : **15 jours
de préavis**). La tâche d'application du moteur les applique à l'échéance.

> **Note testnet.** Le token `edenite` existant a été créé sans `max_supply`
> (avant B1). Le budget du jeu borne `GameSettle`, mais pas les mints admin
> de cet actif ; voir `docs/GAME_SETTLEMENT.md` §4.7.

## 5. Démarrer

```bash
scripts/upgrade-testnet.sh <IP>   # Y au service de jeu et au simulateur
```

Contrôles :

```bash
docker logs edenite-pms-testnet | grep service_pubkey
docker exec edenite-pms-testnet curl -sf http://127.0.0.1:8095/healthz
curl -s "https://testnet.pms-network.com/l/eden/v1/game/budget?asset_id=edenite" -H "X-API-Key: …"
```

Avant l'échéance des 15 jours, le service accumule les gains (`pending`) et
n'envoie aucun lot (`game_settlement` encore éteint) ; ensuite le worker règle
toutes les 30 s. Métriques du service : `edenite_*` sur `/metrics` (token
admin du service) ; côté moteur, `pms_tx_total` / `pms_balance_updates_total`.

## Interactions

[[launch-profile]], [[simulator]], [[multi-ledger]], `docs/GAME_SETTLEMENT.md`.
