---
tags: [feature, governance, security, consensus]
created: 2026-12-18
updated: 2026-12-18
version: v0.35.0
---

# Limites de transfert gouvernées

## Résumé

Trois limites, chacune facultative, appliquées **au consensus** (`persist_block`),
donc à tout bloc — y compris un bloc brut soumis par `/submit/block` ou reçu d'un
pair :

| Limite | Champ | Effet |
|---|---|---|
| Plafond par transfert | `max_native_per_transfer`, `max_asset_per_transfer[asset]` | ce qu'une adresse peut envoyer à des tiers en UNE transaction, par actif |
| Nombre par jour | `max_transfers_per_day` | transferts qu'une adresse peut émettre par **jour du DAG** |
| Délai d'adresse neuve | `new_address_cooldown_days` | une adresse créditée pour la première fois le jour `D` ne peut rien envoyer avant `D + n` |

Les limites sont **par adresse, pas par personne** : dix adresses = dix quotas.
Le délai d'adresse neuve rend ce contournement lent (chaque adresse doit être
créditée puis attendre), pas impossible.

Inertes tant qu'aucune limite n'est posée (le défaut) : rien n'est lu ni écrit.
Indépendantes du profil (`open` ou `closed_loop`) ; le profil `closed_loop` de
mainnet les amorce depuis `[launch.limits]`.

### Ce qui est un transfert

`TxUtxo` (clair ou chiffré), `MarketSettle`, `SponsorDeposit`, `BridgeLock`
(`transfer_limits::is_transfer`, `match` exhaustif sans bras générique). Pas les
mouvements du protocole : mints, règlement/retrait de réserve, saisie, annulation.
Pas non plus les transferts de NFT (`Nft(Transfer)`) : un NFT ne déplace pas de
monnaie, et sa vente contre de la monnaie passe par `MarketSettle`, qui compte.

Pour chaque actif, les **émetteurs** sont les propriétaires des UTXOs de cet actif
dépensés. Une sortie vers une autre identité est un envoi, imputé à chacun d'eux.
Rendu de monnaie, frais brûlés et sorties vers une adresse exemptée ne comptent
pas. Un `MarketSettle` se lit ainsi : l'acheteur envoie le prix, le vendeur envoie
l'item. Un `BridgeLock` envoie `amount` à `dest_address` (même identité = ses
propres fonds, pas un transfert).

### Exemptions

Hors du régime (leurs envois ne sont pas limités, ce qu'on leur envoie ne compte
pas) :
- la clé Coordinator courante (`policy.coordinator_public_key`, suit la rotation) ;
- les adresses de frais du protocole (`[validation] allowed_fee_addresses`) ;
- les accepteurs inscrits ([[restricted-mode]]) ;
- la liste gouvernée `exempt` : trésorerie, shards du Coordinator, pools de jeu —
  ce que le consensus ne peut pas déduire seul (les shards sont dérivés de la clé
  privée). Au premier amorçage, le Coordinator y inscrit ses propres adresses.

### Le jour est celui du DAG

