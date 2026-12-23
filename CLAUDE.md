# Project Rules

## Nature du Projet — Ledger custodial (profil `closed_loop`)

**CRITICAL: Ce projet est un moteur de ledger custodial à opérateur unique. Au lancement il tourne en profil `closed_loop` : la monnaie se détient et circule entre wallets, sans entrée ni sortie d'argent réel (voir `docs/CLOSED_LOOP.md`). Toute contribution DOIT respecter les exigences suivantes :**

### Performance
- Le code doit être optimisé pour la production à grande échelle. Pas de compromis sur la performance.
- Profiler et benchmarker les chemins critiques (consensus, validation de transactions, propagation réseau).
- Préférer les structures de données et algorithmes les plus efficaces, même si plus complexes à implémenter.
- Éviter les allocations inutiles, les copies superflues, et les locks non nécessaires.

### Sécurité
- **Niveau de sécurité : bancaire.** Chaque ligne de code touchant la cryptographie, les transactions, les balances, ou le consensus doit être traitée comme critique.
- Jamais de raccourcis sur la validation des entrées, la vérification des signatures, ou la gestion des erreurs dans les chemins financiers.
- Toute opération sur les fonds (transferts, frais, mint, burn) doit être auditée, testée exhaustivement, et vérifiée pour les race conditions et les double-spend.
- Les dépendances cryptographiques doivent être des librairies éprouvées et maintenues. Pas de crypto "maison".
- Revue systématique des edge cases de sécurité : overflow/underflow, integer truncation, timing attacks, replay attacks.

### Traçabilité DAG — Mutations d'état
- **CRITICAL: Toute mutation d'état persistante (ownership, configuration, compliance, etc.) DOIT être enregistrée comme un bloc dans le DAG.** C'est la convention fondamentale d'un système blockchain/DAG : le DAG est la source de vérité pour l'audit et la traçabilité.
- Jamais de writes directs en base de données pour des changements d'état — toujours passer par un bloc DAG signé par le coordinateur.
- Les données sensibles dans les blocs DAG DOIVENT être chiffrées (X25519+AES-256-GCM) pour que seuls les destinataires autorisés puissent les déchiffrer.
- Le `PlainPayload` du bloc peut contenir un identifiant public (ex: `ledger_id`) pour le routage, mais les détails sensibles (ex: `new_owner_pubkey`) sont dans un `EncryptedPayload` embarqué.
- L'application de l'état (RocksDB + RAM) se fait APRÈS la persistance du bloc dans le DAG.
- Pattern de référence : `LedgerOwnershipTransfer` (ownership chiffré), `Freeze/Seize` (compliance en clair).

### Rigueur et Exhaustivité
- **Ne JAMAIS chercher à économiser des tokens ou prendre des raccourcis.** Ce projet tient les soldes de vrais utilisateurs — la rigueur prime sur la rapidité.
- Jamais de placeholder code, TODO stubs, ou implémentations incomplètes. Toujours écrire le code complet et fonctionnel immédiatement.
- En cas de doute sur la sécurité, la performance, ou la correction d'une implémentation : **utiliser des sub-agents spécialisés** (Task tool) pour vérifier, auditer, ou valider. Ne pas hésiter à lancer une équipe d'agents en parallèle si la tâche le justifie.
- Exemples de cas où les agents doivent être mobilisés :
  - Revue de sécurité d'un changement touchant les transactions ou le consensus.
  - Validation de la cohérence entre les couches RAM et RocksDB.
  - Audit des dépendances pour des vulnérabilités connues.
  - Vérification de la correction d'algorithmes cryptographiques ou financiers.
- Chaque changement doit être complet, testé, et documenté. Pas de "on verra plus tard".
- **OBLIGATOIRE : Avant de conclure une conversation qui a produit des changements de code, lancer `/simplify` pour détecter et corriger les problèmes de réutilisation, qualité et efficacité.**

## VPS Testnet — Infrastructure de Production

### Serveur
- **Hébergeur** : IONOS VPS
- **IP, user SSH, clé SSH** : dans la note privée de l'opérateur, **hors git**. Les scripts les lisent dans `~/.config/pms/deploy.env` (cf. `scripts/lib/operator-env.sh`). Le repo est **public** : ne jamais y remettre l'IP, le user SSH, le nom de la clé ni le chemin des backups de clés.
- **OS** : Debian 12 (kernel 6.1)
- **Specs** : 8 vCores, 16 Go RAM, 480 Go NVMe SSD
- **Pas d'accès sudo** — swap et opérations root impossibles depuis le user SSH.

### Stack Docker (docker-compose.testnet.yml)
| Service | Container | Image | Ports | Mem Limit |
|---------|-----------|-------|-------|-----------|
| Engine | `pms-engine-testnet` | `pms-node:testnet` | 8080 (interne) | **14g** |
| Gateway | `pms-gateway-testnet` | `pms-gateway:testnet` | 8443 (interne) | 512m |
| Caddy | `pms-caddy-testnet` | `caddy:2-alpine` | 80, 443 (public) | — |
| Prometheus | `pms-prometheus-testnet` | `prom/prometheus:v2.45.0` | 9091 (localhost) | 512m |
| Simulator | `pms-simulator-testnet` | `pms-simulator:testnet` | 9090 (public) | 512m |

### URLs
- **API Testnet** : `https://testnet.pms-network.com`
- **Dashboard** : `https://testnet.pms-network.com/dashboard/`
- **Simulator** : `http://<VPS_IP>:9090`

### Accès & Secrets
- **Backup local** : `$PMS_KEY_BACKUP_DIR/pms-testnet-*.json` (dossier privé hors git, déclaré dans `~/.config/pms/deploy.env`) — contient admin token, coordinator keys, SDK API key, treasury keys.
- **NEVER hardcode secrets in code or config files committed to git.** Toujours utiliser `env:VAR` ou les fichiers secrets du VPS (`/opt/pms/etc/pms/`).

### Dimensionnement mémoire RocksDB (config.testnet.toml)
Les valeurs RocksDB DOIVENT être adaptées à la RAM du VPS. Avec 67 CFs (2 ledgers × 33 CFs + default), la formule memtable max est : `num_CFs × max_write_buffer_number × write_buffer_size_mb`.

| VPS RAM | `write_buffer_size_mb` | `max_write_buffer_number` | `block_cache_size_mb` | `db_write_buffer_size_mb` | `max_dag_blocks` | Docker `mem_limit` |
|---------|------------------------|---------------------------|-----------------------|---------------------------|-------------------|--------------------|
| 8 Go | 8 | 2 | 128 | 128 | 5000 | 7g |
| **16 Go** | **16** | **2** | **256** | **256** | **10000** | **14g** |
| 32 Go | 32 | 3 | 1024 | 512 | 50000 | 28g |

**Observation (v0.7.1, 16 Go)** : avec 20M blocs en DB, mémoire suit un pattern dent de scie (compaction RocksDB) : trough ~6-7 GiB, peak ~12.4 GiB. Stable à ~20 tx/s + game activity.

### Déploiement
- **Full deploy** (build + init) : `scripts/deploy-testnet.sh [--yes] <IP> [USER] [SSH_KEY]`
- **Upgrade** (code only, preserve data) : `scripts/upgrade-testnet.sh <IP> [USER] [SSH_KEY]`
- Les images Docker sont **cross-compilées localement** (linux/amd64 via buildx) puis transférées au VPS.
- Le deploy script sauvegarde/restaure automatiquement les clés VPS-specific (coordinator, treasury, signer) dans la config.

### Pre-deploy build check (OBLIGATOIRE)

Avant tout `deploy-testnet.sh` / `deploy-mainnet.sh` / `upgrade-*.sh` :

```bash
CARGO_TARGET_DIR=/tmp/dag-pms-target cargo build --release --bin bin
```

`cargo check --workspace --lib` (et `--workspace --tests`) ne couvrent PAS `bin/src/main.rs` (le binaire principal qui construit `AppState`). Une feature qui ajoute un champ à `AppState` peut compiler vert via lib mais casser le bin. Le deploy script lance alors le cross-compile Docker (~15 min) avant de découvrir le bug, et toute opération destructive en amont (wipe testnet) est perdue.

Pareil pour `--bin pms-gateway` si la modif touche le gateway (pas dans le lib path). Cas réel : v0.8.0 — `webhook_store` ajouté à AppState a passé `cargo check --workspace --lib` mais `bin/src/main.rs` était cassé. Smoke catch avant deploy a évité un wipe testnet pour rien.

