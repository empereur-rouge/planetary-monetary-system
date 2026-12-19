---
tags: [feature]
created: 2026-06-14
updated: 2026-12-19
version: v0.36.0
---

# Budget d'Émission Partagé

## Résumé

Politique monétaire gouvernée du PMS natif (plan §3.1). **Toutes les voies de mint
de PMS natif sur le ledger `main`** (baseline taux cible, on-ramp fiat, conversion
token→PMS, faucet) puisent dans **un seul budget d'émission par période** — la
règle non-négociable « N voies de mint sans N planches à billets ». Le budget est
borné par un **couloir dur** : `supply × clamp(taux_cible, plancher, plafond) ×
frac_année`. Même si la config pousse le taux cible au-delà du plafond, le budget
est plafonné — c'est la matérialisation en code de « règle inviolable que
l'opérateur ne peut pas franchir par surprise » (plan §2.1).

Deux propriétés de sécurité :
- **P1 — Plafond** : `Σ émission_période ≤ budget_période`. Garanti par le
  check-and-decrement atomique de `EmissionGate::reserve` sous mutex — ferme le
  TOCTOU que le chemin de forge concurrent (sans lock global) laissait ouvert.
- **P2 — Exactement-une-fois** : le compteur est persisté *avant* le forge
  (« counter-first »). Un crash ne peut causer qu'une sous-émission conservatrice
  auto-réparée au rollover d'epoch — jamais de dépassement.

