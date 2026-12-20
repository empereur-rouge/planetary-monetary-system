# Règlement des gains de jeu (B1) — note de conception

> Statut : conception validée par le propriétaire le 2026-12-19 (choix :
> service séparé `global-pms/edenite-pms`, mint direct sous budget, budget fixe
> par jour, ancien chemin supprimé, PostgreSQL). Implémentation sur
> `feature/game-settlement` (moteur) et dans le dépôt `edenite-pms` (jeu).
> B1a→B1e faits (2026-12-20) : le simulateur joue par le service, déploiement
> testnet dans `docker-compose.testnet.yml` (runbook
> `documentation/runbooks/edenite-deploy.md`).

## 1. Objectif

**Le moteur ne contient aucune règle de jeu.** Changer une règle des cubes
(attributs, rareté, formule de gain, bonus) se fait dans le service de jeu et ne
rebuild ni ne redémarre jamais le moteur. Le moteur ne garantit que des bornes
gouvernées : qui peut payer, combien par jour, combien par joueur, jamais deux
fois le même lot.

Principe (`global-pms-plan.md`) : **le service propose, le DAG dispose.**

## 2. Ce qui existe aujourd'hui, et pourquoi ça ne va pas

Relevé du 2026-12-19 :

- Le jeu vit dans le simulateur (`tools/simulator/src/game.rs`) : il crée le
  ledger `eden`, le token `edenite` (EDN, **sans `max_supply`**) et le contrat
  `edenite-cube-burn` (`OnNftBurn{cube}` → `AccumulateRefund{edenite,
  AttributeFormula}`), avec le token admin.
- Le gain d'un burn est calculé par le contrat du moteur, déclenché **par les
  routes HTTP de burn seulement** (un burn reçu par le P2P ou `/submit/block` ne
  paie rien), accumulé dans `FeePool.burn_refunds` **en RAM** (perdu au
  redémarrage), puis minté par la distribution des frais avec le claim
  `FeeRecycle` — **sans aucun budget** : rien ne borne l'EDN créé.
- Les cubes et les gains attendus du simulateur ne vivent qu'en RAM : un
  redémarrage du simulateur les oublie.

## 3. Vue d'ensemble

```
joueur / simulateur ──HTTP──► edenite-pms (Axum + PostgreSQL)
                               │  règles des cubes, gains en attente,
                               │  lots de règlement signés (clé de service)
                               ▼
                      dag-pms (moteur)
                        /l/eden/v1/game/settle/prepare  → message à signer
                        /l/eden/v1/game/settle          → bloc GameSettle
                        consensus : clé enregistrée, budget du jour,
                        plafonds, anti-rejeu, interrupteur game_settlement
```

## 4. Côté moteur : des primitives génériques

Rien ici ne connaît les cubes : un « jeu » est une clé de service autorisée à
créer un actif custom sous un budget.

### 4.1 Politique gouvernée

`RuntimeConfig.game_settlement: BTreeMap<asset_id, GamePolicy>` (par ledger) :

| Champ | Rôle |
|---|---|
| `service_keys` | clés publiques secp256k1 autorisées à signer des lots pour cet actif |
| `daily_budget` | EDN créables au total par jour du DAG |
| `max_per_output` | plafond d'un paiement |
| `max_outputs_per_batch` | plafond de paiements par lot (le payload reste sous 64 Kio) |
| `max_per_wallet_per_day` | plafond reçu par une identité d'adresse par jour du DAG |

Changée par `ConfigUpdate::SetGamePolicy { asset_id, policy: Option<GamePolicy> }`,
palier **Policy** :

- **instantané** (resserrage) : retirer une clé, baisser un budget ou un
  plafond, supprimer la politique ;
- **15 jours** (desserrage) : créer la politique, ajouter une clé, monter un
  budget ou un plafond.

L'interrupteur `Feature::GameSettlement` (déjà défini, jamais appliqué) doit
être allumé (15 jours de préavis) pour qu'un lot soit accepté. Sous
`closed_loop`, il est autorisé.

### 4.2 Le payload `GameSettle`

