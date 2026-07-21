---
tags: [feature]
created: 2026-03-14
updated: 2026-07-21
version: v0.33.0
---

# Economics System (Fee Burn, Dynamic Fees, Storage Fees)

## Résumé

Le système Economics (v0.3.0) introduit six mécanismes économiques complémentaires pour transformer le réseau PMS d'un simple registre de transactions en un écosystème monétaire autosuffisant avec des leviers déflationnistes, anti-spam, et de tarification dynamique.

**Fee Burn** retire définitivement une fraction configurable des frais de transaction de la circulation, créant une pression déflationniste sur l'offre de PMS. Le taux est exprimé en basis points (bps) et appliqué lors de chaque distribution de fees par le Coordinator.

> ⚠️ **Le Gas Pool per-ledger a été SUPPRIMÉ en v0.33.0** (protocole 2.9, phase
> P2e) et remplacé par la [[gas-sponsorship|sponsorisation du gaz par asset]].
> Raison : il n'était **adossé à rien**. `POST /admin/gas-pool/deposit` était un
> `put_cf` direct — aucun PMS n'était débité de qui que ce soit, aucun bloc DAG
> n'était forgé, ce qui violait la règle « toute mutation d'état persistante DOIT
> être un bloc DAG ». Il était par ailleurs keyé par `ledger_id` et non par
> asset, admin-only (le créateur d'un token ne pouvait pas l'approvisionner), et
> son `try_consume_gas` débitait **à la tentative, pas au succès**, sans lock —
> deux transactions concurrentes lisaient le même solde et le dépensaient deux
> fois. La section 2 ci-dessous est conservée à titre d'**historique** ; rien de
> ce qu'elle décrit n'existe encore dans le code.