Un bloc ne porte pas d'horodatage signé. Si le jour d'un transfert était lu sur
l'horloge du nœud qui valide, un suiveur qui rattrape trois jours d'historique en
une minute compterait tout sur le même jour et rejetterait des blocs acceptés par
le Coordinator. Le jour est donc **écrit dans le DAG** :
`PlainPayload::ChainDay { day }` (jours UTC depuis l'époque Unix), Coordinator
seulement, strictement croissant, jamais en avance de plus de 5 min sur l'horloge
du validateur. La tâche `spawn_chain_day_task` le forge, une minute au plus après
minuit UTC, sur chaque ledger dont les limites en dépendent. Sans `ChainDay`, le
jour ne change pas et les compteurs s'accumulent : plus strict, jamais plus lâche.

### Limites connues

- Sous single-writer, l'ordre de persistance du Coordinator fait foi. Deux blocs
  frères (même parent) qu'un suiveur persisterait dans un autre ordre, de part et
  d'autre d'un `ChainDay`, pourraient être comptés sur des jours différents ; un
  suiveur ne voit pas non plus le contenu des payloads chiffrés. Même classe de
  limite que la validation des payloads chiffrés.
- **Activation du délai** : au bloc de config qui le fait passer de 0 à `n`, chaque
  identité qui détient un solde (caches de solde, complets — pas l'index LRU) est
  notée ancienne (jour 0), sous le verrou du jour en écriture. Ensuite, toute
  identité sans trace qui est créditée est neuve. Sans cet instantané, une
  poussière envoyée à un ancien porteur lui imposerait le délai (grief — prouvé
  par `dust_cannot_restart_an_established_holders_cooldown`). Une identité qui
  avait tout dépensé avant l'activation et qui est créditée ensuite est neuve.
- Les adresses de frais exemptées viennent de `[validation] allowed_fee_addresses`
  du TOML de chaque nœud (comme la règle de frais elle-même) : tous les nœuds
  doivent déclarer la même liste.
- Un suiveur dont l'horloge retarde de plus de 5 min refuse le `ChainDay` de
  minuit jusqu'à ce que son horloge le rattrape.

## Configuration

L'état vit dans le DAG (`RuntimeConfig.transfer_limits`). Changement :
`ConfigUpdate::SetTransferLimits { limits }`, palier **Policy** :

| Changement | Sens | Préavis |
|---|---|---|
| poser une première limite (depuis « aucune »), exemptions comprises | resserre | instantané |
| baisser un plafond, un nombre ; allonger le délai ; retirer une exemption | resserre | instantané |
| relever ou retirer une limite ; raccourcir le délai ; ajouter une exemption | desserre | 15 jours |

Un bloc `ConfigUpdate` brut qui desserre est refusé (A1). `POST /admin/config`
avec `{"SetTransferLimits": {"limits": {...}}}` passe par propose/enact.

TOML (attendu, vérifié au démarrage) :

```toml
[launch.limits]
max_native_per_transfer = "10000"
max_transfers_per_day = 100
new_address_cooldown_days = 1
exempt = []
[launch.limits.max_asset_per_transfer]
edenite = "1000"
```

Le TOML **amorce**, il ne gouverne pas :
- DAG vierge (aucune limite ni exemption) ⇒ le Coordinator écrit ces valeurs
  (proposition `Policy`, timelock nul, enact) et ajoute ses adresses aux exemptions.
- DAG conforme (mêmes valeurs ; le DAG peut avoir plus d'exemptions) ⇒ rien.
- DAG différent, **dans un sens ou dans l'autre** ⇒ **refus de démarrer**. Un
  fichier ne doit pas annuler une décision de gouvernance au redémarrage (un
  relèvement enacté après 15 jours serait sinon défait par un TOML resté à
  l'ancienne valeur). Changer les limites : `POST /admin/config`, puis aligner le
  TOML. Clé inconnue ⇒ échec de chargement.
- Pas de `[launch.limits]` ⇒ rien n'est vérifié. Les ledgers custom ne sont pas
  amorcés par le TOML (gouvernance par ledger).

## Crates et Fichiers

| Crate | Fichier | Rôle |
|---|---|---|
| `pms-config` | `src/transfer_limits.rs` | `TransferLimits`, sens (`direction_to`), `LaunchLimits` (TOML), `limits_adoption`, `utc_day` |
| `pms-config` | `src/launch.rs` | règle 7 de `check_launch_expectations`, `LaunchBootAction::AdoptTransferLimits` |
| `pms-types-payload` | `src/payload.rs` | `PlainPayload::ChainDay` |
| `pms-core` | `src/transfer_limits.rs` | règle (`outflows`, `TransferLimitState::admit`), état RAM, verrous |
| `pms-core` | `src/net_adapter/transfer_limits.rs` | `check_transfer_limits` (pont avec `persist_block`), exemptions |
| `pms-core` | `src/net_adapter/persist.rs` | arm `ChainDay`, vérification avant les claims UTXO, application au commit-point |
| `pms-storage` | `src/transfer_limit_store.rs`, `src/rocks_store/transfer_limit_storage.rs` | CF `transfer_limits`, `TransferLimitWrites` |
| `pms-server` | `src/api/tasks.rs` | `spawn_chain_day_task`, `chain_day_tick` |
| `pms-server` | `src/api/launch_guard.rs` | `adopt_transfer_limits`, `coordinator_owned_addresses` |
| `pms-server` | `src/api_error.rs` | `5040 TransferLimitExceeded`, `from_consensus_rejection` |

### Stockage (CF `transfer_limits`, CURRENT_VER 18)

| Clé | Valeur |
|---|---|
| `b'd'` | jour du DAG (u64 BE) |
| `b'c' ‖ jour BE ‖ identité` | transferts du jour (u32 BE) |
| `b'f' ‖ identité` | jour du premier crédit (u64 BE ; 0 = ancienne) |

Écrit dans le `WriteBatch` du bloc qui cause la mutation, en valeur absolue. Un
`ChainDay` purge d'un `delete_range` les compteurs des jours révolus. La RAM est
l'autorité (jour, compteurs du jour, premiers crédits récents) ; RocksDB sert au
redémarrage et aux identités sorties du cache.

### Concurrence

Tout bloc qui déplace des UTXOs prend le verrou du jour en lecture, PUIS lit la
config, et le tient jusqu'après son `apply_diff`. Un transfert y ajoute le verrou
de chacune de ses identités imputées (64 verrous répartis par hachage, pris dans
l'ordre). Un `ChainDay` et l'instantané d'activation du délai tiennent le verrou
du jour en écriture : chaque bloc est entièrement avant ou après eux. La
vérification a lieu avant toute consommation irréversible (claims d'inputs,
anti-rejeu bridge et custodial, plafond natif du bridge).
Prouvé : 8 transferts simultanés, limite 3 ⇒ 3 acceptés ; verrous des identités
neutralisés ⇒ 4 à 8 acceptés.

## Fonctions Clés

| Fonction | Fichier | Description |
|---|---|---|
| `TransferLimits::direction_to` | `pms-config/src/transfer_limits.rs` | resserrage / desserrage d'un changement |
| `limits_adoption` | idem | ce que le démarrage doit écrire, ou pourquoi il refuse |
| `is_transfer` | `pms-core/src/transfer_limits.rs` | classification exhaustive des payloads |
| `outflows` | idem | envois à des tiers par (identité, actif) |
| `TransferLimitState::admit` | idem | plafond, délai, compte du jour |
| `CoreAdapter::check_transfer_limits` | `pms-core/src/net_adapter/transfer_limits.rs` | appelée avant les claims des inputs |
| `chain_day_tick` | `pms-server/src/api/tasks.rs` | forge le `ChainDay` de chaque ledger en retard |

## Endpoints API

| Méthode | Path | Effet |
|---|---|---|
| POST | `/admin/config` | `SetTransferLimits` (propose + enact si resserrage) |
| GET | `/v1/config` | expose `transfer_limits` quand posées |
| POST | `/submit/block`, `/v1/wallet/tx/send`, `/v1/wallet/send-simple`, `/v1/market/settle` | `429 {"code": 5040, "message": "Transfer limit reached"}` si refusé |

Métrique : `pms_transfer_limit_rejections_total`.

## Tests

- `pms-config` : `transfer_limits::tests` (défaut, plafond fail-closed, sens,
  adoption, TOML), `launch::tests::boot_check_rule_7_transfer_limits`,
  `governance_policy::tests::transfer_limits_are_policy_and_directional`
  (goldens 0 ms / 15 j).
- `pms-core/tests/transfer_limits_test.rs` — vrai `persist_block`, RocksDB :
  plafond, compte suivant `ChainDay`, délai, exemptions, chemin chiffré,
  concurrence, inertie sans limite. Règle neutralisée ⇒ 5/7 rouges.
- `pms-server/tests/transfer_limits_http.rs` — vraie garde de démarrage, vraie
  tâche `chain_day_tick`, `/admin/config`, `/submit/block` → `5040`.

## Interactions

- [[launch-profile]] — `[launch.limits]` est vérifié avec le profil au démarrage.
- [[gouvernance-timelock]] — palier Policy, asymétrie resserrer / desserrer.
- [[restricted-mode]] — les accepteurs inscrits sont exemptés.
- [[marketplace-royalty]] — `MarketSettle` est un transfert des deux côtés.
- [[bridge]] — `BridgeLock` vers une autre identité est un transfert.
