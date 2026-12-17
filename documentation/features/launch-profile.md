---
tags: [feature, governance, security]
created: 2026-12-16
updated: 2026-12-17
version: v0.35.0
---

# Profil de lancement `closed_loop` et interrupteurs gouvernés

## Résumé

Le **profil de lancement** dit ce que la monnaie a le droit de faire sur le
réseau. En profil `closed_loop`, la monnaie se détient et se transfère entre
wallets, mais rien ne la relie à l'extérieur de la boucle : pas d'émission contre
de l'argent réel, pas de prix de marché, pas de rémunération de la détention, pas
de vote contraignant ou pondéré par les avoirs.

Chacune de ces fonctionnalités est un **interrupteur** gouverné. Sous
`closed_loop`, les interrupteurs interdits sont éteints et **ne peuvent pas être
rallumés** : aucune mise à jour de config, par aucun chemin (bloc brut, enact,
batch, `/admin/config`), ne passe. Pour en rallumer un, il faut d'abord quitter le
profil — une proposition `Constitution` annoncée publiquement 45 jours à l'avance.

Distinct du [[restricted-mode]] (2.10) : le mode restreint limite les transferts
aux accepteurs inscrits et ferme la surface custodiale. `closed_loop` garde les
transferts entre wallets et la custody ; il ferme ce qui fait sortir de la boucle.
Les deux se cumulent. Au lancement : `closed_loop` actif, mode restreint éteint.

| Interrupteur | Ce qu'il contrôle | Défaut (profil `open`) | Sous `closed_loop` | Palier |
|---|---|---|---|---|
| `fiat_onramp` | `POST /admin/onramp` (mint contre paiement) | allumé (existe) | **interdit** | Constitution |
| `fungible_market` | `MarketSettle` d'un actif fongible | allumé (existe) | **interdit** | Constitution |
| `market_pools` | pools AMM (phase B2) | éteint | **interdit** | Constitution |
| `holder_rewards` | récompense de blocage (phase B3) | éteint | **interdit** | Constitution |
| `binding_votes` | votes contraignants | éteint | **interdit** | Constitution |
| `weighted_votes` | votes pondérés par les avoirs | éteint | **interdit** | Constitution |
| `game_settlement` | règlements de jeu par lots (phase B1) | éteint | permis | Policy (15 j) |

> **Branchement des surfaces.** `fiat_onramp` : `POST /admin/onramp` refuse
> (`3073` sous `closed_loop`, `3074` en `open` éteint) et le consensus refuse tout
> mint `OnRamp` sous `closed_loop` (A3). `fungible_market` (A4) :
> `POST /v1/market/settle` d'un actif qui n'est pas une classe SFT refuse (`3073`
> / `3074`), et le consensus rejette tout `MarketSettle` d'un actif fongible tant
> que l'interrupteur est éteint (toujours sous `closed_loop`) — les items (classes SFT) se
> vendent normalement, royalty comprise. `binding_votes` / `weighted_votes` : aucun
> code de vote n'existe ; les interrupteurs sont déclarés pour que tout futur code
> de vote passe par eux. La
> liste interdite est une **constante du code** (`Feature::forbidden_by_closed_loop`),
> non gouvernable.
>
> Le **faucet** n'est pas un interrupteur : refusé en mainnet et sous
> `closed_loop` (`3075`), disponible en dev et testnet tant que le profil est
> `open` ; le consensus refuse tout mint `Faucet` sous `closed_loop` (A3). Voir
> [[budget-emission]] pour la règle d'émission au consensus.

### Ce que la monnaie ne fait pas (A4)

- **Pas de rachat.** Aucun payload, route ni tâche ne convertit un solde en
  monnaie fiat ou en actif d'une autre chaîne. La doc de `PlainPayload` le dit, et
  `PlainPayload::value_reach()` classe chaque variante par un match exhaustif
  (sans joker) : la valeur reste dans le ledger (`WithinLedger`) ou passe à un
  **autre ledger interne** (`OtherInternalLedger` : `BridgeLock`, `BridgeMint`).
  Ajouter une variante oblige à la classer.
