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

- Une politique compte ses périodes depuis son **premier jour** `start` (le
  jour où elle prend effet, B3b) : `P = ⌊(jour − start) / period_days⌋`. La
  période couvre les jours du DAG `[start + P·period_days, start +
  (P+1)·period_days)` ; sa fin en ms est `fin(P) = (start +
  (P+1)·period_days)·86 400 000`, une constante, sans horloge
  (`ActiveHolderRewardPolicy::period_end_ms`). Ancrer sur `start` plutôt que
  sur le jour 0 évite qu'une nouvelle longueur de période coupe une période en
  deux.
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

## 4bis. Ce que B3b a livré (2026-12-23)

- **Types** (`pms-config/src/holder_rewards.rs`) : `HolderRewardPolicy`
  (montants en forme canonique, `"1000.5"` et non `"1000.50"`, car la
  signature porte la chaîne), `HolderRewardCorridor`
  (`{max_rate_bps, max_budget_supply_bps, min_period_days, max_period_days}`),
  `HolderRewardSchedule` (politique en vigueur + un changement en attente).
- **Calendrier** : un changement inscrit au jour `d` prend effet au début de la
  période suivante de la politique en vigueur, sinon à `d + 1`. Un second
  changement avant l'échéance remplace le premier ; revenir à la politique en
  vigueur l'annule ; un changement identique est refusé (« rien à changer »).
  Deux emplacements suffisent : un changement échu devient la politique en
  vigueur dès qu'on lit le calendrier à un jour postérieur (`settled_at`), et la
  clôture d'une période (B3d) a lieu au `ChainDay` qui la termine, avant toute
  inscription du jour suivant.
- **Actif custom** : `PlainPayload::HolderRewardPolicySet { asset_id, day,
  valid_until_day, policy, auth_* }`, signé par le `creator` sur
  `holder_reward_policy_signing_message(network, ledger, actif, politique,
  valid_until_day, version)` ; au-delà de `valid_until_day` (jour du DAG),
  l'autorisation est morte (§8bis.5 ; la route propose 7 jours par défaut). `day` est le jour du DAG de l'inscription, posé par le
  Coordinator et égal au jour courant : le jour d'effet ne dépend que du bloc.
  La config est relue sous le verrou du calendrier (toute mise à jour de
  config le prend aussi). Le couloir est vérifié sur la supply
  en circulation de l'actif au moment de l'inscription. Un retrait (`None`) ne
  dépend pas du couloir.
- **PMS natif** : `ConfigUpdate::SetNativeHolderRewardPolicy` (Constitution),
  ledger main seulement, refusée sous `closed_loop` (entrer en `closed_loop` la
  retire). La config porte la politique **votée** ; le calendrier porte son
  effet. Le crochet `NativeHolderRewardHook` planifie le calendrier sous le
  verrou d'écriture de config (enact et `ConfigUpdate` brut) et refuse le bloc
  si la politique sort du couloir ou si le ledger n'a pas de jour du DAG. Il
  est idempotent : un calendrier qui porte déjà la cible n'est pas un refus,
  donc un désaccord config/calendrier ne bloque jamais un resserrage.
- **Entrée en `closed_loop`** : seule exception à l'effet à la période
  suivante — le calendrier natif s'arrête sur-le-champ, période en cours
  comprise. Les calendriers custom restent écrits mais inertes : B3d doit
  refuser toute clôture et tout versement sous `closed_loop` ou interrupteur
  éteint.
- **Couloir** : `ConfigUpdate::SetHolderRewardCorridor` (Constitution). Le
  retirer ou le resserrer est instantané ; le poser ou l'élargir prend 45 jours.
- **Stockage** : une clé par actif sous le préfixe `h` du CF `transfer_limits`
  (`h` = PMS natif, `h 0x01 actif` = custom). Même modèle de durabilité que le
  registre des actifs et la config : l'arm écrit en valeur absolue après toutes
  ses vérifications, sous le verrou du calendrier du ledger et le verrou du
  jour en lecture.
- **Jour du DAG** : la tâche `ChainDay` tourne sur tout ledger dont
  l'interrupteur est allumé, qui a un couloir ou une politique native.
- **Routes** (API 71) : `POST /v1/holder-rewards/policy/prepare`,
  `POST /v1/holder-rewards/policy`, `GET /v1/holder-rewards/{asset_id}`. Codes
  `3073`, `3074`, `3085` (couloir), `3086` (autre refus), `4001`, `1050`.
- **Versions** : DAG 3.39.0, API 71, `CURRENT_VER` inchangé.

## 4ter. Ce que B3c a livré (2026-12-23)

- **État RAM autoritaire** (`pms-core/src/net_adapter/holder_reward_state.rs`,
  modèle B1) : calendriers et index des blocages. Chaque mutation part en
  valeur absolue dans le `WriteBatch` du bloc qui la cause
  (`HolderRewardWrites`), et l'état est rechargé de RocksDB à la construction
  de l'adapter. Rechargement illisible ⇒ état indisponible, toute opération de
  récompense refusée (fail-closed).
