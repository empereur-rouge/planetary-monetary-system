---
tags: [feature]
created: 2026-07-21
updated: 2026-07-21
version: v0.33.0
---

# Sponsorisation du gaz par l'émetteur (protocole 2.9)

## Résumé

**L'utilisateur d'un token custom ne détient jamais de PMS.** C'est l'émetteur du
token qui provisionne une réserve ; quand elle est vide, les transactions de ce
token sont **refusées** — jamais offertes.

C'est la réponse au problème qui rendait les tokens custom inutilisables en
production : le frais de protocole est libellé en PMS, mais un transfert de token
porte un montant en unités de ce token, que le moteur ne savait pas convertir. Il
le convertissait implicitement au taux 1:1, si bien qu'un transfert de 1 000 000
EDN exigeait un burn de **30 000 PMS**. Personne ne détenant cette somme, le
chemin custodial retombait sur un *waiver* (`fee = 0`) et le chemin non-custodial
échouait en `422`. En pratique, **aucun transfert de token custom n'était facturé
correctement**, et vider son solde PMS suffisait à transiger gratuitement.

Le pont est le `gas_rate` **déclaré par l'émetteur** : « une unité de mon token
vaut X PMS ». Borné par un couloir gouverné, parce que l'émetteur a intérêt à
sous-déclarer (son pool se vide moins vite) mais pourrait sur-déclarer pour faire
brûler le PMS de ses propres utilisateurs dans les modes où c'est l'utilisateur
qui paie.

Spec complète : [`pms-spec-gas-sponsorship.md`](../../pms-spec-gas-sponsorship.md).

## Modèle

```
┌──────────────┐  SponsorDeposit   ┌────────────────────┐
│  Émetteur    │ ────────────────► │  Réserve du token  │  (UTXOs PMS réels)
│  du token    │ ◄──────────────── │  spool1<hash20>    │
└──────────────┘  SponsorWithdraw  └─────────┬──────────┘
                                              │ SponsorSettle (burn périodique)
┌──────────────┐   TxUtxo (EDN)               ▼
│  Utilisateur │ ──────────────────►  débit du compteur, 0 PMS chez l'utilisateur
│  (0 PMS)     │                      pool vide → refus 5011
└──────────────┘
```

Trois modes, portés par `TokenMetadata` et `SftClass` :

| Mode | Comportement | Cas d'usage |
|---|---|---|
| `Disabled` (défaut) | l'utilisateur paie en PMS, sinon refus | tokens spéculatifs, DeFi |
| `Preferred` | l'utilisateur paie s'il peut, sinon le pool | migration douce |
| `Required` | le pool paie toujours | token d'entreprise, UX sans crypto |

Le PMS natif (`asset_id = None`) n'est **jamais** sponsorisé.

### Formule

```
gas_pms(X, montant) = clamp(
    floor_pms,
    montant × gas_rate(X) × fee_rate_bps / 10_000 × congestion,
    max_fee_per_tx_pms
)
```

Le **plancher gagne toujours** : un `max_fee_per_tx_pms` inférieur au plancher ne
fait pas descendre le frais en dessous. Un émetteur ne peut pas sous-coter le
coût anti-spam du réseau ; il peut seulement refuser de couvrir au-delà de sa
borne — et alors la transaction n'est pas sponsorisée.

À `floor_pms = 1e-7`, 1 PMS paie 10 M de transactions : la micro-transaction
reste viable, ce qui était la contrainte explicite du cahier des charges (un
frais fixe « tuerait les micro-transactions »).

### Franchise d'amorçage

Un asset qui vient d'être créé reçoit une franchise (`gas_franchise_pms`), pour
que ses premiers utilisateurs puissent transiger avant que l'émetteur n'ait
approvisionné quoi que ce soit. Deux invariants la rendent sûre :

- **`franchise < token_creation_fee`** (`effective_franchise`) — créer un token
  doit coûter strictement plus cher que ce qu'il rapporte, sinon c'est un faucet.
- **La franchise n'est jamais retirable** (`withdrawable` porte sur `deposited`,
  jamais sur la franchise) — sinon créer un token puis retirer serait le même
  faucet, en deux appels.

### La réserve

Adresse **dérivée déterministiquement** de l'`asset_id`, sans clé :

```
sponsor_pool_address(asset_id) = "spool1" || hex(SHA256("pms-sponsor-pool-v1" || asset_id)[..20])
```

