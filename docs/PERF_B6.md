# B6 — Performance : plafond tenu, limite, et ce que coûte chaque palier

Rapport de la phase B6 du plan `closed_loop` (0.39.0), mesuré le
2026-12-22.

**Où les chiffres ont été mesurés.** Tout tourne sur la machine de
développement, faute de machine propre et séparée :

- Apple M4 Pro, 14 cœurs (10 performance et 4 efficacité), 24 Go de RAM,
  SSD NVMe interne, macOS 26.6 ;
- le client de charge tourne **dans le même processus** que le moteur ;
- RocksDB y est en Direct I/O macOS, et non Linux comme sur le VPS.

Ce ne sont donc pas les chiffres du VPS de testnet (8 vCores, 16 Go, NVMe
480 Go) : un vCore de VPS est en général plus lent qu'un cœur M4 Pro, d'un
facteur que ce banc ne mesure pas.

**Le même banc se relance sur le VPS en une commande**, voir
« Reproduire ».

Rapports bruts : `docs/perf-b6/*.json`. Banc :
`crates/pms-server/tests/perf_b6.rs` et `scripts/perf-b6.sh`.

## 1. En bref

| Question | Réponse mesurée |
|---|---|
| 4 000 tx/s soutenus ? | **Oui**, sur les trois chemins. Chemin HTTP de production : 100 %, p50 2,7 ms, p99 6 ms, 2,7 cœurs |
| Plafond du moteur seul (`persist_block`) | **≈ 25 000 tx/s** avec 4 M d'UTXOs |
| Plafond du chemin HTTP (`/wallet/tx/send`) | **≈ 14 500–15 000 tx/s** ; 15 000 offerts tiennent à 100 % (p99 140 ms), 20 000 offerts donnent 14 517 |
| Ce qui limite le moteur | L'écriture RocksDB de fond. L'attente du canal vers l'écrivain monte à 10,9 ms par bloc ; validation et RAM restent à 0,1 ms |
| Ce qui limite le chemin HTTP | Le CPU : 12,7 cœurs sur 14 occupés, client compris |
| Profil de jeu B1 | 8 000 transferts/s **et** 1 280 paiements de jeu/s ensemble : 25 281 mises à jour de solde/s, aucun refus |
| Ce qui limite vraiment un débit **soutenu** | **Le disque** : ≈ 4,1 Ko par transfert sur le chemin de production (bloc chiffré), 2,7 Ko en clair, jamais élagués. 4 000 tx/s, c'est ≈ 1,4 To par jour : un disque de 480 Go est plein en ≈ 8 h |
| Correctif appliqué | Plafond du journal d'écriture de RocksDB (`max_total_wal_size_mb = 1024`) : 20 Gio de WAL en moins, débit inchangé |

**Aucune promesse à 20 000 tx/s.** Le moteur seul les tient sur cette
machine, mais le chemin HTTP plafonne vers 14 500 tx/s, et 20 000 tx/s
écriraient environ 7 To par jour.

## 2. Le banc

Le moteur est complet, en process : la sandbox, avec `LedgerManager`, les
tâches de fond et le vrai routeur HTTP.

**Configuration** :

- profil `closed_loop`, genèse de 10¹¹ PMS sur le wallet de l'opérateur ;
- pas de limites de transfert : elles ne sont pas l'objet de la mesure ;
- RocksDB avec les valeurs par défaut du moteur (16 Mio × 3 memtables par
  famille, cache de 512 Mio) ; WAL plafonné à 1 024 Mio pour les runs HTTP
  et de jeu.

**Précharge** : 1 à 4 millions d'UTXOs.

- **Adresses chaudes** : 64 adresses portent les UTXOs qui seront dépensés,
  de 15 000 à 47 000 chacune.
- **Fond** : 1 à 4 M d'UTXOs répartis sur 100 000 à 1 000 000 détenteurs.
- La trésorerie éclate la genèse en transactions de 63 outputs, en 64
  chaînes parallèles, par le vrai `persist_block`.

**Charge en boucle ouverte.** Chaque transaction a une heure prévue,
`k / débit`. Sa latence se compte depuis cette heure, et non depuis son
envoi : un moteur en retard voit son retard compté. Il n'y a pas de
« coordinated omission ».