- **Pas de chaîne externe.** La destination d'un `BridgeLock` doit être un autre
  ledger enregistré de ce moteur, au consensus (voir [[bridge]]).
- **Pas de prix entre monnaies.** `MarketSettle` ne vend que des items sous
  `closed_loop` (voir [[marketplace-royalty]]).
- **Pas de rémunération de la détention.** Le démurrage est opt-in par actif et
  vaut `None` par défaut (tokens et classes SFT) ; `holder_rewards` est interdit.

### Ledgers custom

Chaque ledger porte son profil dans **son propre DAG**, et son consensus ne lit
que celui-là (un suiveur qui rejoue un ledger obtient le même verdict, quel que
soit l'état courant du main). Quand le main est en `closed_loop`, le Coordinator
y fait entrer chaque ledger custom par la même voie que le main — proposition
`Constitution` + enact sur ce ledger, visibles dans
`GET /l/{id}/v1/governance/history` :

| Quand | Où |
|---|---|
| au démarrage, après l'adoption du main ; refus de démarrer si un ledger ne peut pas suivre | `enforce_launch_profile` → `sync_ledger_profiles` |
| dès que le profil du main change, par n'importe quel chemin (`ConfigUpdate` brut, enact, synchro) | événement `PmsEvent::LaunchProfileChanged` (émis par `CoreAdapter::note_launch_profile_change`) → `spawn_ledger_profile_sync_task` |
| à la création d'un ledger (`POST /admin/ledgers/create` renvoie `ledger.launch_profile` ; `500` si l'alignement échoue) | `admin_create_ledger` → `align_ledger_profile` |
| toutes les 30 s (événement perdu, échec à retenter) | `spawn_ledger_profile_sync_task` |

Un suiveur ne forge rien : il reçoit ces blocs par la synchronisation (et le
journalise au démarrage). Sous `closed_loop`, chaque ledger custom a son propre
plafond et son propre budget (voir [[budget-emission]]) ; la genèse n'a lieu que
sur le main. Les ledgers custom n'exposent ni gouvernance ni `/admin/config` par
HTTP : quitter la boucle sur l'un d'eux exigerait des blocs bruts et 45 jours de
préavis, et le démarrage suivant le referait entrer.

## Configuration

L'état vit dans le DAG (`RuntimeConfig.launch_profile`, `RuntimeConfig.features`,
lisibles dans `GET /v1/config`). Le TOML **déclare l'attendu** :

```toml
[launch]
profile = "closed_loop"     # obligatoire en testnet / mainnet : "open" | "closed_loop"

[features]                  # facultatif : chaque clé présente est vérifiée
game_settlement = false
```

`[launch] genesis_supply = "N"` (facultatif) : allocation initiale d'un réseau
`closed_loop`. À l'adoption, elle est **enregistrée dans le DAG** avec l'entrée
(`SetLaunchProfile.genesis_supply`), puis mintée UNE fois vers la trésorerie
(voie `MintClaim::Genesis`, montant vérifié par le consensus contre la valeur du
DAG). Sans elle, un réseau neuf reste à 0 PMS. Un TOML qui déclare ensuite un
autre montant fait refuser le démarrage. Clé Coordinator dans
`[admin] signer_pubkeys` (sinon le mint de genèse est refusé et le démarrage
aussi — observé sur le vrai binaire avec la config de dev).

Au démarrage, en deux temps : `bin/main.rs` vérifie juste après l'ouverture de
RocksDB, **avant tout réseau** (P2P, sync, API interne, API HTTP) ; puis
`enforce_launch_profile`, dans `serve_api` avant de servir HTTP, revérifie et
adopte `closed_loop` si besoin. Une clé inconnue dans `[launch]` (coquille) fait
échouer le chargement de la config.

| TOML `[launch]` | DAG | Effet |
|---|---|---|
| absent, mode testnet/mainnet | — | **refus de démarrer** |
| `closed_loop` | `open` | le Coordinator **écrit l'entrée en boucle fermée** par la voie de gouvernance (proposition + enact, timelock nul), puis vérifie |
| `open` | `closed_loop` | **refus de démarrer** : on ne quitte pas la boucle en éditant un fichier |
| conforme | conforme | démarrage ; chaque clé de `[features]` doit égaler le DAG, sinon refus nommant l'interrupteur |

