---
tags: [feature]
created: 2026-12-19
updated: 2026-12-20
version: v0.36.0
---

# Règlement des gains de jeu (`GameSettle`)

## Résumé

Le moteur ne connaît aucune règle de jeu. Un **service de jeu séparé** (le jeu
des cubes, `global-pms/edenite-pms`, phase B1d) calcule les gains de ses
joueurs et les fait créer par lots : il signe chaque lot avec sa clé de
service, le moteur le grave dans un bloc `GameSettle` signé par le
coordinateur. Les unités sont **créées** (mint direct, pas de réserve), mais
seulement **sous un budget fixe par jour du DAG**, gouverné par actif.

Ce que le consensus garantit, quel que soit le service :

| Règle | Effet |
|---|---|
| Interrupteur `game_settlement` éteint | aucun lot n'est accepté (refus `3074`) |
| `mint_enabled = false` (kill-switch) | aucun lot n'est accepté (refus `5031`) |
| Clé de service non enregistrée pour l'actif | refus (`1050`) |
| Signature du service invalide | refus (`4001`) — le message lie réseau, ledger, actif, lot, jour et paiements |
| `day` ≠ jour courant du DAG | refus — un lot signé hier ne passe pas aujourd'hui |
| Lot déjà réglé (`batch_id` par clé de service) | refus (`3050`), y compris après redémarrage |
| Plus de `max_outputs_per_batch` paiements | refus (`3077`) |
| Un paiement > `max_per_output` | refus (`3077`) |
| Paiement d'un autre actif, verrouillé, ou vers une adresse gelée | refus (`3077`) |
| Total du jour > `daily_budget` | refus (`5041`) — au dernier centime près |
| Un joueur (identité, toutes adresses confondues) > `max_per_wallet_per_day` | refus (`5042`) |
| `max_supply` de l'actif dépassée | refus, comme tout mint de l'actif |

Le budget et les plafonds par joueur se rouvrent au `ChainDay` suivant (le jour
du DAG, cf. [[transfer-limits]]). Les compteurs vivent en RAM sous le verrou
d'émission de l'actif, tenu de la validation jusqu'à l'application du bloc :
deux lots concurrents ne peuvent pas dépasser le budget ensemble (test 8 lots ×
20 sur un budget de 100 → 5 acceptés, 3 refusés). Ce verrou est **le même que
celui du mint custodial** : un lot de jeu et un mint custodial du même actif ne
peuvent pas dépasser `max_supply` ensemble (test 4 + 4 créations de 20 sous un
plafond de 30 → 1 acceptée). Les compteurs sont écrits dans le `WriteBatch` du
bloc (préfixes `b`, `e`, `w` du CF `transfer_limits`) et relus après un
redémarrage.

Un gain apparaît dans le fil d'activité du joueur comme `game_reward`
(direction `in`, catégorie `reward`) et dans son historique de wallet.

## Configuration

1. **Politique de l'actif** — `ConfigUpdate::SetGamePolicy`, palier **Policy**
   (15 jours de préavis pour créer une politique ou desserrer une borne ;
   resserrer ou retirer est immédiat). Un `ConfigUpdate` brut ne peut que
   resserrer : créer une politique passe par la gouvernance **du ledger du jeu**,
   `POST /l/eden/admin/governance/propose` (0.36.0 B1d) — la politique vit dans
   la config d'`eden`, pas dans celle de `main`. L'amorçage du service
   (`edenite-pms bootstrap`) pose ces deux propositions.

```json
{"SetGamePolicy": {"asset_id": "edenite", "policy": {
  "service_keys": ["04…clé publique secp256k1 du service, hex non compressé"],
  "daily_budget": "100",
  "max_per_output": "30",
  "max_outputs_per_batch": 5,
  "max_per_wallet_per_day": "40"
}}}
```

   `max_outputs_per_batch` ≤ 250, `batch_id` 1 à 64 caractères. `"policy": null`
   retire la politique (immédiat).

2. **Interrupteur** `game_settlement` (palier Policy, permis sous
   `closed_loop`, cf. [[launch-profile]]) sur le ledger de l'actif.
3. **Jour du DAG** — la tâche `ChainDay` forge le jour dès qu'un ledger a une
   politique de jeu (`crates/pms-server/src/api/tasks.rs`).
