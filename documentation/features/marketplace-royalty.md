---
tags: [feature]
created: 2026-07-08
updated: 2026-12-17
version: v0.35.0
---

# Marketplace — Règlement atomique + Royalty de revente (protocole 2.7)

## Résumé

Primitive **marketplace enforced-consensus** : une vente/revente déplace un item
(token OU classe SFT) du vendeur vers l'acheteur ET le paiement de l'acheteur vers
le vendeur **dans UN SEUL bloc** (atomicité tout-ou-rien), en **prélevant et versant
la royalty de revente au consensus** — impossible de sous-payer le créateur, même en
contournant le handler. Fonctionne pour **tout token, toute classe SFT, tout ledger**,
la royalty étant reversée dans **l'asset de paiement** (pas forcément PMS natif).

Répond à deux garanties NFT-marketplace : **Q2** (« à chaque revente, le créateur
touche X% du prix, prélevé par le DAG ») et **Q3** (« vente/revente atomique PMS↔actif
en une settlement »).

## Modèle

- **Politique royalty par-asset** : `royalty_bps` (part en basis points du prix) +
  `royalty_beneficiary` (défaut = `creator`) portés par [[semi-fungibles|SftClass]] ET
  `TokenMetadata`, immuables après enregistrement, **ré-dérivés du registre par le
  validateur** (jamais lus depuis le bloc).
- **Payload `MarketSettle`** : embarque une transaction UTXO **co-signée** (vendeur
  déverrouille l'item, acheteur le paiement — chaque input signé par son propriétaire,
  cf. [[block-payloads|TxUtxo]]). Owner-signé (pas coordinator-only) ; le bloc reste
  forgé/signé par le Coordinator en [[validation-consensus|single-writer]]. Payload
  **plain** (vente publique-by-design : prix, parties, royalty auditables).
- **Gate consensus** (`validations::market`) : après la validation UTXO complète
  partagée avec TxUtxo (`validate_plain_txutxo` — signatures, ownership, conservation
  par-asset, [[compliance]]), impose un **accounting EXACT** : le vendeur et le
  bénéficiaire reçoivent *exactement* leurs parts déclarées (`net_to_seller` =
  `price − royalty`, et `royalty`), dans le *seul* asset de paiement ; l'acheteur reçoit
  *exactement* `quantity` de l'item ; tout autre crédit (tiers, asset-side, sur-paiement,
  prix sous-déclaré) est **rejeté**.

## Configuration

