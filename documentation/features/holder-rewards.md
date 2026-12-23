---
tags: [feature, api]
created: 2026-12-23
updated: 2026-12-23
version: v0.40.0
---

# Récompenses aux détenteurs (B3)

## Résumé

Un détenteur bloque une partie de ses avoirs (`TxOutput.locked_until`) ; à
chaque période, il reçoit une récompense dans le même actif, au taux que
gouverne l'émetteur de cet actif. Tout se calcule **au consensus**, à partir
de ce qui est inscrit dans le DAG. Note de conception :
`docs/HOLDER_REWARDS_B3.md`.

**Interdit sous `closed_loop`** (l'interrupteur `holder_rewards` et la
politique du PMS natif) : B3 est livré éteint, pour un réseau ou un ledger en
profil `open`.

État par phase :

| Phase | Contenu | État |
|---|---|---|
| B3a | Note de conception, choix du propriétaire | fait |
| B3b | Politiques et couloir (ce que décrit cette fiche) | fait |
| B3c | Index des blocages (RAM + RocksDB) | fait |
| B3d | Clôture au `ChainDay`, `HolderRewardPayout` au consensus | fait |
| B3e | Tâche de versement, routes de lecture des blocages, e2e | fait |

B3 est complet : les récompenses se versent par la tâche de fond du
Coordinator, en profil `open` seulement.

### Qui gouverne quoi