**Phase 1 (v0.12.0)** : mécanisme + câblage du **baseline inflation mint** (qui
minte désormais le **résidu** du budget, `budget − déjà-émis`).
**Phase 2 (v0.13.0)** : **voie A on-ramp** fiat→PMS (`POST /admin/onramp`) — 2e
voie branchée sur le **même** budget (preuve qu'il est partagé), via
l'orchestrateur partagé `emit_native_gated` (baseline + on-ramp y passent).
**Phase 3 (v0.14.0)** : **voie B conversion token→PMS** en **smart contract** —
un burn de token custom (`POST /v1/wallet/token/burn`) déclenche un contrat
`OnTokenBurn{asset}` → action `MintNative{R}` → mint PMS au taux R, **sous le même
budget**. Synchrone dans le handler, **réserve-avant-burn** (atomicité / sûreté
des fonds). Le moteur ne hardcode jamais le token — le contrat porte la politique.
Voies contribution/contenu à venir. Voir `pms-spec-emission-budget.md` (spec) et
[[smart-contracts]] (le système de contrats).

## Au consensus sous `closed_loop` (v0.35.0, phase A3)

Jusqu'à 0.34.0, P1 ne tenait **qu'au moment de forger** (« Alpha », §3.2 de la
spec) : un `Mint` signé par le Coordinator et soumis par `/submit/block` ou le
P2P créait du PMS natif sans budget. Sous le profil [[launch-profile]]
`closed_loop`, `persist_block` applique désormais la règle elle-même
(`pms-core/src/net_adapter/native_emission.rs`).

**Invariant :** `supply native en circulation ≤ supply à l'entrée en boucle +
Σ émissions budgétées depuis` (état `ClosedLoopSupply`, clé
`closed_loop_supply` du CF `node_fee_pool` — pas de nouveau CF).

| Voie (`Mint.claim`) | Règle au consensus sous `closed_loop` |
|---|---|
| absente | **refusé** |
| `Genesis` | une seule fois, montant exact `[launch] genesis_supply`, avant toute émission budgétée |
| `Baseline { epoch }`, `TokenConversion { epoch }` | consomme le budget de la période **déclarée** (celle réservée par le gate ; période close ou en avance de > 5 min refusée) — même formule que le gate, calculée sur le plafond — et relève le plafond |
| `FeeRecycle` | ne consomme rien ; ne peut que remplir ce que les frais ont détruit |
| `OnRamp` | exige `fiat_onramp`, interdit par le profil → **refusé** |
| `Faucet` | **refusé** |

Dans **tous** les profils, une voie budgétée est refusée au consensus si
`mint_enabled = false` (le kill-switch ne dépend plus du handler).

Sous `closed_loop` sont aussi refusés au consensus : `Reward`, `EncryptedReward`
et le `Milestone` qui distribue le pool de frais du store aux nœuds. Un bloc
`ContractRegister` portant un `AccumulateRefund` en PMS natif est refusé au
consensus (dans tous les profils). Depuis 0.36.0, l'action `AccumulateRefund`
est **retirée** pour tout asset : l'API la refuse (`ACCUMULATE_REFUND_RETIRED`)
et le moteur ne l'évalue plus, donc aucun burn de NFT ne crédite quoi que ce
soit. Les gains de jeu sont créés par `GameSettle`, sous leur propre budget
quotidien par actif (voir [[game-settlement]]).

Pourquoi le gate n'est jamais contredit : le budget du consensus se calcule sur
le plafond, qui est ≥ la supply en circulation sur laquelle le gate calcule le
sien ; un mint honnête passé par le gate tient toujours dans le budget du
consensus. Le plafond est figé à la supply en circulation au bloc qui fait
entrer le réseau en `closed_loop`.

Concurrence : un verrou dédié (`CoreAdapter::native_mint_lock`) est tenu de la
règle jusqu'à l'insertion du bloc dans le DAG. Sans lui, huit recyclages
parallèles poussaient la supply à 111–125 pour un plafond de 100 (reproduit,
`parallel_recycles_cannot_overfill_the_room`).

Le bridge déplace le plafond (`BridgeLock` natif le baisse, `BridgeMint` natif le
relève). Le distributeur de frais ne recycle que la place sous le plafond
(`cap_native_outputs`) ; la conversion voie B pré-vérifie la règle avant de
brûler (`AppState::closed_loop_admits`).

**Ledgers custom.** Chaque ledger a son propre état `ClosedLoopSupply` (plafond
et budget de période), et sa règle lit le profil dans **son propre DAG** :
rejouer l'historique d'un ledger donne le même verdict quel que soit l'état des
autres. Le Coordinator fait entrer chaque ledger custom en `closed_loop` quand le
main y est (voir [[launch-profile]]) ; le plafond d'un ledger custom est figé à
son entrée. L'allocation `Genesis` n'est admise que sur le ledger main (un
`SetLaunchProfile` brut avec `genesis_supply` sur un ledger custom ne permet pas
de minter : `the genesis allocation happens on the main ledger only`).

Le plafond par bloc de mint (`validate_mint_policy`) est désormais
`RuntimeConfig::max_mint_per_block` (gouverné, défaut 1 000 000) au lieu d'une
constante.

## Configuration

Section `[fees]` (struct `FeesSettings`) :

| Champ | Défaut | Rôle |
|-------|--------|------|
| `annual_inflation_percent` | `3.0` | Taux cible (% / an) |
| `annual_ceiling_percent` | `10.0` | **Plafond DUR** du couloir (% / an) |
| `annual_floor_percent` | `0.0` | Plancher du couloir (% / an) |
| `emission_epoch_duration_sec` | `86400` | Durée d'une période (epoch) |
| `daily_inflation_enabled` | `false` | Active la tâche baseline |
| `daily_inflation_interval_sec` | `86400` | Cadence de la tâche baseline |

> **Testnet** : `emission_epoch_duration_sec = 120` pour garder une émission
> fréquente (chaque tick de 120 s = un epoch, budget time-proportionnel). Sans
> ça, l'epoch par défaut (1 j) ne minterait qu'une fois par jour malgré le tick.

Le couloir (`ceiling`/`floor`/`target`/`epoch`) était **boot-only** ; depuis
v0.17.0 il est **gouverné** via `ConfigUpdate::SetEmissionCorridor` (palier
Constitution, 45 j sur toute hausse) — mirroré dans `RuntimeConfig`, fallback boot
`FeesSettings` au premier démarrage. `EmissionGate` le lit via `params_from_runtime`.
Voir [[gouvernance-timelock]]. ⚠️ une fois gouverné, le couloir du `config.toml`
est shadowé (la gouvernance est la source de vérité).

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-server` | `src/emission.rs` | `EmissionGate`, `compute_epoch_budget`, `effective_rate_pct`, `EmissionEpochState`, `Voie` |
| `pms-server` | `src/emission_mint.rs` | Orchestrateur partagé `emit_native_gated` (reserve→forge→persist→release+jauges) |
| `pms-server` | `src/api_fn/onramp.rs` | Handler `POST /admin/onramp` (voie A fiat→PMS) |
| `pms-server` | `src/api_fn/token_burn.rs` | Handler `POST /v1/wallet/token/burn` (voie B : burn + conversion contract-driven) |
| `pms-contracts` | `src/engine.rs` | `evaluate_token_burn` + action `MintNative` (voie B : politique du taux R) |
| `pms-server` | `src/fee_distribution/inflation.rs` | Baseline mint en résidu, via l'orchestrateur |
| `pms-server` | `src/api_error.rs` | Code `5030` `EmissionBudgetExhausted` |
| `pms-server` | `src/api/state.rs` | Champ `emission_gate: Arc<EmissionGate>` sur `AppState` |
| `pms-server` | `src/metrics.rs` | Gauges/counters `pms_emission_*` |
| `pms-storage` | `src/rocks_store/emission_storage.rs` | Persistance `emission_epoch_state` (CF `node_fee_pool`) |
| `pms-config` | `src/config.rs` | Champs `annual_ceiling_percent`, `annual_floor_percent`, `emission_epoch_duration_sec` |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `compute_epoch_budget` | `emission.rs` | Pur : `supply × clamp(taux)/100 × (epoch/an)` |
| `effective_rate_pct` | `emission.rs` | Pur : clamp du taux cible au couloir `[plancher, plafond]` |
| `EmissionGate::reserve` | `emission.rs` | Réserve atomique sous mutex (P1) + write counter-first (P2) |
| `EmissionGate::release` | `emission.rs` | Rollback de réservation si le forge échoue |
| `EmissionGate::load` | `emission.rs` | Recovery au boot depuis le store (jamais re-sommé) |
| `record/latest_emission_epoch_state` | `emission_storage.rs` | Persistance du singleton (clé dédiée, pas de nouveau CF) |
| `emit_native_gated` | `emission_mint.rs` | Orchestrateur partagé : reserve→forge→persist→release |
| `perform_daily_inflation_mint` | `inflation.rs` | Baseline : minte le résidu, split creator:treasury |
| `admin_onramp` | `onramp.rs` | Voie A : mint fiat→PMS sous budget, code 5030 si épuisé |

## Endpoints API

| Méthode | Path | Description |
|---------|------|-------------|
| `POST` | `/admin/onramp` | Mint PMS natif (voie A fiat→PMS), montant explicite sous budget. `{to, amount, payment_ref}` → `{block_id, minted}` ; `503/5030` si budget épuisé. `admin_writable`. |
| `POST` | `/v1/wallet/token/burn` | Burn de token (voie B) : `{private_key_b64, asset_id?, amount}` → burn + (si contrat `OnTokenBurn`) conversion en PMS au taux R sous budget. Réponse `{burned, converted_pms, mint_block_id}`. `auth_write`. |

## Métriques

| Métrique | Type | Description |
|----------|------|-------------|
| `pms_emission_budget_total{ledger}` | gauge | Budget de la période courante |
| `pms_emission_budget_consumed{ledger}` | gauge | Émis dans la période |
| `pms_emission_budget_remaining{ledger}` | gauge | Restant (alerte si proche 0) |
| `pms_emission_effective_rate{ledger}` | gauge | Taux effectif — **canari** : alerte si > plafond |
| `pms_emission_minted_total{ledger,voie}` | counter | Cumul émis par voie |
| `pms_emission_rejections_total{voie}` | counter | Mints refusés faute de budget (P1) |

## Tests

- **Purs** (`emission.rs`, `#[cfg(test)]`) : budget 2 % → `0.05479452`, **couloir
  50 %→clamp 10 % = `0.27397260`** (cœur de P1), clamp bidirectionnel, round-trip JSON.
- **Gate** (`crates/pms-server/tests/emission_budget_test.rs`) : exhaustion→rejet,
  TOCTOU concurrent (exactement 1 réussit), crash-reload, rollover forward-only,
  résidu, rollback. Lancer : `cargo test -p pms-server --test emission_budget_test -- --nocapture`.
- **On-ramp e2e** (`crates/pms-server/tests/dag_sandbox.rs::test_onramp_voie_a_emission_budget`) :
  faucet bootstrap → on-ramp 10 PMS (balance créditée) → on-ramp > budget → 503/5030,
  balance inchangée. Lancer : `cargo test --release -p pms-server --test dag_sandbox test_onramp_voie_a_emission_budget -- --ignored --nocapture`.
- **ApiError** (`api_error::tests`) : `codes_are_unique` (5030 unique) +
  `public_message_never_leaks_internal_detail` (montants jamais publics).

## Interactions

Lié à : [[economics]] (fee burn / `burn_rate_bps` — le burn déflationniste reste
côté fees, distinct de l'émission), [[fee-distribution]] (distribution de fees =
recyclage, **hors** budget d'émission), [[node-rewards]] (CF `node_fee_pool`
réutilisé pour la persistance), [[protocol-primitives]] (preuve de réserves —
proof-of-issuance à venir), [[storage-rocksdb]], [[metrics-monitoring]],
[[game-settlement]] (gains de jeu : mint d'actif custom sous budget quotidien
propre, distinct du budget d'émission PMS natif).