Aucune activation : route montée en standard. `POST /v1/market/settle` est
API-key-gated + gated read-only (produit un bloc). La royalty se configure à la
création de l'asset (`royalty_bps`/`royalty_beneficiary` sur `/admin/tokens/create` ou
`/admin/sft/classes`) ; absente ⇒ swap atomique pur (royalty 0).

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-types-payload` | `src/payload.rs` | `PlainPayload::MarketSettle` + champs royalty sur `TokenMetadata`/`SftClass` + `TokenMetadata::effective_royalty()` |
| `pms-core` | `src/validations/market.rs` | Validateur pur : `compute_royalty` (checked), `validate_settlement` (accounting exact), `MAX_SETTLEMENT_AMOUNT` |
| `pms-core` | `src/net_adapter/persist.rs` | Gate consensus (résolution fail-closed + `validate_settlement`), delta UTXO (fusionné avec TxUtxo), `resolve_asset_metadata_strict` |
| `pms-core` | `src/validations/authority.rs` | `MarketSettle` dans le groupe owner-signé (pas coordinator-only) |
| `pms-server` | `src/api_fn/market.rs` | Endpoint `POST /v1/market/settle` (custodial one-shot : coin selection, co-signature, forge) |
| `pms-storage` | `src/rocks_store/token_registry.rs` | Validation royalty au registre token |
| `pms-storage` | `src/helpers/classify.rs` | Classification activité (`market_buy`/`market_sell`/`royalty_received`) |
| `pms-server` | `src/api_fn/activity/classify.rs` | Classification activité (async + SSE) |
| `pms-wallet` | `src/history.rs` | Prédicats d'implication d'adresse (feed/historique) |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `validate_settlement` | `pms-core/src/validations/market.rs` | Accounting exact : n'autorise QUE les crédits (buyer↦item, seller↦net, beneficiary↦royalty) aux montants exacts |
| `compute_royalty` | `pms-core/src/validations/market.rs` | `price × bps / 10000` floored, **checked** (overflow → `None`) |
| `effective_royalty` | `pms-types-payload/src/payload.rs` | Résout `(bps, bénéficiaire)` — défaut bénéficiaire = `creator` |
| `resolve_asset_metadata_strict` | `pms-core/src/net_adapter/persist.rs` | Résolution **fail-closed** (erreur store → rejet, pas royalty 0) |
| `market_settle` | `pms-server/src/api_fn/market.rs` | Build + co-signe + forge + persist un settlement |

## Endpoints API

| Méthode | Path | Description |
|---------|------|-------------|
| POST | `/v1/market/settle` | Règlement atomique vente/revente (custodial). Body : `seller_private_key_b64`, `buyer_private_key_b64`, `asset_sold`, `quantity`, `price_asset?`, `price` |
| POST | `/v1/royalty/prepare` | Renvoie le **message canonique à signer** par le bénéficiaire courant. Body : `asset_id`, deltas (`royalty_bps?`, `royalty_beneficiary?`, `clear_*`) → `{ current_beneficiary, message_hex, … }` (API-key, v0.29.0) |
| POST | `/v1/royalty/update` | Applique le changement, **co-signé** par le bénéficiaire courant. Body : deltas + soit `authorizer_private_key_b64` (custodial), soit `auth_pubkey_hex`+`auth_signature_b64` (pré-signé). **API-key, PAS admin** (v0.29.0) |
| POST | `/admin/tokens/create` | + `royalty_bps?`, `royalty_beneficiary?` |
| POST | `/admin/sft/classes` | + `royalty_bps?`, `royalty_beneficiary?` |

### Codes d'erreur ([[api-error-codes]], revue D1)

Les endpoints marketplace renvoient des erreurs `ApiError` à **code numérique stable**
(`{"code":NNNN,"message":...}`) — les SDK branchent sur le `code`, pas sur le message.

| Code | HTTP | Quand |
|---|---|---|
| `1050` `Forbidden` | 403 | Clé custodiale fournie ≠ bénéficiaire courant (`/royalty/update`) |
| `2020` `InvalidAmount` | 400 | `price`/`quantity` hors range ; overflow royalty |
| `2030` `InvalidField` | 400 | Clé b64 invalide ; `buyer==seller` ; `asset_sold==price_asset` ; bps/bénéficiaire invalides |
| `3001` `InsufficientBalance` | 422 | Le vendeur n'a pas l'item / l'acheteur n'a pas le paiement |
| `3040` `NotFound` | 404 | `asset_id` inconnu (`/royalty/*`) |
| `3070` `Conflict` | 409 | **Rejet consensus** (royalty sous-payée, signature d'autorisation invalide/rejouée, double-spend) |
| `5010` `GasPoolEmpty` | 503 | Pool de gas du ledger épuisé |

## Durcissement consensus (revue de code, v0.29.0)

- **A1 — écritures de registre après validation** : les mutations de registre
  (`RoyaltyUpdate` → `put_token`/`put_sft_class`) sont gated par un `1.pre`
  (idempotence + parents) dans `do_persist_block_internal`, AVANT tout arm mutateur —
  un bloc rejeté ne laisse jamais de mutation orpheline (invariant « toute mutation =
  un bloc DAG signé »). Voir [[block-payloads]] / [[validation-consensus]].
- **B1/B3 — dual-layer UTXO** : `MarketSettle` est traité par `bootstrap_utxos`
  (restart) et `apply_block_mem` (garde RAM) exactement comme `TxUtxo` — pas de
  résurrection d'item vendu ni de double-spend RAM. Voir [[utxo-system]].
- **B2 — royalty payable** : `royalty_bps > 0` exige un `royalty_beneficiary`
  explicite (adresse payable, jamais le pubkey hex du `creator`).

## Royalty mutable post-mint, CO-SIGNÉE (v0.29.0)

La royalty étant **résolue au settlement depuis le registre** (pas figée dans l'item
au mint), le bénéficiaire — et le taux — peuvent être **changés après création**.
L'update s'applique à **toutes les ventes futures**, aucune vente passée n'est
affectée. Cas d'usage : le créateur vend ses droits, une DAO reprend, changement de
wallet de payout.

**Autorité = la signature du bénéficiaire ACTUEL** (co-signature), **pas** le
coordinateur/admin. Le payload `RoyaltyUpdate` porte `auth_pubkey_hex` +
`auth_signature_b64` (signature détachée sur `royalty_update_signing_message`). Le
**consensus rejette** tout changement non signé par le bénéficiaire courant (ou le
`creator` à défaut) — **même forgé par le coordinateur**. Aucun token admin requis :
une instance squelette custodiale (sans admin) change la royalty avec la clé du
bénéficiaire qu'elle détient. Deux voies :

```
# Custodial (le serveur signe avec la clé fournie, vérifiée == bénéficiaire courant)
POST /v1/royalty/update
{ "asset_id":"studio:ticket", "royalty_beneficiary":"<nouveau>",
  "authorizer_private_key_b64":"<clé du bénéficiaire courant>" }

# Non-custodial (le squelette signe localement — le coordinateur ne voit pas la clé)
POST /v1/royalty/prepare { "asset_id":"studio:ticket", "royalty_beneficiary":"<nouveau>" }
→ { message_hex, current_beneficiary, … }   # signer message_hex avec la clé du bénéficiaire
POST /v1/royalty/update
{ "asset_id":"studio:ticket", "royalty_beneficiary":"<nouveau>",
  "auth_pubkey_hex":"<pubkey bénéficiaire>", "auth_signature_b64":"<signature>" }
```
Deltas : `royalty_beneficiary`/`royalty_bps` absents = inchangés ; `clear_beneficiary`
= retour au créateur ; `clear_royalty` = supprime la royalty. Le nouveau bénéficiaire
voit `royalty_updated` dans son feed d'activité.

**Anti-replay (usage unique).** Un compteur monotone `royalty_version` est commité
dans le message signé et incrémenté à chaque changement. Une signature capturée
(les blocs `RoyaltyUpdate` sont publics sur-DAG) ne peut donc JAMAIS être rejouée :
après tout changement la version avance, le message diffère, la signature devient
invalide. `/v1/royalty/prepare` renvoie `current_royalty_version` (ce que le
signataire doit signer).

**⚠️ Cas du coordinateur.** Pour un token **admin-créé sans bénéficiaire explicite**,
`creator = coordinateur` → le coordinateur est l'autorisateur et peut changer la
royalty. Pour l'exclure, poser un `royalty_beneficiary` **externe** à la création
(cas nominal des classes SFT et de creator-studio, où le bénéficiaire est le wallet
du créateur réel).

## Séquence end-to-end

1. **Créer l'édition** : `POST /admin/sft/classes { collection_id, class_id, decimals:0, max_supply:"10", royalty_bps:2000, royalty_beneficiary:<créateur> }` → cap **enforced** ([[semi-fungibles]]).
2. **1ʳᵉ vente** : `POST /v1/market/settle { asset_sold:"col:class", quantity:"1", price:"100" }` (prix en PMS ou en token custom via `price_asset`).
3. **Revente** : idem — à CHAQUE settlement, le créateur touche `royalty_bps` % du prix, versé par le DAG, atomiquement avec le transfert de l'item.

## Limitation connue (décision produit)

La royalty est enforced **sur les settlements** ; un transfert `TxUtxo` nu du même
actif ne prélève rien. Pour rendre la royalty *totalement* inévitable, il faudrait
restreindre les transferts des actifs royalty-bearing au seul `MarketSettle` (coût :
lookup registre par transfert custom + actifs non-librement-transférables) — non
activé par défaut.

## Sous le profil `closed_loop` (v0.35.0 A4)

Sous [[launch-profile|`closed_loop`]], tant que l'interrupteur `fungible_market`
est éteint (il est **interdit** par le profil), un règlement ne vend que des
**items** — un `asset_sold` qui est une classe SFT enregistrée. Vendre un token
fongible contre du PMS (ou contre un autre token) ferait apparaître un prix entre
deux monnaies ; c'est fermé à deux niveaux :

| Niveau | Fichier | Comportement |
|---|---|---|
| HTTP | `crates/pms-server/src/api_fn/market.rs` (`market_settle`, étape 2b) | `asset_sold` hors classe SFT ⇒ `require_feature(FungibleMarket)` ⇒ `403` `3073` sous `closed_loop`, `3074` en `open` éteint |
| Consensus | `crates/pms-core/src/net_adapter/persist.rs` (arm `MarketSettle`, étape 0) | interrupteur éteint et `asset_sold` hors classe SFT ⇒ bloc rejeté (`MarketSettle may only sell items …`), aussi pour un bloc brut ou P2P. Registre ou config illisible ⇒ rejet (fail-closed) |

En profil `open`, l'interrupteur est allumé par défaut : rien ne change ; l'éteindre
(resserrage instantané) applique la même règle aux deux niveaux. Test : sandbox
`test_closed_loop_market_items_only_and_internal_bridge`.

## Interactions

Liens : [[launch-profile]], [[semi-fungibles]] (item vendable plafonné), [[smart-contracts]] (TransferFee —
alternative « frais sur transfert »), [[block-payloads]], [[validation-consensus]],
[[activity-system]], [[compliance]].