| Objet | Qui le change | Comment | Palier |
|---|---|---|---|
| Interrupteur `holder_rewards` du ledger | gouvernance du ledger | `ConfigUpdate::SetFeature` | Constitution (45 j pour l'allumer) |
| Couloir du ledger | gouvernance du ledger | `ConfigUpdate::SetHolderRewardCorridor` | Constitution |
| Politique d'un actif custom | le `creator` de l'actif | `PlainPayload::HolderRewardPolicySet`, signé | — (sous le couloir) |
| Politique du PMS natif | gouvernance du ledger main | `ConfigUpdate::SetNativeHolderRewardPolicy` | Constitution |

### Règles du consensus (B3b)

| Règle | Refus |
|---|---|
| Profil `closed_loop` | `3073` |
| Interrupteur éteint | `3074` |
| Pas de couloir, ou politique hors couloir (taux, période, budget > part de la supply en circulation) | `3085` |
| Signature invalide, rejouée, d'une autre version ou d'un autre ledger | `4001` |
| Autorisation expirée (jour du DAG > `valid_until_day` signé) | `3086` |
| Clé qui n'est pas le `creator` | `1050` |
| Forme (taux 1–10 000 bps, période 1–366 j, montants canoniques > 0 et ≤ 10^18), rien à changer, pas de jour du DAG, actif inconnu | `3086` |
| `day` du bloc ≠ jour courant du DAG | `3086` |
| Politique native hors du ledger main | refus du bloc (enact ou `ConfigUpdate` brut) |

### Calendrier : effet à la période suivante

Chaque actif a un calendrier : la politique en vigueur (avec son premier jour)
et un changement en attente. Un changement inscrit au jour `d` prend effet au
début de la période suivante de la politique en vigueur, ou à `d + 1` s'il n'y
en a aucune. Une politique compte ses périodes depuis son propre premier jour :
changer la longueur de période ne coupe jamais une période en deux. Un second
changement inscrit avant l'échéance remplace le premier ; revenir à la
politique en vigueur l'annule.

Seule exception : **entrer en `closed_loop` arrête la politique native
sur-le-champ**, période en cours comprise.

Exemple (testé) : hebdomadaire inscrite au jour D, en vigueur D+1..D+7 ; un
taux plus bas inscrit à D+3 s'applique à D+8 ; un retrait inscrit à D+9 laisse
courir la période D+8..D+14.

### État RAM et index des blocages (B3c)

La RAM du moteur fait autorité (comme le règlement de jeu) : calendriers et
index des blocages, écrits dans le `WriteBatch` du bloc qui les change et
rechargés au démarrage. L'index retient tout output créé avec `locked_until`
et sans condition de dépense (ou `PubKey`), dans tout actif, même interrupteur
éteint : une politique inscrite plus tard compte un blocage pris avant elle.
Un `ChainDay` retire ce qui ne peut plus compter (dépensé, ou débloqué avant
le jour). Rechargement illisible au démarrage ⇒ toute opération de récompense
est refusée.

### Clôture et versement (B3d)

Au `ChainDay` qui termine une période, chaque nœud recalcule les dus : taux et
budget bornés au couloir en vigueur (et à sa part de la supply), blocages
éligibles (créés avant le début, bloqués jusqu'à la fin, au moins
`min_lock_amount`, non gelés), prorata exact si le budget est court, arrondi
vers le bas. Le Coordinator verse ensuite par blocs `HolderRewardPayout` :
chaque ligne doit être exactement un dû non réglé ; un dû réglé ne l'est plus
jamais. Exemple testé : 600 + 400 bloqués à 1 %, budget 5 ⇒ 3 et 2.

### Versement (B3e)

`spawn_holder_reward_payout_task` (toutes les 30 s, Coordinator seulement,
jamais en lecture seule) forge les `HolderRewardPayout` des dus non réglés.
Pour le PMS natif, le lot est réservé dans le budget d'émission partagé
(`EmissionGate`, voie `HolderReward`) : budget épuisé, les dus attendent. Un
lot refusé n'empêche pas les autres de passer.

## Configuration

- `RuntimeConfig.features.holder_rewards` (défaut `false`).
- `RuntimeConfig.holder_rewards_corridor` : `{max_rate_bps, max_budget_supply_bps, min_period_days, max_period_days}`. Absent = aucune politique admise.
- `RuntimeConfig.native_holder_rewards` : la politique votée du PMS natif (main seulement).
- La tâche du jour du DAG (`spawn_chain_day_task`) forge un `ChainDay` sur tout ledger dont l'interrupteur est allumé, qui a un couloir ou une politique native (`RuntimeConfig::needs_chain_day`).

## Crates et Fichiers

| Crate | Fichier | Rôle |
|---|---|---|
| `pms-config` | `src/holder_rewards.rs` | `HolderRewardPolicy`, `HolderRewardCorridor`, `HolderRewardSchedule` (règles pures) |
| `pms-config` | `src/runtime.rs`, `src/governance_policy.rs` | champs de config, `ConfigUpdate`, paliers et sens |
| `pms-types-payload` | `src/payload.rs` | `PlainPayload::HolderRewardPolicySet`, `holder_reward_policy_signing_message` |
| `pms-storage` | `src/holder_reward_store.rs`, `src/rocks_store/holder_reward_storage.rs` | calendriers (`h`) et blocages (`l`) du CF `transfer_limits`, `HolderRewardWrites` du batch |
| `pms-core` | `src/net_adapter/holder_reward_state.rs` | état RAM autoritaire : calendriers, index des blocages, purge |
| `pms-core` | `src/net_adapter/holder_rewards.rs` | arm de consensus, crochet de la politique native |
| `pms-core` | `src/net_adapter/persist.rs` | appels de l'arm et du crochet (`ConfigUpdate` brut, `GovernanceEnact`) |
| `pms-server` | `src/api_fn/holder_rewards.rs` | routes |
| `pms-server` | `src/api_error.rs` | codes `3085`, `3086`, mapping des refus |

## Fonctions Clés

| Fonction | Fichier | Description |
|---|---|---|
| `HolderRewardPolicy::validate` | `pms-config/src/holder_rewards.rs` | forme de la politique (montants canoniques) |
| `HolderRewardCorridor::admits` | idem | couloir, source unique du consensus et des routes |
| `HolderRewardSchedule::with_change` | idem | inscrit un changement au début de la période suivante |
| `HolderRewardSchedule::effective_on` | idem | politique qui s'applique à un jour du DAG |
| `holder_reward_policy_signing_message` | `pms-types-payload/src/payload.rs` | message signé par le `creator` (réseau, ledger, actif, politique, version) |
| `CoreAdapter::apply_holder_reward_policy_set` | `pms-core/src/net_adapter/holder_rewards.rs` | arm du payload signé |
| `NativeHolderRewardHook` | idem | planifie le calendrier natif sous le verrou d'écriture de config |
| `HolderRewardState::note_delta` | `pms-core/src/net_adapter/holder_reward_state.rs` | crochet de l'index au commit-point du delta UTXO |
| `HolderRewardState::purge` | idem | retire au `ChainDay` les blocages qui ne peuvent plus compter |
| `HolderRewardLock::outlives` | `pms-config/src/holder_rewards.rs` | règle de rétention d'une entrée d'index |
| `HolderRewardSchedule::periods_to_close` | idem | périodes finies à clôturer à un `ChainDay` |
| `holder_reward_dues` | idem | dus exacts (prorata, arrondi vers le bas, ≤ budget) |
| `clamp_to_corridor` | idem | taux et budget bornés au couloir à la clôture |
| `CoreAdapter::close_holder_reward_periods` | `pms-core/src/net_adapter/holder_reward_payout.rs` | clôture au `ChainDay` |
| `CoreAdapter::admit_holder_reward_payout` | idem | règles d'un versement ; dus réglés au commit-point |
| `RuntimeConfig::needs_chain_day` | `pms-config/src/runtime.rs` | quand un ledger a besoin d'un jour du DAG (limites, jeu, récompenses) |
| `holder_reward_payout_tick` | `pms-server/src/api/tasks.rs` | un passage de la tâche de versement (réserve le budget natif) |

## Endpoints API

| Méthode | Path | Description |
|---|---|---|
| `POST` | `/v1/holder-rewards/policy/prepare` | message que le `creator` signe, version engagée, `valid_until_day` (défaut : jour courant + 7), jour d'effet (aucun bloc) |
| `POST` | `/v1/holder-rewards/policy` | inscrit la politique : signature pré-calculée, ou clé custodiale (refusée en mode restreint) |
| `GET` | `/v1/holder-rewards/{asset_id}` | public : calendrier, politique en vigueur, période courante, couloir, interrupteur, 10 dernières clôtures, dus non réglés |
| `GET` | `/v1/holder-rewards` | public : même vue pour le PMS natif, et la politique votée |
| `GET` | `/v1/wallet/{address}/holder-rewards` | blocages indexés et dus de l'adresse (propriétaire sous `closed_loop`) |

Les mêmes routes existent sous `/l/{ledger_id}/…`. Une clé API les atteint avec
le scope `*` ou le préfixe `/v1/holder-rewards`.

## Interactions

[[launch-profile]] (interdit sous `closed_loop`), [[gouvernance-timelock]]
(paliers, sens des changements), [[transfer-limits]] (jour du DAG),
[[gas-sponsorship]] (même modèle d'autorité par le `creator`),
[[game-settlement]], [[budget-emission]] (le budget natif, imputé en B3d),
[[liabilities-proof]].
