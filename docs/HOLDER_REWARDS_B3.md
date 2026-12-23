# Récompenses aux détenteurs (B3) — note de conception

> Phase B3 du plan `closed_loop` (0.40.0). Statut : **validée** par le
> propriétaire le 2026-12-23 (choix du §8).

## 1. Objectif

Un détenteur bloque une partie de ses avoirs pendant une durée ; à chaque
période, il reçoit une récompense dans le même actif, à un taux que gouverne
l'émetteur de cet actif. Le calcul se fait **au consensus** : chaque nœud
recalcule exactement le versement de chacun à partir des blocages inscrits dans
le DAG. Personne n'a besoin de croire un service.

Décisions du propriétaire (2026-12-22) :

- calcul au consensus, pas de service séparé ;
- **par actif** : chaque actif a sa politique. Les ledgers du réseau
  n'appartiennent pas tous à l'opérateur, donc c'est l'émetteur d'un actif qui
  la gouverne, pas l'opérateur ;
- budget court : **réduction au prorata**, au même taux réduit pour tous.

**Interdit sous `closed_loop`.** Payer les détenteurs est un intérêt :
l'interrupteur `holder_rewards` est interdit par le profil (`launch.rs`, palier
`Constitution`, 45 jours) et tout ledger aligné sur le profil de `main` le
refuse. B3 est livré éteint, comme B2. Il ne sert qu'à un réseau ou à un ledger
en profil `open`.

## 2. Ce qui existe, et ce qui manque

- **Le blocage existe** : `TxOutput.locked_until` (ms UNIX) interdit de dépenser
  un output avant cette date (`check_input_time_locks`). Un détenteur se bloque
  en se payant lui-même un output à `locked_until`. Rien de neuf à signer.
- **Une gouvernance par l'émetteur existe** : `SponsorPolicyUpdate`,
  `RoyaltyUpdate` et `AssetTransferPolicySet` sont signés par le `creator` de
  l'actif, dans un couloir que gouverne le ledger. Le bloc reste forgé par le
  Coordinator.
- **Le temps du DAG existe** : `ChainDay { day }` (B1) inscrit le jour dans le
  DAG ; le consensus n'utilise jamais l'horloge pour décider d'une période.
- **Ce qui manque** :
  - le consensus ne parcourt jamais l'ensemble des UTXO, et il n'existe aucun
    index par actif ni par blocage (`ShardedUtxoSet` est un cache LRU) ;
  - la gouvernance d'un ledger custom passe aujourd'hui par le jeton admin de
    l'opérateur ; aucun chemin ne donne la main au propriétaire.

## 3. Vue d'ensemble

```
détenteur ── TxUtxo (output à lui-même, locked_until) ──► index des blocages
émetteur  ── HolderRewardPolicySet (signé par le creator) ─► politique (dès P+1)
Coordinator ── ChainDay (début de P+1) ─► clôture de P : total éligible, facteur
Coordinator ── HolderRewardPayout {asset, P, versements} ─► mint vérifié ligne à ligne
```

## 4. Règles proposées

### 4.1 Politique, par actif

```text
HolderRewardPolicy {
    rate_bps:         u32,     // récompense par période, en points de base du montant bloqué
    period_days:      u32,     // longueur d'une période, en jours du DAG (≥ 1)
    period_budget:    String,  // plus grand total versé par période (décimal)
    min_lock_amount:  String,  // plus petit blocage qui compte (décimal)
}
```

- **Émetteur** : un payload `HolderRewardPolicySet { asset_id, policy:
  Option<…>, auth_pubkey_hex, auth_signature_b64 }`, signé par le `creator` de
  l'actif sur un message canonique lié au `network_id` et au ledger, comme
  `SponsorPolicyUpdate`. `None` retire la politique.
- **Couloir du ledger** : `RuntimeConfig.holder_rewards_corridor`, gouverné par
  le ledger (palier `Constitution`), qui borne `rate_bps` et `period_budget`
  (part de la supply). L'interrupteur `holder_rewards` du ledger doit être
  allumé.
- **Effet** : une politique inscrite pendant la période `P` s'applique à partir
  de `P + 1`. Un détenteur sait, au début d'une période, le taux de cette
  période ; une baisse ne touche pas une période commencée.

### 4.2 Éligibilité d'un blocage à la période `P`

- `P = ⌊jour / period_days⌋`. La période couvre les jours du DAG
  `[P·period_days, (P+1)·period_days)` ; sa fin en ms est
  `fin(P) = (P+1)·period_days·86 400 000`, une constante, sans horloge.
- Un output compte pour `P` s'il :
  1. est dans l'actif, sans condition de dépense (ou `PubKey`) ;
  2. existait **avant le début** de `P` (jour du DAG à sa création
     `< P·period_days`) ;
  3. est bloqué **au moins jusqu'à la fin** de `P` : `locked_until ≥ fin(P)` ;
  4. vaut au moins `min_lock_amount` ;
  5. n'appartient pas à une identité gelée à la clôture.
- Un blocage ne peut pas être dépensé avant `locked_until` : il est donc resté
  en place toute la période.

### 4.3 Index des blocages (état dérivé des blocs, RAM + RocksDB)

- Une entrée par output bloqué créé : `(actif, outpoint) → (adresse, montant,
  locked_until, jour de création)`. Elle est ajoutée au point d'application de
  tout payload qui crée un output à `locked_until`. Elle est marquée dépensée
  quand l'output est consommé. Le crochet est l'application du `UtxoDelta`, la
  même pour tous les payloads.
