---
tags: [feature, security, governance]
created: 2026-07-25
updated: 2026-07-25
version: v0.34.0
---

# Mode restreint — boucle fermée (protocole 2.10)

## Résumé

Le mode restreint fait se comporter le réseau comme une **boucle fermée** : pas
de custody, pas de transfert pair-à-pair, pas de bridge. Il répond à une question
précise — celle qu'un régulateur pose : *les porteurs peuvent-ils faire ce qu'ils
veulent de leurs avoirs, ou seulement les dépenser chez des accepteurs sous
contrat ?*

Trois effets, chacun à sa couche :

| Effet | Où il vit | Pourquoi là |
|---|---|---|
| La surface **custodiale** est fermée | `route_layer` HTTP | Une route ajoutée au groupe hérite du refus |
| Un transfert ne peut viser qu'un **accepteur inscrit** | **Consensus** (`validate_plain_txutxo`) | `/submit/block` et l'ingestion P2P ne traversent aucun middleware |
| Le **bridge** est fermé, opérateur compris | Handler | Sortir de la boucle est ce que le mode interdit |

### Les deux niveaux, et pourquoi il en faut deux

- **`restricted_mode`** (réseau) est un paramètre **gouverné** : l'activer est
  instantané, le lever coûte **45 jours** de préavis public ancré dans le DAG. Un
  engagement crédible — mais à la question « pouvez-vous rouvrir ? », la réponse
  reste « oui, en 45 jours ».
- **`TransferPolicy::AcceptorsOnly`** (actif) est **gravé** dans les métadonnées
  de l'actif. Il contraint quel que soit l'état du mode réseau, et **aucun chemin
  du protocole ne le retire**. La réponse devient « non ».

L'irréversibilité est **structurelle** : il n'existe aucune opération qui écrit
`Open`. Ce n'est pas un contrôle « interdit de desserrer » qu'un refactor
pourrait perdre — le desserrage n'est pas représentable.

> Vouloir un actif fongible plus tard : en créer un **nouveau**, en `Open`.
> L'ancien reste ce qu'il était — c'est précisément l'intérêt, on n'a pas menti
> sur le premier.

## Configuration

`restricted_mode` n'est **pas** un champ de TOML. C'est un paramètre gouverné,
modifiable uniquement par le cycle `propose → timelock → enact`.

```bash
# Fermer la boucle — RESSERRAGE, donc timelock nul, effet immédiat
curl -X POST /admin/governance/propose -H 'Authorization: Bearer <admin>' -d '{
  "update": { "SetRestrictedMode": { "enabled": true } },
  "tier": "Constitution",
  "reason": "closed-loop commitment"
}'
curl -X POST /admin/governance/enact/<proposal_id> -d '{"reason":"tighten now"}'

# La LEVER — DESSERRAGE : 45 jours de préavis public, non abrégeable.
# `persist_block` rejette tout enact anticipé.
```

| Paramètre | Palier | Fermer | Lever |
|---|---|---|---|
| `restricted_mode` | `Constitution` | **0 ms** (instantané) | **3 888 000 000 ms** = 45 j |

Défaut : `false`. Un défaut à `true` ferait basculer tout déploiement existant en
boucle fermée au premier redémarrage — le mode restreint est un engagement que
l'opérateur **prend**, jamais un état qu'il subit.

### Registre des accepteurs

```bash
curl -X POST /admin/acceptors -d '{"add":["pms1…"],"remove":[]}'   # forge un bloc
curl /v1/acceptors                                                  # PUBLIC
```

Pas de timelock sur la **composition** de la liste : inscrire un accepteur sous
contrat est un acte d'exploitation courant. Ce qui est gouverné, c'est
l'**existence** de la règle. L'auditabilité vient d'ailleurs — chaque mouvement
est un bloc DAG signé et horodaté, donc la composition du réseau à toute date
passée est reconstructible.

### Graver un actif

```bash
curl -X POST /v1/asset/transfer-policy/prepare -d '{"asset_id":"loyalty"}'
# → { "message_hex": "…", "creator": "pms1…", "irreversible": true }
# le CRÉATEUR signe localement, puis :
curl -X POST /v1/asset/transfer-policy -d '{
  "asset_id":"loyalty", "auth_pubkey_hex":"04…", "auth_signature_b64":"MEUC…"
}'
```