```rust
PlainPayload::GameSettle {
    asset_id: String,            // actif custom enregistré (jamais le PMS natif)
    batch_id: String,            // ≤ 64 caractères, choisi par le service
    day: u64,                    // jour du DAG du lot
    outputs: Vec<TxOutput>,      // paiements (actif = asset_id, sans verrou ni condition)
    service_pubkey_hex: String,
    service_signature_b64: String,
}
```

Message signé (`game_settle_signing_message`) : SHA-256 d'un JSON canonique
`{domain: "pms-game-settle-v1", network_id, ledger_id, asset_id, batch_id, day,
outputs}` — le ledger y figure pour qu'un lot ne vaille que sur son ledger. Même
famille que `custodial_mint_signing_message`.

Le bloc est signé par le Coordinator (single-writer) ; l'autorité du payload
est la signature de service, vérifiée au consensus.

### 4.3 Règles de consensus (`persist_block`, tous profils — payload neuf)

1. `game_settlement` allumé (config illisible ⇒ refus) ;
2. une `GamePolicy` existe pour `asset_id` ; l'actif est un token ou une classe
   enregistré (fail-closed), jamais natif ;
3. `service_pubkey_hex ∈ service_keys`, signature valide ;
4. `day` = le jour du DAG courant (`ChainDay`, A6) ;
5. `(service_pubkey, batch_id)` jamais vu (anti-rejeu durable + claim RAM
   atomique, comme `CustodialMint`) ;
6. `1 ≤ outputs ≤ max_outputs_per_batch`, chaque output dans `asset_id`,
   `0 < montant ≤ max_per_output`, sans `locked_until` ni condition ;
7. aucun destinataire gelé ;
8. pour chaque identité : reçu du jour + ce lot ≤ `max_per_wallet_per_day` ;
9. créé du jour + Σ outputs ≤ `daily_budget` ;
10. `max_supply` de l'actif respecté.

Les vérifications 5, 8, 9, 10 se font sous un verrou par actif tenu jusqu'à
l'application du delta, comme les mints custodiaux. Le budget non dépensé n'est
pas reporté.

Classification : `GameSettle` n'est pas un transfert (`is_transfer` : émission),
`value_reach` = `WithinLedger`. Activité : `game_reward` pour chaque
destinataire.

Le rejeu est revérifié **sous** le verrou d'émission de l'actif (0.36.0 B1d) :
une copie du même lot qui attendait ce verrou est refusée en `3050`, jamais en
`5041`/`5042` (un service relâche ses gains sur `5041`).

### 4.4 Stockage

Trois nouveaux espaces de clés dans le CF existant `transfer_limits` (un CF de
plus par ledger coûterait des memtables ; préfixes disjoints de ceux des
limites `d`, `c`, `f` ; **CURRENT_VER inchangé**, rien à migrer) :

| Clé | Valeur |
|---|---|
| `b‖service_pk‖batch_id` | id du bloc (permanent : anti-rejeu) |
| `e‖day‖asset_id` | total créé ce jour |
| `w‖day‖asset_id‖identité` | total reçu ce jour par l'identité |

Écrit dans le `WriteBatch` du bloc. Le `ChainDay` purge les jours révolus des
espaces `e` et `w` avec les compteurs de transferts. La tâche `spawn_chain_day_task` forge aussi le jour sur un
ledger dès qu'une `GamePolicy` y est active.

### 4.5 Routes (API key, scope limité à `/v1/game`)

| Méthode | Route | Rôle |
|---|---|---|
| POST | `/l/{ledger}/v1/game/settle/prepare` | `{asset_id, batch_id, outputs}` → `{day, message}` à signer |
| POST | `/l/{ledger}/v1/game/settle` | lot signé → `201 {block_id}` |
| GET | `/l/{ledger}/v1/game/budget?asset_id=` | `{day, daily_budget, emitted, remaining}` |

Codes stables : `3074` interrupteur éteint, `3050` lot déjà réglé, `1050` clé
non enregistrée, `4001` signature, `5041` budget du jour épuisé, `5042`
plafond d'un joueur, `2xxx` lot mal formé.

### 4.6 Ce qui disparaît (fait en B1c)

- `ContractAction::AccumulateRefund`, `FeePoolRefundSink`,
  `FeePool.burn_refunds` et le mint des remboursements dans la distribution des
  frais. La distribution ne recycle plus que des frais.