4. **Clé API** du service, scopée `["/v1/game"]` sous `closed_loop`.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-config` | `src/game_policy.rs` | `GamePolicy`, validation, direction (resserrer / desserrer) |
| `pms-config` | `src/runtime.rs` | `RuntimeConfig.game_settlement`, `ConfigUpdate::SetGamePolicy` |
| `pms-config` | `src/governance_policy.rs` | palier Policy et direction de `SetGamePolicy` |
| `pms-types-payload` | `src/payload.rs` | `PlainPayload::GameSettle`, `game_settle_signing_message` |
| `pms-storage` | `src/game_settlement_store.rs` | clés (CF `transfer_limits`) : lots réglés, total du jour, reçu par identité ; plages purgées au `ChainDay` |
| `pms-storage` | `src/rocks_store/game_settlement_storage.rs` | lecture RocksDB |
| `pms-core` | `src/net_adapter/asset_supply.rs` | verrou d'émission par actif et contrôle `max_supply` / collatéral, partagés avec le mint custodial |
| `pms-core` | `src/net_adapter/game_settlement.rs` | admission (toutes les règles), verrou par actif, compteurs RAM |
| `pms-core` | `src/net_adapter/persist.rs` | branchement dans `persist_block` (validation, delta, commit, purge au `ChainDay`) |
| `pms-server` | `src/api_fn/game.rs` | routes `/v1/game/*` |
| `pms-server` | `src/api_error.rs` | codes `5041`, `5042`, `3077` et mapping des refus |
| `pms-storage` / `pms-server` / `pms-wallet` | `helpers/classify.rs`, `api_fn/activity/classify.rs`, `history.rs`, `utils/utxo_store.rs` | gain visible dans l'activité et l'historique |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `game_settle_signing_message` | `pms-types-payload/src/payload.rs` | sha256 hex du JSON canonique (domaine `pms-game-settle-v1`) que le service signe |
| `GamePolicy::direction` | `pms-config/src/game_policy.rs` | création / hausse = desserrer, retrait / baisse = resserrer |
| `CoreAdapter::admit_game_settle` | `pms-core/src/net_adapter/game_settlement.rs` | toutes les règles, puis verrou de l'actif et contrôle budget / plafond joueur |
| `CoreAdapter::commit_game_settle` | idem | réserve les compteurs RAM au point de commit du bloc |
| `GameSettlementState::advance_day` | idem | oublie les compteurs des jours passés au `ChainDay` |
| `CoreAdapter::game_emitted` | idem | total créé du jour (RAM, puis RocksDB) |
| `CoreAdapter::lock_asset_supply` / `check_asset_supply_cap` | `pms-core/src/net_adapter/asset_supply.rs` | verrou d'émission de l'actif, plafond `max_supply` |

## Endpoints API

| Méthode | Path | Description |
|---------|------|-------------|
| POST | `/v1/game/settle/prepare` | renvoie le `day` courant et le `message_hex` à signer pour un lot |
| POST | `/v1/game/settle` | grave le lot signé → `201 {block_id}` |
| GET | `/v1/game/budget?asset_id=` | politique, jour, créé, reste du budget |

Détail des requêtes et réponses : [game API](../api/game.md). Préfixer par
`/l/{ledger_id}` pour un ledger custom (ex. `eden`).

## Le service de jeu (`edenite-pms`, 0.36.0 B1d)

Dépôt séparé `global-pms/edenite-pms` (Axum, PostgreSQL), sans code partagé avec
dag-pms. La clé du service est propriétaire du ledger `eden` (émetteur NFT
autorisé, cubes émis par `/v1/nft/mint` signé), le joueur brûle ses cubes sur le
moteur avec sa propre clé, le service relit le bloc de burn et règle les gains
par lots dans les bornes de `/v1/game/budget`. Clé API du service : scopes
`/v1/game`, `/v1/nft/mint`, `/v1/blocks/`, `ledger_read`. Preuve sur le vrai
chemin : `crates/pms-server/tests/edenite_e2e.rs` (le binaire contre la sandbox
`closed_loop`), lancé par `../edenite-pms/scripts/e2e.sh` — étape 6 : le vrai
binaire du simulateur joue par le service.

**B1e** : le simulateur joue par le service ([[simulator]]) ; déploiement
testnet (`edenite-postgres` + `edenite-pms` dans `docker-compose.testnet.yml`,
image construite par `scripts/upgrade-testnet.sh`) et amorçage unique (dont le
transfert du ledger `eden` du testnet, possédé par le Coordinator, à la clé du
service) dans [[runbooks/edenite-deploy]].

## Interactions

[[launch-profile]] (interrupteur), [[gouvernance-timelock]] (paliers),
[[transfer-limits]] (jour du DAG), [[budget-emission]] (budget du PMS natif,
distinct), [[activity-system]], [[simulator]], [[smart-contracts]]
(l'ancien chemin `AccumulateRefund` est retiré depuis B1c : action refusée à
l'enregistrement, plus aucun contrat évalué sur un burn de NFT, plus de
remboursement dans le pool de frais), [[fee-distribution]]. Note de
conception : `docs/GAME_SETTLEMENT.md`.
