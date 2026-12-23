---
tags: [api, reference, security]
created: 2026-05-01
updated: 2026-12-23
version: v0.40.0
---

# API Error Codes

**Source de vérité : [crates/pms-server/src/api_error.rs](../../crates/pms-server/src/api_error.rs)**.

Chaque erreur HTTP renvoyée par l'API porte un **code numérique stable**
(`code: NNNN` dans le body JSON) et un **message public vague** pour les
catégories sensibles (anti-énumération). Le détail interne précis (adresse,
montant, raison de la failed signature, ...) est loggé via `tracing::warn!`
ou `tracing::error!` avec `target: "api_error"` — visible côté opérateur,
**jamais** côté client.

## Wire format

```json
{
  "code": 3001,
  "message": "Operation failed"
}
```

Certains codes ajoutent des champs additionnels pour ergonomie SDK :

| Code | Champs additionnels |
|------|---------------------|
| `1020` | `error: "read_only"`, `reason: "memory\|disk\|rocksdb\|manual"`, `retry_after_seconds: 30` (+ header `Retry-After: 30`) |
| `1040` | `scope_required: "<scope>"`, `your_scopes: [...]` |

## Catégories

| Range | Catégorie | Verbosité publique |
|-------|-----------|---------------------|
| `1xxx` | Auth / authz | **Vague** — ne pas révéler quel check a failed |
| `2xxx` | Validation requête | **Spécifique** — utile aux clients légitimes, no info leak |
| `3xxx` | État / business logic | **Vague** — anti-enumeration des balances / UTXOs / état |
| `4xxx` | Crypto / sécurité | **Vague** — anti-enumeration des pubkeys / nonces |
| `5xxx` | Resource / quota | **Vague** — sauf rate limit qui peut être explicite |
| `9xxx` | Internal | **Vague** — jamais de stack trace / RocksDB error |

## Grille complète

### 1xxx — Auth / authz

| Code | HTTP | Variant | Message public | Détail interne (logs) |
|------|------|---------|----------------|------------------------|
| `1001` | 401 | `MissingAuth` | `Authentication required` | `no Authorization / X-Admin-Token / X-API-Key header` |
| `1002` | 401 | `InvalidAuth` | `Authentication failed` | `token comparison failed` |
| `1010` | 403 | `AdminRequired` | `Insufficient privileges` | `user-scope token presented to admin route` |
| `1020` | 503 | `ReadOnly { reason }` | `Service temporarily unavailable (<reason>): retry in 30s` | `read-only mode armed (reason: <r>)` |
| `1030` | 403 | `IpNotAllowed { ip }` | `Insufficient privileges` | `IP not in admin allowlist: <ip>` |
| `1040` | 403 | `InsufficientScope { required, granted }` | `Insufficient permissions (required: <scope>)` | `insufficient scope: required=<r> granted=<g>` |
| `1050` | 403 | `Forbidden { reason }` | `Operation forbidden` | (reason — ex. `owner proof key does not control <addr>`) |
| `1060` | 401 | `OwnerProofRequired` | `This read needs the owner's signature (X-PMS-Owner-Pubkey, X-PMS-Owner-Ts, X-PMS-Owner-Sig) or an operator key` | `closed_loop: per-address read without owner proof or ledger_read scope` |

### 2xxx — Validation (spécifique OK)

| Code | HTTP | Variant | Message public | Détail interne |
|------|------|---------|----------------|-----------------|
| `2001` | 400 | `MalformedJson(reason)` | `Malformed JSON: <reason>` | (reason) |
| `2010` | 400 | `InvalidAddress { addr }` | `Invalid address format` | `address=<addr>`. Aussi un bloc ou une transaction refusé au consensus pour un output qu'aucune clé ne dépense (`output form: unspendable address:`, 0.40.0) |
| `2020` | 400 | `InvalidAmount { reason }` | `Invalid amount: <reason>` | (reason). Aussi un bloc refusé au consensus pour un montant au-delà de 10^18 ou mal formé (`output form: amount:`, 0.40.0) |
| `2030` | 400 | `InvalidField { field, reason }` | `Invalid field '<field>': <reason>` | `field=<f> reason=<r>` |
| `2040` | 413 | `TooLarge { kind, limit }` | `<kind> exceeds limit of <limit> bytes` | `<kind> > <limit> bytes` |
| `2041` | 413 | `TransactionTooLarge { reason }` | `transaction exceeds the protocol size limits (inputs, outputs, bytes)` | Plus de `max_inputs` inputs, de `max_outputs` outputs ou de `max_tx_bytes` octets (64 / 64 / 64 Kio livrés). Vérifié avant toute signature sur le chemin chiffré (0.38.0 B7d) |
| `2050` | 400 | `UnbalancedTransaction { reason }` | `the amounts do not add up` | Transaction dont les montants ne s'équilibrent pas par actif, ou montant mal formé (0.38.0 B7b : `/wallet/tx/send`, send-simple) |

