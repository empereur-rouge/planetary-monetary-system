---
tags: [feature, governance, security]
created: 2026-12-16
updated: 2026-12-22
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

**Page publique** (anglais, sans affirmation juridique) :
[`docs/CLOSED_LOOP.md`](../../docs/CLOSED_LOOP.md). Le test
`crates/pms-config/tests/closed_loop_doc.rs` échoue si elle omet un
interrupteur, lui donne un autre statut que le code, cite un fichier absent ou
emploie un vocabulaire de placement ou juridique (listes `BANNED_WORD_STARTS` /
`BANNED_PHRASES` du test).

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
| `game_settlement` | règlements de jeu par lots `GameSettle` ([[game-settlement]]) | éteint | permis | Policy (15 j) |

> **Branchement des surfaces.** `fiat_onramp` : `POST /admin/onramp` refuse
> (`3073` sous `closed_loop`, `3074` en `open` éteint) et le consensus refuse tout
> mint `OnRamp` sous `closed_loop` (A3). `fungible_market` (A4) :
> `POST /v1/market/settle` d'un actif qui n'est pas une classe SFT refuse (`3073`
> / `3074`), et le consensus rejette tout `MarketSettle` d'un actif fongible tant
> que l'interrupteur est éteint (toujours sous `closed_loop`) — les items (classes SFT) se
> vendent normalement, royalty comprise. `binding_votes` / `weighted_votes` : aucun
> code de vote n'existe ; les interrupteurs sont déclarés pour que tout futur code
> de vote passe par eux. `game_settlement` (B1) : `POST /v1/game/settle` refuse
> (`3074`) et le consensus rejette tout `GameSettle` tant que l'interrupteur du
> ledger est éteint ; allumé, chaque lot reste borné par la politique de jeu de
> l'actif (budget du jour, plafonds) — voir [[game-settlement]]. La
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
- **Conversion token → PMS à taux fixe (voie B).** Elle reste permise : le taux
  R est un nombre écrit dans un contrat `OnTokenBurn` → `MintNative` que
  l'opérateur enregistre ; il ne suit ni l'offre ni la demande, et chaque
  conversion consomme le budget d'émission. **Écart à la décision 4 du plan**
  (« taux fixé par la gouvernance ») : changer R = enregistrer un nouveau
  contrat, sans préavis de gouvernance. Dit tel quel dans `docs/CLOSED_LOOP.md`.

### Qui lit quoi (A5)

Le profil `open` ne change rien. Sous `closed_loop`, chaque route de lecture a
une **classe**, posée une seule fois dans `build_ledger_scoped_routes` /
`build_api_router` par `read_gate::closed_loop_read_gate` (même règle sur
`/l/{id}/*`, profil lu sur le main, illisible ⇒ `closed_loop`) :