### DAG_VERSION major bump — procédure de wipe

Quand `DAG_VERSION` passe en MAJOR (ex: `1.x.y → 2.0.0`), l'engine refuse de démarrer sur la DB existante (migration manuelle obligatoire). **`scripts/deploy-testnet.sh --yes` ne wipe PAS** — son défaut sur "Clean Reset" est `N` pour protéger les opérateurs humains. Sans wipe, l'engine crash-loop silencieusement après le deploy "réussi".

Deux procédures correctes :

**(A) Wipe manuel + deploy non-interactif** (recommandé pour automation/CI) :
```bash
ssh -i <SSH_KEY> <USER>@<IP> \
  'cd /opt/pms && PMS_ADMIN_TOKEN=$(cat etc/pms/admin_token) \
   docker compose -f docker-compose.testnet.yml down -v --remove-orphans'
IMAGE_VERSION=v0.8.0 scripts/deploy-testnet.sh --yes <IP>
```

**(B) Deploy interactif** (humain en charge) — répondre `Y` au prompt "Clean Reset (delete ALL testnet data/volumes)?" :
```bash
IMAGE_VERSION=v0.8.0 scripts/deploy-testnet.sh <IP>   # sans --yes
```

⚠️ Le wipe est **destructif et irréversible** : RocksDB data + Caddy certs (re-générés au boot, ~30s) + Prometheus history (~30j de métriques perdues). Backup les coordinator/treasury keys avant si besoin (`$PMS_KEY_BACKUP_DIR/pms-testnet-*.json` est censé déjà l'avoir).

### Opérations courantes (sur le VPS)
```bash
# Logs
docker logs -f pms-engine-testnet
docker logs -f pms-simulator-testnet

# Status
cd /opt/pms && PMS_ADMIN_TOKEN=xxx docker compose -f docker-compose.testnet.yml ps

# Restart engine seul
PMS_ADMIN_TOKEN=xxx docker compose -f docker-compose.testnet.yml restart pms-engine

# Diagnostic OOM
docker events --since '1h' --filter container=pms-engine-testnet | grep oom
docker inspect pms-engine-testnet --format='RestartCount: {{.RestartCount}} | OOMKilled: {{.State.OOMKilled}}'
```

### Bug historique : OOM en boucle (v0.5.18, VPS 8 Go)
- **Symptôme** : Engine restart en boucle (16x), exit code 137 (SIGKILL par cgroup OOM).
- **Cause** : `mem_limit: 7g` sur un VPS 8 Go sans swap. Le simulator poussait des données en continu → mémoire montait jusqu'au kill.
- **Fix** : Upgrade VPS à 16 Go + `mem_limit: 14g` + tuning RocksDB pour 16 Go.
- **Diagnostic** : `docker events` montre l'événement `oom` juste avant le `die exitCode:137`. `docker inspect` peut montrer `OOMKilled: false` même si le cgroup a tué le process (c'est un bug connu de Docker).

### Read-only mode (safety valve, v0.7.23)
- **Mécanisme** : tâche `spawn_resource_guard_task` qui sample toutes les 5s la mémoire cgroup, le disk free, et `rocksdb.is-write-stopped` + L0 file count. Quand l'un de ces signaux franchit son seuil critique, l'engine flippe en read-only : les écritures renvoient `503 {"error": "read_only", "reason": "memory|disk|rocksdb|manual"}` avec un header `Retry-After: 30`. Les lectures continuent normalement.
- **Hystérésis** : ARM après 2 ticks consécutifs (10s) au-dessus du high watermark, DISARM après 6 ticks (30s) en-dessous du low watermark — pas de flapping. Un ARM `Manual` n'est jamais auto-clearé (l'opérateur doit explicitement `POST /admin/read-only/disarm`).
- **Endpoints opérateur** : `GET /admin/read-only/status`, `POST /admin/read-only/arm` (forçage maintenance), `POST /admin/read-only/disarm`.
- **Métriques** : `pms_engine_read_only` (gauge 0/1), `pms_read_only_rejections_total{reason}` (counter). Alert `EngineReadOnly` (5min sustained = critical).
- **Tasks pausées** quand armed : `spawn_fee_distributor_task`, `spawn_inflation_mint_task`. Les fees s'accumulent dans le pool, distribués au prochain tick clear.
- **Routes gated** : submit/block, wallet/tx/send, send-simple, NFT mint/burn, admin (faucet, distribute_fees, tokens create/mint, ledgers create/transfer, bridge/transfer, compliance freeze/unfreeze/seize/reverse).
- **Routes recovery NON gated** (l'opérateur peut les utiliser pour sortir du read-only) : `/admin/compact`, `/admin/reindex-*`, `/admin/rebuild-tips`, `/admin/purge-*`, `/admin/consolidate-utxos`, `/admin/config` **GET** (lecture seule), `/admin/api-keys` CRUD, `/admin/contracts` CRUD/toggle (CF writes, pas de blocs), `/admin/gas-pool` deposit/withdraw, `/admin/rocksdb-stats`, `/admin/read-only/*`.
- **Note (v0.16.0 P2c)** : `/admin/config` **POST** est passé en `admin_writable` (gated read-only) — il ne fait plus un write CF instantané mais **forge un `GovernanceProposal`** (bloc DAG, gouvernance timelock §4). Ce n'est plus un outil de recovery (le timelock rend les desserrages non-instantanés de toute façon). Seul le GET reste recovery.
- **Config** : `[health].read_only_guard_enabled = true` (défaut), `memory_high_watermark_pct = 90.0` (88 mainnet), `memory_low_watermark_pct = 75.0` (70 mainnet), `disk_critical_free_percent = 5.0`, `rocksdb_l0_critical_files = 100`. Désactivable pour benchmarks.
- **Pourquoi** : sans ce mécanisme, sous pression mémoire le cgroup OOM killer SIGKILL le container engine, perdant le persist channel buffer (~2K blocs au sizing v0.7.1). C'est un événement de data-loss. Le 503 graceful permet aux clients de retry et à RocksDB de drainer ses memtables avant de réautoriser les écritures.

#### Règles d'ajout d'endpoints / tâches sous read-only mode

**CRITICAL: Toute nouvelle route admin doit être catégorisée writable OU recovery — pas une troisième option.** L'omettre casse soit le read-only mode (route oubliée du gating → on continue à produire des blocs sous pression) soit la récupération (route recovery gated par erreur → l'opérateur ne peut plus sortir du read-only).