Fichiers livrés : `config.mainnet.toml`, `config.prod.template.toml`,
`pms-config-user.toml` → `closed_loop`. Fichiers testnet → `open` : passer le
testnet en boucle fermée est un engagement (45 jours pour en sortir) à prendre
quand le simulateur ne dépend plus du faucet ni de l'on-ramp.

### Gouvernance

```bash
# Entrer en boucle fermée — resserrage, instantané (palier Constitution)
curl -X POST /admin/config -H 'Authorization: Bearer <admin>' \
  -d '{"SetLaunchProfile":{"profile":"closed_loop"}}'

# Éteindre un interrupteur — instantané
curl -X POST /admin/config -d '{"SetFeature":{"feature":"game_settlement","enabled":false}}'

# Allumer un interrupteur permis — proposition annoncée, préavis du palier
curl -X POST /admin/governance/propose -d '{
  "update":{"SetFeature":{"feature":"game_settlement","enabled":true}},
  "tier":"Policy","reason":"game service ready"}'

# Allumer un interrupteur interdit sous closed_loop → 403 {"code":3073}
```

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-config` | [`src/launch.rs`](../../crates/pms-config/src/launch.rs) | `LaunchProfile`, `Feature`, `FeatureSet`, `LaunchSettings`, `check_launch_expectations` |
| `pms-config` | [`src/runtime.rs`](../../crates/pms-config/src/runtime.rs) | champs `launch_profile` / `features`, `SetLaunchProfile` / `SetFeature`, invariant dans `apply_update` |
| `pms-config` | [`src/governance_policy.rs`](../../crates/pms-config/src/governance_policy.rs) | paliers et sens (entrer/éteindre = resserrage) |
| `pms-config` | [`src/settings.rs`](../../crates/pms-config/src/settings.rs) | `Settings.launch`, `Settings.features` (attendu TOML) |
| `pms-core` | [`src/net_adapter/persist.rs`](../../crates/pms-core/src/net_adapter/persist.rs) | refus d'une proposition interdite dès l'annonce |
| `pms-server` | [`src/api/launch_guard.rs`](../../crates/pms-server/src/api/launch_guard.rs) | `enforce_launch_profile` (garde de démarrage, adoption), `sync_ledger_profiles` / `align_ledger_profile` (ledgers custom) |
| `pms-server` | [`src/api/tasks.rs`](../../crates/pms-server/src/api/tasks.rs) | `spawn_ledger_profile_sync_task` (alignement périodique, Coordinator) |
| `pms-server` | [`src/api/state.rs`](../../crates/pms-server/src/api/state.rs) | `AppState::for_ledger` (état ciblant un ledger custom, partagé avec le routage `/l/{id}/*`) |
| `pms-core` | [`src/net_adapter/native_emission.rs`](../../crates/pms-core/src/net_adapter/native_emission.rs) | `is_main_ledger` (identité fixée par `set_ledger_id` au bootstrap) : genèse refusée hors du main ; émission de `LaunchProfileChanged` |
| `pms-server` | [`src/api_fn/governance.rs`](../../crates/pms-server/src/api_fn/governance.rs) | `do_propose` → `3073` |
| `pms-server` | [`src/api_error.rs`](../../crates/pms-server/src/api_error.rs) | `FeatureForbidden` (`3073`, 403) |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `RuntimeConfig::apply_update` | `runtime.rs` | Refuse toute config résultante où `closed_loop` a un interrupteur interdit allumé — point unique, partagé par tous les chemins |
| `RuntimeConfig::closed_loop_violation` | `runtime.rs` | L'invariant du profil |
| `RuntimeConfig::feature_forbidden_by` | `runtime.rs` | Détecte, dès la proposition, une mise à jour qui violerait le profil |
| `Feature::forbidden_by_closed_loop` | `launch.rs` | La liste interdite (constante du code) |
| `check_launch_expectations` | `launch.rs` | Les 5 règles TOML ↔ DAG du démarrage |
| `enforce_launch_profile` | `launch_guard.rs` | Applique ces règles avant de servir ; adopte `closed_loop` par gouvernance |
| `AppState::is_coordinator` | `api/state.rs` | Seul le Coordinator forge l'adoption ; un suiveur attend la synchronisation (source unique, aussi utilisée par les tâches de fond) |
| vérification précoce | `bin/src/main.rs` (étape 4b) | Refus avant tout réseau |

## Endpoints API

| Méthode | Path | Effet |
|---------|------|-------|
| GET | `/v1/config` | expose `launch_profile` et `features` |
| POST | `/admin/governance/propose` | accepte `SetLaunchProfile` / `SetFeature` ; `3073` si interdit |
| POST | `/admin/config` | idem (palier auto-assigné, resserrage enacté immédiatement) |

## Tests

| Test | Fichier | Ce qu'il prouve |
|---|---|---|
| `closed_loop_refuses_forbidden_features_on_every_path` | `pms-config/src/runtime.rs` | direct, caché dans un batch, et la seule sortie (quitter le profil dans le même batch) |
| `launch_profile_and_features_are_governed_asymmetrically` | `governance_policy.rs` | goldens 0 / 45 j / 15 j |
| `boot_check_follows_the_five_rules` | `launch.rs` | les 5 règles de démarrage |
| `closed_loop_rejects_forbidden_feature_proposal_at_consensus`, `closed_loop_blocks_enact_of_a_proposal_made_while_open` | `pms-core/tests/governance_timelock_test.rs` | la règle tient au consensus, sans handler |
| `boot_adopts_closed_loop_through_governance` et 4 autres | `pms-server/tests/launch_profile_guard.rs` | vrai `enforce_launch_profile`, vrai routeur, codes `3073` |
| `only_the_bridge_reaches_another_ledger_and_nothing_leaves_the_engine`, `demurrage_is_opt_in_per_asset` | `pms-types-payload/tests/closed_loop_guards.rs` | classification exhaustive, démurrage `None` par défaut |
| `test_closed_loop_market_items_only_and_internal_bridge` | `pms-server/tests/dag_sandbox.rs` | item vendu, token fongible refusé (`3073` HTTP + bloc brut), `BridgeLock` vers un ledger inconnu refusé |
| `test_custom_ledgers_follow_closed_loop` | `pms-server/tests/dag_sandbox.rs` | eden suit le main (bloc dans son DAG), ses blocs bruts sont jugés par `closed_loop`, un ledger créé ensuite naît fermé |
| `test_boot_guard_aligns_a_ledger_left_open` | `pms-server/tests/dag_sandbox.rs` | ledger jamais aligné sous un main fermé : le vrai garde de démarrage l'aligne, second passage sans effet |
| `genesis_is_refused_outside_the_main_ledger` | `pms-core/tests/closed_loop_emission_test.rs` | même bloc : refusé sur eden, accepté sur main |

### Vérification de bout en bout sur le vrai binaire

```bash
bash scripts/e2e-launch-profile.sh          # build release + 4 démarrages réels
bash scripts/e2e-launch-profile.sh --no-build
```

Démarre `bin` sur une base RocksDB jetable et des ports dédiés
(`E2E_API_PORT`, défaut 18480), sans navigateur (`PMS_NO_BROWSER=1`), et vérifie
par HTTP et par le code de sortie : adoption au premier démarrage (visible dans
`/v1/config` et `/v1/governance/history`), refus `403/3073` d'un interrupteur
interdit, redémarrage conforme sans réécriture, refus de démarrer (exit 1) si le
TOML dit `open` contre un DAG fermé ou si `[features]` diverge.

## Interactions

- [[gouvernance-timelock]] — paliers, asymétrie, `notice_elapsed` (A1).
- [[restricted-mode]] — l'autre engagement de boucle, plus strict sur les transferts.
- [[budget-emission]] — `fiat_onramp` est la voie A ; son refus au consensus arrive en A3.
- [[marketplace-royalty]] — `fungible_market` restreint `MarketSettle` aux items (A4).
- [[config-system]] — `RuntimeConfig` / `ConfigUpdate`.