**Chaque palier commence sur un RocksDB au repos** : ni compaction ni flush
en cours (`PERF_SETTLE`, §5).

| Scénario | Chemin | Transaction |
|---|---|---|
| `engine` | `persist_block` en process ; 256 chaînes de blocs du Coordinator, pré-forgés et signés avant le palier | Transfert de 1 entrée vers 2 sorties (paiement à un détenteur, rendu à l'adresse chaude, 1 de frais) |
| `http` | `POST /wallet/tx/send` avec une clé API, 256 requêtes en vol. Le serveur valide, chiffre, forge et signe le bloc | Même transfert, signé par le client avant le palier |
| `game` | Les mêmes transferts, plus `prepare` puis `settle` sur `/l/eden/v1/game/settle` avec la clé `/v1/game` d'`edenite-pms` | Lots de 64 paiements d'EDN, 20 lots/s |
| `snapshot` | `POST /admin/reserves/snapshot` puis 200 preuves en HTTP | Snapshot de passif B5 |

**Mesures de chaque palier** :

- débit tenu dans la fenêtre ;
- latence p50, p99 et max ;
- retard de l'écriture RocksDB et événements de contre-pression ;
- temps moyen de chaque étape de `persist_block`
  (`pms_persist_stage_us_total`) ;
- CPU et RSS du processus ;
- disque après compaction.

## 3. Résultats

### 3.1 Moteur seul : `persist_block`, 2,2 M d'UTXOs

`docs/perf-b6/engine-ladder-2m-utxos.json`

Les runs du moteur (§3.1, §3.2, §5) ont été faits avant le plafond du WAL,
avec la valeur de RocksDB. La comparaison du §4 montre un débit identique
avec et sans plafond.

| Offert (tx/s) | Tenu | p50 | p99 | Cœurs | µs CPU/tx | Mises à jour de solde/s |
|---|---|---|---|---|---|---|
| 2 000 | 100 % | 2,7 ms | 4,9 ms | 1,05 | 526 | 6 000 |
| 4 000 | 100 % | 2,7 ms | 4,8 ms | 1,95 | 487 | 12 000 |
| 5 000 | 100 % | 2,7 ms | 11,8 ms | 2,26 | 452 | 15 000 |
| 10 000 | 100 % | 3,0 ms | 8,0 ms | 2,70 | 270 | 30 000 |
| 20 000 | 100 % | 3,3 ms | 113 ms | 5,26 | 263 | 60 000 |

### 3.2 Plafond du moteur, 4 M d'UTXOs

`docs/perf-b6/engine-ceiling-4m-utxos.json`

| Offert | Tenu | p50 | p99 | Attente du canal d'écriture (µs/bloc) |
|---|---|---|---|---|
| 20 000 | 19 586 (97,9 %) | 3,5 ms | 726 ms | — |
| 30 000 | 25 022 (83,4 %) | 1,7 s | 4,1 s | — |
| 40 000 | 25 619 (64,0 %) | 5,6 s | 12,4 s | — |
| 60 000 | 23 773 (39,6 %) | 14,6 s | 30,9 s | 10 882 |

Le débit tenu plafonne entre 23 800 et 25 600 tx/s, quel que soit le débit
offert.

**Ce qui sature.** Un bloc passe par plusieurs étapes. Les étapes en RAM
restent stables :

- validation des UTXOs : environ 100 µs ;
- application en RAM : environ 20 µs ;
- insertion dans le DAG : environ 6 µs.

L'étape `send`, l'attente d'une place dans le canal borné vers l'écrivain
RocksDB, passe de 2,7 ms à 10,9 ms par bloc. **La limite est l'écriture
RocksDB de fond, pas la validation.**

Avec 4 M d'UTXOs au lieu de 2,2 M, 20 000 tx/s tiennent à 97,9 % au lieu de
100 %, et le p99 passe de 113 à 726 ms.

### 3.3 Chemin HTTP de production : `/wallet/tx/send`

`docs/perf-b6/http-ladder.json`, `docs/perf-b6/http-ceiling.json`. Ces runs
ont été faits avec le banc final : corps sérialisés avant la fenêtre et WAL
plafonné.

| Offert (tx/s) | Tenu | p50 | p99 | Cœurs (client compris) | µs CPU/tx |
|---|---|---|---|---|---|
| 1 000 | 100 % | 3,2 ms | 6,1 ms | 1,00 | 996 |
| 2 000 | 100 % | 3,0 ms | 6,5 ms | 1,60 | 799 |
| 4 000 | 100 % | 2,7 ms | 6,0 ms | 2,74 | 685 |
| 6 000 | 100 % | 3,0 ms | 15 ms | 4,02 | 670 |
| 8 000 | 100 % | 3,4 ms | 42 ms | 5,45 | 681 |
| 10 000 | 99,6 % | 3,6 ms | 116 ms | 6,81 | 681 |
| 12 000 | 100 % | 3,8 ms | 192 ms | 7,58 | 632 |
| 15 000 | 100 % | 8,6 ms | 140 ms | 9,06 | 604 |
| 20 000 | 72,6 % (14 517) | 3,7 s | 7,9 s | 12,67 | 634 |

**Plafond ≈ 14 500 à 15 000 tx/s ; la limite est le CPU.** Le coût est
d'environ 600 à 700 µs de CPU par transaction, client HTTP du banc compris.
C'est 2,5 fois le chemin moteur : désérialisation JSON, validation complète,
chiffrement du payload, forge et signature ECDSA du bloc.

Une première série, faite avec un banc qui resérialisait chaque corps de
requête pendant la fenêtre, donnait le même plafond (14 273 tx/s). Le
surcoût du client était donc faible.

### 3.4 Profil de jeu B1 (`closed_loop`, ledger `eden`)

`docs/perf-b6/game-b1-profile.json`

Les transferts de wallets et les règlements de jeu tournent en même temps :
20 lots/s de 64 paiements d'EDN, soit 1 280 paiements/s. Chaque lot passe
par `prepare` puis `settle`.

| Transferts offerts | Tenu | p99 | Lots tenus | p99 d'un lot | Mises à jour de solde/s | Cœurs |
|---|---|---|---|---|---|---|
| 1 000 | 100 % | 4,4 ms | 20/s | 8,0 ms | 4 281 | 0,92 |
| 4 000 | 100 % | 4,4 ms | 20/s | 6,2 ms | 13 281 | 2,71 |
| 8 000 | 100 % | 9,9 ms | 20/s | 16 ms | 25 281 | 5,31 |

Aucun lot ni transfert n'a été refusé. Le compteur
`pms_balance_updates_total` (B1e) suit la vraie charge du stockage :
1 paiement de jeu vaut 1 mise à jour, 1 transfert en vaut 3.

### 3.5 Snapshot de passif (B5)

`docs/perf-b6/snapshot-*.json`

Chaque solde est découpé en 2 à 4 parts, soit environ 3 feuilles par
détenteur (`docs/LIABILITIES_B5.md` §3).

| UTXOs | Détenteurs | Feuilles (parts) | Snapshot complet | Fichier | Rechargement à froid | Preuve HTTP | RAM en plus |
|---|---|---|---|---|---|---|---|
| 1 M | 100 129 | 299 927 | 2,7 s | 8,2 Mio | 0,4 s | p50 0,14 ms, p99 0,21 ms | ≈ 180 Mio |
| 4 M | 1 000 129 | 2 996 847 | 13,0 s | 82 Mio | 3,9 s | p50 0,16 ms, p99 0,23 ms | ≈ 690 Mio |

- **Snapshot complet** : la passe sur tous les UTXOs, le `state_root`, la
  supply, le découpage, les arbres, le fichier, la signature et l'ancrage.
- **Coût** : linéaire, environ 3,2 µs par UTXO, et environ 0,7 Ko de RAM par
  détenteur pour l'arbre gardé en cache.
- **Fichier** : une ligne par solde ; le découpage se recalcule depuis le
  sel, d'où un rechargement à froid plus long que l'écriture.
- **Sur le VPS** : un snapshot par heure coûte quelques secondes de pool
  bloquant. Au million de détenteurs, il faut prévoir environ 0,7 Go dans le
  budget mémoire de 14 Go. Après un redémarrage, la première preuve attend
  le rechargement, environ 4 s ; un seul rechargement a lieu à la fois.

## 4. Le disque : le vrai plafond d'un débit soutenu

Après compaction, avec la compression Snappy par défaut de RocksDB, un
transfert de 1 entrée vers 2 sorties occupe :

- **≈ 2,7 Ko** de fichiers SST quand le bloc est en clair (scénario
  `engine`). Mesure : 2 719 Mio pour 1,05 M de transferts,
  `engine-wal-1024.json`.
- **≈ 4,0 à 4,3 Ko** sur le chemin de production, `/wallet/tx/send` avec un
  payload chiffré. Moyenne sur toute l'échelle : 4 332 et 3 980 octets par
  transfert (`http-ladder.json`, `http-ceiling.json`).

D'un palier court à l'autre, la valeur varie beaucoup (de −0,5 à 11 Ko),
selon le moment où tombent les compactions. Seule la moyenne sur une échelle
est fiable.

Ce volume est permanent. L'élagage du DAG ne touche que la RAM
([[dag-pruning]]) ; les blocs restent dans RocksDB.

Le tableau suivant compte 4,15 Ko par transfert (chemin de production) :

| Débit soutenu | Disque par jour | Disque de 480 Go plein en (vide au départ) |
|---|---|---|
| 35 tx/s | 12,5 Go | ≈ 38 jours |
| 4 000 tx/s | 1,43 To | ≈ 8 h |
| 5 000 tx/s | 1,79 To | ≈ 6 h 30 |
| 10 000 tx/s | 3,59 To | ≈ 3 h 15 |
| 20 000 tx/s | 7,17 To | ≈ 1 h 40 |

Ces paliers sont donc des capacités de **pointe**. La moyenne qu'un disque
de 480 Go peut absorber sur un mois est d'environ **35 tx/s** (en gardant
de la marge pour le système, les sauvegardes et le WAL). Au-delà, il faut
une décision qui sort de B6 :