- Avec eux : le listener de contrats (`spawn_contract_listener`, trait
  `RefundSink`), `evaluate_nft_burn`, l'événement `PmsEvent::NftBurnProcessed`
  et le déchiffrement des métadonnées du NFT que les trois routes de burn
  faisaient pour lui. Plus aucun contrat ne s'exécute sur un burn de NFT ; une
  simulation `NftBurn` le dit par un avertissement.
- `GET /v1/fee_pool` perd `total_burn_refunds` et `burn_refund_count`.
- **Exception nécessaire** : des blocs `ContractRegister` déjà dans le DAG du
  testnet portent `AccumulateRefund`. Pour que l'historique reste lisible (et se
  rejoue), un variant **en lecture seule** est conservé dans le type, refusé à
  l'enregistrement et ignoré à l'évaluation. Le refus est dans l'API
  (`ContractAction::validate`, `400`), pas au consensus : celui-ci ne refuse que
  le remboursement en PMS natif (règle 0.35.0), sinon un nœud qui rejoue le DAG
  du testnet rejetterait son `ContractRegister` en `edenite`. Accepter ce bloc
  est sans effet (il n'écrit pas le store de contrats, l'action n'est jamais
  évaluée). Le contrat `edenite-cube-burn` resté actif sur le testnet est donc
  inerte ; le désactiver (`PUT /admin/contracts/{id}` `{"enabled": false}`,
  accepté sans revalider ses actions) ne sert qu'à la lisibilité.
- Entre B1c et B1e, un burn de cube ne paie rien : le simulateur n'enregistre
  plus le contrat de burn, et le service de jeu n'est pas encore branché.

### 4.7 Hors de B1, noté

Métriques `pms_tx_total` / `pms_balance_updates_total` et correctifs de la tâche
de consolidation (read-only, Coordinator, scan borné) : livrés dans la même
branche, phase B1e.

Le budget de jeu borne `GameSettle` seul. Le Coordinator garde sa voie de mint
d'un actif custom (`POST /admin/tokens/mint`, et tout `Mint` qu'il signe, y
compris avec le claim `FeeRecycle` que portaient les anciens remboursements) :
elle reste bornée par le `max_supply` du token, pas par la `GamePolicy`. Le
consensus ne peut pas la restreindre sans refuser l'historique du testnet ;
c'est pourquoi `edenite` doit être créé avec un `max_supply` (amorçage, §5.4).

## 5. Côté jeu : `global-pms/edenite-pms`

Service Rust (Axum + Tokio), PostgreSQL via SQLx, dépôt git séparé. Il ne
dépend du moteur que par HTTP (aucune dépendance de code vers `dag-pms`).

### 5.1 Ce qu'il possède

- Les règles des cubes, déplacées de `game.rs` : tirage des attributs (plages),
  raretés, ids de token, clés d'attributs obfusquées, formule de gain et
  diviseur. **Changer une règle = redéployer ce service seul.**
- Les données : cubes émis (propriétaire, attributs, état), gains en attente,
  lots de règlement (id, contenu, état). Plus rien n'est en RAM seulement.
- La clé de service (secp256k1), hors git, montée comme secret.

### 5.2 API de jeu

| Méthode | Route | Rôle |
|---|---|---|
| POST | `/v1/players/{addr}/cubes` | `{count}` : mint de cubes pour un joueur |
| POST | `/v1/players/{addr}/burns` | `{block_id}` : déclare un burn déjà fait sur le moteur → gains en attente |
| GET | `/v1/players/{addr}` | cubes, gains en attente, gains réglés |
| GET | `/healthz`, `/metrics` | santé, métriques |

**Fait en B1d — le service ne voit jamais la clé d'un joueur.** Le joueur
brûle ses cubes lui-même sur le moteur (`burn-batch-simple`, il reste
custodial côté moteur), puis le client de jeu présente l'id du bloc. Le service
relit ce bloc (`GET /l/eden/v1/blocks/{id}`, scope `ledger_read`) : il ne paie
que les cubes **de ce jeu** brûlés **par ce joueur** (le `burner` du bloc, dont
le moteur a vérifié la propriété), une seule fois par cube et par bloc.

