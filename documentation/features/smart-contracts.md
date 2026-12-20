---
tags: [feature]
created: 2026-03-13
updated: 2026-12-19
version: v0.36.0
---

# Smart Contracts (Contrats Déclaratifs)

## Résumé

Le système de Smart Contracts de PMS est un moteur de règles déclaratives, exécuté nativement par le nœud coordinateur. Contrairement aux smart contracts Turing-complets (Solidity/EVM), les contrats PMS sont des règles pré-définies qui réagissent à des événements spécifiques (transfert, burn de token fungible) et déclenchent des actions automatiques (frais de transfert, conversion en PMS natif, émission d'événements). Ce design garantit la prévisibilité, la sécurité, et la performance, sans risque d'exécution arbitraire de code. Les contrats sont stockés dans le RocksDB du **main ledger** (`AppState.contract_store`, y compris pour les custom ledgers) et évalués **de façon synchrone** par les fonctions pures du crate `pms-contracts`, appelées directement par les handlers de `pms-server`.

### Architecture : évaluation synchrone dans les handlers (v0.36.0)

Trois points d'entrée, tous appelés par le handler concerné, sans EventBus :

| Trigger | Action | Point d'entrée | Appelant |
|---------|--------|----------------|----------|
| `OnTransfer` | `TransferFee` | `evaluate_transfer()` | préparation des transferts (`prepare_tx`, `wallet_send_simple`) |
| `OnTokenBurn` | `MintNative` | `evaluate_token_burn()` | `POST /v1/wallet/token/burn` (voie B, cf. [[budget-emission]]) |
| tous | — | `simulate_contract()` | `POST /admin/contracts/simulate` (dry-run) |

`pms-contracts` ne dépend plus que de `pms-types-contract`, `pms-types-nft`, `pms-storage`, `rust_decimal`, `serde`, `anyhow` et `tracing` (plus de `pms-event`, `tokio` ni `serde_json`).

### Burn de NFT : plus aucune action (v0.36.0)

**Aucun contrat ne s'exécute plus sur un burn de NFT.** Les gains de jeu (EDN du jeu des cubes) passent par un payload signé séparé, `GameSettle` — voir [[game-settlement]].

- L'action `ContractAction::AccumulateRefund` (et sa `MintFormula`) reste dans `pms-types-contract`, à la même place et avec les mêmes champs, **uniquement** pour que les contrats déjà stockés (CF `contracts`, JSON) et les anciens blocs `ContractRegister` se désérialisent et se rejouent. `ContractAction::validate()` la refuse **toujours** avec `ACCUMULATE_REFUND_RETIRED` (voir la section « Action retirée : `AccumulateRefund` » plus bas).
- Le trigger `OnNftBurn` se désérialise toujours (contrats existants), mais `ContractTrigger::validate()` le refuse à l'enregistrement et à la simulation : `400 {"error": "trigger: OnNftBurn is retired: no contract action runs on NFT burns; game payouts go through GameSettle"}` (`ON_NFT_BURN_RETIRED`). Un tel contrat ne ferait jamais rien.
- La simulation d'un événement `NftBurn` répond `matched: false`, `match_reason` = `ON_NFT_BURN_RETIRED`, sans aucun crédit.

> **Historique (retiré en 0.36.0)** : de v0.5.2 à v0.35.x, les 3 handlers burn NFT émettaient `NftBurnProcessed` sur l'[[event-system|EventBus]] ; un `ContractListener` (`spawn_contract_listener`, `pms-contracts/src/listener.rs`) évaluait les contrats `OnNftBurn` (`evaluate_nft_burn`) et poussait des refunds via le trait `RefundSink` (implémenté par `FeePoolRefundSink`) dans le `FeePool`, distribués au cycle suivant de [[fee-distribution]]. Tout ce chemin (listener, trait, sink, refunds du FeePool, événement) a été supprimé.

## Dates

| | Date |
|---|---|
| Créée | 2026-03-13 |
| Dernière mise à jour | 2026-12-19 |
| Version d'introduction | v0.2.1 |

## Configuration

### Frais de déploiement de contrat

Le déploiement d'un contrat peut être soumis à des frais, configurables via :

- **Fichier de configuration statique** (`pms-config`) : champ `contract_deployment_fee` dans la section `Fees` (ex: `"10.0"` pour 10 PMS).
- **RuntimeConfig** (hot-swap) : via `ConfigUpdate::SetContractDeploymentFee { fee: Option<String> }`, applicable sans redémarrage du nœud.
- **Per-ledger override** : champ `contract_deployment_fee` dans `LedgerOverrides`.

**Priorité de résolution** : `RuntimeConfig` > `EffectiveFees` (per-ledger) > valeur par défaut (None = pas de frais).

Si configuré, les frais sont débités automatiquement lors de l'appel à `POST /admin/contracts` et enregistrés dans un bloc Reward dans le DAG.

### Exemple de configuration TOML

```toml
[fees]
contract_deployment_fee = "50.0"  # 50 PMS par déploiement de contrat
```

### Hot-swap via API

```json
{
  "SetContractDeploymentFee": {
    "fee": "25.0"
  }
}
```

Pour désactiver les frais de déploiement : `{ "SetContractDeploymentFee": { "fee": null } }`.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-contracts` | `crates/pms-contracts/src/engine.rs` | Évaluation pure : `evaluate_transfer`, `evaluate_token_burn`, `simulate_contract` ; types `ContractResult`, `TransferFeeResult`, `MintNativeResult`, `SimulationEvent`, `SimulationResult`, `ExistingContractMatch` |
| `pms-contracts` | `crates/pms-contracts/src/lib.rs` | Re-exports de l'API publique ci-dessus |
| `pms-types-contract` | `crates/pms-types-contract/src/lib.rs` | Types de données : `Contract`, `ContractScope`, `ContractTrigger`, `ContractAction`, `MintFormula` (lecture seule), `TransferFeeFormula`, `TransferFeeSplit` ; `ContractAction::validate()` ; const `ACCUMULATE_REFUND_RETIRED` |
| `pms-types-payload` | `crates/pms-types-payload/src/payload.rs` | Variantes `PlainPayload::ContractRegister` et `PlainPayload::ContractUpdate` |
| `pms-server` | `crates/pms-server/src/api_fn/contracts.rs` | Endpoints API admin CRUD + simulate (validation des actions → 400 `action[i]: ...`) |
| `pms-server` | `crates/pms-server/src/api_fn/token_burn.rs` | `POST /v1/wallet/token/burn` : appelle `evaluate_token_burn` (voie B `MintNative`) |
| `pms-server` | `crates/pms-server/src/api_fn/tx_helpers.rs` | Chargement des frais de déploiement (`load_contract_deployment_fee`) |
| `pms-storage` | `crates/pms-storage/src/contract_store.rs` | Trait `ContractStorage` + implémentation in-memory pour les tests |
| `pms-storage` | `crates/pms-storage/src/rocks_store/contract_storage.rs` | Implémentation RocksDB de `ContractStorage` |
| `pms-core` | `crates/pms-core/src/validations/check.rs` | Validation des blocs `ContractRegister` et `ContractUpdate` (signature coordinateur, champs obligatoires) |
| `pms-core` | `crates/pms-core/src/validations/authority.rs` | Consensus `ContractRegister` : refuse un `AccumulateRefund` en PMS natif (`asset_id: null`) ; accepte (sans effet) un asset custom pour le rejeu du DAG testnet |
| `pms-config` | `crates/pms-config/src/config.rs` | Champ `contract_deployment_fee` dans `Fees` et `LedgerOverrides` |
| `pms-config` | `crates/pms-config/src/runtime.rs` | `RuntimeConfig.contract_deployment_fee` + `ConfigUpdate::SetContractDeploymentFee` |

### Fichiers de tests

| Crate | Fichier | Couverture |
|-------|---------|------------|
| `pms-core` | `crates/pms-core/tests/contract_validation.rs` | Validation DAG : signature coordinateur, champs vides, scopes, triggers |
| `pms-storage` | `crates/pms-storage/tests/contract_store_test.rs` | CRUD RocksDB, filtrage par type/scope, toggle enable/disable, wildcard |
| `pms-contracts` | `crates/pms-contracts/src/engine.rs` (tests inline) | Transfer fees, `MintNative`, scope ledger, contrats désactivés, wildcard, simulation |
| `pms-server` | `crates/pms-server/tests/dag_sandbox.rs` | Test intégration `test_edn_transfer_fee_flow` — lifecycle EDN : contrat `AccumulateRefund` refusé (400), contrat legacy `AccumulateRefund` injecté directement dans le store et resté inerte, burn NFT sans crédit, mint → transfer → fee 5% (v0.5.17, réécrit 0.36.0) |
| `pms-server` | `crates/pms-server/tests/dag_sandbox.rs` | Test intégration `test_contract_simulate_endpoint` — simulate dry-run + sandbox mode lifecycle (v0.6.8) |
| `pms-server` | `crates/pms-server/tests/dag_sandbox.rs` | Test intégration `test_contract_registration_concurrent` — 10 registrations concurrentes + vérification enabled=false (v0.6.8) |
| `pms-types-contract` | `crates/pms-types-contract/src/lib.rs` (tests inline) | Sérialisation/désérialisation, scope matching |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `evaluate_token_burn()` | `crates/pms-contracts/src/engine.rs` | Évalue les contrats `OnTokenBurn{asset_id}` : retourne des `MintNativeResult` (`burn × num / den`). Le mint réel est fait par l'appelant sous le budget d'émission ([[budget-emission]]). `EmitEvent` est loggé ; `TransferFee` et `AccumulateRefund` sont ignorées. |
| `ContractAction::validate()` | `crates/pms-types-contract/src/lib.rs` | Valide une action : splits `TransferFee` (somme = 10000), taux `MintNative` non nuls ; refuse **toujours** `AccumulateRefund` (`ACCUMULATE_REFUND_RETIRED`). |
| `ACCUMULATE_REFUND_RETIRED` | `crates/pms-types-contract/src/lib.rs` | Const : `"AccumulateRefund is retired: burns no longer credit refunds; game payouts go through GameSettle"` (raison du refus, v0.36.0). |
| `ContractTrigger::validate()` | `crates/pms-types-contract/src/lib.rs` | Valide un trigger à l'enregistrement / la simulation : refuse `OnNftBurn` (`ON_NFT_BURN_RETIRED`, v0.36.0). |
| `ON_NFT_BURN_RETIRED` | `crates/pms-types-contract/src/lib.rs` | Const : `"OnNftBurn is retired: no contract action runs on NFT burns; game payouts go through GameSettle"` — raison du refus du trigger, et `match_reason` d'une simulation `NftBurn` (v0.36.0). |
| `register_contract()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler API pour l'enregistrement d'un nouveau contrat (génère l'ID SHA-256, charge les frais de déploiement) |
| `list_contracts()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler API pour lister tous les contrats enregistrés |
| `get_contract()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler API pour récupérer les détails d'un contrat par ID |
| `update_contract()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler API PUT pour mise à jour partielle d'un contrat (scope, actions, enabled), auto-bump version (v0.5.6) |
| `toggle_contract()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler API pour activer/désactiver un contrat existant |
| `evaluate_transfer()` | `crates/pms-contracts/src/engine.rs` | Évalue les contrats `OnTransfer` pour un transfert donné — retourne les `TransferFeeResult` à ajouter comme TxOutput (v0.5.5). Diagnostic logging ajouté v0.5.17 : log quand aucun contrat trouvé et quand évaluation en cours. |
| `evaluate_transfer_formula()` | `crates/pms-contracts/src/engine.rs` | Évalue une `TransferFeeFormula` (`PercentageBps` ou `FixedAmount`) sur un montant Decimal (v0.5.5) |
| `find_token_burn_contracts()` | `crates/pms-storage/src/contract_store.rs` | Recherche les contrats actifs matching un trigger `OnTokenBurn{asset_id}` + scope ledger (utilisée par `evaluate_token_burn`) |
| `find_transfer_contracts()` | `crates/pms-storage/src/contract_store.rs` | Recherche les contrats actifs matching un trigger `OnTransfer` + scope ledger (v0.5.5) |
| `set_enabled()` | `crates/pms-storage/src/contract_store.rs` | Active ou désactive un contrat dans le store |
| `load_contract_deployment_fee()` | `crates/pms-server/src/api_fn/tx_helpers.rs` | Charge le montant des frais de déploiement depuis `RuntimeConfig` ou `EffectiveFees` |
| `require_coordinator_signature()` | `crates/pms-core/src/validations/check.rs` | Valide que le bloc est signé par le coordinateur (utilisée pour `ContractRegister` et `ContractUpdate`) |
| `ContractScope::matches()` | `crates/pms-types-contract/src/lib.rs` | Vérifie si un contrat s'applique à un ledger donné (`Global` = tous, `Ledger(ids)` = liste spécifique) |
| `simulate_contract()` | `crates/pms-contracts/src/engine.rs` | Dry-run : évalue un contrat candidat contre un événement fictif sans persister. Construit un `InMemoryContractStore` éphémère, force-enable le candidat, évalue, filtre les résultats, détecte les contrats existants qui matchent. (v0.6.8) |
| `simulate_contract_handler()` | `crates/pms-server/src/api_fn/contracts.rs` | Handler HTTP pour `POST /admin/contracts/simulate`. Valide le contrat, appelle `simulate_contract()`, retourne `SimulationResult`. (v0.6.8) |

## Endpoints API

Tous les endpoints de gestion des contrats sont sous le préfixe `/admin/` et accessibles uniquement au coordinateur.

| Méthode | Path | Description |
|---------|------|-------------|
| `POST` | `/admin/contracts` | Enregistre un nouveau contrat (`enabled: false` par défaut, sandbox mode v0.6.8). Génère un `contract_id` (SHA-256 de name+trigger+actions). Valide chaque action (`ContractAction::validate()`, 400 `{"error": "action[i]: ..."}` sinon). Charge les frais de déploiement si configurés. Retourne `201 Created`. |
| `GET` | `/admin/contracts` | Liste tous les contrats enregistrés (actifs et inactifs, y compris les contrats legacy `AccumulateRefund`). Retourne `{ "contracts": [...] }`. |
| `GET` | `/admin/contracts/{contract_id}` | Récupère les détails d'un contrat par son ID. Retourne `404` si inexistant. |
| `PUT` | `/admin/contracts/{contract_id}` | Met à jour un contrat (scope, actions, enabled — partial update). Auto-bumpe la version. Valide les actions fournies (splits TransferFee v0.5.6, refus `AccumulateRefund` v0.36.0). Un `PUT` qui ne change que `enabled` fonctionne sur un contrat legacy. |
| `POST` | `/admin/contracts/simulate` | **Dry-run** : simule un contrat candidat contre un événement fictif. Retourne `SimulationResult` sans persister. Valide les actions du candidat (400 sur `AccumulateRefund`). (v0.6.8) |
| `POST` | `/admin/contracts/{contract_id}/toggle` | Active ou désactive un contrat. Body : `{ "enabled": bool, "reason": "..." }`. |

### Action retirée : `AccumulateRefund`

Depuis v0.36.0, toute requête qui **fournit** une action `AccumulateRefund` (quel que soit `asset_id`) est refusée par `POST /admin/contracts`, `PUT /admin/contracts/{id}` (quand `actions` est fourni) et `POST /admin/contracts/simulate` :

```json
POST /admin/contracts
{
  "name": "cube-burn-edenite",
  "scope": { "Ledger": ["eden"] },
  "trigger": { "OnNftBurn": { "nft_type": "cube" } },
  "actions": [
    { "AccumulateRefund": { "asset_id": "edenite", "formula": { "FixedAmount": { "amount": "1" } } } }
  ]
}
```

```json
400 Bad Request
{ "error": "action[0]: AccumulateRefund is retired: burns no longer credit refunds; game payouts go through GameSettle" }
```

Les contrats legacy déjà stockés (ex. `edenite-cube-burn` sur le testnet) restent lisibles et peuvent être désactivés (`PUT` avec seulement `enabled`, ou `toggle`), mais n'ont plus aucun effet même activés. Les gains de jeu passent par [[game-settlement]].

### Exemple : enregistrer un contrat de frais de transfert avec splits (v0.5.6)

**Requête :**

```json
POST /admin/contracts
{
  "name": "eden-transfer-fee",
  "scope": { "Ledger": ["eden"] },
  "trigger": { "OnTransfer": { "asset_id": null } },
  "actions": [
    {
      "TransferFee": {
        "formula": { "PercentageBps": { "rate_bps": 500 } },
        "splits": [
          { "address": "pms1creator...", "share_bps": 6000 },
          { "address": "pms1treasury...", "share_bps": 4000 }
        ]
      }
    }
  ]
}
```

> **Note (v0.6.8)** : Le champ `enabled` est optionnel et vaut `false` par défaut (sandbox mode). Passer `"enabled": true` pour activer immédiatement.

**Réponse :**

```json
{
  "contract_id": "a1b2c3d4e5f6...",
  "name": "eden-transfer-fee",
  "enabled": false,
  "fee_charged": "50.0",
  "fee_block_id": "block_abc123..."
}
```

**Résultat :** Une fois activé, chaque transfert sur le ledger `eden` prélèvera 5% du montant au sender. 60% du frais ira au créateur (`pms1creator`) et 40% au trésor (`pms1treasury`). Cela s'applique à tous les assets (EDN, PMS, etc.) car `asset_id: null` est un wildcard.

### Exemple : mettre à jour les splits d'un contrat (v0.5.6)

**Requête :**

```json
PUT /admin/contracts/{contract_id}
{
  "actions": [
    {
      "TransferFee": {
        "formula": { "PercentageBps": { "rate_bps": 300 } },
        "splits": [
          { "address": "pms1creator...", "share_bps": 5000 },
          { "address": "pms1treasury...", "share_bps": 3000 },
          { "address": "pms1community...", "share_bps": 2000 }
        ]
      }
    }
  ]
}
```

**Résultat :** Le contrat est mis à jour avec un nouveau taux (3%) et 3 bénéficiaires (50/30/20). La version du contrat est auto-incrémentée. Seuls les champs fournis sont modifiés (partial update).

### Sandbox Mode (v0.6.8)

Depuis v0.6.8, les contrats sont enregistrés avec `enabled: false` par défaut (sandbox mode). Cela permet de simuler et vérifier un contrat avant de l'activer en production.

**Workflow recommandé :**
1. **Simuler** : `POST /admin/contracts/simulate` avec le contrat candidat + un événement fictif → vérifier le `SimulationResult`.
2. **Enregistrer** : `POST /admin/contracts` (sans `"enabled": true`) → contrat créé mais inactif.
3. **Activer** : `POST /admin/contracts/{id}/toggle` avec `{ "enabled": true }` → contrat activé en production.

Pour activer immédiatement (backward-compatible) : passer `"enabled": true` dans le body de registration.

### Exemple : simuler un contrat de frais de transfert (v0.6.8)

**Requête :**

```json
POST /admin/contracts/simulate
{
  "contract": {
    "name": "eden-transfer-fee-5pct",
    "scope": { "Ledger": ["eden"] },
    "trigger": { "OnTransfer": { "asset_id": null } },
    "actions": [
      {
        "TransferFee": {
          "formula": { "PercentageBps": { "rate_bps": 500 } },
          "splits": [
            { "address": "pms1creator...", "share_bps": 10000 }
          ]
        }
      }
    ]
  },
  "event": {
    "Transfer": {
      "ledger_id": "eden",
      "asset_id": "edenite",
      "transfer_amount": "100.0"
    }
  }
}
```

**Réponse :**

```json
{
  "matched": true,
  "transfer_fee_results": [
    {
      "contract_id": "sim_...",
      "contract_name": "eden-transfer-fee-5pct",
      "beneficiary_address": "pms1creator...",
      "fee_amount": "5.00000000"
    }
  ]
}
```

### Exemple : désactiver un contrat

```json
POST /admin/contracts/{contract_id}/toggle
{
  "enabled": false,
  "reason": "Maintenance programmée"
}
```

## RocksDB Column Families

| Column Family | Clé | Valeur | Description |
|---------------|-----|--------|-------------|
| `contracts` | `contract_id` (bytes) | `Contract` (JSON sérialisé) | Stockage de tous les contrats déclaratifs. Scan complet pour la recherche (nombre de contrats supposé faible). |

Le CF `contracts` est déclaré dans deux listes dans `crates/pms-storage/src/rocks_store/store.rs` :
- `CF_NAMES` (ligne 163) : utilisé par `open_db_multi_prefix()`
- Tableau hardcodé dans `new()` (ligne 290) : utilisé pour la création initiale

**Important** : les deux listes doivent toujours être synchronisées.

## Types et Structures

### `Contract`

Structure principale représentant un contrat déclaratif enregistré.

```rust
pub struct Contract {
    pub contract_id: String,    // ID unique (hash SHA-256 du contenu)
    pub name: String,           // Nom lisible (ex: "eden-transfer-fee")
    pub scope: ContractScope,   // Portée d'application
    pub trigger: ContractTrigger, // Événement déclencheur
    pub actions: Vec<ContractAction>, // Actions à exécuter
    pub enabled: bool,          // Actif ou non
    pub version: u32,           // Version (incrémentée lors de mises à jour)
}
```

### `ContractScope`

Portée d'application d'un contrat dans un engine [[multi-ledger]].

```rust
pub enum ContractScope {
    Global,             // S'applique à tous les ledgers
    Ledger(Vec<String>), // S'applique uniquement aux ledgers listés
}
```

- `Global` : le contrat s'applique à tous les ledgers du nœud.
- `Ledger(vec)` : le contrat s'applique uniquement aux ledgers dont l'ID est présent dans la liste.
- `ContractScope::matches(ledger_id)` retourne `true` si le contrat s'applique au ledger donné.

### `ContractTrigger`

Événement qui déclenche l'évaluation d'un contrat.

```rust
pub enum ContractTrigger {
    OnNftBurn { nft_type: Option<String> },  // Burn de NFT — plus aucune action depuis 0.36.0
    OnTokenBurn { asset_id: String },        // Burn de token fungible (UTXO)
    OnTransfer { asset_id: Option<String> }, // Transfert de tokens (v0.5.5)
}
```

- `OnNftBurn { nft_type }` : se désérialise toujours (contrats legacy, simulation), mais **rien ne s'exécute sur un burn de NFT** depuis 0.36.0 — la seule action qui l'utilisait (`AccumulateRefund`) est retirée. Gains de jeu : [[game-settlement]].
- `OnTokenBurn { asset_id }` : déclenché par `POST /v1/wallet/token/burn`, évalué de façon synchrone par `evaluate_token_burn()` (voie B, action `MintNative`, v0.14.0).
- `OnTransfer { asset_id: None }` : matche tous les transferts quel que soit l'asset (v0.5.5).
- `OnTransfer { asset_id: Some("edenite") }` : matche uniquement les transferts d'edenite.

### `ContractAction`

Action exécutée quand un contrat est déclenché.

```rust
pub enum ContractAction {
    AccumulateRefund {             // RETIRÉE (0.36.0) — lecture seule, toujours refusée par validate()
        asset_id: Option<String>,
        formula: MintFormula,
    },
    EmitEvent {
        event_type: String,        // Type d'événement (pour traitement off-chain)
    },
    TransferFee {                  // Frais de transfert (v0.5.5, splits v0.5.6)
        formula: TransferFeeFormula,  // Formule de calcul du frais
        splits: Vec<TransferFeeSplit>, // Répartition multi-wallet (somme = 10000 bps)
    },
    MintNative {                   // Conversion token → PMS natif (v0.14.0, voie B)
        rate_numerator: u64,       // PMS minté = burn × num / den
        rate_denominator: u64,     // ≠ 0
    },
}
```

- `AccumulateRefund` (**retirée en 0.36.0**) : conservée à sa place, champs inchangés, uniquement pour désérialiser les contrats stockés et rejouer les anciens blocs `ContractRegister`. `ContractAction::validate()` la refuse toujours avec `ACCUMULATE_REFUND_RETIRED` ; le moteur ne l'évalue jamais. Elle créditait autrefois un remboursement au burner d'un NFT via le `FeePool`. Les gains de jeu passent désormais par [[game-settlement]].
- `EmitEvent` : émet un log/événement (pour webhooks, notifications off-chain).
- `MintNative` (v0.14.0) : sur `OnTokenBurn`, minte du PMS natif au burner au taux `num/den`, **sous le budget d'émission partagé** (le contrat ne porte que le taux, le mint est exécuté par le serveur). Voir [[budget-emission]]. `validate()` exige `rate_numerator > 0` et `rate_denominator ≠ 0`.
- `TransferFee` (v0.5.5, multi-wallet v0.5.6) : prélève un frais au sender lors d'un transfert et le répartit entre plusieurs bénéficiaires via `splits`. Chaque split a une `address` et un `share_bps` (basis points, somme = 10,000). Le frais est un `TxOutput` additionnel par split dans la transaction (déductif, pas de mint). Arrondi dust-free : le dernier split reçoit `total - sum(previous)`. Évalué au moment de la préparation de la TX.

### `TransferFeeSplit` (v0.5.6)

Répartition d'un frais de transfert entre plusieurs wallets.

```rust
pub struct TransferFeeSplit {
    pub address: String,  // Adresse du bénéficiaire
    pub share_bps: u32,   // Part en basis points (sur 10,000)
}
```

- `share_bps` en basis points (6000 = 60%, 4000 = 40%).
- La somme de tous les `share_bps` DOIT être exactement 10,000.
- Validé par `ContractAction::validate()` : non-vide, somme = 10000, shares > 0, adresses non-vides.

### `MintFormula` (lecture seule depuis 0.36.0)

Formule de montant de l'action retirée `AccumulateRefund`. Conservée pour désérialiser les contrats existants ; plus aucune action en service ne l'utilise et **le moteur ne l'évalue plus** (l'ancien évaluateur `evaluate_formula` / `find_attribute` a été supprimé). Le format est documenté ci-dessous pour lire les contrats legacy.

```rust
pub enum MintFormula {
    FixedRate {
        rate_numerator: u64,     // Numérateur du taux
        rate_denominator: u64,   // Dénominateur du taux
    },
    AttributeFormula {
        attribute_names: Vec<String>, // Noms des attributs NFT à multiplier
        divisor: u64,                 // Diviseur final
    },
    FixedAmount {
        amount: String,          // Montant fixe par item (ex: "5.5")
    },
}
```

**Sens historique des variantes** (avant 0.36.0, plus calculé aujourd'hui) :

| Formule | Calcul (historique) |
|---------|---------------------|
| `FixedRate` | `count * numerator / denominator` |
| `AttributeFormula` | `(attr[0] * attr[1] * ... * attr[n]) * count / divisor` (attributs lus dans `extra` des metadata NFT) |
| `FixedAmount` | `amount * count` |

### `TransferFeeFormula` (v0.5.5)

Formule pour calculer un frais de transfert prélevé au sender.

```rust
pub enum TransferFeeFormula {
    PercentageBps { rate_bps: u32 },  // fee = amount * rate_bps / 10_000
    FixedAmount { amount: String },   // Montant fixe par transfert
}
```

**Calculs :**

| Formule | Calcul | Exemple |
|---------|--------|---------|
| `PercentageBps` | `amount * rate_bps / 10000` | 100 EDN avec 500 bps (5%) = 5.0 EDN |
| `FixedAmount` | montant fixe | 2.5 EDN par transfert |

- `rate_bps` en basis points (100 bps = 1%, 500 bps = 5%, 10000 bps = 100%).
- `rate_bps > 10000` rejeté avec erreur (dépasse 100%).
- Arrondi à 8 décimales (`round_dp(8)`).

### `TransferFeeResult` (v0.5.5)

Résultat de l'évaluation d'un contrat de frais de transfert, retourné par `evaluate_transfer()`.

```rust
pub struct TransferFeeResult {
    pub contract_id: String,         // ID du contrat déclenché
    pub contract_name: String,       // Nom du contrat
    pub beneficiary_address: String, // Adresse du bénéficiaire
    pub fee_amount: Decimal,         // Montant du frais prélevé
}
```

### `MintNativeResult` (v0.14.0)

Instruction de mint de PMS natif retournée par `evaluate_token_burn()` (action `MintNative`). Le mint est exécuté par le handler de burn de token, sous le budget d'émission.

```rust
pub struct MintNativeResult {
    pub contract_id: String,    // ID du contrat déclenché
    pub contract_name: String,  // Nom du contrat
    pub recipient: String,      // Adresse créditée (le burner)
    pub amount: Decimal,        // PMS à minter = burn × num / den
    pub details: String,        // Détails d'exécution (audit/logging)
}
```

### `ContractResult`

Crédit qu'un contrat produirait, tel que `simulate_contract()` l'affiche dans `SimulationResult.burn_results` — aujourd'hui uniquement le mint de PMS natif d'un `MintNative` (simulation `TokenBurn`). Les noms de champs `refund_*` sont conservés pour la stabilité du format JSON public de la simulation ; ils datent de l'action retirée `AccumulateRefund`.

```rust
pub struct ContractResult {
    pub contract_id: String,      // ID du contrat déclenché
    pub contract_name: String,    // Nom du contrat
    pub refund_address: String,   // Adresse du wallet crédité
    pub refund_amount: Decimal,   // Montant crédité
    pub asset_id: Option<String>, // Asset crédité (None = PMS natif)
    pub details: String,          // Détails d'exécution (audit/logging)
}
```

### `SimulationEvent` (v0.6.8)

Événement fictif pour la simulation d'un contrat. Utilisé par `POST /admin/contracts/simulate`.

```rust
pub enum SimulationEvent {
    NftBurn {
        ledger_id: String,
        burner_address: String,
        nft_type: Option<String>,
        metadata: Option<NftMetadata>,
        token_count: u64,
    },
    Transfer {
        ledger_id: String,
        asset_id: Option<String>,
        transfer_amount: String,  // Decimal en string pour la précision JSON
    },
    TokenBurn {
        ledger_id: String,
        asset_id: String,
        burn_amount: String,
    },
}
```

- `NftBurn` : accepté pour compatibilité du format, mais aucun contrat ne s'exécute sur un burn de NFT : la réponse est `matched: false` avec `match_reason` = `ON_NFT_BURN_RETIRED` (v0.36.0), quel que soit le candidat. `metadata` est ignoré.
- `Transfer` : simule un transfert de tokens. `transfer_amount` en string pour éviter les pertes de précision JSON.
- `TokenBurn` : simule un burn de tokens fungibles (voie B) : évalue les `MintNative` du candidat et des contrats existants (`evaluate_token_burn`), résultats dans `burn_results`.

### `SimulationResult` (v0.6.8)

Résultat de la simulation d'un contrat candidat.

```rust
pub struct SimulationResult {
    pub matched: bool,
    pub match_reason: Option<String>,
    pub burn_results: Vec<ContractResult>,
    pub transfer_fee_results: Vec<TransferFeeResult>,
    pub warnings: Vec<String>,
    pub existing_contract_matches: Vec<ExistingContractMatch>,
}
```

- `matched` : `true` si le contrat candidat match le scope et le trigger de l'événement.
- `match_reason` : explication textuelle du match/mismatch.
- `burn_results` : crédits `MintNative` d'une simulation `TokenBurn` (`ContractResult`).
- `transfer_fee_results` : résultats pour les triggers `OnTransfer` (montants de fees).
- `warnings` : avertissements.
- `existing_contract_matches` : contrats déjà enregistrés qui matchent aussi l'événement (alerte de conflit).

Les champs vides sont omis du JSON (`skip_serializing_if = "Vec::is_empty"` / `Option::is_none`).

**Exemple — simulation `NftBurn` (v0.36.0)** : un candidat `OnNftBurn` est refusé avant la simulation (`400 {"error": "trigger: OnNftBurn is retired: no contract action runs on NFT burns; game payouts go through GameSettle"}`) ; un candidat d'un autre trigger contre un événement `NftBurn` reçoit :

```json
{
  "matched": false,
  "match_reason": "OnNftBurn is retired: no contract action runs on NFT burns; game payouts go through GameSettle"
}
```

### `ExistingContractMatch` (v0.6.8)

Contrat existant qui match le même événement que le candidat simulé.

```rust
pub struct ExistingContractMatch {
    pub contract_id: String,
    pub contract_name: String,
    pub version: u32,
}
```

### Payload DAG

Les contrats sont également propagés via le DAG sous forme de blocs signés par le coordinateur :

```rust
// Dans PlainPayload (pms-types-payload)
ContractRegister(Contract),          // Enregistrement d'un nouveau contrat
ContractUpdate {                     // Activation/désactivation
    contract_id: String,
    enabled: bool,
    reason: String,
},
```

Ces blocs sont validés par `validate_block()` dans `pms-core` avec les règles suivantes :
- **Signature coordinateur obligatoire** : seul le nœud coordinateur peut enregistrer ou modifier des contrats.
- **Champs obligatoires** : `contract_id` non vide, `name` non vide (pas de whitespace-only), au moins une action pour `ContractRegister`.

## Interactions

### [[nft-system|Burn NFT]] — aucune évaluation de contrat (v0.36.0)

Les 3 handlers burn du [[nft-system]] (`burn_nft`, `burn_nft_simple`, `burn_nft_batch_simple`) n'évaluent plus aucun contrat et n'émettent plus d'événement dédié : ils ne pré-chargent plus non plus les metadata du NFT depuis le DAG avant le burn (ce pré-chargement ne servait qu'au listener). Un burn de NFT détruit le token, rien de plus. Les gains de jeu en EDN passent par [[game-settlement]].

### [[game-settlement|GameSettle]] (gains de jeu)

Le remplaçant du couple « burn de cube → refund `AccumulateRefund` » : un service de jeu signe des lots de paiements, le coordinateur les grave dans un bloc `GameSettle`, sous un budget quotidien gouverné par actif. Ce n'est **pas** un contrat déclaratif : le moteur de contrats n'y participe pas.

### [[fee-distribution|Fee Distribution]]

Les contrats ne créditent plus rien via le `FeePool` : celui-ci ne contient que des frais en PMS natif (plus de `burn_refunds` depuis 0.36.0). Les `TransferFee` sont des `TxOutput` de la transaction elle-même ; les `MintNative` passent par le budget d'émission ([[budget-emission]]).

### Validation DAG (pms-core)

Les blocs `ContractRegister` et `ContractUpdate` sont validés au niveau du DAG par `validate_block()` dans `crates/pms-core/src/validations/check.rs`. La validation impose :
- Signature du coordinateur (`require_coordinator_signature()`).
- `contract_id` non vide.
- `name` non vide et non whitespace-only (pour `ContractRegister`).
- Au moins une action (pour `ContractRegister`).
- Pas d'`AccumulateRefund` en **PMS natif** (`asset_id: null`) dans un `ContractRegister` (`crates/pms-core/src/validations/authority.rs`, depuis 0.35.0 A3).

Le consensus **accepte** encore un `ContractRegister` portant un `AccumulateRefund` en asset custom : le DAG du testnet contient le contrat `edenite-cube-burn` et un nœud doit pouvoir le rejouer depuis la genèse. L'accepter est sans effet — un bloc n'écrit pas le store de contrats, et l'action n'est jamais évaluée. Le refus de toute nouvelle action `AccumulateRefund` se fait à l'API (`ContractAction::validate()`).

### Configuration hot-swap (RuntimeConfig)

Le champ `contract_deployment_fee` peut être modifié à chaud via `ConfigUpdate::SetContractDeploymentFee { fee: Option<String> }` dans le système `RuntimeConfig` de `pms-config`. Cela permet d'ajuster les frais de déploiement sans redémarrage du nœud.

### Transfer Fees → TX Preparation (v0.5.5)

Les contrats `OnTransfer` sont évalués **au moment de la préparation de la transaction** (pas via l'EventBus). C'est une évaluation synchrone dans `prepare_tx()` et `wallet_send_simple()` :

1. Le handler calcule le montant du transfert.
2. `evaluate_transfer()` recherche les contrats `OnTransfer` matching (asset + ledger scope) via `state.contract_store`.
3. Pour chaque contrat, la `TransferFeeFormula` est évaluée → `TransferFeeResult`.
4. Les frais sont sommés et ajoutés à `total_needed` pour la sélection de coins.
5. Un `TxOutput` additionnel est inséré pour chaque bénéficiaire (même asset que le transfert).
6. Le change est ajusté : `change = selected_sum - amount - transfer_fees`.

**Important (fix v0.5.10)** : `evaluate_transfer()` doit utiliser `state.contract_store` (qui pointe toujours vers le main RocksDB) et **non** `state.store` (qui est le store per-ledger sur les custom ledgers). Les contrats sont enregistrés globalement dans le main store — les stores per-ledger ont un CF `contracts` vide. Bug historique : transfer fees silencieusement ignorées sur tous les custom ledgers avant v0.5.10.

**Ordre des outputs :**
1. Destination (montant transféré)
2. Transfer fee(s) (frais pour le créateur/bénéficiaire)
3. Change (retour au sender)
4. PMS gas fee (frais anti-spam)
5. PMS change

**Validation :** `validate_transaction_async()` vérifie la conservation par asset (`sum(inputs) == sum(outputs)`). Les frais de transfert sont des outputs réguliers, équilibrés par les inputs. Aucun changement nécessaire dans la validation.

**Exemple :** Envoyer 100 EDN avec un contrat de 5% :
- Sender doit avoir ≥105 EDN + PMS pour le gas
- Outputs : 100 EDN (destinataire) + 5 EDN (créateur) + X EDN (change) + Y PMS (gas)

### [[economics|Gas Pool]] (ledgers custom)

Pour les ledgers custom (non-main), les handlers de burn vérifient les conditions du gas pool (`try_consume_gas()`) et de la subscription (`check_subscription_active()`) avant d'exécuter le burn.