- archiver ou élaguer les blocs anciens sur disque ;
- ou dimensionner le stockage sur le volume quotidien visé.

### Le journal d'écriture (WAL), corrigé

Sans plafond, RocksDB garde un fichier de WAL tant que **chaque** famille de
colonnes qui y a écrit n'a pas flushé. Son plafond implicite vaut 4 × la
somme des memtables de toutes les familles : environ 12 Go dans le banc,
environ 8,6 Go sur le testnet (67 familles × 16 Mio × 2 × 4).

| | WAL sans plafond (avant) | `max_total_wal_size_mb = 1024` |
|---|---|---|
| WAL sur disque pendant la charge | jusqu'à **20 Gio**, puis chute à 1,8 Gio | ≤ **750 Mio** |
| Tenu à 5K / 10K / 20K tx/s | 100 / 100 / 100 % | 100 / 100 / 99,9 % |
| p99 à 20K | 188 ms | 152 ms |
| SST par transfert | ≈ 2,6 Ko | ≈ 2,7 Ko |

Rapports : `engine-wal-default.json`, `engine-wal-1024.json`.

Le plafond ne coûte rien en débit. Il retire des dizaines de Go de pointe de
disque et raccourcit la reprise après un arrêt, qui rejoue le WAL.

- **Réglage** : `[rocks] max_total_wal_size_mb`.
  - Défaut **1024** dans le code ; la valeur est aussi écrite en clair dans
    `config.testnet.toml` et `config.mainnet.toml`.
  - `0` rend la valeur de RocksDB, le comportement d'avant.