- **Publiquement dérivable** — n'importe qui calcule l'adresse et vérifie le solde.
- **Aucune clé n'existe** : `unlock_matches_address` retourne `false` pour cette
  forme, donc un `TxUtxo` normal ne peut **jamais** dépenser la réserve. Seuls
  les payloads coordinator-only de §5 y touchent.
- Auditable en une ligne — c'est l'**invariant I1** :
  `Σ UTXOs(spool1…) == deposited − settled`.

## Configuration

Gouvernée via `RuntimeConfig` (hot-swap, timelock) :

| Champ | Rôle |
|---|---|
| `base_fee` | plancher réseau anti-spam (défaut `0.0000001`). La spec parlait d'un `gas_floor_pms` dédié ; l'implémentation réutilise `base_fee`, qui jouait déjà ce rôle — un second champ aurait été un doublon à garder cohérent |
| `fee_rate_bps` | ratio réseau existant, inchangé (300 = 3 %) |
| `gas_rate_min` / `gas_rate_max` | couloir gouverné du `gas_rate` déclaré (`check_gas_rate_corridor`) |
| `gas_franchise_pms` | crédit d'amorçage offert au premier pool d'un asset |

Par asset, dans `TokenMetadata` / `SftClass` :

| Champ | Rôle |
|---|---|
| `gas_sponsor_mode` | `Disabled` \| `Preferred` \| `Required` |
| `gas_rate` | prix déclaré d'une unité, en PMS (8 décimales) |
| `sponsor_limits` | garde-fous (ci-dessous) |
| `sponsor_version` | compteur monotone anti-rejeu des autorisations |

### Garde-fous anti-vidange (`SponsorLimits`)

Sans limites, un pool sponsorisé est **vidable** : un attaquant détenant une
seule unité du token spamme des transferts de poussière et brûle les PMS de
l'émetteur. C'est le problème classique des paymasters ERC-4337 — les limites ne
sont pas un confort, elles sont ce qui rend la sponsorisation déployable.

| Limite | Effet | Persistance |
|---|---|---|
| `daily_cap_pms` | plafond de dépense du pool sur 24 h glissantes | **durable** (CF) — c'est de l'argent |
| `per_address_daily_tx` | quota de transactions par adresse / 24 h | **RAM** — cf. ci-dessous |
| `min_transfer_amount` | montant minimum éligible, en unités du token | politique |
| `max_fee_per_tx_pms` | borne l'exposition du pool sur UNE transaction | politique |
| `allowlist_only` | seules les adresses inscrites sont sponsorisées | CF `sponsor_allowlist` |

Le plafond journalier borne la perte **totale** d'un émetteur ; il ne dit rien de
sa **répartition**. Un attaquant seul peut absorber le budget du jour et priver
tous les vrais utilisateurs — le plafond transforme donc le vol en déni de
service. Le quota par adresse borne ce qu'**une** adresse peut extraire, ce qui
oblige un attaquant à multiplier les identités.

**Pourquoi le quota est en RAM** : une écriture RocksDB par transaction et par
adresse serait une amplification d'écriture inacceptable dans le chemin chaud. Le
compteur est perdu au redémarrage, mais l'exposition résiduelle reste bornée par
le `daily_cap_pms`, lui durable. Correct **uniquement** parce que PMS est
single-writer (`enforce_single_writer`) : le Coordinator est le seul à commiter,
donc le seul à compter. Ce mécanisme ne serait pas correct sur un consensus
multi-writer.

## Signing messages

Trois messages canoniques, chacun avec son domaine dédié, bound au `network_id`
(anti-replay cross-chain) et commit à la `sponsor_version` **courante** — une
autorisation capturée sur-DAG est morte dès qu'un changement a atterri.

| Domaine | Fonction | Autorisateur |
|---|---|---|
| `pms-sponsor-policy-v1` | `sponsor_policy_update_signing_message` | `creator` |
| `pms-sponsor-allowlist-v1` | `sponsor_allowlist_update_signing_message` | `creator` |
| `pms-sponsor-withdraw-v1` | `sponsor_withdraw_signing_message` | `creator` |