**Dynamic Fees** ajuste automatiquement les frais de transaction en fonction de la congestion du réseau. Un `TpsTracker` mesure le nombre de blocs persistés dans une fenêtre glissante de 60 secondes. Quand le TPS dépasse le `target_tps` configuré, un multiplicateur (jusqu'à `max_fee_multiplier`) est appliqué aux frais.

**Storage Fees** ajoute un surcharge proportionnel à la taille du payload (en KB). Chaque KB de données (arrondi au supérieur) est facturé selon un taux configurable. Ce mécanisme est appliqué sur le mint de NFT (metadata payload).

**Cross-Ledger Fee** applique un multiplicateur sur les frais standard lors des transferts inter-ledgers via le [[bridge]]. Le multiplicateur par défaut est 2.0x.

**Contract Deployment Fee** facture un montant fixe en PMS lors de l'enregistrement d'un nouveau [[smart-contracts|contrat déclaratif]].

Tous ces mécanismes sont configurables à chaud via `RuntimeConfig` (ConfigUpdate) et supportent des overrides per-ledger via `LedgerFeesOverride`.

## Dates

| | Date |
|---|---|
| Créée | 2026-03-14 |
| Dernière mise à jour | 2026-03-14 |
| Version d'introduction | v0.3.0 |

## Sous-fonctionnalités

### 1. Fee Burn (Mécanisme déflationniste)

Lors de la [[fee-distribution|distribution automatique des fees]] (`perform_fee_distribution()`), une fraction `burn_rate_bps` du total des fees est retirée de la circulation avant distribution. Le montant brûlé est persisté dans RocksDB (`total_burned`) et exposé via `GET /v1/supply`.

- **Taux par défaut** : 0 bps (désactivé)
- **Taux recommandé** : 3000 bps (30%)
- **Plafond** : 10 000 bps (100%, cap automatique si dépassé)
- **Précision** : 8 décimales (`round_dp(8)`)

### 2. ~~Gas Pool (Anti-spam per-ledger)~~ — SUPPRIMÉ en v0.33.0

**Historique uniquement.** Chaque ledger custom possédait un `GasPool`
(`balance`, `total_consumed`, `total_deposited`, `created_at`), débité à chaque
transaction, le ledger passant read-only sous le seuil minimum.

Ce qui l'a remplacé : une **réserve par asset**, adossée à de vrais UTXOs PMS sur
une adresse dérivée sans clé (`spool1…`), approvisionnée par l'émetteur via un
bloc DAG signé, avec un invariant vérifiable par n'importe qui —
`Σ UTXOs(réserve) == deposited − settled`. Voir [[gas-sponsorship]].

La migration `mig_13_to_14` **purge** la CF `gas_pools` sans rien reporter : ces
soldes n'étaient adossés à aucun PMS, les migrer aurait transformé du crédit

### 3. Dynamic Fees (Tarification par congestion)

Le `TpsTracker` maintient une `VecDeque<Instant>` thread-safe (Mutex) de timestamps de blocs persistés dans une fenêtre glissante de 60 secondes.

Formule du multiplicateur :
```
multiplier = max(1.0, current_tps / target_tps)
```
Plafonné à `max_fee_multiplier` (défaut 5.0).

Le multiplicateur est calculé via `dynamic_fee_multiplier()` dans `tx_helpers.rs` et appliqué sur les frais de base des transactions.

### 4. Storage Fees (Surcharge par taille de payload)

Formule :
```
storage_fee = ceil(payload_bytes / 1024) * fee_per_kb
```
- Minimum 1 KB par transaction (même 1 byte coûte 1 KB)
- Appliqué sur le mint de NFT (taille de la metadata sérialisée en JSON)
- Retourne 0 si le payload est vide ou si `fee_per_kb` est 0

### 5. Cross-Ledger Fee (Surcharge inter-ledgers)

Lors d'un transfert via le [[bridge]] (`POST /admin/bridge/transfer`), les frais standards sont multipliés par `cross_ledger_fee_multiplier` (défaut 2.0x). Le fee résultant est distribué via un bloc Reward.

### 6. Contract Deployment Fee (Frais de déploiement)

Lors de l'enregistrement d'un nouveau [[smart-contracts|contrat]] (`POST /admin/contracts`), un montant fixe `contract_deployment_fee` est chargé. Le fee est distribué via un bloc Reward.

## Configuration

### Configuration TOML (`config.toml` - section `[fees]`)

```toml
[fees]
# Fee Burn — Percentage of fees permanently burned (basis points)
# 0 = disabled, 3000 = 30%, 10000 = 100%
burn_rate_bps = 3000

# Dynamic Fees — Congestion-based multiplier
dynamic_fee_enabled = true
target_tps = 100                # Fees increase above this TPS
max_fee_multiplier = 5.0        # Maximum multiplier cap

# Storage Fees — Per-KB payload surcharge
storage_fee_per_kb = "0.01"     # PMS per KB of payload data

# Cross-Ledger Fee — Bridge transfer multiplier
cross_ledger_fee_multiplier = 2.0

# Contract Deployment Fee — One-time fee for registering a contract
contract_deployment_fee = "10.0"

# Ledger Subscription — Annual fee for custom ledgers (placeholder)
ledger_annual_fee_pms = "100.0"
```

### Per-Ledger Overrides (section `[[ledgers]]`)

```toml
[[ledgers]]
id = "my-custom-ledger"
network_id = "pms-custom"
prefix = "custom"

[ledgers.fees]
burn_rate_bps = 5000              # Override: 50% burn
contract_deployment_fee = "50.0"
storage_fee_per_kb = "0.05"
```

### RuntimeConfig Hot-Swap (via `POST /admin/config`)

Toutes les valeurs Economics sont modifiables à chaud via des transactions `ConfigUpdate` signées par le Coordinator :

```json
// SetBurnRate — Change the fee burn rate
{ "SetBurnRate": { "bps": 3000 } }

// SetContractDeploymentFee — Change deployment fee
{ "SetContractDeploymentFee": { "fee": "10.0" } }

// SetStorageFeePerKb — Change storage fee rate
{ "SetStorageFeePerKb": { "fee": "0.01" } }

// SetDynamicFee — Enable/configure dynamic fees
{
  "SetDynamicFee": {
    "enabled": true,
    "target_tps": 100,
    "max_multiplier": "5.0"
  }
}

// BatchUpdate — Multiple changes in one transaction
{
  "BatchUpdate": [
    { "SetBurnRate": { "bps": 3000 } },
    { "SetStorageFeePerKb": { "fee": "0.02" } },
    { "SetDynamicFee": { "enabled": true, "target_tps": 150, "max_multiplier": "3.0" } }
  ]
}
```

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-types-economics` | `crates/pms-types-economics/src/lib.rs` | Types partagés : `GasPool`, `FeeBurnResult`, `DynamicFeeInfo` |
| `pms-economics` | `crates/pms-economics/src/lib.rs` | Module racine, ré-export des sous-modules |
| `pms-economics` | `crates/pms-economics/src/fee_burn.rs` | Logique de calcul du burn (basis points) |
| `pms-economics` | `crates/pms-economics/src/dynamic_fee.rs` | `TpsTracker` : rolling window TPS + multiplicateur de congestion |
| `pms-economics` | `crates/pms-economics/src/storage_fee.rs` | Calcul du storage fee par KB |
| `pms-storage` | `crates/pms-storage/src/rocks_store/node_rewards_storage.rs` | `increment_total_burned()` / `get_total_burned()` : persistance du cumul brûlé |
| `pms-storage` | `crates/pms-storage/src/rocks_store/store.rs` | CFs `sponsor_pools`, `sponsor_allowlist` et `ledger_subscriptions` dans `CF_NAMES` et `new()` (`gas_pools` est conservée VIDE : RocksDB refuse d'ouvrir une base dont un CF n'est pas déclaré) |
| `pms-config` | `crates/pms-config/src/config.rs` | `FeesSettings` : champs `burn_rate_bps`, `contract_deployment_fee`, `storage_fee_per_kb`, `dynamic_fee_enabled`, `target_tps`, `max_fee_multiplier`, `cross_ledger_fee_multiplier`, `ledger_annual_fee_pms` |
| `pms-config` | `crates/pms-config/src/config.rs` | `LedgerFeesOverride` : overrides per-ledger pour les champs economics |
| `pms-config` | `crates/pms-config/src/runtime.rs` | `RuntimeConfig` : champs `burn_rate_bps`, `contract_deployment_fee`, `storage_fee_per_kb`, `dynamic_fee_enabled`, `target_tps`, `max_fee_multiplier` |
| `pms-config` | `crates/pms-config/src/runtime.rs` | `ConfigUpdate` : variantes `SetBurnRate`, `SetContractDeploymentFee`, `SetStorageFeePerKb`, `SetDynamicFee` |
| `pms-server` | `crates/pms-server/src/fee_distribution.rs` | `perform_fee_distribution()` : intégration du burn dans la distribution des fees |
| `pms-server` | `crates/pms-server/src/api.rs` | `AppState.tps_tracker` : instance partagée du `TpsTracker` (60s window) |
| `pms-server` | `crates/pms-server/src/api_fn/tx_helpers/` | `dynamic_fee_multiplier()`, `load_storage_fee_per_kb()`, `load_burn_rate_bps()`, `load_contract_deployment_fee()`, `EffectiveFees` |
| `pms-server` | `crates/pms-server/src/api_fn/bridge.rs` | Intégration cross-ledger fee dans `admin_bridge_transfer()` |
| `pms-server` | `crates/pms-server/src/api_fn/contracts.rs` | Intégration contract deployment fee dans `register_contract()` |
| `pms-server` | `crates/pms-server/src/api_fn/supply.rs` | `total_burned` exposé dans la réponse de `GET /v1/supply` |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `calculate_fee_burn(total_fees, burn_rate_bps)` | `crates/pms-economics/src/fee_burn.rs` | Calcule la portion brûlée vs distribuable. Retourne `FeeBurnResult { burned, distributable }`. Précision 8 décimales, cap à 10 000 bps. |
| `TpsTracker::new(window_secs)` | `crates/pms-economics/src/dynamic_fee.rs` | Crée un tracker avec fenêtre glissante (défaut 60s). |
| `TpsTracker::record_block()` | `crates/pms-economics/src/dynamic_fee.rs` | Enregistre un timestamp de bloc (appelé après chaque `persist_block` réussi dans `persist_and_broadcast()`). |
| `TpsTracker::current_tps()` | `crates/pms-economics/src/dynamic_fee.rs` | Calcule le TPS courant (blocs dans la fenêtre / durée fenêtre). Prune automatiquement les entrées obsolètes. |
| `TpsTracker::fee_multiplier(target_tps, max_multiplier)` | `crates/pms-economics/src/dynamic_fee.rs` | Retourne `max(1.0, current_tps / target_tps)` plafonné à `max_multiplier`. |
| `TpsTracker::info(target_tps, max_multiplier)` | `crates/pms-economics/src/dynamic_fee.rs` | Retourne `DynamicFeeInfo { current_tps, target_tps, multiplier }` pour diagnostics/API. |
| `calculate_storage_fee(payload_bytes, fee_per_kb)` | `crates/pms-economics/src/storage_fee.rs` | Calcule `ceil(bytes / 1024) * fee_per_kb`. Minimum 1 KB. |
| `dynamic_fee_multiplier(store, tps_tracker)` | `crates/pms-server/src/api_fn/tx_helpers/` | Charge la RuntimeConfig, retourne le multiplicateur Decimal (1.0 si désactivé). |
| `load_storage_fee_per_kb(store, eff)` | `crates/pms-server/src/api_fn/tx_helpers/` | Charge le fee per KB (priorité RuntimeConfig > EffectiveFees). |
| `load_burn_rate_bps(store, eff)` | `crates/pms-server/src/api_fn/tx_helpers/` | Charge le taux de burn (priorité RuntimeConfig > EffectiveFees). |
| `load_contract_deployment_fee(store, eff)` | `crates/pms-server/src/api_fn/tx_helpers/` | Charge le fee de déploiement de contrat. |
| `resolve_effective_fees(global, ledger_override)` | `crates/pms-server/src/api_fn/tx_helpers/` | Fusionne la config globale avec les overrides per-ledger. |
| `perform_fee_distribution(state, parent_id)` | `crates/pms-server/src/fee_distribution.rs` | Distribution automatique des fees : calcule le burn, distribue le reste aux nodes/treasury, crée un bloc Mint. Appelle `calculate_fee_burn()` et `increment_total_burned()`. |
| `persist_and_broadcast(state, wb)` | `crates/pms-server/src/api_fn/tx_helpers/` | Persiste un bloc et appelle `tps_tracker.record_block()` pour alimenter le calcul de TPS. |
| `increment_total_burned(amount)` | `crates/pms-storage/src/rocks_store/node_rewards_storage.rs` | Incrémente atomiquement le cumul brûlé dans RocksDB (CF `node_fee_pool`, clé `total_burned`). |
| `get_total_burned()` | `crates/pms-storage/src/rocks_store/node_rewards_storage.rs` | Lit le cumul brûlé depuis RocksDB. |

## Endpoints API

| Méthode | Path | Description |
|---------|------|-------------|
| `GET` | `/v1/supply` | Supply en circulation. Inclut le champ `total_burned` (cumul des fees brûlées). |
| `POST` | `/admin/config` | Hot-swap de la RuntimeConfig. Supporte `SetBurnRate`, `SetContractDeploymentFee`, `SetStorageFeePerKb`, `SetDynamicFee`, et `BatchUpdate`. |
| `GET` | `/admin/config` | Lire la RuntimeConfig courante (inclut tous les champs Economics). |
| `POST` | `/admin/contracts` | Enregistrer un [[smart-contracts|contrat]]. Facture `contract_deployment_fee` si configuré. Retourne `{ "fee_charged": "10.0", "fee_block_id": "..." }`. |
| `POST` | `/admin/bridge/transfer` | Transfert inter-ledgers. Applique `cross_ledger_fee_multiplier` sur les frais standard. |

## RocksDB Column Families

| Column Family | Clé | Valeur | Usage |
|---------------|-----|--------|-------|
| ~~`gas_pools`~~ | — | — | **Vidée par `mig_13_to_14`** (v0.33.0) et plus jamais écrite. La CF reste DÉCLARÉE : RocksDB refuse d'ouvrir une base contenant un CF non déclaré, et les bases existantes la contiennent. Remplacée par `sponsor_pools` — voir [[gas-sponsorship]]. |
| `ledger_subscriptions` | `ledger_id` (bytes) | `LedgerSubscription` (JSON) | Stockage des abonnements annuels per-ledger (réservé, pas encore implémenté dans les handlers). |
| `node_fee_pool` | `"total_burned"` (bytes) | Decimal string (ex: `"1523.45"`) | Cumul des fees brûlées. Incrémenté atomiquement à chaque distribution. |

**Note** : Les CFs sont déclarés dans :
- `RocksStore::CF_NAMES` (constante statique pour `open_db_multi_prefix()`)
- Le tableau inline dans `RocksStore::new()` (pour les ouvertures single-prefix)

Les deux listes **doivent** rester synchronisées. Historiquement, une désynchronisation entre ces deux listes a causé un crash au bootstrap (`ensure_column_families`).

## Types et Structures

### `GasPool` (`pms-types-economics`)

```rust
pub struct GasPool {
    pub ledger_id: String,
    pub balance: Decimal,         // Solde courant
    pub total_consumed: Decimal,  // Cumul à vie
    pub total_deposited: Decimal, // Cumul à vie
    pub created_at: i64,          // Unix timestamp (ms)
}
```

### `FeeBurnResult` (`pms-types-economics`)

```rust
pub struct FeeBurnResult {
    pub burned: Decimal,        // Montant retiré de la circulation
    pub distributable: Decimal, // Montant restant pour distribution
}
```

### `DynamicFeeInfo` (`pms-types-economics`)

```rust
pub struct DynamicFeeInfo {
    pub current_tps: f64,    // TPS mesuré
    pub target_tps: u32,     // Seuil cible
    pub multiplier: f64,     // Multiplicateur résultant (>= 1.0)
}
```

### `TpsTracker` (`pms-economics::dynamic_fee`)

```rust
pub struct TpsTracker {
    timestamps: Mutex<VecDeque<Instant>>, // Rolling window
    window_secs: u64,                     // Durée de la fenêtre (défaut 60s)
}
```

Thread-safe (Mutex interne). Capacité initiale de 4096 entrées. Les entrées obsolètes sont prunées automatiquement à chaque appel (`record_block`, `current_tps`, `fee_multiplier`).

### `GasPoolError` (`pms-economics::gas_pool`)

```rust
pub enum GasPoolError {
    InsufficientGas { balance: Decimal, required: Decimal, min_balance: Decimal },
    InsufficientBalance { balance: Decimal, requested: Decimal },
    InvalidAmount(Decimal),
}
```

### `EffectiveFees` (`pms-server::api_fn::tx_helpers`)

Structure résolue qui fusionne la config globale avec les overrides per-ledger. Contient tous les champs economics :

```rust
pub struct EffectiveFees {
    // ... (champs pré-existants) ...
    pub burn_rate_bps: u32,
    // `gas_per_tx` et `gas_pool_min_balance` ont été RETIRÉS en v0.33.0 avec le
    // gas pool per-ledger : plus aucun code de production ne les lisait, seules
    // des fixtures de test les initialisaient. Les laisser lisibles dans un TOML
    // aurait laissé croire à un opérateur qu'ils avaient encore un effet.
    pub contract_deployment_fee: Option<String>,
    pub storage_fee_per_kb: Option<String>,
}
```

### `RuntimeConfig` economics fields (`pms-config::runtime`)

```rust
// Dans RuntimeConfig :
pub burn_rate_bps: u32,                       // default: 0
pub contract_deployment_fee: Option<String>,  // default: None
pub storage_fee_per_kb: Option<String>,       // default: None
pub dynamic_fee_enabled: bool,                // default: false
pub target_tps: u32,                          // default: 100
pub max_fee_multiplier: f64,                  // default: 5.0
```

### `ConfigUpdate` economics variants (`pms-config::runtime`)

```rust
pub enum ConfigUpdate {
    // ... (variantes pré-existantes) ...
    SetBurnRate { bps: u32 },
    SetContractDeploymentFee { fee: Option<String> },
    SetStorageFeePerKb { fee: Option<String> },
    SetDynamicFee { enabled: bool, target_tps: Option<u32>, max_multiplier: Option<String> },
}
```

## Interactions

### 1. [[fee-distribution|Fee Distribution]] et Fee Burn

Le burn est appliqué dans `perform_fee_distribution()` (fichier `fee_distribution.rs`) :

1. Le pool de fees accumule les frais au fil des transactions
2. Toutes les `distribution_interval_sec` secondes (défaut 600s), le service automatique déclenche la distribution
3. `load_burn_rate_bps()` charge le taux de burn (RuntimeConfig > EffectiveFees)
4. `calculate_fee_burn(total_fees, burn_rate_bps)` sépare le total en `burned` + `distributable`
5. `increment_total_burned(burned)` persiste le montant brûlé dans RocksDB
6. Le `distributable` est distribué normalement (treasury tax, node rewards)

### 2. Config Hot-Swap

La chaîne de priorité pour tous les paramètres Economics :

```
RuntimeConfig (hot-swap, RocksDB) > EffectiveFees (per-ledger) > FeesSettings (config.toml)
```

Chaque fonction `load_*` dans `tx_helpers.rs` suit cette priorité :
- Charge `RuntimeConfig` depuis RocksDB (`get_runtime_config()`)
- Si la valeur est non-nulle dans RuntimeConfig, l'utilise
- Sinon, fallback sur `EffectiveFees` (qui est déjà la fusion de global + ledger override)

### 3. ~~Création de Ledger et Gas Pool~~ — SUPPRIMÉ en v0.33.0

Un `GasPool` n'est plus auto-créé à la création d'un ledger, et aucun
approvisionnement admin n'est requis. La réserve est désormais **par asset** et
créée au premier dépôt (ou dotée d'une franchise d'amorçage à la création du
token) — voir [[gas-sponsorship]].

### 4. ~~Transaction Handlers — `try_consume_gas()`~~ — SUPPRIMÉ en v0.33.0

Les six points d'entrée appelaient `try_consume_gas()` en début de traitement.
C'était doublement faux : le gas était consommé **à la tentative, pas au succès**
(aucun refund si la transaction échouait ensuite), et le read-modify-write
n'était protégé par aucun lock. La facturation passe désormais par
`quote_transfer_gas` et le débit de réserve est appliqué **au commit-point du
bloc**, sous un lock par asset et dans le même `WriteBatch` — un rejet ne peut
plus laisser de débit derrière lui.

### 5. TPS Tracking

Le `TpsTracker` est alimenté par `persist_and_broadcast()` dans `tx_helpers.rs`. Chaque fois qu'un bloc est persisté avec succès (`PutResult::Inserted`), `tps_tracker.record_block()` est appelé. Le tracker est ensuite consulté par `dynamic_fee_multiplier()` pour calculer le multiplicateur de congestion.

L'instance est partagée dans `AppState.tps_tracker` (Arc) et initialisée avec une fenêtre de 60 secondes dans `serve_api()`.

### 6. Storage Fee sur NFT Mint

Dans `mint_nft()` :
1. La metadata NFT est sérialisée en JSON
2. La taille en bytes est mesurée
3. `load_storage_fee_per_kb()` charge le taux per-KB
4. `calculate_storage_fee(metadata_bytes, fee_per_kb)` calcule le surcharge
5. Le storage fee est additionné au NFT mint fee de base

### 7. Cross-Ledger Fee sur [[bridge|Bridge Transfer]]

Dans `admin_bridge_transfer()` :
1. Le transfert inter-ledgers est exécuté via le bridge engine
2. En cas de succès, `cross_ledger_fee_multiplier` est lu depuis `FeesSettings`
3. Le fee standard est calculé via `load_fee_policy()` + `compute_fee()`
4. Le fee cross-ledger = `base_fee * multiplier` (arrondi 8 décimales)
5. Un bloc Reward est créé pour distribuer ce fee supplémentaire