Voie **non-custodiale exclusive** : graver la nature d'un actif de façon
irréversible ne doit pas pouvoir se faire en confiant une clé au serveur.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-config` | [`src/runtime.rs`](../../crates/pms-config/src/runtime.rs) | `RuntimeConfig::restricted_mode`, `ConfigUpdate::SetRestrictedMode` |
| `pms-config` | [`src/governance_policy.rs`](../../crates/pms-config/src/governance_policy.rs) | Palier `Constitution` + asymétrie fermer/lever |
| `pms-types-payload` | [`src/payload.rs`](../../crates/pms-types-payload/src/payload.rs) | `TransferPolicy`, `AcceptorUpdate`, `AssetTransferPolicySet`, `asset_transfer_policy_signing_message` |
| `pms-storage` | [`src/acceptor_store.rs`](../../crates/pms-storage/src/acceptor_store.rs) | Trait `AcceptorStorage` (identités normalisées) |
| `pms-storage` | [`src/rocks_store/acceptor_storage.rs`](../../crates/pms-storage/src/rocks_store/acceptor_storage.rs) | CF `acceptors` |
| `pms-storage` | [`src/rocks_store/migration.rs`](../../crates/pms-storage/src/rocks_store/migration.rs) | `mig_16_to_17` (ouverture du CF) |
| `pms-core` | [`src/net_adapter/persist.rs`](../../crates/pms-core/src/net_adapter/persist.rs) | `enforce_transfer_policy`, arms `AcceptorUpdate` / `AssetTransferPolicySet` |
| `pms-core` | [`src/validations/authority.rs`](../../crates/pms-core/src/validations/authority.rs) | `AcceptorUpdate` coordinator-only ; `AssetTransferPolicySet` creator-signé |
| `pms-server` | [`src/api/middleware.rs`](../../crates/pms-server/src/api/middleware.rs) | `reject_when_restricted` |
| `pms-server` | [`src/api/routes.rs`](../../crates/pms-server/src/api/routes.rs) | Groupes `custodial_read` / `custodial_write` |
| `pms-server` | [`src/api/state.rs`](../../crates/pms-server/src/api/state.rs) | `AppState::is_restricted` |
| `pms-server` | [`src/api_error.rs`](../../crates/pms-server/src/api_error.rs) | Code stable `3072` |
| `pms-server` | [`src/api_fn/acceptors.rs`](../../crates/pms-server/src/api_fn/acceptors.rs) | Endpoints registre + gravure |
| `pms-server` | [`src/api_fn/market.rs`](../../crates/pms-server/src/api_fn/market.rs) | `resolve_authorization` — refus de la branche clé privée |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `governance_policy::min_tier` | `governance_policy.rs` | `SetRestrictedMode` ⇒ `Constitution` |
| `governance_policy::direction` | `governance_policy.rs` | Fermer = `Tighten` (0 ms) ; lever = `Loosen` (45 j) |
| `AppState::is_restricted` | `api/state.rs` | Source unique de lecture. Config illisible ⇒ **ouvert** (on ferme sur une décision, pas sur un incident) |
| `middleware::reject_when_restricted` | `api/middleware.rs` | Layer du groupe custodial |
| `market::resolve_authorization` | `api_fn/market.rs` | Chokepoint des 6 surfaces duales ; `restricted` est un **paramètre**, donc le compilateur force chaque appelant |
| `CoreAdapter::enforce_transfer_policy` | `net_adapter/persist.rs` | **La règle**. Décide par sortie : mode global OU actif gravé |
| `AcceptorStorage::is_acceptor` | `acceptor_store.rs` | Lookup par identité normalisée |

### Les trois sorties toujours légitimes

`enforce_transfer_policy` laisse passer, même sous contrainte :

1. **l'accepteur inscrit** — le paiement ;
2. **toute identité qui possède déjà un input** — le rendu de monnaie. L'interdire
   rendrait indépensable tout UTXO d'un montant supérieur au prix ;
3. **`policy.allowed_fee_addresses`** — les frais réseau. C'est la liste que le
   moteur utilise déjà pour valider le destinataire des frais : la réutiliser
   évite une seconde définition de « qui est le réseau ».

Fail-closed : une erreur de lecture du registre vaut « non inscrit ».

## Endpoints API

| Méthode | Path | Auth | Description |
|---------|------|------|-------------|
| POST | `/admin/acceptors` | admin | Inscrit/retire des accepteurs (forge un bloc) |
| GET | `/v1/acceptors` | **public** | Liste + `restricted_mode` courant |
| POST | `/v1/asset/transfer-policy/prepare` | API key | Message canonique à signer |
| POST | `/v1/asset/transfer-policy` | API key | Grave `AcceptorsOnly` (irréversible) |
| POST | `/admin/governance/propose` | admin | `SetRestrictedMode` |

`GET /v1/acceptors` est **public** délibérément : la composition du réseau est ce
qui rend l'engagement « réseau limité » opposable. La cacher la viderait de sa
valeur probante.

### Surfaces fermées en mode restreint → `403` + code `3072`

`/v1/wallet/{create,canonical-address,send-simple,token/burn}`,
`/v1/market/settle`, `/v1/sponsor/deposit`, `/v1/sft/classes`,
`/v1/tokens/create`, `/v1/nft/burn-{simple,batch-simple}`, `/admin/bridge/transfer`.

**Voie de remplacement** : `POST /v1/tx/prepare` → signature locale →
`POST /wallet/tx/send`. Le SDK l'implémente déjà dans `client.send()`.

Les six surfaces **duales** (`/v1/royalty/update`,
`/v1/sponsor/{policy,allowlist,withdraw}`, `/v1/{sft,tokens}/mint`) restent
**ouvertes** : seule la branche « clé privée » y est refusée. Les fermer casserait
leur voie non-custodiale, qui est justement celle qu'on veut.

## Tests

| Test | Fichier | Ce qu'il prouve |
|---|---|---|
| `restricted_mode_is_constitution_and_asymmetric` | `governance_policy.rs` | Palier + goldens `0` / `3_888_000_000` |
| `lifting_the_restriction_cannot_hide_in_a_batch` | `governance_policy.rs` | Un `BatchUpdate` mixte ne récupère pas le passe-droit instantané |
| `legacy_config_without_the_field_deserializes_open` | `runtime.rs` | Justifie de **ne pas** bumper `CURRENT_VER` en phase 1 |
| `restricted_mode_closes_the_custodial_surface_and_keeps_the_rest` | [`tests/restricted_mode_surface.rs`](../../crates/pms-server/tests/restricted_mode_surface.rs) | Même routeur avant/après bascule ; la voie non-custodiale n'est **jamais** refusée |
| `test_restricted_mode_enforces_acceptor_only` | `tests/dag_sandbox.rs` | La règle tient via **`/submit/block`** — donc au consensus, pas dans un handler |
| `test_asset_transfer_policy_is_irreversible` | `tests/dag_sandbox.rs` | Contraint **mode global éteint** ; le PMS natif circule ; gravure définitive |

## Limites connues

> Les deux premières sont des **trous dans la promesse**, pas des imperfections
> de confort. Elles ont été trouvées par la revue de la phase 5 et sont écrites
> ici avant d'être corrigées, parce qu'un lecteur qui déploie doit les connaître.

### 🔴 Le registre d'accepteurs contourne l'asymétrie de coût

Toute la feature repose sur : fermer = instantané, **ouvrir = 45 jours de préavis
public**. Or `AcceptorUpdate` est coordinator-only et **hors gouvernance** : pas
de palier, pas de timelock, pas de plafond.

Un opérateur qui veut annuler l'effet de la boucle fermée n'a donc **pas besoin
d'attendre 45 jours** — il inscrit tous les porteurs comme accepteurs en un seul
bloc, instantanément, et `restricted_mode` continue d'afficher `true` dans
`/v1/config`. **L'engagement s'affiche comme tenu pendant que sa substance a
disparu.**

C'est le seul point où l'écart entre ce que le protocole *affiche* et ce qu'il
*garantit* est structurel. Atténuation réelle mais partielle : tout est on-DAG,
donc `GET /v1/acceptors` expose le `count` et un auditeur peut suivre la dérive
dans le temps. Ce n'est pas une garantie protocolaire, c'est une traçabilité.

Correctif à la bonne altitude (non fait) : router `AcceptorUpdate` par la
gouvernance **quand `restricted_mode == true`**, avec `add` classé `Loosen` et
`remove` classé `Tighten`. Un palier `Policy` (15 j) plutôt que `Constitution` —
la question n'est plus « lève-t-on l'engagement » mais « élargit-on la boucle ».
Un plafond `max_acceptors` serait le mauvais correctif : le nombre n'est pas la
propriété qui compte (100 commerçants ≠ 100 porteurs déguisés en commerçants).

### 🔴 Les transferts NFT échappent à la règle

`enforce_transfer_policy` vit dans `validate_plain_txutxo`, qui couvre les
payloads à **UTXO** (`TxUtxo`, `MarketSettle`, `SponsorDeposit`). Les NFT ont un
registre d'ownership distinct : `PlainPayload::Nft(NftAction::Transfer)` →
`validate_nft_action` → `set_owner`. Ce chemin **ne passe jamais** par la règle.

Donc, en mode restreint : **une cession de NFT vers un non-accepteur passe.**
C'est littéralement le pair-à-pair que la feature existe pour fermer. L'affirmation
« un utilisateur ne peut pas payer un autre utilisateur » est vraie pour les
fongibles et les SFT, **fausse pour les NFT**.

Correctif (non fait) : un second point d'application dans la branche NFT — la
règle vivra alors à deux endroits, **un par registre d'ownership**, et la doc
devra le dire, sinon le prochain lecteur croira à une source unique qui n'en est
pas une. Déplacer la règle sur le `UtxoDelta` pour tout unifier ne marche pas :
`Mint`, `Reward`, `BridgeMint`, `Seize` créent des sorties légitimement destinées
à des non-accepteurs, il faudrait une liste d'exemptions par payload — le même
problème déplacé.

### Autres limites

- **45 jours ≠ immuabilité.** Le mode réseau reste levable. Seule la gravure par
  actif est définitive — et elle ne couvre que les actifs custom : le **PMS natif**
  n'a pas de `TokenMetadata`, donc aucune politique par actif ne s'y applique. Il
  n'est contraint que par le mode global.
- **Le registre d'accepteurs n'a pas de plafond gouverné.** Rien n'empêche
  techniquement d'inscrire des milliers d'accepteurs — ce qui ferait perdre la
  qualification « réseau limité » sans qu'aucun contrôle ne s'y oppose. Le
  garde-fou est contractuel et auditable (tout est on-DAG), pas protocolaire.
- **Upgrade coordonné obligatoire.** Un nœud `3.23.x` n'applique pas la politique
  par actif ; un `3.22.x` n'applique pas non plus la règle des accepteurs. Ils
  accepteraient des blocs qu'un `3.24.x` rejette → **divergence de consensus**.
  Mettre à niveau TOUS les nœuds avant d'activer le mode ou de graver un actif.
- **Un actif gravé alors que le registre est vide** ne peut plus être transféré
  qu'en rendu de monnaie. C'est la lecture correcte (un réseau fermé sans
  accepteur est un réseau où l'on ne peut payer personne), pas un bug — mais
  l'ordre d'opérations compte : inscrire les accepteurs **avant** de graver.

## Interactions

- [[gouvernance-timelock]] — le cycle `propose/enact`, les paliers, l'asymétrie
  *tighten-now / loosen-later* que ce mode réutilise.
- [[trust-model]] — les trois familles de la surface custodiale, et ce que le mode
  restreint change pour chacune.
- [[validation-consensus]] — le chokepoint `validate_plain_txutxo`, partagé HTTP
  et P2P.
- [[fee-distribution]] — `allowed_fee_addresses`, réutilisée comme définition de
  « qui est le réseau ».
- [[marketplace-royalty]] — le modèle « politique immuable ré-dérivée du registre
  par le validateur » dont la `TransferPolicy` s'inspire.
- [[multi-ledger]] — le bridge, fermé en mode restreint.