Source **unique** partagée par le signeur (endpoint / SDK) et le validateur
consensus. L'autorisateur est le `creator` et **non** le `mint_authority` : la
politique engage l'argent du pool, qui appartient à celui qui l'a approvisionné,
pas à celui qui a le droit d'émettre des unités.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|---|---|---|
| `pms-types-payload` | `src/payload.rs` | 5 payloads, `GasSponsorMode`, `SponsorLimits`, `ResolvedAssetPolicy`, `sponsor_pool_address`, les 3 signing messages |
| `pms-types-economics` | `src/lib.rs` | `SponsorPool` (comptabilité), `SponsorCharge`, `SponsorChargeError` |
| `pms-economics` | `src/sponsored_gas.rs` | `quote_sponsored_gas` (formule), `arbitrate_market_sponsor` (P2f) — **couche pure, source unique** |
| `pms-core` | `src/sponsor_quota.rs` | quota RAM par adresse, fenêtre 24 h, purge opportuniste |
| `pms-core` | `src/net_adapter/persist.rs` | armes consensus des 5 payloads, `resolve_sponsored_charge`, débit au commit-point |
| `pms-core` | `src/core_adapter.rs` | `sponsor_pool_locks` (lock par asset), `sponsor_quota` |
| `pms-core` | `src/metrics.rs` | `pms_sponsor_charges_total`, `pms_sponsor_refusals_total`, `pms_sponsor_quota_entries` |
| `pms-storage` | `src/sponsor_pool_store.rs` | trait `SponsorPoolStorage`, CF `sponsor_pools` |
| `pms-storage` | `src/sponsor_allowlist_store.rs` | trait `SponsorAllowlistStorage`, CF `sponsor_allowlist` |
| `pms-storage` | `src/rocks_store/migration.rs` | `mig_13_to_14` (purge `gas_pools`), `mig_15_to_16` (allowlist) |
| `pms-server` | `src/api_fn/sponsor.rs` | tous les endpoints de sponsorisation |
| `pms-server` | `src/api_fn/tx_helpers/fee_policy.rs` | `quote_transfer_gas`, `native_taxable_amount` |
| `pms-server` | `src/api/tasks.rs` | `spawn_sponsor_settlement_task` (burn différé) |

### Tests

| Fichier | Couverture |
|---|---|
| `pms-economics/src/sponsored_gas.rs` | formule, plancher, micro-transactions, arbitrage marché (14 tests) |
| `pms-core/src/sponsor_quota.rs` | quota, fenêtre, purge, horloge qui recule (10 tests) |
| `pms-server/tests/dag_sandbox.rs` | 8 tests e2e — cf. « Séquences prouvées » |

## Fonctions Clés

| Fonction | Fichier | Description |
|---|---|---|
| `quote_sponsored_gas` | `pms-economics/src/sponsored_gas.rs` | Formule + désignation du payeur. Pure, appelée par le serveur ET le consensus |
| `arbitrate_market_sponsor` | idem | Quelle réserve règle un règlement de marché (P2f) |
| `resolve_sponsored_charge` | `pms-core/src/net_adapter/persist.rs` | Consensus : re-dérive la charge d'un `TxUtxo`, applique l'allowlist |
| `SponsorPool::try_charge` | `pms-types-economics/src/lib.rs` | Débit + plafond journalier glissant. Un refus ne mute rien |
| `SponsorPool::withdrawable` | idem | `deposited − max(0, consumed − franchise)` — porte sur `consumed`, **jamais** `settled` |
| `SponsorQuota::try_consume` | `pms-core/src/sponsor_quota.rs` | Quota par adresse. Un refus n'incrémente pas |
| `sponsor_pool_address` | `pms-types-payload/src/payload.rs` | Dérivation déterministe de l'adresse de réserve |

## Endpoints API

| Méthode | Path | Auth | Description |
|---|---|---|---|
| `GET` | `/v1/sponsor/policy/{asset_id}` | public | politique courante |
| `POST` | `/v1/sponsor/policy/prepare` | API-key | `message_hex` + `current_sponsor_version` |
| `POST` | `/v1/sponsor/policy` | API-key | applique (signature du `creator`) |
| `GET` | `/v1/sponsor/pool/{asset_id}` | public | soldes, disponible, retirable, non réglé |
| `POST` | `/v1/sponsor/deposit` | API-key | approvisionne (inputs signés par le déposant) |
| `POST` | `/v1/sponsor/withdraw/prepare` | API-key | `message_hex` + `version` |
| `POST` | `/v1/sponsor/withdraw` | API-key | retire (signature du `creator`) |
| `POST` | `/v1/sponsor/allowlist/prepare` | API-key | `message_hex` |
| `POST` | `/v1/sponsor/allowlist` | API-key | inscrit / retire des adresses |
| `GET` | `/v1/sponsor/allowlist/{asset_id}` | public | identités inscrites (404 si asset inconnu) |