| Classe | Routes | Qui passe | Refus |
|---|---|---|---|
| publique | `/livez`, `/live`, `/healthz`, `/ready`, `/v1/governance/{pending,history}`, `/v1/acceptors`, `/v1/liabilities/latest` (0.39.0 B5) | tout le monde | — |
| clé API | tout le reste : `/v1/supply`, `/v1/config`, `/v1/version`, `/v1/tokens*`, `/v1/sft/*`, `/v1/sponsor/*`, `/v1/dag/*`, `/v1/estimate-fee`, `/v1/nodes`, `/v1/peers`, `/v1/ledgers`, `/v1/bridge/*`, `/v1/coordinator/info`, `/v1/nft/{id}`, les `…/prepare` | token admin ou clé valide (scope de la route) | `1001` / `1002` / `1040` |
| registre brut | `/v1/blocks/{id}`, `/v1/blocks/range`, `/v1/transaction/{id}`, `/blocks/stream`, `/v1/history/{plain,encrypted}`, `/v1/nft/{id}` (propriétaire d'un token) | token admin ou clé portant **aussi** `ledger_read` | `1040` (`scope_required: ledger_read`) |
| adresse | `/v1/wallet/{a}/{utxos,nfts,activity,activity/stream}`, `/v1/activity/stream?addresses=`, `/v1/balance`, `/wallet/balance`, `/wallet/history`, `/v1/tx/prepare`, `/v1/nft/transfer/prepare` (`from_address`, qui doit aussi être le propriétaire du token) | token admin, clé `ledger_read`, ou clé + **preuve du propriétaire** de chaque adresse | `1060` sans preuve, `4001` signature, `4002` périmée/rejouée, `1050` clé étrangère |

- **`ledger_read`** est une capacité d'opérateur qui *s'ajoute* au scope de la
  route (`["*", "ledger_read"]`, `["dag", "ledger_read"]`) ; le joker `"*"` —
  scope par défaut d'une clé neuve — ne la contient pas. C'est ce qui garde un
  `MarketSettle` (bloc en clair) hors de vue des tiers : les parties voient
  leurs ventes par leurs routes d'activité, signées.
- **Preuve du propriétaire** : en-têtes `X-PMS-Owner-Pubkey` (SEC1 hex),
  `X-PMS-Owner-Ts` (ms) et `X-PMS-Owner-Sig` (ECDSA DER base64) sur
  `read_gate::owner_read_signing_message(network_id, méthode, chemin+query tels
  qu'envoyés, corps, pubkey, ts)`. Fenêtre ±5 min, une preuve ne sert qu'une
  fois (cache indexé par le message, pas par la signature malléable). La clé
  doit contrôler CHAQUE adresse désignée (chemin, `addresses=`, champs
  `address` / `public_key_hex` / `bech32_addr` / `from`). Une adresse multisig
  ne se lit que par l'opérateur.
- **Le store de clés vide du mode Dev n'ouvre rien** sous `closed_loop` : seul
  le token admin ou une vraie clé passe.
- **Le TOML suffit** : `[launch] profile = "closed_loop"` garde les lectures (et
  le P2P) avant même que le DAG l'ait adopté — suiveur pas encore synchronisé,
  DAG sans config écrite (dont le défaut est `open`).
- **Anti-rejeu par clé API** : 5 min dans le passé, 1 min dans le futur ; au
  plus 20 000 preuves retenues par clé (au-delà, `5001` pour CETTE clé
  seulement — une clé ne peut pas saturer le cache des autres). Une preuve est
  liée au réseau, pas au nœud : capturée, elle peut servir une fois sur chaque
  autre nœud du même réseau pendant sa fenêtre.
- **Scopes étroits** : sous `closed_loop`, les routes dont le scope est
  `unknown` (`/v1/version`, `/v1/reserves/latest`, `/v1/governance/blocks`,
  `/v1/estimate-fee`, `/v1/sponsor/*`, `/v1/nodes`, `/v1/peers`, `/v1/ledgers`,
  `/v1/bridge/*`) ne s'ouvrent qu'aux clés `"*"`.
- **Clients** : le dashboard embarqué (`/dashboard`) envoie le token admin et
  continue de marcher. Un proxy tiers (ex. le backend Heshima) doit porter une
  clé API (`PMS_API_KEY`) et, pour les données d'un utilisateur, soit signer la
  preuve avec la clé de cet utilisateur, soit détenir une clé `ledger_read` —
  ce qui en fait un opérateur.
- **P2P (A5b)** : sous `closed_loop`, seuls les nœuds de
  `[p2p] allowed_node_keys` qui prouvent leur clé (`HelloAuth`, défi signé)
  reçoivent ou demandent des blocs ; liste vide = aucun pair. Voir
  [[p2p-network]].
- **Gateway (A5c)** : il ne sert plus aucune donnée lui-même (anciennes routes
  typées via `/internal/*`) et transmet la preuve de propriétaire. Voir
  [[gateway]].

### Limites de transfert (A6)

`[launch.limits]` déclare des limites de transfert par adresse (plafond par
transfert, nombre par jour du DAG, délai d'adresse neuve). Au premier démarrage,
le Coordinator les écrit au DAG (proposition `Policy`, timelock nul) avec ses
propres adresses en exemption ; ensuite le DAG doit les égaler, un TOML plus
lâche fait refuser le démarrage. Détail : [[transfer-limits]].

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
| `pms-server` | [`src/api_error.rs`](../../crates/pms-server/src/api_error.rs) | `FeatureForbidden` (`3073`, 403), `OwnerProofRequired` (`1060`, 401) |
| `pms-server` | [`src/api/read_gate.rs`](../../crates/pms-server/src/api/read_gate.rs) | classes de lecture `closed_loop`, preuve de propriétaire, cache anti-rejeu |
| `pms-server` | [`src/api/middleware.rs`](../../crates/pms-server/src/api/middleware.rs) | `authenticate_api_key` (principal partagé par `require_api_key` et la garde) |
| `pms-server` | [`src/api/ledger_dispatch.rs`](../../crates/pms-server/src/api/ledger_dispatch.rs) | transmet l'URI envoyée (`OriginalUri`) au routeur interne de `/l/{id}/*` |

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
| `closed_loop_read_gate` | `api/read_gate.rs` | Classe de lecture d'une route sous `closed_loop` (sans effet en `open`) |
| `owner_read_signing_message` | `api/read_gate.rs` | Message canonique que signe le propriétaire d'une adresse |
| `authenticate_api_key` | `api/middleware.rs` | Admin / clé (avec `ledger_read`) / anonyme Dev |
| `api_keys::has_ledger_read` | `api_keys.rs` | Scope d'opérateur, jamais impliqué par `"*"` |

## Endpoints API

| Méthode | Path | Effet |
|---------|------|-------|
| GET | `/v1/config` | expose `launch_profile` et `features` (clé API requise sous `closed_loop`) |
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
| `closed_loop_gates_public_and_raw_reads`, `closed_loop_per_address_reads_need_the_owner`, `dev_empty_key_store_opens_nothing_under_closed_loop`, `open_profile_keeps_reads_as_before` | `pms-server/tests/closed_loop_reads.rs` | vrai routeur, vraies clés : codes 1001/1002/1040/1060/4001/4002/1050, profil `open` inchangé |
| `closed_loop_doc` (3 tests) | `pms-config/tests/closed_loop_doc.rs` | `docs/CLOSED_LOOP.md` : interrupteurs et statuts lus du code, fichiers cités existants, aucun mot interdit (détecteur sondé) |
| `p2p_closed_loop` (8 tests) | `pms-server/tests/p2p_closed_loop.rs` | vrai serveur P2P : clé hors liste, usurpation, relais de défi, raccourci `HelloAck`, socket muette, preuve mutuelle, liste vide, deux vrais nœuds |
| `gateway_keeps_closed_loop_reads_gated` | `pms-gateway/src/main.rs` | vrai `build_app` devant le vrai routeur engine : `1001`/`1040`/`1060` transmis, preuve traversant le proxy |
| `test_closed_loop_reads_over_http` | `pms-server/tests/dag_sandbox.rs` | vrai serveur TCP, `/l/eden/…` : preuve signée sur le chemin interne refusée, bonne preuve → les 7 EDN / 10 PMS |

### Matrice de bout en bout (A8)

`crates/pms-server/tests/closed_loop_profile.rs` démarre la sandbox avec le TOML
d'un réseau qui naît fermé (`[launch] profile = "closed_loop"`,
`genesis_supply = "1000000"`, `[launch.limits]`) : la vraie garde de démarrage
écrit l'entrée en boucle, la genèse et les limites, sans faucet ni profil `open`
à aucun moment. Une ligne par promesse de `docs/CLOSED_LOOP.md` :

| Test | Ce qu'il prouve |
|---|---|
| `boot_writes_the_profile_once_and_a_file_cannot_undo_it` | historique public (entrée `constitution` avec genèse, limites), genèse unique à la trésorerie, plafond = 1 000 000 ; un TOML `open`, `[features] fiat_onramp = true`, une autre genèse ou des limites plus lâches font refuser le démarrage ; la garde rejouée ne forge rien |
| `every_forbidden_path_is_refused_and_moves_nothing` | on-ramp `3073` + voie `OnRamp` brute, faucet `3075` + voie `Faucet`, mint sans voie, 2e genèse, budget dépassé, `Reward`, `Milestone` distribuant, contrat de remboursement natif, les 6 interrupteurs interdits par 5 chemins (`/admin/config`, propose, `ConfigUpdate` brut, proposition brute, batch caché), sortie du profil (45 j, enact `3071`, bloc brut refusé), marché fongible, bridge vers une autre chaîne, `Seize`/`Reverse` qui créent de la valeur ; supply, soldes et or inchangés |
| `reads_and_peers_are_gated` | lectures publiques, `1001`/`1002`, `1040` sur le registre brut, `1060`/`4002`/`1050` sur les données d'une adresse ; P2P : clé hors liste refusée, clé listée prouvée servie |
| `transfer_limits_hold_end_to_end` | `429/5040` au-delà du plafond (message vague), compte du jour, délai d'adresse neuve (porteur existant épargné), relèvement temporisé 15 j |
| `the_network_keeps_working_under_closed_loop` | émission de base budgétée (golden 82.19178082, une fois par période), transferts custodial et signé (preuve du propriétaire sur `/v1/tx/prepare`), frais payés par l'émetteur puis recyclés sous le plafond, tokens, SFT et marché à royalty (20 %), NFT, gel / dégel / saisie, inversion d'un `TxUtxo` clair (remboursement net du frais brûlé), ledger custom né fermé, cession d'un ledger, desserrage temporisé et resserrage instantané |
| `the_internal_bridge_moves_value_without_loss` | bridge main → eden : l'émetteur paie exactement `amount + fee`, eden reçoit `amount` ; rendu de monnaie validé au consensus ; lock sans mint livré une fois par `/admin/bridge/retry` (cf. [[bridge]]) |
| `closed_loop_survives_a_coordinator_key_rotation` | rotation par un intrus refusée ; après rotation, l'ancienne clé n'a plus d'autorité, la nouvelle reste soumise au profil |

```bash
cargo test --release -p pms-server --test closed_loop_profile -- --ignored --test-threads=2 --nocapture
```

Consensus seul (sans HTTP), sur le moteur de test partagé
`pms_testkit::ConsensusEngine` : `pms-core/tests/compliance_conservation_test.rs`
(saisie et inversion conservent la valeur par actif).

### Vérification de bout en bout sur le vrai binaire

```bash
bash scripts/e2e-launch-profile.sh          # build release + 4 démarrages réels
bash scripts/e2e-launch-profile.sh --no-build
```

Démarre `bin` sur une base RocksDB jetable et des ports dédiés
(`E2E_API_PORT`, défaut 18480), sans navigateur (`PMS_NO_BROWSER=1`), et vérifie
par HTTP et par le code de sortie : adoption au premier démarrage (visible dans
`/v1/config` et `/v1/governance/history`), refus `403/3073` d'un interrupteur
interdit, lectures gardées (anonyme `401/1001`, annonces de gouvernance
publiques, registre brut `403/1040` avec une clé `"*"` et lisible au token
admin, adresse sans preuve `401/1060`), redémarrage conforme sans réécriture,
refus de démarrer (exit 1) si le TOML dit `open` contre un DAG fermé ou si
`[features]` diverge.

## Interactions

- [[gouvernance-timelock]] — paliers, asymétrie, `notice_elapsed` (A1).
- [[restricted-mode]] — l'autre engagement de boucle, plus strict sur les transferts.
- [[budget-emission]] — `fiat_onramp` est la voie A ; son refus au consensus arrive en A3.
- [[marketplace-royalty]] — `fungible_market` restreint `MarketSettle` aux items (A4).
- [[config-system]] — `RuntimeConfig` / `ConfigUpdate`.
- [[transfer-limits]] — `[launch.limits]`, règle 7 de la vérification de démarrage (A6).