- **Calendriers** : ils passent aussi par ce modèle (ils s'écrivaient hors du
  batch en B3b) ; l'inscription signée par le `creator` est appliquée au
  commit-point du bloc, verrous du calendrier tenus jusque-là. Le point de
  durabilité du §9 est fermé.
- **Index** : tout output créé avec `locked_until` et sans condition (ou
  `PubKey`), tout actif, interrupteur allumé ou non. Entrée
  `{txid, index, asset_id, address, amount, locked_until, created_day,
  spent}`, clé `l ‖ txid ‖ 0x00 ‖ index`. Crochet unique à l'application du
  delta UTXO dans `persist_block` (payloads clairs et chiffrés), sous le
  verrou du jour en lecture : le jour de création est stable.
- **Purge au `ChainDay` du jour `d`** (après les clôtures de ce jour, B3d) :
  sort de l'index toute entrée dépensée ou débloquée avant le début de `d`
  (`HolderRewardLock::outlives`) — aucune période encore ouverte ne peut la
  compter.
- **Lecture** : `NetDagAdapter::holder_reward_schedule` et
  `holder_reward_locks` (état RAM) ; les routes lisent la RAM, plus RocksDB.

## 4quater. Ce que B3d a livré (2026-12-23)

- **Clôture au `ChainDay` du jour `d`** (sous le verrou du jour en écriture,
  AVANT la purge de l'index) : pour chaque actif à calendrier, chaque période
  qui finit dans `(dernière clôture, d]` (`HolderRewardSchedule::periods_to_close`
  — un `ChainDay` en retard les clôt toutes, dans l'ordre, sans en sauter).
  Taux et budget bornés au couloir en vigueur et à sa part de la supply en
  circulation à la clôture (`clamp_to_corridor`, §8bis.6). Éligibles : blocages
  de l'actif créés avant le début (`created_day < début`), bloqués au moins
  jusqu'à la fin, d'au moins `min_lock_amount`, adresse non gelée. Interrupteur
  éteint, `closed_loop` ou pas de couloir : clôture inscrite vide, raison à
  l'appui — la période n'est jamais rattrapée.
- **Dus exacts** (`pms_config::holder_reward_dues`, entiers non bornés) :
  `⌊m × taux / 10 000⌋` si le budget suffit, sinon `⌊m × budget / T⌋` (même
  taux réduit pour tous) ; arrondi vers le bas aux décimales de l'actif (8
  pour le PMS natif) ; la somme ne dépasse jamais le budget ; un dû nul n'est
  pas inscrit.
- **`PlainPayload::HolderRewardPayout { asset_id, start_day, lines }`**,
  Coordinator seulement, ≤ 250 lignes : chaque ligne est exactement un dû non
  réglé (adresse, montant, actif, output libre), pas de doublon, aucun
  destinataire gelé, interrupteur allumé, pas `closed_loop`, `mint_enabled`
  (`5031`). Actif custom : `max_supply` vérifié sous le verrou d'émission de
  l'actif (partagé avec `GameSettle` et le mint custodial), tenu jusqu'à
  `apply_diff`. Les dus sont réglés atomiquement au commit-point : un rejeu ou
  un versement concurrent perd.
- **PMS natif** : hors `closed_loop`, le consensus applique le kill-switch ; le
  budget d'émission natif est réservé par la tâche de versement avant de
  forger (`EmissionGate`, voie `HolderReward`, B3e) — le même modèle que les
  autres voies de mint natif du profil `open`.
- **État** : clôtures (`k`, vides comprises : la dernière d'un actif dit
  jusqu'où il est clôturé) et dus non réglés (`u`), RAM autoritaire et
  `WriteBatch` du bloc, rechargés au démarrage.

## 4quinquies. Ce que B3e a livré (2026-12-23)

- **Tâche de versement** (`spawn_holder_reward_payout_task`, toutes les 30 s,
  Coordinator seulement, rien en lecture seule ; spawnée en prod et dans les
  deux sandbox) : par ledger, jusqu'à 16 blocs `HolderRewardPayout` par
  passage, chacun ≤ 250 dus d'une même période, sans destinataire gelé.
- **PMS natif** : le montant du lot est réservé dans le budget d'émission
  partagé (`EmissionGate`, voie `HolderReward`) avant de forger, relâché si le
  bloc n'est pas inscrit. Budget épuisé : les dus attendent la période
  d'émission suivante. Testé : budget du jour ≈ 16,4 PMS, un dû de 10 passe,
  le suivant attend.
- **Un lot refusé ne bloque pas les autres** : la tâche passe aux périodes
  suivantes (un budget natif épuisé laisse verser les actifs custom) —
  défaut trouvé par le test de la tâche, corrigé avant le commit.
- **Lectures** (API 72) : `GET /v1/holder-rewards/{asset}` (calendrier,
  10 dernières clôtures, dus non réglés), `GET /v1/holder-rewards` (PMS
  natif, politique votée), `GET /v1/wallet/{address}/holder-rewards` (blocages
  indexés et dus de l'adresse ; lecture de propriétaire sous `closed_loop`).

## 4sexies. Revue de sécurité B3c→B3e (2026-12-23)

Aucun chemin de double versement ni de rejeu. Corrigé avant le commit de B3e :

- **Versement natif sous le verrou des mouvements de PMS natif**, tenu
  jusqu'à l'insertion, et config relue sous ce verrou (sous le verrou
  d'émission de l'actif pour un actif custom) : une entrée en `closed_loop`,
  un interrupteur éteint ou un kill-switch concurrents ne laissent plus
  passer un versement jugé sur la config d'avant.
- **Un blocage dépensé avant la fin d'une période ne compte pas pour elle**
  (`spent_day` remplace `spent` ; le Coordinator peut dépenser avant
  `locked_until` par saisie, annulation ou bridge) — règle unique
  `HolderRewardLock::eligible_for`.
- **Index rempli depuis le set UTXO à la première ouverture** d'une base
  d'avant 0.40.0 (marqueur `i`) : le même index qu'un nœud qui rejoue depuis
  la genèse.
- **Entrer en `closed_loop` n'est jamais bloqué** par un état des récompenses
  indisponible.
- **Le total éligible n'a plus de borne de 96 bits** (écrit en décimal depuis
  les entiers non bornés) : une baleine ne vide plus une période.
- **Les réserves de sponsorisation (`spool1…`) ne sont pas indexées.**
- **Le montant d'une ligne de versement est comparé à la chaîne du dû** (forme
  canonique imposée).
- Index par propriétaire des blocages et des dus (lectures d'une adresse sans
  parcours de tout l'index) ; activité et wallet SDK voient les versements
  (`holder_reward`, catégorie Reward).

**Limites connues** (même classe que les limites de transfert, §« Limite
connue » de `transfer_limits`) : sous single-writer, l'ordre de persistance du
Coordinator fait foi ; un suiveur qui rejouerait un bloc de blocage frère d'un
`ChainDay` dans l'autre ordre, ou qui ne voit pas le contenu d'un payload
chiffré, pourrait calculer d'autres dus et refuser le versement (refus, jamais
de sur-émission).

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
| B3b | Politique et couloir : payload signé par le creator, gouvernance du couloir, routes policy — **fait** (§4bis) |
| B3c | Index des blocages (RAM + RocksDB, crochet d'application, rechargement au boot) — **fait** (§4ter) |
| B3d | Clôture au `ChainDay` et `HolderRewardPayout` au consensus — **fait** (§4quater) |
| B3e | Tâche de versement, routes de lecture, e2e sandbox (profil `open`), gardes prouvées, docs — **fait** (§4quinquies) |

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

## 8bis. Décisions du propriétaire (2026-12-23, après B3b)

5. **Expiration des autorisations : oui.** Le message signé par le `creator`
   porte un `valid_until_day` ; au-delà de ce jour du DAG, l'autorisation est
   morte.
6. **Couloir resserré : borné à la clôture.** Le taux et le budget de la
   période clôturée sont bornés au couloir en vigueur à la clôture, y compris
   pour une période commencée (« resserrer, c'est maintenant »).
7. **Portée** : B3c, B3d et B3e enchaînés, un commit par phase.

## 9. Points ouverts (état après B3b)

- ~~Couloir resserré après l'inscription~~ : tranché (§8bis.6), borné à la
  clôture.
- **Clôture et versement sous `closed_loop` ou interrupteur éteint** : refusés
  au consensus (B3d), quel que soit le calendrier.
- **Ordre des verrous** : la clôture au `ChainDay` tient le verrou du jour en
  écriture ; elle ne doit pas prendre ensuite le verrou du calendrier (ordre
  documenté : calendrier, puis jour). Lire le calendrier sans son verrou, ou le
  prendre avant `lock_day`.
- **Expiration d'une autorisation** : une signature refusée (hors couloir,
  pas de jour du DAG) garde sa validité tant que la version n'a pas avancé ;
  qui la détient (le Coordinator, un journal de passerelle) peut la soumettre
  plus tard, quand le couloir s'élargit. Tranché (§8bis.5) : `valid_until_day`.
- ~~Durabilité du calendrier~~ : fermé en B3c (RAM autoritaire + `WriteBatch`
  du bloc). Reste la config, écrite directement : un arrêt entre elle et le
  batch laisse la politique native votée sans calendrier, ce que le crochet
  idempotent absorbe.