- **Garde** : le test `wal_cap_defaults_to_1024_and_is_set_in_deployed_configs`
  vérifie cette valeur.

## 5. La dette de compaction

`docs/perf-b6/engine-compaction-debt.json`

Une grosse écriture laisse une dette de compaction : 3 à 7 Go de précharge
écrits en 8 à 14 s. RocksDB a ensuite compacté pendant **92 à 220 s**.

Sans attendre la fin de cette compaction (`PERF_SETTLE=0`), le palier
n'atteint pas l'offre :

| Offert | Tenu | p99 | Contre-pressions ≥ 500 ms |
|---|---|---|---|
| 2 000 | 88,3 % | 3,6 s | 795 |
| 4 000 | 57,9 % | 30 s | 2 789 |

Les paliers suivants, une fois la compaction finie, tiennent à 100 %. Le
canal vers l'écrivain RocksDB se remplit, et les producteurs attendent.

C'est le mécanisme des 6 728 événements de contre-pression observés en
24 h sur le testnet en mai 2026 (`back_pressure.rs`). Le mode lecture seule
s'arme sur ce signal. Pour l'exploitation :

- après une restauration, une réindexation ou un import massif, laisser
  RocksDB compacter avant de rouvrir le trafic ;
- surveiller `pms_persist_back_pressure_events_total`.