- Une entrée dépensée reste jusqu'à ce que toutes les périodes qu'elle couvre
  soient versées. Ainsi un `ChainDay` en retard ne fait perdre la période à
  personne.
- **Même modèle que B1** :
  - la RAM fait autorité, l'écriture du bloc étant asynchrone ;
  - le `WriteBatch` du bloc porte les mutations ;
  - au démarrage, l'index se recharge depuis RocksDB.
- Les deux couches sont écrites au même commit-point (règle « dual-layer »).

### 4.4 Clôture d'une période et prorata

- Le `ChainDay` du premier jour de `P + 1` clôt `P` pour chaque actif à
  politique effective en `P`. Le consensus calcule :
  - `T` = somme des blocages éligibles ;
  - `dû = T × rate_bps / 10 000` ;
  - `f = min(1, period_budget / dû)`.

  Il inscrit ensuite `(actif, P) → (T, f, taux, budget)`.
- Le versement d'un blocage de montant `m` est
  `⌊m × rate_bps / 10 000 × f⌋`, arrondi vers le bas aux décimales de l'actif.
  Le reste n'est jamais émis. Calcul exact (`checked_*`, `exact_add` de B5).

### 4.5 Versements

- **Payload** `HolderRewardPayout { asset_id, period, payouts: [(outpoint,
  output)] }`. Le bloc est forgé par le Coordinator, par une tâche de fond par
  ledger (`read_only` respecté, et spawnée aussi dans la sandbox). Au plus 250
  lignes par bloc (taille ≤ 64 Kio), autant de blocs qu'il faut.
- **Consensus**, par ligne :
  - l'outpoint est éligible à `P` ;
  - il n'est pas déjà payé pour `P` (anti-rejeu durable `(actif, P,
    outpoint)`) ;
  - l'output va à l'adresse du blocage, non bloqué, sans condition ;
  - son montant est exactement la formule.

  Ensuite, sous le verrou d'émission de l'actif (partagé avec `GameSettle` et
  le mint custodial), le consensus contrôle le `max_supply`.
- La supply augmente du versé ; `ReserveSnapshot` et la preuve de passif (B5)
  le voient comme toute création d'UTXO.

### 4.6 Routes

| Méthode | Path | Accès | Rôle |
|---|---|---|---|
| `POST` | `/l/{id}/v1/holder-rewards/policy/prepare` | clé API | message canonique à signer par le creator |
| `POST` | `/l/{id}/v1/holder-rewards/policy` | clé API | inscrit la politique signée |
| `GET` | `/l/{id}/v1/holder-rewards/{asset}` | lecture | politique, période courante, dernière clôture `(T, f)` |
| `GET` | `/l/{id}/v1/wallet/{address}/holder-rewards` | propriétaire sous `closed_loop` | blocages éligibles et versements reçus |

Codes stables : `3073` si l'interrupteur est interdit par le profil, `3074` s'il
est éteint, et de nouveaux codes à partir de `3085` (budget, politique hors
couloir, ligne invalide).

## 5. Ce qui ne change pas

- Aucune règle de dépense ne change : le blocage est celui de `locked_until`.
- Rien ne s'exécute tant que l'interrupteur est éteint : l'index se tient, mais
  aucune clôture ni aucun versement n'est admis.

## 6. Coûts

- Index : une entrée par output bloqué (≈ 150 octets en RAM).
- Clôture : un parcours des blocages d'un actif par période, dans le
  `ChainDay`. Il sera mesuré à 1 M de blocages ; s'il dépasse quelques centaines
  de ms, le total `T` sera tenu en continu.
- Versements : ≈ 250 par bloc.

## 7. Phases

| Phase | Contenu |
|---|---|
| B3a | Cette note, et l'accord du propriétaire sur le §8 |
| B3b | Politique et couloir : payload signé par le creator, gouvernance du couloir, routes policy |
| B3c | Index des blocages (RAM + RocksDB, crochet d'application, rechargement au boot) |
| B3d | Clôture au `ChainDay` et `HolderRewardPayout` au consensus |
| B3e | Tâche de versement, routes de lecture, e2e sandbox (profil `open`), gardes prouvées, docs |

Versions touchées :
- `DAG_VERSION` en MINOR, pour deux payloads neufs ;
- `API_VERSION`, pour les routes ;
- `CURRENT_VER` si l'index prend une CF dédiée. Sinon, des préfixes dans
  `transfer_limits`, comme B1.

## 8. Décisions du propriétaire (2026-12-23)

1. **Gouvernance d'un actif custom : sa clé `creator`.** Elle signe la
   politique dans le couloir que gouverne le ledger (modèle
   `SponsorPolicyUpdate`). L'opérateur garde l'interrupteur `holder_rewards`
   du ledger.
2. **Le PMS natif est couvert.** Sa politique se gouverne comme une config du
   ledger `main` (`ConfigUpdate`, palier `Constitution`). Ses versements
   s'imputent **aussi** au budget d'émission natif (`EmissionGate` /
   validation-time budget de A3), en plus du `period_budget` de la politique.
3. **Éligibilité : périodes entières.** Un blocage compte pour `P` s'il
   existait avant son début et reste bloqué jusqu'à sa fin ; un blocage pris en
   cours de période rapporte à partir de la suivante.
4. **Changement de taux : effet à la période suivante**, jamais en cours de
   période.