### 5.3 Règlement

Un worker regroupe les gains en attente en lots (respect de
`max_outputs_per_batch` et des plafonds lus sur `/v1/game/budget`), fige le lot
en base **avant** de l'envoyer (id stable), puis `prepare` → **recalcule le
message** (refus de signer s'il diffère de celui du moteur) → signature →
`settle`. Discrimination état / transitoire (règle du `CLAUDE.md`) :

- `201` ou `3050` (déjà réglé) → lot réglé ;
- `5041` → le lot est relâché, plus de lot jusqu'au jour suivant ; `5042` → lots
  individuels, puis le joueur au plafond attend le jour suivant ;
- `3074` / `5031` (interrupteur, kill-switch) → relâché, nouvel essai ;
- `4xx` d'état (clé, signature, lot refusé) → alerte, lot en échec (requeue
  opérateur) ;
- réseau / `5xx` / erreur du `prepare` → réessai du **même** lot.

Le service ne compose jamais un lot au-delà du reste du budget du jour : le
`5041` ne sert que de filet pour une course entre deux lectures.

### 5.4 Amorçage

`edenite-pms bootstrap` (une fois, avec le token admin de l'opérateur ; le
service en fonctionnement ne l'a pas), idempotent :

1. ledger `eden` créé avec la **clé du service comme propriétaire**, ou
   transféré à elle s'il n'a pas de propriétaire (refus s'il en a un autre).
   C'est ce qui règle la question laissée ouverte : un propriétaire de ledger
   est émetteur NFT autorisé par le moteur (`/v1/nft/mint` signé), sur ce
   ledger seulement — pas besoin d'une route d'émission dédiée. Effet de bord
   assumé : la clé du service reçoit la part « propriétaire » des frais
   d'`eden` ;
2. token `edenite` avec un **`max_supply` obligatoire** (§4.7) ;
3. contrat de frais de transfert (optionnel) ;
4. clé API du service, scopes `/v1/game`, `/v1/nft/mint`, `/v1/blocks/`,
   `ledger_read`, écrite en `0600` ;
5. propositions `SetFeature game_settlement` et `SetGamePolicy` **sur le DAG
   d'`eden`** (`/l/eden/admin/governance/propose`, palier `policy`), appliquées
   après le préavis par la tâche d'application ou par l'opérateur.

Clés publiques : forme SEC1 **non compressée** (`04…`), celle de `pms-wallet`
sur laquelle l'écosystème hache les adresses.

### 5.5 Gouvernance d'un ledger custom (correctif moteur de B1d)

L'interrupteur `game_settlement` et la `GamePolicy` vivent dans la config
d'`eden`. Avant B1d, la gouvernance n'existait que sur `main` : aucun opérateur
ne pouvait régler le jeu par l'API (les tests B1b soumettaient des blocs
bruts). B1d ajoute `/l/{id}/admin/governance/{propose,enact,cancel}` (mêmes
handlers, servis avec l'état du ledger) et la tâche d'application parcourt
désormais chaque ledger custom.

## 6. Le simulateur

Il redevient un générateur de charge : ses agents jouent par l'API
d'`edenite-pms` (mint, burn) et envoient leurs EDN par le moteur comme
aujourd'hui. Il n'enregistre plus de contrat et n'a plus besoin du token admin
pour le jeu.

## 7. Phases

| Phase | Contenu | Dépôt |
|---|---|---|
| B1a | cette note | dag-pms |
| B1b | politique, `GameSettle`, CF, routes, `ChainDay`, codes, tests | dag-pms |
| B1c | suppression de l'ancien chemin (`AccumulateRefund` en lecture seule) | dag-pms |
| B1d | service `edenite-pms` (règles, Postgres, API, worker, bootstrap, tests) + gouvernance par ledger et e2e réel côté moteur | edenite-pms, dag-pms |
| B1e | simulateur rebranché, déploiement, métriques, consolidation, docs | dag-pms |

Versions (dag-pms, cible **0.36.0**) : DAG_VERSION MINOR (nouvelle règle,
nouveau payload), CURRENT_VER 19, API_VERSION +1.