## 6. Paliers 5K / 10K / 20K : ce qu'ils coûtent

Les chiffres CPU viennent du M4 Pro. Pour un VPS, il faut les mesurer sur
place avec le même banc (§7).

| Palier soutenu | CPU, chemin HTTP (client compris) | CPU, moteur seul | Disque par jour | RAM du processus (2–4 M d'UTXOs) | Sur le VPS de testnet (8 vCores, 16 Go, 480 Go) |
|---|---|---|---|---|---|
| 4 000 tx/s | 2,7 cœurs M4 Pro | 1,9 | 1,43 To | 5–6 Gio | CPU probablement suffisant ; disque plein en ≈ 8 h |
| 5 000 tx/s | ≈ 3,4 cœurs | 2,3 | 1,79 To | 5–6 Gio | CPU probablement suffisant ; disque plein en ≈ 6 h 30 |
| 10 000 tx/s | 6,8 cœurs | 2,7 | 3,59 To | 6–7 Gio | CPU à la limite (8 vCores plus lents) ; disque plein en ≈ 3 h 15 |
| 20 000 tx/s | hors d'atteinte : HTTP plafonne vers 14 500 sur 14 cœurs | 5,3 | 7,17 To | 6–8 Gio | Non |

**20 000 tx/s supposerait :**

- de répartir l'entrée HTTP (JSON, validation, chiffrement) sur plusieurs
  machines devant un Coordinator unique. C'est un changement d'architecture
  : l'écriture reste à un seul nœud (single writer) ;
- de garder l'écrivain RocksDB sous son plafond mesuré de 25 000 tx/s ;
- un stockage de l'ordre de 7 To par jour, ou un élagage disque.

## 7. Reproduire

```bash
# Tous les scénarios, valeurs par défaut (1 M d'UTXOs de fond, paliers 2K→20K, 30 s)
bash scripts/perf-b6.sh engine http game snapshot

# Le plafond du moteur sur 4 M d'UTXOs
PERF_RATES=20000,30000,40000,60000 PERF_SECS=20 bash scripts/perf-b6.sh engine

# La dette de compaction (paliers sans attente)
PERF_SETTLE=0 bash scripts/perf-b6.sh engine

# L'effet du plafond de WAL
PERF_WAL_MB=0    PERF_RATES=5000,10000,20000 bash scripts/perf-b6.sh engine
PERF_WAL_MB=1024 PERF_RATES=5000,10000,20000 bash scripts/perf-b6.sh engine

# Relire des rapports
bash scripts/perf-b6.sh --summary docs/perf-b6/*.json
```

**Durée et disque.** Un palier de 30 s sur 2 M d'UTXOs demande environ
30 Go de disque temporaire et environ 6 Go de RAM. Le scénario `engine`
complet dure environ 5 min.

**Sur le VPS**, lancer le banc hors de la stack Docker. Le test démarre son
propre moteur, sur un dossier temporaire du disque des données :

- arrêter le trafic du simulateur pendant le run ;
- poser `TMPDIR` sur le volume NVMe.

## 8. Ce que ce banc ne mesure pas

- **Le réseau entre le client et le serveur.** Le client est dans le même
  processus ; le gateway et Caddy (TLS) ne sont pas traversés.
- **La sélection des UTXOs sous concurrence.** Les transactions sont
  signées à l'avance, sur des UTXOs choisis par le banc : `/v1/tx/prepare`
  n'est pas sur le chemin. La constatation du plan reste ouverte : deux
  dépenses simultanées d'une adresse chaude peuvent choisir le même UTXO.
- **Le réseau P2P et les nœuds suiveurs.**
- **Le rejeu au démarrage sur un gros DAG.**
- **La compression ZSTD.** Elle réduirait encore le disque par transaction ;
  c'est un levier non mesuré ici.
- **Les achats de cubes du simulateur** (NFT mint et burn) : le profil B1
  mesure les règlements, pas le jeu lui-même.