> Note : `InvalidAddress` est un cas borderline. Le champ `addr` n'est PAS
> dans le message public (anti-enumeration des adresses) mais l'opérateur
> le voit dans le log interne pour debug.

### 3xxx — État / business (vague)

| Code | HTTP | Variant | Message public | Détail interne |
|------|------|---------|----------------|-----------------|
| `3001` | 422 | `InsufficientBalance` | `Operation failed` | `insufficient balance: addr=<a> asset=<id> requested=<r> available=<av>` |
| `3010` | 422 | `AlreadySpent { txid, index }` | `Operation failed` | `output already spent: <txid>#<i>` |
| `3020` | 404 | `UnknownLedger(id)` | `Resource not found` | `unknown ledger: <id>` |
| `3030` | 422 | `ContractDisabled(id)` | `Operation unavailable` | `contract disabled: <id>` |
| `3040` | 404 | `NotFound { kind, id }` | `<kind> not found` | `<kind> not found: <id>` — aussi `liabilities snapshot not found` (`GET /v1/liabilities/latest` et `…/liabilities/proof` sans snapshot qui porte un engagement, 0.39.0 B5) |
| `3050` | 409 | `AlreadyExists { kind, id }` | `<kind> already exists` | `<kind> already exists: <id>` |
| `3060` | 422 | `AddressFrozen(addr)` | `Operation forbidden` | `address frozen: <addr>` |
| `3070` | 409 | `Conflict(reason)` | `Operation conflict` | (reason) |
| `3071` | 409 | `GovernanceRejected { reason }` | (reason, **surfacée**) | (reason) |
| `3072` | **403** | `RestrictedMode { surface }` | `{surface} surface is disabled: the network runs in restricted mode (closed loop)` (+ la voie de remplacement pour `custodial`) | `{surface} surface refused: restricted_mode=true` |
| `3073` | **403** | `FeatureForbidden { feature }` | `the {feature} feature is forbidden by the network's closed_loop launch profile` | `feature {feature} refused: launch_profile=closed_loop` |
| `3074` | **403** | `FeatureDisabled { feature }` | `the {feature} feature is turned off on this network` | `feature {feature} refused: off` |
| `3075` | **403** | `FaucetUnavailable { reason }` | `the faucet is only available on a dev network outside closed_loop` | `faucet refused: {reason}` |
| `3076` | **503** | `BridgeMintPending { lock_block_id, reason }` | `bridge lock {lock_block_id} is recorded but its mint is pending; retry with POST /admin/bridge/retry` | `bridge mint for lock {lock_block_id} failed: {reason}` |
| `3077` | **422** | `GameSettleRejected { reason }` | `Game settlement refused` | `game settle: <cause>` — lot de jeu refusé au consensus (forme ou plafond d'un paiement, taille du lot, jour du DAG, politique absente, gel ; 0.36.0 B1). Le budget (`5041`), le plafond d'un joueur (`5042`), le rejeu (`3050`), la clé (`1050`), la signature (`4001`) et l'interrupteur (`3074`) ont leur propre code |
| `3078` | **409** | `AuthorityApprovalRequired { request_id, reason }` | `cold authority approval required: request <id> (GET /admin/authority/requests/<id>)` | Acte privilégié (desserrage, rotation, transfert de ledger, saisie, renversement, `BridgeMint`, ajout d'accepteur) en attente des approbations de l'autorité froide du ledger (0.37.0 B4e). Le corps porte aussi `request_id`. Le document est lisible 7 jours par `GET /admin/authority/requests/<id>` ; les approbateurs le signent hors ligne (`tools-cli authority-approve`), puis `POST /admin/authority/submit` avec le fichier complété |
| `3079` | **422** | `AuthorityRejected { reason }` | `cold authority: <cause>` | Acte privilégié refusé par l'autorité froide au consensus (0.37.0 B4e) : quorum non atteint, approbateur hors ensemble, approbation en double ou invalide, `request_id` déjà consommé, proposition antidatée, `SetAuthority` brut. Route admin : raison verbatim |
| `3080` | **409** | `DoubleSpend { reason }` | `this input cannot be used` | Input déjà dépensé, inconnu ou cité deux fois (validation, ou claim du commit-point perdue face à une dépense concurrente). Client : **divergence d'état**, oublier l'UTXO local et resynchroniser (0.38.0 B7b) |
| `3081` | 422 | `InputTimeLocked { reason }` | `locked funds cannot move yet` | Input `locked_until` dans le futur (0.38.0 B7b) |
| `3082` | 422 | `RecipientNotAcceptor { reason }` | `payment destination refused by the closed loop` | Sortie vers une adresse non inscrite comme accepteur (mode restreint ou actif `AcceptorsOnly`, 0.38.0 B7b) |
| `3083` | 400 | `InsufficientFee { provided, expected }` | `fee below the protocol minimum (GET /v1/estimate-fee)` | Frais brûlé (`in − out` natif) sous le minimum ; montants internes, `GET /v1/estimate-fee` donne le frais (0.38.0 B7b) |
| `3084` | 422 | `TransactionRejected { reason }` | `transaction rejected` | Transaction refusée par une autre règle (validation ou `persist_block`) ; raison du consensus dans les logs (0.38.0 B7b) |
| `3085` | 422 | `HolderRewardPolicyOutsideCorridor { reason }` | `holder reward policy outside the ledger's governed corridor` | Politique de récompense aux détenteurs hors du couloir du ledger (taux, longueur de période, budget au-delà de sa part de la supply), ou ledger sans couloir (0.40.0 B3b). Le couloir est public (`GET /v1/config`) ; bornes et supply restent dans les logs |
| `3086` | 422 | `HolderRewardPolicyRejected { reason }` | `holder reward policy refused` | `holder rewards: <cause>` — politique refusée au consensus pour une autre raison : forme, rien à changer, pas de jour du DAG, actif inconnu (0.40.0 B3b). L'interrupteur (`3073` sous `closed_loop`, `3074` éteint), la signature (`4001`) et la clé qui n'est pas le `creator` (`1050`) ont leur propre code |

> **Pourquoi `3072 RestrictedMode` est explicite et en 403.** Contrairement aux
> autres `3xxx`, il ne décrit pas un état financier à ne pas divulguer mais une
> propriété **publique et permanente** du réseau : n'importe qui la lit dans
> `GET /v1/config` et la voit changer dans `/v1/governance/history`. Vaguer le
> message ne protégerait rien et rendrait le refus indébuggable. Et **403, pas
> 404** : l'endpoint existe, il est refusé par une politique — un 404 enverrait
> un intégrateur chercher une faute de route.
>
> **Action attendue côté client** : sur `surface = "custodial"`, basculer sur
> `POST /v1/tx/prepare` puis signer localement et `POST /wallet/tx/send` (le SDK
> le fait déjà dans `client.send()`). Sur `surface = "bridge"`, il n'y a **pas**
> de contournement : sortir de la boucle est ce que le mode interdit.
> Le mode ne se lève que par la gouvernance, palier `Constitution` — 45 jours de
> préavis public. Inutile de retenter.

> **Pourquoi `3071 GovernanceRejected` surface sa raison** (contrairement aux
> autres `3xxx` vagues) : l'enact/cancel de gouvernance est une surface
> **opérateur authentifiée**, et les raisons de rejet (timelock non écoulé,
> statut non-pending, id inconnu, doublon) ne portent **aucun secret financier**
> — uniquement des timestamps et des noms de statut. L'opérateur DOIT savoir
> *pourquoi* son action a été refusée. Tout chemin financier/crypto reste vague.

> **Pourquoi `InsufficientBalance` est vague** : un attaquant qui sonde une
> adresse pourrait déduire les balances en envoyant des transferts à
> différents montants ("3001 → balance < 1000 ; 200 → balance ≥ 1000"). Avec
> "Operation failed" il n'apprend rien de plus que "ça n'a pas marché".

### 4xxx — Crypto / sécurité (vague, anti-enumeration)

| Code | HTTP | Variant | Message public | Détail interne |
|------|------|---------|----------------|-----------------|
| `4001` | 401 | `SignatureMismatch { reason }` | `Authentication failed` | (reason — quelle entrée, quel pubkey, quelle courbe) |
| `4002` | 401 | `ReplayDetected { reason }` | `Authentication failed` | (reason — block_id déjà persisté, nonce reuse) |
| `4010` | 400 | `CryptoFailure { reason }` | `Invalid request` | (reason — X25519 / AES-GCM envelope corruption) |
| `4020` | 401 | `AuthorizationSignatureInvalid { reason }` | `Authentication failed` | (reason — coordinator/treasury master sig fail) |

> **Pourquoi 401 et pas 400** sur `SignatureMismatch` : un attaquant ne doit
> pas pouvoir distinguer "mon header auth est OK mais ma signature de bloc
> est cassée" de "mon header auth est faux". Même status, message similaire.

### 5xxx — Resource / quota

| Code | HTTP | Variant | Message public | Détail interne |
|------|------|---------|----------------|-----------------|
| `5001` | 429 | `RateLimited` | `Rate limit exceeded` | `rate limit exceeded` |
| ~~`5010`~~ | — | ~~`GasPoolEmpty(ledger_id)`~~ | — | **RETIRÉ en v0.33.0** (protocole 2.9 P2e) avec le gas pool per-ledger, qui n'était adossé à aucun PMS. Remplacé par `5011`. Ne pas réattribuer ce numéro : d'anciens clients peuvent encore le tester. |
| `5011` | 503 | `SponsorPoolEmpty{asset_id}` | `Service temporarily unavailable` | `sponsor reserve exhausted: <asset>` — la réserve de l'émetteur n'a plus de quoi payer. **Action client** : rien à réessayer tant que l'émetteur n'a pas ré-approvisionné. |
| `5012` | 429 | `SponsorQuotaExceeded{asset_id}` | `Rate limit exceeded` | Deux causes distinctes, volontairement indistinctes côté public (anti-enumeration de la politique d'un émetteur) : le **plafond journalier** de la réserve (P4a) ou le **quota par adresse** (P4b). **Action client** : réessayer plus tard — contrairement au `5011`, la réserve a des fonds. Le motif exact est loggé et porté par `pms_sponsor_refusals_total{reason}`. |
| `5013` | 422 | `SponsorNotEligible{asset_id}` | `Operation failed` | Un garde-fou de l'émetteur écarte cette transaction : montant sous `min_transfer_amount`, frais au-dessus de `max_fee_per_tx_pms`, ou dépensier absent de l'allowlist en mode `allowlist_only`. **Action client** : la transaction ne passera pas telle quelle ; détenir du PMS reste une issue si le mode est `Preferred`. |
| `5020` | 503 | `SubscriptionInactive(ledger_id)` | `Subscription required` | `subscription inactive: <id>` |
| `5030` | 503 | `EmissionBudgetExhausted{reason}` | `Emission budget exhausted for this period` | `voie=<v> requested=<x> remaining=<y> budget=<z>` (montants jamais publics) |
| `5031` | 503 | `MintDisabled` | `Native mint is disabled` | `native PMS mint disabled by governance (mint_enabled=false)` — kill-switch d'émission (refuse aussi tout lot `GameSettle`), distinct du 5030 (épuisement, récupère à l'epoch suivant) : halt délibéré jusqu'à réactivation par la gouvernance |
| `5040` | 429 | `TransferLimitExceeded{reason}` | `Transfer limit reached` | `transfer limit: <plafond / nombre du jour / délai d'adresse neuve>` — refus au consensus d'une limite gouvernée (0.35.0 A6, [[transfer-limits]]) ; lequel, et l'ancienneté de l'adresse, restent internes. Renvoyé par `/submit/block`, `/v1/wallet/tx/send`, `/v1/wallet/send-simple`, `/v1/market/settle` |
| `5041` | 429 | `GameBudgetExhausted{reason}` | `Game payouts are paused until tomorrow` | `game settle: daily budget exhausted (requested=…, remaining=…)` — le budget du jour du DAG d'une politique de jeu est épuisé (0.36.0 B1) ; le lot attend le jour suivant. `POST /v1/game/settle` |
| `5042` | 429 | `GameWalletCapReached{reason}` | `Game payout limit hit for a recipient` | `game settle: per-wallet daily cap reached` — un destinataire du lot a atteint son plafond du jour (0.36.0 B1). `POST /v1/game/settle` |

### 9xxx — Internal (jamais explicite)

| Code | HTTP | Variant | Message public | Détail interne |
|------|------|---------|----------------|-----------------|
| `9001` | 500 | `StorageError { reason }` | `Internal error` | (RocksDB error verbatim) |
| `9002` | 500 | `ConsensusError { reason }` | `Internal error` | (validation / DAG engine error) |
| `9999` | 500 | `Internal { reason }` | `Internal error` | (catch-all, opérateur grep ces logs pour identifier les handlers à migrer) |

## Métriques opérateur

- `pms_api_errors_total{code="NNNN"}` — counter par code. Cardinalité bornée
  à ~30 codes, safe pour Prometheus.
- `pms_admin_auth_failures_total{reason}` — legacy, kept for dashboards.
- `pms_read_only_rejections_total{reason}` — counter de write requests
  rejetées avec 1020.

### Alertes recommandées

```promql
# Tout 9xxx > 0 = handler non migré ou bug réel — investiguer
rate(pms_api_errors_total{code=~"9..."}[5m]) > 0

# Sustained crypto / replay = brute force ou client mal configuré
rate(pms_api_errors_total{code=~"4..."}[5m]) > 1

# Sustained read-only = pression mémoire / disque / RocksDB chronique
pms_engine_read_only == 1
```

## Migration progressive

**v0.7.24 (état actuel)** : framework + 4 sites migrés
- `require_writable` middleware → `1020 ReadOnly`
- `require_local_or_admin` middleware → `1001 / 1002 / 1030`
- `require_admin_token` middleware → `1001 / 1002`
- `require_api_key` middleware → `1001 / 1002 / 1040 InsufficientScope`

**Prochaines vagues prioritaires** (high-value financial paths) :

1. `wallet_send_simple` — codes attendus : `2010 InvalidAddress`, `2020 InvalidAmount`, `3001 InsufficientBalance`, `4001 SignatureMismatch`, `3060 AddressFrozen`
2. `wallet_send_tx` — ✅ migré en 0.38.0 B7b (avec `prepare_tx` et le refus de validation de send-simple) : `2020`, `2050`, `3001`, `3060`, `3080`–`3084`, `4001`
3. `prepare_tx` — ✅ migré en 0.38.0 B7b (`2010`, `2020`, `3001` vague, `3060`, `9999`)
4. `nft_mint` / `nft_burn` — `3040 NotFound`, `3001 InsufficientBalance`, `4001 SignatureMismatch`
5. `admin_mint_token` / `admin_create_token` — `3050 AlreadyExists`, `4020 AuthorizationSignatureInvalid`
6. `submit_block` — `4001 SignatureMismatch`, `4002 ReplayDetected`, `9002 ConsensusError`
7. `compliance/freeze`, `seize`, `reverse` — `4020 AuthorizationSignatureInvalid`, `3010 AlreadySpent`

## Règle d'ajout

1. Ajouter une variant à `ApiError` dans
   [crates/pms-server/src/api_error.rs](../../crates/pms-server/src/api_error.rs).
2. L'inscrire dans `code()`, `http_status()`, `public_message()`,
   `internal_detail()` — les 4 match sont exhaustifs, le compilateur
   vous force à les remplir.
3. L'ajouter au test `codes_are_unique` (qui catch les doublons).
4. Mettre à jour cette fiche.
5. Si la variant transporte des champs sensibles, ajouter un cas dans
   `public_message_never_leaks_internal_detail` pour vérifier qu'aucun
   substring du `internal_detail` n'apparaît dans le `public_message`.