- **`admin_writable`** (gated par `require_writable`) — toute route qui produit un bloc DAG : faucet, mint, burn, transfer, distribute_fees, ledger create / transfer-ownership, bridge transfer, compliance freeze/seize/reverse/unfreeze, `POST /admin/authority/submit` (acte approuvé par l'autorité froide, 0.37.0).
- **`admin_recovery`** (NON gated) — read-only sur la DB, mutations légères CF-only, ou explicitement nécessaire pour sortir du read-only : compact, reindex, rebuild-tips, purge, consolidate-utxos, config **GET** (le POST forge un bloc gouvernance → `admin_writable` depuis v0.16.0), api-keys CRUD, contracts CRUD/toggle (CF writes, pas de blocs), gas-pool deposit/withdraw, rocksdb-stats, read-only/*, `GET /admin/authority/requests[/{id}]` (demandes d'approbation, cache RAM).
- **Test** : si la route appelle `persist_block` / `forge_and_persist` / `append_block` (direct ou indirect via SDK), elle est writable. Sinon recovery.
- **Fichier** : `crates/pms-server/src/api/routes.rs` → split `admin_writable` / `admin_recovery`.

**CRITICAL: Toute nouvelle background task qui produit des blocs DOIT vérifier `state.read_only.is_armed()` au début de chaque itération et `continue;` sinon.** Le middleware HTTP ne protège QUE les routes — les boucles de fond bypassent. Sans le check, le `fee_distributor` continuerait à produire des Reward blocks pendant que le moteur est en pression mémoire, exactement le scénario qu'on veut prévenir.

- Pattern de référence : `spawn_fee_distributor_task` et `spawn_inflation_mint_task` dans `crates/pms-server/src/api/tasks.rs`.

**CRITICAL: toute nouvelle background task doit AUSSI être spawnée dans la sandbox de test (`crates/pms-server/tests/sandbox/mod.rs`, et le mode cluster de `dag_sandbox.rs`).** La sandbox ne passe pas par `serve_api()` : elle construit son `AppState` et spawne son jeu de tâches **à la main**. Une tâche ajoutée dans `serve.rs` mais pas dans la sandbox compile, se déploie… et n'est **jamais testée** — aucune erreur, aucun test rouge, juste un comportement absent. Même classe de piège que les sites de field-init d'`AppState`. Cas réel (v0.33.0, protocole 2.9) : `spawn_sponsor_settlement_task` absente de la sandbox → le test de règlement échouait sur un timeout, sans que rien n'indique que la tâche n'avait simplement pas démarré. Les deux sites à patcher : `boot_sandbox_with` (`tests/sandbox/mod.rs`) et `boot_one_engine` / `boot_sandbox_cluster` (`tests/dag_sandbox.rs`).
- Tasks qui ne produisent PAS de blocs (metrics sampler, activity retention, consolidation diagnostic) n'ont pas besoin du check.

### Bug historique : Prometheus tué par `upgrade-testnet.sh` (v0.7.6→v0.7.10, 2026-04-27)
- **Symptôme** : `pms-prometheus-testnet` absent de `docker ps -a` après chaque upgrade ; scrape Grafana muet jusqu'à ce qu'on relance Prometheus à la main. Les 4 autres containers tournent normalement.
- **Cause racine (le vrai !)** : deux bugs cumulés dans `scripts/upgrade-testnet.sh` qui supprimaient Prometheus à chaque upgrade :
  1. `docker ps -a --filter "label=com.docker.compose.project=pms" -q | xargs docker rm -f` — supprimait **tous** les containers du projet pour nettoyer les "ghost containers", mais `$SERVICES_TO_RECREATE = "pms-engine pms-gateway pms-simulator"` ne contient pas Prometheus, donc rien ne le rebrulait après.
  2. `docker compose up -d --force-recreate --remove-orphans $SERVICES_TO_RECREATE` — le `--remove-orphans` avec un sous-ensemble des services Compose marque Prometheus comme "orphelin" alors qu'il existe bien dans le YAML.
- **Hypothèse rejetée** : "arrêt manuel + `unless-stopped` inhibé". C'est ce que j'avais documenté la première fois, à tort — le lockfile résiduel + le timing collait. Mais l'observation du run de v0.7.10 (Prometheus disparu **immédiatement après l'upgrade**, sans `docker stop` ni opérateur) a démasqué le vrai script coupable.
- **Diagnostic** : grep dans le upgrade script pour `--remove-orphans` ou `docker rm` à blast-radius large. Le lockfile résiduel est en fait juste la conséquence du `docker rm -f` (SIGKILL).
- **Fix** : `scripts/upgrade-testnet.sh` réécrit pour scoper la cleanup et le `up -d` au seul `$SERVICES_TO_RECREATE` (pas de `--remove-orphans`, pas de `xargs docker rm` global). Dans v0.7.11.
- **Bonus découvert** : le scrape config `pms-gateway` était cassé en 401 Unauthorized — le job n'envoyait pas le Bearer token alors que le gateway protège son `/metrics` avec le même `ADMIN_TOKEN` que l'engine. Fixé dans `etc/prometheus/prometheus.yml` (réutilise `credentials_file: /etc/prometheus/admin_token`).

### Bug historique : Prometheus testnet en 401 sur toutes les cibles (2026-07-09 → 0.40.1)
- **Symptôme** : `up{job="pms-engine"}` et `up{job="pms-gateway"}` à 0, `lastError: 401 Unauthorized`, aucune donnée en rétention, `groups: []` (aucune règle chargée), aucune alerte possible. Les conteneurs, eux, sont tous healthy.
- **Cause** : le testnet et le compose de test local montaient le **même** `etc/prometheus/prometheus.yml`. Le commit `dcb109a` l'a réduit pour le compose de test (sans token, règles, alerting, simulateur, cAdvisor) ; `upgrade-testnet.sh` l'a ensuite poussé sur le VPS.
- **Fix (0.40.1)** : `etc/prometheus/prometheus.testnet.yml`, monté par `docker-compose.testnet.yml` et envoyé par `{deploy,upgrade}-testnet.sh` (comme `prometheus.mainnet.yml` pour le mainnet). `prometheus.yml` ne sert plus qu'aux compose locaux. Les upgrades testnet **et mainnet** appliquent la config de monitoring via `scripts/remote/apply-monitoring.sh <env>` (`up -d prometheus alertmanager cadvisor`, `/-/reload` de Prometheus et de l'alertmanager, état des cibles ; harnais `scripts/test-apply-monitoring.sh`) ; le deploy testnet démarre aussi l'alertmanager et cAdvisor, qui ne tournaient plus. Les quatre scripts deploy/upgrade lancent `check-prometheus-config.sh` en pré-vol.
- **Garde-fou** : `scripts/check-prometheus-config.sh` (promtool + token exigé sur engine/gateway + `rule_files`/`alerting` + câblage compose/scripts). À lancer après toute modif d'un fichier `etc/prometheus/*` ou d'un compose déployé.

### Bug historique : Containers fantômes non-testnet au reboot (v0.7.13, 2026-04-28)
- **Symptôme** : Après reboot du VPS (panne réseau / OOM kernel), 4 containers (`pms-engine`, `pms-gateway`, `pms-caddy`, `pms-prometheus`) tournent avec image `:latest` (= **pre-bloom**) sur le réseau `pms-public`/`pms-internal` (sans `-testnet`), tandis que `pms-simulator-testnet` tourne sur `pms-testnet-public`. Le simulateur crash-loop avec `Cannot reach gateway at https://pms-gateway:8443/livez` parce qu'il cherche le gateway sur le mauvais réseau Docker.
- **Cause** : `/opt/pms/` contient à la fois `docker-compose.yml` (l'ancien prod) et `docker-compose.testnet.yml`. Les deux compose files utilisent le même project name (`pms`). Lors d'un précédent deploy, des containers du compose prod ont été créés (sans suffixe `-testnet`) avec leur propre `restart: unless-stopped`. Notre `upgrade-testnet.sh` crée les containers `-testnet` mais **ne supprime jamais les non-suffixés** car ils ne sont pas dans `$SERVICES_TO_RECREATE`. Au reboot, Docker auto-restarte les deux jeux, et le compose default (`docker-compose.yml`) est résolu en premier sur les noms simples → la stack stale prend le dessus.
- **Diagnostic** : `docker ps` montre des noms mixés (avec et sans `-testnet`). `docker inspect <name> --format '{{.Config.Image}}'` révèle `:latest` au lieu de `:testnet`. `docker inspect <name> --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}'` pointe vers `docker-compose.yml` au lieu de `docker-compose.testnet.yml`.
- **Fix** : `scripts/upgrade-testnet.sh` ajoute (v0.7.14) un guard pre-deploy qui `docker rm -f` les containers fantômes par nom simple (`pms-engine`, `pms-gateway`, `pms-caddy`, `pms-prometheus`, `pms-alertmanager`) avant le `up -d`. Les volumes nommés (`rocksdb_testnet_data`, etc.) survivent — pas de perte de données, juste le shell container qui est recréé proprement.
- **Recovery (sans deploy script)** : `docker rm -f pms-engine pms-gateway pms-caddy pms-prometheus pms-simulator-testnet && cd /opt/pms && PMS_ADMIN_TOKEN=$xxx docker compose -f docker-compose.testnet.yml up -d`.
- **Hardening permanent (v0.7.19)** : `scripts/{deploy,upgrade}-testnet.sh` créent maintenant un symlink `compose.yaml → docker-compose.testnet.yml` sur le VPS et renomment l'ancien `docker-compose.yml` en `.disabled`. Compose v2 préfère `compose.yaml` à `docker-compose.yml`, donc `docker compose up -d` (sans `-f`) charge automatiquement le bon fichier — l'erreur de typo qui re-créait la stack legacy est désormais impossible.

### Boot-resiliency (post-reboot)
Toute la stack a `restart: unless-stopped` (sauf simulator avec `on-failure`, by design). Au reboot du host, Docker daemon relance automatiquement les containers. Pour que ça ne re-déclenche PAS le bug ci-dessus :
1. **Aucun container fantôme** ne doit traîner dans Docker daemon. `docker ps -a` doit ne montrer que les noms `*-testnet`. Si un container sans suffixe apparaît, c'est qu'un `docker compose up -d` a été lancé avec un mauvais fichier — `docker rm -f <nom>` immédiat.
2. **`compose.yaml` symlink intact** : `ls -la /opt/pms/compose.yaml` doit pointer vers `docker-compose.testnet.yml`. Recréer si cassé : `cd /opt/pms && ln -sf docker-compose.testnet.yml compose.yaml`.
3. **`docker-compose.yml` doit rester `.disabled`** ou inexistant. Si quelqu'un le restaure (depuis git ou autre), le piège revient.
4. Smoke test post-reboot : `docker compose ps -a` doit ne montrer que les `*-testnet` et tous doivent revenir healthy en moins de 5 minutes (engine `start_period: 300s` est le plus long).
5. **Gateway recovery (sous-piège connu)** : si le gateway montre `Up (healthy)` mais que le simulator boucle avec `Cannot reach gateway` ou des 502 apparaissent dans `docker logs pms-gateway-testnet` (`Connection refused (os error 111)` vers `pms-engine:8080`), c'est un état dégradé du connection pool reqwest du gateway après reboot. **Fix : `docker restart pms-gateway-testnet`** — propre en 10 sec. Reproduit lors du test de reboot 2026-04-29 ; la cause probable est une connexion TCP marquée vivante par le pool mais en réalité morte côté engine pendant la fenêtre de bootstrap parallèle. À surveiller pour un fix de fond dans le code gateway (eviction agressive du pool sur 502, ou healthcheck upstream).

## VPS Mainnet — Infrastructure de Production (à provisionner)

**Status** : config + scripts prêts dans le repo, **pas encore déployé** (en attente d'un second VPS dédié au mainnet).

### Serveur (à provisionner)
- **Hébergeur** : IONOS VPS (recommandé : 16 Go RAM minimum, 32 Go pour confort lancement)
- **IP** : à remplir au moment du provision
- **Domaine** : `pms-network.com` (root) — Let's Encrypt via Caddy
- **User SSH** : `pms`
- **OS** : Debian 12

### Stack Docker (docker-compose.mainnet.yml)
Identique au testnet **sauf** :
- **Pas de simulator** (vrais utilisateurs uniquement, pas de stress-test producer-side)
- **Image tags semver** (`pms-node:v0.7.21`, `pms-gateway:v0.7.21`) au lieu de `:testnet` mutable — bump avec chaque release
- **Container suffix `-mainnet`** (pms-engine-mainnet, pms-gateway-mainnet, etc.)
- **Networks** : `pms-mainnet-internal` / `pms-mainnet-public`
- **Volumes** : `rocksdb_mainnet_data`, `caddy_mainnet_data`, `prometheus_mainnet_data`, `alertmanager_mainnet_data`
- **Engine `mem_limit: 12g`** (vs 14g testnet — sans simulator on a moins besoin)
- **Channel Telegram dédié "PMS Mainnet Alerts"** (même bot que testnet, chat_id différent dans `etc/alertmanager/alertmanager.mainnet.yml`)

### Différences clés de config (`config.mainnet.toml` vs `config.testnet.toml`)
| Champ | Testnet | Mainnet |
|---|---|---|
| `[network] mode` | `testnet` | `mainnet` |
| `[network] network_id` | `pms-testnet-v1` | `pms-mainnet-v1` |
| `[rocks] prefix` | `pms:test` | `pms:main` |
| `[fees] daily_inflation_interval_sec` | `120` (= 2 min, accéléré pour stress test) | `86400` (= 24h, cycle réel) |
| `[health] max_last_block_age_seconds` | `300` (5 min) | `120` (2 min — plus strict en prod) |
| `[health] min_disk_free_percent` | `10.0` | `15.0` (marge backups) |
| `[health] activity_retention_days` | `30` | `90` (audit fiscal) |
| `[health] auto_consolidate_interval_secs` | `600` | `300` |
| `coordinator_public_key` | (testnet keys) | (clés UNIQUES mainnet, NEVER reuse testnet) |

### Déploiement
- **Full deploy** (build + init coordinator) : `IMAGE_VERSION=v0.7.21 scripts/deploy-mainnet.sh [--yes] <IP> [USER] [SSH_KEY]`
- **Upgrade** (code only, preserve data) : `IMAGE_VERSION=v0.7.22 scripts/upgrade-mainnet.sh <IP> [USER] [SSH_KEY]`
- **Rollback** : `IMAGE_VERSION=v0.7.20 scripts/upgrade-mainnet.sh <IP>` — repush l'ancien tag, RocksDB data préservé.
- Avant le 1er deploy : provisionner VPS, configurer DNS `pms-network.com`, créer le channel Telegram "PMS Mainnet Alerts" et coller son `chat_id` dans `etc/alertmanager/alertmanager.mainnet.yml`.

### Checklist pre-launch
- [ ] VPS provisionné (16 Go min)
- [ ] DNS `pms-network.com` → IP du VPS (TTL 300)
- [ ] Channel Telegram "PMS Mainnet Alerts" créé + bot ajouté admin + chat_id récupéré
- [ ] `chat_id` collé dans `etc/alertmanager/alertmanager.mainnet.yml` (deux fois : pager + notify)
- [ ] Première exécution `IMAGE_VERSION=v0.7.21 scripts/deploy-mainnet.sh --yes <IP> <USER> <SSH_KEY>`
- [ ] Backup `pms-mainnet-*.json` sauvegardé sur le drive externe (jamais committé)
- [ ] Test de paging via `amtool alert add` → confirmation Telegram reçue dans le bon channel
- [ ] 24h stability run sans incidents avant ouverture aux vrais utilisateurs
- [ ] Clé Coordinator **scellée** (0.37.0 B4b) : `etc/pms/node.key.enc` + `secrets/coordinator-key-passphrase` (0600, uid 1000), aucun `node.key` en clair sur le VPS ; `.passphrase` rapatrié rangé sur un autre support que l'enveloppe ; exercice de restauration fait (`documentation/runbooks/key-custody.md`)
- [ ] Profil `closed_loop` vérifié au premier démarrage (`GET /v1/config` → `launch_profile`, genèse, `[launch.limits]`, `allowed_node_keys`). L'on-ramp fiat est interdit sous ce profil.

### Boot-resiliency mainnet
Mêmes invariants que testnet (compose.yaml symlink, no stale containers, --remove-orphans avoided), juste avec `-mainnet` au lieu de `-testnet`. `scripts/{deploy,upgrade}-mainnet.sh` les portent automatiquement.

## Related Projects

### PMS SDK (TypeScript)
- **Chemin** : `/Volumes/Crutial X9 - Macbook Erwan/Documents/Programations/Rust/pms-sdk`
- SDK TypeScript officiel pour interagir avec le réseau PMS (npm : `@empereur-rouge/pms-sdk`).
- Gestion de wallets (BIP39, secp256k1), signature de transactions, communication réseau.
- Quand l'utilisateur parle du "SDK", il s'agit de ce projet.

### Dashboard Client — Heshima Network (React + Rust)
- **Chemin** : `/Volumes/Crutial X9 - Macbook Erwan/Documents/Programations/Web/Heshima Network`
- Frontend React 19 + Vite (`pms-network-client/`) et backend Rust/Axum (`pms-network-server/`).
- Dashboard multi-utilisateur : wallets, transactions, NFTs, admin console.
- Le backend sert de proxy entre le frontend et le PMS Engine (dag-pms).
- Quand l'utilisateur parle du "dashboard" ou du "client", il s'agit de ce projet.

### Règle d'exploration des projets externes
- **OBLIGATOIRE : Toujours utiliser des sub-agents (Task tool) pour explorer ou chercher dans les dossiers du SDK ou du Dashboard.** Ne jamais lire/grep ces dossiers directement depuis le contexte principal — cela évite de polluer la fenêtre de contexte avec du code hors-scope.

## Git & GitHub

- Au début de chaque conversation, proposer de créer une branche Git pour les changements à venir.
- À la fin de la tâche, proposer de commit et merger dans `main`.
- **NEVER commit secrets, API keys, or credentials.**
- Branching : `main` (stable), `feature/<nom>`, `fix/<nom>`. Merger dans `main` quand terminé.
- Commits atomiques avec messages clairs : description brève + contexte (1-2 phrases). Référencer les issues quand applicable.
- Utiliser `gh` CLI pour les opérations GitHub.

### Multi-phase features — un commit par phase logique

Quand un changement passe par plusieurs phases distinctes (ex: implémenter la sécurité, puis l'API, puis la persistance), pousser **N commits atomiques** sur la feature branch, pas un mega-commit final :

- Chaque commit doit compiler + ses tests doivent passer.
- Chaque commit a son propre message + section dans le CHANGELOG.
- `/simplify` est lancé entre chaque phase, pas juste à la fin.
- Bisect / revert / cherry-pick deviennent possibles à granularité phase.
- Une phase peut être suspendue sans perdre le travail des précédentes (testnet déjà déployé sur la phase N-1).

Le mega-commit final est acceptable seulement pour les changements vraiment indivisibles (refactor de signature de fonction qui touche tout le repo en un coup).

## Tests

- Always create new tests or update existing ones to cover the changes made.
- Tests must validate the expected behavior independently of the implementation. Do not write tests that simply mirror the code you wrote — tests should verify correctness from the user's perspective, not confirm that your implementation runs without error.
- **CRITICAL: Show test output before validation.** Every test MUST include `println!`/`eprintln!` statements that display key values (API responses, computed results, state changes). After writing a test, run it with `cargo test <test_name> -- --nocapture` and show the full output to the user. The user validates the test based on the printed output, NOT just on whether it passes. A test that passes but produces wrong output is a bug.
- Never remove debug prints from tests after validation — they serve as living documentation and help catch regressions.

### Anti-faux-tests — règles OBLIGATOIRES (tirées de l'audit v0.9.3→v0.9.6)

**Un test qui passe quoi qu'il arrive est PIRE que pas de test** (fausse confiance). Bannir ces anti-patterns — chacun a été trouvé en production dans ce repo :

1. **Zéro assertion** : un test qui appelle une fonction puis `println!` (« n'a pas paniqué ») ne teste RIEN. Chaque test DOIT asserter une valeur de sortie ou un état réel.
2. **`matches!(...)` sans `assert!`** : le booléen est jeté → seul « une erreur a eu lieu » est vérifié. Toujours `assert!(matches!(e, Variant))`.
3. **Tester une COPIE du code de prod** : ne JAMAIS redéfinir dans le test une fonction/trait/struct/handler qui duplique la prod (ex: un `is_ip_allowed` local, un `FakeStore` + handler ré-implémenté). Appeler le VRAI code (router/adapter/handler réel via testkit). Sinon une régression de prod reste verte.
4. **Tautologie `f(x) == f(x)`** : ne pas re-dériver l'« attendu » avec la MÊME formule que la prod (ex: reconstruire `FeePolicy::new(...)`, réutiliser `DEFAULT_DIVISOR` des deux côtés). Asserter une **valeur golden hardcodée indépendante** (fee `0.1500001`, reward `0.010948905109`, clés obfusquées documentées).
5. **Assertion trop molle** : `assert!(res.is_ok())` sans vérifier la valeur ; `status==200` sans le body ; `json1==json2` (passe si les deux régressent à `"0"` — exactement le bug « 0 EDN »). Asserter la VALEUR exacte (montant, balance, code).
6. **Rejet sans prouver POURQUOI** : un test « rejeté » doit asserter la RAISON (code d'erreur stable / message), sinon il peut être rejeté pour une raison non-liée (body malformé, IP, méthode). Ex: `1030` (IP) vs `1001` (token) ; « signature verification failed » (vrai vérificateur) vs court-circuit signature-vide.
7. **Guard rendant l'assertion inatteignable** : `if status.is_success() { assert... }` — si le happy-path n'est pas atteint, 0 assertion s'exécute. Garantir le chemin OU asserter explicitement le mode d'échec.

**Vérification OBLIGATOIRE après écriture/modif d'un test :**
- Le lancer ISOLÉ (`cargo test -p <crate> --test <file> <name> -- --nocapture`) et montrer la sortie. Un test qui ne COMPILE pas ou ne s'exécute pas est invisible en CI — `bridge_test`/`bridge_e2e`/`addr_activity` sont restés morts (non-compilants → jamais exécutés) pendant des mois, ratés par une revue qui lit sans exécuter.
- Confirmer que les assertions s'exécutent vraiment (non court-circuitées).

**Garder les tests verts quand on DURCIT la validation / l'auth / le protocole :**
- Tout durcissement (validation tx canonique `validate_transaction_full`, single-writer, autorité de mint, auth admin, `protocol_version`, schéma DB) DOIT mettre à jour, dans le MÊME commit, TOUS les tests qui forgent des blocs/tx/requêtes admin. Sinon rot silencieux (v0.9.0 a laissé des dizaines de tests rouges découverts seulement en v0.9.3+).
- Réflexe après un tel changement : `grep` les tests qui forgent `TxUtxo`/`Mint`/`BridgeLock`/admin POST et re-signer / re-câbler. Helpers de référence : `sign_tx_inputs` (un `Unlock`/input signé sur `tx.signing_message`), `post_json_admin` + `setup_admin_ctx` (token admin), `make_test_ctx_with_admin` (node_wallet = coordinateur).

**Ne PAS hand-builder `Settings`/config dans les tests :**
- Un `pms_config::Settings { ... }` champ-par-champ casse à CHAQUE ajout de champ (`health`, `auto_reindex_activity_items`, `AAD.binding`, `SecretSettings.*` ont tué la compil de plusieurs tests → morts). Utiliser un helper testkit (`make_test_app`, `make_test_state`, `make_test_ctx*`). Si un literal complet est inévitable, terminer par `..Default::default()` et utiliser `HealthSettings::default()` pour les sous-structs.

**Lancer la suite PAR CRATE, pas `cargo test --workspace` :**
- Sur le FS externe (`/Volumes/Crutial X9 ...`) + parallélisme maximal, `--workspace` a des flakes I/O transitoires (lecture config silencieusement droppée → `missing field rocks`). `cargo test -p <crate>` est fiable. Forcer la config si besoin : `PMS_CONFIG=$(pwd)/etc/config/config.dev.toml`. Réduire `--test-threads` pour les tests P2P timing-sensibles.
- **Outil : `bash scripts/run-tests.sh`** lance toute la suite crate-par-crate (PMS_CONFIG posé, simulateur hors-workspace inclus) et renvoie un résumé PASS/FAIL + code de sortie non-nul si un échec. C'est LA réponse à « est-ce que la suite est verte ? » — la relancer après tout changement de tests/validation. Options : `--release`, `--ignored` (sandbox/bench/docker), `-p <crate>`.

### Dual-Layer Consistency (RAM + RocksDB)
- **CRITICAL: Tout fix appliqué sur une couche (RAM DAG) DOIT être vérifié et appliqué sur l'autre couche (RocksDB) si la même logique existe.**
  - Exemple historique : `prune_oldest()` (RAM) a été corrigé pour protéger le dernier tip (commit `9e2922f`), mais `trim_tips()` et `remove_tip()` (RocksDB) n'ont pas reçu la même protection → bug silencieux en production (frais bloqués pendant des heures).
- Quand un bug est corrigé dans `crates/pms-core/src/concurrent_dag/` (module directory), vérifier systématiquement `crates/pms-storage/src/rocks_store/` (et vice-versa).
- **Tests de boundary/edge-case obligatoires** : toujours tester les scénarios limites (dernier élément, liste vide, overflow) — pas seulement le cas nominal. Les bugs critiques se cachent dans les edge cases que les tests "happy path" ne couvrent pas.

### DAG Sandbox — Tests d'intégration production-like

Le module `crates/pms-server/tests/sandbox/mod.rs` fournit un **moteur PMS complet en in-process** (LedgerManager, EventBus, fee distribution, garde du profil de lancement) pour les tests d'intégration ; un fichier de test l'inclut par `mod sandbox;` (`dag_sandbox.rs`, `closed_loop_profile.rs`, `edenite_e2e.rs`). C'est le lab de référence pour valider les fonctionnalités end-to-end. `boot_sandbox_with(SandboxOptions)` démarre une variante (section `[launch]` remplacée, P2P, trésorerie = wallet de l'opérateur) ; tous les tests d'un même binaire doivent utiliser les mêmes options (`PMS_CONFIG` est une variable de processus).

**Commande d'exécution :**
```bash
# Tous les tests sandbox (release, ignored, avec output)
cargo test --release -p pms-server --test dag_sandbox -- --ignored --test-threads=4 --nocapture
```

⚠️ **`--test-threads=4` est OBLIGATOIRE sur le FS externe (`/Volumes/Crutial X9 …`).**
Sans lui, la suite sandbox échoue en masse sur `Error: missing field \`rocks\`` —
c'est le flake I/O déjà documenté pour `cargo test --workspace` (lecture de config
transitoirement droppée sous parallélisme maximal), **PAS une régression du code**.
Observé le 2026-07-20 : 11 échecs à parallélisme par défaut, 50/50 verts à
`--test-threads=4`, sur le même commit. Toujours re-tester à parallélisme réduit
avant de conclure à une régression.

```bash
# Un test spécifique
cargo test --release -p pms-server --test dag_sandbox test_edn_transfer_fee_flow -- --ignored --nocapture
```

**Quand utiliser la sandbox :**
- Validation de fee distribution (PMS et EDN) sur main et custom ledgers.
- Tests de smart contracts (transfer fees, token burn → `MintNative`).
- Vérification des endpoints supply/balance avec filtrage d'assets.
- Tout scénario nécessitant un moteur complet (multi-ledger, gas pool, contracts).

**Benchmark TPS :**
- `crates/pms-server/tests/local_bench.rs` — mesure le TPS brut du moteur DAG (10K+ TPS prouvé).
- Commande : `cargo test --release -p pms-server --test local_bench -- --ignored --nocapture`

**Quand écrire un nouveau test sandbox :**
- Tout bug découvert en production doit d'abord être reproduit dans la sandbox avant d'être corrigé.
- Toute nouvelle fonctionnalité touchant les transactions, fees, contracts, ou ledgers doit avoir un test sandbox.
- Réutiliser les helpers existants de `Sandbox` (`create_ledger`, `faucet_mint`, `send_simple`, `burn_nft_simple`, `distribute_fees`, `get_balance`, `get_asset_balance`, `get_supply`, `send_asset`, `register_contract`).

## Edenite Game Engine (Simulator)

**Depuis 0.36.0 B1e, le jeu est servi par `global-pms/edenite-pms`** (dépôt frère, Axum + Postgres) : il possède les règles des cubes ci-dessous, émet les cubes (clé du service = propriétaire du ledger `eden`) et règle les EDN par lots `GameSettle`. Le simulateur n'est plus qu'un générateur de charge : ses agents font émettre leurs cubes par le service, les brûlent sur le moteur avec leur clé, déclarent le bloc de burn au service, puis s'échangent l'EDN reçu.

### Fichiers clés
- Façade du jeu côté simulateur : `tools/simulator/src/game.rs` ; client du service : `tools/simulator/src/edenite.rs`
- Bootstrap funder (cubes initiaux par le service) : `tools/simulator/src/agent/funder.rs`
- Configs : `tools/simulator/simulator.{dev,docker,testnet}.toml` (`[[simulation.games]]` : `service_url`, `service_token = "env:EDENITE_GAME_TOKEN"`)
- Règles des cubes : `edenite-pms/src/rules.rs` ; déploiement testnet : `documentation/runbooks/edenite-deploy.md`

### Attributs de cube — Obfuscation SHA256
- Les attributs (`weight`, `size`, `density`) sont **obfusqués** dans le JSON `extra` du NFT.
- Algorithme : `SHA256("pms-cube-attrs-v1" || attr_name)[..8]` → 16 hex chars.
- Clés obfusquées : `weight` → `e6c84244b96fe92d`, `size` → `7f41d7f9c843a618`, `density` → `c0d4a83995fb0edb`.
- L'ancien contrat `edenite-cube-burn` (retiré, 0.36.0 B1c) lisait ces clés ; `edenite-pms` produit les mêmes.

### Ranges d'attributs
| Attribut | Range | Unité | Décimales |
|----------|-------|-------|-----------|
| weight | 1.0 – 30.0 | kg | 2 |
| size | 0.5 – 5.0 | cm | 2 |
| density | 0.1 – 1.0 | — | 2 |

### Formule de reward
```
EDN = (weight × size × density) / divisor
```
- **Divisor** : `13,700` (configuré dans `[game].divisor` d'`edenite-pms`).
- Produit moyen par cube : ~23.44 → ~0.00171 EDN/cube.

### Calibration économique (9 cubes/min, 10h/jour)
| Période | Cubes | EDN |
|---------|-------|-----|
| 1 minute | 9 | ~0.0154 |
| 1 heure | 540 | ~0.924 |
| 1 jour (10h) | 5,400 | ~9.24 |
| 1 mois (30j) | 162,000 | ~277 |

### Système de rareté — 6 tiers
Tirage sur 100,000,000. La rareté est **purement cosmétique** — elle n'affecte PAS la formule de reward.

| Tier | Probabilité | Leading zeros dans token_id |
|------|-------------|----------------------------|
| Basic | 99.9% | 0 |
| Common | 0.09% | 1 |
| Uncommon | 0.009% | 2 |
| Rare | 0.00099% | 3 |
| Legendary | 0.000009% | 4 |
| Unique | 0.000001% | 5 |

- Le `token_id` fait 64 hex chars. Le premier char non-zero est garanti `1-f` (pas d'ambiguïté entre tiers).
- Exemple Rare : `000e8c1d5f7a...` (3 leading zeros).

### Service de jeu `edenite-pms` (0.36.0 B1d)
Les règles des cubes vivent dans le dépôt frère `global-pms/edenite-pms` (Axum + Postgres) ; le simulateur n'en a plus de copie (B1e). L'e2e réel `crates/pms-server/tests/edenite_e2e.rs` lance le binaire contre la sandbox `closed_loop` : `../edenite-pms/scripts/e2e.sh` (Docker requis pour Postgres). La config d'un ledger custom (interrupteur `game_settlement`, `SetGamePolicy`) se gouverne par `/l/{id}/admin/governance/*`.

### Contrats smart
Le simulateur n'enregistre plus aucun contrat (B1e) : le frais de transfert d'`eden` est optionnel dans l'amorçage d'`edenite-pms` (`[transfer_fee]`). Sur le testnet, le contrat **`eden-transfer-fee`** (`OnTransfer` → 5% → coordinator) enregistré auparavant reste en base.

**Depuis 0.36.0 (B1c), un burn de cube ne crédite plus d'EDN par le moteur.** L'action `AccumulateRefund` est retirée : `POST /admin/contracts` la refuse (400), plus aucun contrat ne s'exécute sur un burn de NFT, le pool de frais ne porte plus de remboursements. L'ancien contrat **`edenite-cube-burn`** (`OnNftBurn{cube}` → `AccumulateRefund{edenite, AttributeFormula}`) reste lisible en base sur le testnet mais inerte. Les gains de jeu passent par `GameSettle` (service `edenite-pms`, phases B1d/B1e) — cf. `docs/GAME_SETTLEMENT.md`.

Les handlers 409 (already exists) sont idempotents. **Attention** : le `contract_id` est `SHA-256(name + trigger + actions)` — si les actions changent (ex: nouveau divisor), un NOUVEAU contrat est créé au lieu de mettre à jour l'ancien. Il faut alors désactiver l'ancien via `PUT /admin/contracts/{id}`.

## Critical Patterns

Règles impératives tirées de bugs production. Chaque pattern documente un piège récurrent.

### Supply/Balance API — Filtrage par asset

- **Quand un endpoint balance/supply reçoit un `asset_id`** (ex: `?asset_id=edenite`), toujours utiliser `balance_by_address_and_asset(address, asset_id)` et NON `balance_by_address(address)`.
- `balance_by_address()` retourne la balance PMS native, ignorant le filtre asset → le dashboard affiche "0 EDN" alors que la supply est > 0.
- **Fichier de référence** : `crates/pms-server/src/api_fn/supply.rs`.
- **Bug historique (v0.5.18)** : le dashboard montrait "0 EDN" pour tous les wallets car l'endpoint supply utilisait `balance_by_address()` au lieu de `balance_by_address_and_asset()`.

### Contract Store — Custom Ledgers

- **`AppState.contract_store` pointe TOUJOURS vers le RocksDB main.** Pour évaluer les transfer fees sur un custom ledger, utiliser `state.contract_store`, JAMAIS `state.store`.
- `state.store` peut être le store du custom ledger (via `LedgerInstance`), qui ne contient PAS les contrats.
- **Fichier de référence** : `crates/pms-contracts/src/engine.rs` → `evaluate_transfer()`, called from `crates/pms-server/src/api_fn/tx_helpers/` modules.
- **Bug historique (v0.5.10)** : les transfer fees étaient à 0 sur les custom ledgers car `state.store` (le store du ledger eden) était utilisé pour chercher les contrats, qui n'existent que dans le store main.

### UTXO Delta — Plain vs Encrypted Payloads

- `persist_block()` construit un `UtxoDelta` pour les payloads **plain** (transactions normales). Pour les payloads **encrypted**, le delta est `None`.
- Après `persist_block()`, appeler `apply_utxo_delta()` UNIQUEMENT pour les payloads encrypted. Les payloads plain ont déjà leur delta appliqué dans `persist_block` → double-comptage de la supply si appliqué deux fois.
- `UtxoFlatItem` DOIT inclure le champ `asset_id` — son absence cause un balance de 0 quand on filtre par asset.
- **Fichier de référence** : `crates/pms-storage/src/rocks_store/dag_storage_impl.rs` → `persist_block()`.
- **Bug historique (v0.5.15)** : la supply était doublée car `apply_utxo_delta()` était appelé pour les payloads plain ET dans `persist_block`.

### Config `Default` — derived vs serde (footgun)

**CRITICAL: Toute struct config avec des champs `#[serde(default = "fn")]` ne doit PAS dériver `#[derive(Default)]`.** Le `Default` DÉRIVÉ met chaque champ à sa valeur zéro (`usize::default()=0`, `bool=false`, `Vec=∅`), qui **DIVERGE** du défaut serde. En production la config vient de la désérialisation serde (valeurs correctes), mais tout `Struct::default()` construit EN MÉMOIRE (tests, constructeurs internes, `..Default::default()`) hérite des mauvaises valeurs — silencieusement.

- **Règle** : implémenter `Default` MANUELLEMENT en déléguant aux MÊMES fonctions que les `#[serde(default = "...")]`. Pattern de référence : `impl Default for P2pConfig` et `impl Default for HealthSettings` dans `crates/pms-config/src/config.rs`.
- **Bug historique (v0.9.6)** : `P2pConfig::default()` (dérivé) → `max_connections=0` → le listener P2P rejette TOUTE connexion (`conn_semaphore` à 0 permis → socket fermé avant handshake → « eof before hello » côté client) ; `per_peer_queue_cap=0` → `mpsc::channel(0)` panique à la connexion d'un peer. Toute la suite `pms-network` était rouge à cause de ça.
- **Symptôme** : un `*::default()` de config qui se comporte mal (rejets, panics, valeurs à 0/vide là où la config TOML donne autre chose) → suspecter le derived-Default-vs-serde-default.
- **Au moindre ajout** d'un champ `#[serde(default = "...")]` à une struct config : ajouter le champ AUSSI à son `impl Default` manuel (le compilateur le force si la struct ne dérive pas Default).

### State-divergence vs transient errors (client-side cache)

**CRITICAL: Quand un client (simulateur, SDK, dashboard, agent) maintient un état local qui mirror un état distant, après une erreur RPC il faut DISCRIMINER state-divergence (le local est obsolète) de transient (le RPC a juste raté).** Les traiter pareil = restore le local sur 404 = ghost references = perma-loop.

- **State-divergence** = `404 Not Found`, `"not found"`, `"already burned"`, `"already spent"`, `"unknown <X>"` dans la réponse. Le serveur affirme que l'état distant est différent du local. **Action : drop le local, ne pas restore.** Le client re-synchronisera sur l'opération suivante.
- **Transient** = `network error`, `5xx`, `connection reset`, `timeout`. Le serveur n'a pas pu répondre, l'état distant peut très bien être inchangé. **Action : restore le local, retry plus tard.**
- **Pattern de référence** : `tools/simulator/src/agent/random.rs::game_tick` (burn handler, v0.7.22). Avant : restore unconditionnel sur Err → 1.35M burn 404s, TPS testnet 50→3 blk/s. Après : `is_state_divergence = err.contains("404") || err.contains("not found") || err.contains("already burned")` → drop ghost cube_ids, agent re-mint au prochain tick.
- **Bug historique (v0.7.22, 2026-05-01)** : engine restart à 00:04 UTC laisse les agents simulator avec des `cube_ids: Vec<String>` que le serveur ne connaît plus. Toute tentative de burn 404. La logique précédente "restore on Err" maintient les ghost IDs en RAM → chaque tick re-tente, re-404, re-restore, ad infinitum.
- **Où ça peut bite** : SDK qui cache `wallet_state.utxos` (un UTXO peut être spent côté serveur après un crash → 404 au prochain spend → drop le UTXO, ne pas restore), dashboard qui cache `nft_ownership` (NFT peut être burned hors session → 404 au prochain hover → drop), agent qui cache `subscription_state` (subscription peut être expired → drop, ne pas retry indéfiniment).

### API Errors — Stable numeric codes (anti-enumeration)

**CRITICAL: Toute erreur HTTP renvoyée par un handler DOIT passer par `ApiError` (`crates/pms-server/src/api_error.rs`).** Pas de `anyhow::bail!` direct dans les chemins financiers / crypto / auth — le message public DOIT être vague pour ces catégories pour empêcher l'enumération de l'état du moteur via les error strings.

- **Wire format** : `{"code": NNNN, "message": "..."}`. Les SDK clients branchent sur le `code` numérique, pas sur le message.
- **Catégories** :
  - `1xxx` auth/authz — vague public
  - `2xxx` validation requête — spécifique OK (no info leak)
  - `3xxx` état/business (balance, UTXO, ledger, contract) — vague public
  - `4xxx` crypto/sécurité (signature, replay, encryption) — vague public + status 401 anti-timing
  - `5xxx` resource/quota — vague public
  - `9xxx` internal — jamais de stack trace / RocksDB error verbatim
- **Documentation source** : [documentation/api/error-codes.md](documentation/api/error-codes.md) — grille complète + alertes Prometheus + roadmap migration.
- **Métrique de dette** : `pms_api_errors_total{code="9999"}` — chaque incrément = un handler renvoie encore `anyhow::Error` générique, à migrer.

#### Règle d'ajout d'un nouveau code

1. Ajouter une variant à `ApiError` dans `crates/pms-server/src/api_error.rs`.
2. L'inscrire dans **les 4 match exhaustifs** : `code()`, `http_status()`, `public_message()`, `internal_detail()`. Le compilateur force la complétude.
3. Ajouter le code au test `codes_are_unique` (panique sur doublon).
4. Mettre à jour la grille dans [documentation/api/error-codes.md](documentation/api/error-codes.md).
5. Si la variant transporte des champs sensibles (adresse, montant, raison crypto), ajouter un cas dans `public_message_never_leaks_internal_detail` qui vérifie qu'aucun substring du `internal_detail` n'apparaît dans le `public_message`.

#### Règle de migration d'un handler

Quand tu touches un handler qui retourne encore `anyhow::Error` ou un `(StatusCode, Json(json!({"error": "..."})))` ad hoc :
1. Identifier les chemins d'erreur du handler (insufficient balance, invalid signature, not found, etc.).
2. Mapper chacun à une variant `ApiError` existante OU créer la variant si elle manque (cf. règle d'ajout).
3. Remplacer `anyhow::bail!("insufficient balance for ...")` par `Err(ApiError::InsufficientBalance { addr, asset_id, requested, available })?`.
4. Le `IntoResponse` de `ApiError` log automatiquement le détail interne via `tracing` ET incrémente `pms_api_errors_total{code}` — pas besoin de tracing manuel à côté.
5. Ajouter un test sandbox qui assert `body["code"] == NNNN` pour au moins un chemin d'erreur du handler migré.

**Ordre prioritaire de migration** (high-value financial / crypto paths) : `wallet_send_simple` → `wallet_send_tx` → `prepare_tx` → `nft_mint`/`nft_burn` → `admin_mint_token`/`admin_create_token` → `submit_block` → `compliance/{freeze,seize,reverse}`. Voir la roadmap dans [error-codes.md](documentation/api/error-codes.md) pour les codes attendus par handler.

### AppState field additions — audit obligatoire de tous les call sites

Quand tu ajoutes un champ à `AppState` (`crates/pms-server/src/api/state.rs`), audite TOUS les sites qui le construisent par field-init :

```bash
grep -rn "AppState {" crates/ tools/ bin/
```

Sites attendus aujourd'hui :
- `crates/pms-server/src/api/serve.rs` (production)
- `bin/src/main.rs` (internal API path)
- `crates/pms-testkit/src/app.rs` (3 helpers de test)
- `crates/pms-server/tests/sandbox/mod.rs` (`boot_sandbox_with`) et `crates/pms-server/tests/dag_sandbox.rs` (`boot_one_engine`, mode cluster)
- `crates/pms-server/tests/{automated_distribution_test,local_bench,history_separation_test}.rs`

Le compilateur attrape via `cargo check --workspace --tests`, mais **`bin/main.rs` ne tombe que via `cargo build --bin bin`** (cf. règle pre-deploy dans `## VPS Testnet`). Inclure le patch des N sites dans le **même commit** que l'ajout du champ — laisser un seul site cassé bloquera le commit suivant.

Cas réel : v0.8.0 — `webhook_store: WebhookStore` ajouté à AppState. 8 fichiers à patcher. Le smoke pre-deploy a attrapé `bin/main.rs` qui avait été oublié.

Alternative à long terme : refactor `AppState` en builder pattern. Pour l'instant, cohabite avec le field-init.

## Versioning

**CRITICAL: Ne jamais oublier de mettre à jour les versions concernées lors d'une modification du code.**

Le projet utilise **5 systèmes de version** distincts. Lors de chaque changement, identifier lesquels sont impactés et les bumper :

### 1. Software Version (`Cargo.toml`)
- Fichier : `bin/Cargo.toml` et les workspace members concernés.
- Suit le **Semantic Versioning** : MAJOR (breaking) / MINOR (feature) / PATCH (bugfix).
- **OBLIGATOIRE : Chaque commit/merge sur `main` DOIT incrémenter la version.** Pas de commit sans bump de version.

### 2. DAG Protocol Version (`DAG_VERSION`)
- Fichier : `crates/pms-storage/src/migrations.rs` → constante `DAG_VERSION`.
- Suit le **Semantic Versioning**. Contrôle la compatibilité du protocole DAG.
- À incrémenter quand la structure des blocs, le format des transactions, ou la logique de consensus change.
- **MAJOR** = breaking (migration manuelle requise), **MINOR/PATCH** = auto-migrating.

### 3. Schema DB Version (`CURRENT_VER`)
- Fichier : `crates/pms-storage/src/migrations.rs` → constante `CURRENT_VER`.
- Entier incrémental (actuellement `5`). Contrôle les migrations RocksDB.
- À incrémenter **avec une nouvelle fonction `mig_X_to_Y()`** dans `crates/pms-storage/src/rocks_store/migration.rs` dès qu'un column family, un index, ou le schéma de stockage change.

### 4. P2P Protocol Version (`protocol_version`)
- Fichier : `crates/pms-config/src/config.rs` → champ `Network.protocol_version`.
- Utilisé dans les messages `Hello` et `Block` du réseau P2P.
- À incrémenter quand le format des messages réseau change.

### 5. API Version (`API_VERSION`)
- Fichier : `crates/pms-server/src/api_fn/version.rs` → constante `API_VERSION`.
- Entier incrémental (actuellement `1`). Contrôle la compatibilité de l'API REST.
- À incrémenter quand : un endpoint est ajouté/supprimé/modifié, le format d'une requête/réponse change, ou un comportement d'endpoint change.
- Exposé via `GET /v1/version` dans le champ `api_version`.
- **OBLIGATOIRE : Chaque modification touchant les routes, handlers, ou formats de l'API DOIT bumper `API_VERSION`.**

### Règles générales
- Le bump de version doit être inclus dans le **même commit** que les changements associés.
- En cas de doute, vérifier quel(s) système(s) de version sont impactés avant de commit.

## Changelog

**OBLIGATOIRE : À la fin de chaque conversation ayant produit des changements de code, mettre à jour `CHANGELOG.md`.**

- Ajouter les changements dans la section de la version en cours (la plus haute dans le fichier).
- Si la version est en développement (branche feature), utiliser `[X.Y.Z] - Unreleased`.
- Catégoriser les entrées : `### Added`, `### Fixed`, `### Performance`, `### Changed`, `### Removed`, `### Infrastructure`.
- Chaque entrée doit être concise mais suffisamment détaillée pour comprendre le changement sans lire le code.
- Inclure le scope entre parenthèses quand pertinent : `- **fix(storage)**: description`.
- Mettre à jour le tableau `Version History` en bas du fichier quand une nouvelle version est finalisée.

## Documentation — Manuel d'Instruction du Projet

**CRITIQUE : Ce projet est construit par IA. L'utilisateur ne peut pas suivre tous les changements. La documentation sert de manuel d'instruction et DOIT être maintenue à jour.**

Le projet utilise **deux systèmes de documentation complémentaires** :

### 1. Obsidian Vault — Documentation fonctionnelle (`documentation/`)

Le dossier `documentation/` est un **vault Obsidian**. Il contient la documentation haut-niveau : architecture, fonctionnalités, références, et API.

**Conventions Obsidian obligatoires :**
- Utiliser les **wikilinks** `[[nom-du-fichier]]` pour les liens internes entre fiches.
- Ajouter des **tags** en haut de chaque fiche : `#feature`, `#architecture`, `#reference`, `#api`.
- Le fichier `documentation/MOC.md` (Map of Content) est l'index principal — le mettre à jour quand une fiche est ajoutée.
- Les fiches de fonctionnalités vont dans `documentation/features/`.
- Les fiches d'architecture vont dans `documentation/architecture/`.
- Les références techniques vont dans `documentation/reference/`.
- La doc API reste dans `documentation/api/`.

**Structure obligatoire de chaque fiche fonctionnalité :**

```markdown
---
tags: [feature]
created: YYYY-MM-DD
updated: YYYY-MM-DD
version: vX.Y.Z
---

# Nom de la Fonctionnalité

## Résumé
Description concise : ce que fait la fonctionnalité et pourquoi elle existe.

## Configuration
Comment activer/configurer (TOML, env vars, runtime hot-swap).

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-server` | `src/api_fn/compliance.rs` | Endpoints API REST |
| ... | ... | ... |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| ... | ... | ... |

## Endpoints API (si applicable)

| Méthode | Path | Description |
|---------|------|-------------|
| ... | ... | ... |

## Interactions
Liens vers les fonctionnalités liées : [[fee-distribution]], [[multi-ledger]], etc.
```

**Fiches obligatoires :**

| Catégorie | Fiches |
|-----------|--------|
| **Infrastructure** | Server/Engine, Gateway, Storage/RocksDB, Config System, P2P Network, Event System, Metrics & Monitoring, Deployment & Operations |
| **Données** | UTXO System, Wallet & Encryption, Token System, Block Payloads |
| **Protocole & Consensus** | Validation & Consensus, Milestones & Finality |
| **Fonctionnalités** | Compliance, Smart Contracts, Economics, Bridge, Activity System, Fee Distribution, NFT System, Multi-Ledger, Wallet Factory, API Key Authentication, DAG Pruning, Simulator/Game Engine, Node Rewards, Streaming API (SSE) |

### 2. rustdoc — Documentation technique du code

Chaque crate, module, struct, enum, trait, et fonction publique DOIT avoir une doc-comment (`///` ou `//!`).

**Règles rustdoc :**
- `//!` en haut de chaque `lib.rs` et `mod.rs` : description du crate/module, son rôle dans l'architecture.
- `///` sur chaque item public : structs, enums, traits, fonctions, constantes.
- Inclure des `# Examples` dans les doc-comments quand c'est pertinent.
- Les types financiers (Amount, FeePolicy, etc.) doivent documenter les invariants et précisions.
- Générer avec `cargo doc --no-deps --open` pour vérifier.

### Règle de mise à jour
- **OBLIGATOIRE : À la fin de chaque conversation ayant produit des changements de code :**
  1. Mettre à jour les fiches Obsidian des fonctionnalités impactées (date `updated`, crates, fonctions).
  2. Mettre à jour `[[MOC]]` si une nouvelle fiche a été créée.
  3. Ajouter/mettre à jour les doc-comments rustdoc sur le code modifié.