Codes d'erreur — cf. [Error Codes](../api/error-codes.md) :

| Code | Statut | Sens | Action client |
|---|---|---|---|
| `5011` | 503 | réserve épuisée | rien à réessayer avant réapprovisionnement |
| `5012` | 429 | plafond journalier **ou** quota par adresse | réessayer plus tard |
| `5013` | 422 | garde-fou de l'émetteur (poussière, borne, hors allowlist) | ne passera pas telle quelle |

`5010 GasPoolEmpty` est **supprimé** avec l'ancien gas pool per-ledger.

## Séquences prouvées (tests e2e)

| Test | Ce qu'il prouve |
|---|---|
| `test_sponsor_policy_end_to_end` | la politique s'écrit, se relit, et un tiers ne peut pas la changer |
| `test_sponsor_pool_is_really_backed` | I1 tient ; la réserve est **indépensable** par une transaction ordinaire (attaque réelle montée dans le test) |
| `test_sponsor_reserve_settlement_closes_invariant_i1` | le burn différé referme I1 **exactement** ; un tour à vide ne brûle rien |
| `test_sponsor_withdraw_cannot_take_back_consumed_gas` | l'émetteur ne récupère que ce qui n'a pas été consommé ; rejeu bloqué (`3070`) |
| `test_daily_cap_bounds_an_attackers_damage` | 10 tentatives bornées à `0.05` PMS sur une réserve de 100 |
| `test_per_address_quota_isolates_an_abuser` | l'abuseur coupé à 3 tx, **et l'honnête toujours servi après** |
| `test_allowlist_gates_who_spends_the_reserve` | inscrire → servir → retirer → refuser ; un tiers ne peut pas s'inscrire |
| `test_market_settle_no_longer_gives_away_free_sales` | réserve vide → **refus** ; garnie → la réserve paie ; allowlist opposable au marché |
| `test_sponsor_movements_appear_in_activity` | dépôts, retraits (vidage compris) et mutations de politique auditables |

## Limites connues

- **Le plancher de frais n'est pas re-dérivé au consensus pour le PMS natif.**
  `validate_transaction_full` ne contrôle que `fee <= max_fee_per_tx`, jamais un
  minimum. Vrai de **tout** transfert natif, pas seulement du marché ; tenable
  tant que le réseau est single-writer, à re-dériver le jour où il ne le sera
  plus.
- **Un prix libellé dans un actif sans `gas_rate` ne coûte que le plancher**,
  quel que soit le montant. Propriété générale du modèle de frais, mais elle
  devient visible sur le chemin marché.
- **Le multiplicateur de congestion n'est pas appliqué au chemin sponsorisé** —
  cohérent avec la validation des transferts natifs, qui est un plancher.
- **Les mutations de politique sont indexées sur la réserve**, pas sur le wallet
  du créateur : le payload ne porte que sa pubkey secp, dont son adresse bech32m
  ne peut pas être reconstruite.

## Versions

`Cargo` `0.32.0 → 0.33.0` (MINOR) · `DAG_VERSION` `3.16.0 → 3.21.0` ·
`CURRENT_VER` `13 → 16` (`mig_13_to_14`, `mig_14_to_15`, `mig_15_to_16`) ·
`API_VERSION` `41 → 52` (onze bumps, un par phase livrée).

⚠️ `mig_13_to_14` **purge** la CF `gas_pools` : les anciens pools per-ledger
n'étaient adossés à aucun PMS (crédit écrit en base sans qu'un seul PMS soit
débité). Les migrer aurait transformé du crédit fictif en créance réelle sur le
réseau — décision assumée, remise à zéro.

## Interactions

- [[economics]] — remplace le gas pool per-ledger ; le fee burn reste inchangé
- [[token-system]] — porte `gas_sponsor_mode`, `gas_rate`, `sponsor_limits`
- [[semi-fungibles]] — mêmes champs sur `SftClass`
- [[marketplace-royalty]] — arbitrage P2f sur `market_settle`
- [[custodial-provisioning]] — même modèle d'autorité par signature détachée
- [[gouvernance-timelock]] — le couloir `gas_rate` et le plancher sont gouvernés
- [[activity-system]] — mouvements de réserve et mutations de politique
- [[validation-consensus]] — le consensus re-dérive toute charge, sans jamais
  faire confiance au serveur
