---
tags: [api]
created: 2026-12-19
updated: 2026-12-19
version: v0.36.0
---

# Game API — règlement des gains de jeu

Routes d'un service de jeu qui fait créer les gains de ses joueurs par lots
signés, sous le budget gouverné de l'actif. Fonctionnement et règles :
[[game-settlement]].

- Sous `closed_loop`, ces routes demandent une clé API ; scoper la clé du
  service à `["/v1/game"]`.
- Pour un ledger custom, préfixer par `/l/{ledger_id}` (ex.
  `/l/eden/v1/game/settle`). L'interrupteur `game_settlement` lu est celui de
  ce ledger.

## POST `/v1/game/settle/prepare`

Renvoie le message à signer ; ne forge rien.

```json
{ "asset_id": "edenite", "batch_id": "2026-12-19-0001",
  "payouts": [{ "address": "8e1…", "amount": "10" }, { "address": "8e1…", "amount": "20.5" }] }
```

Réponse `200` :

```json
{ "ledger_id": "eden", "asset_id": "edenite", "batch_id": "2026-12-19-0001",
  "day": 20806, "message_hex": "8f78cc41…" }
```

Refus : `3074` (403, interrupteur éteint), `3070` (409, pas encore de jour du
DAG sur ce ledger), `2010` / `2030` (400, paiements illisibles).

Le service signe `message_hex` (ECDSA secp256k1, DER, base64) avec sa clé de
service. Reprendre `day` tel quel dans `settle` : un lot ne vaut que pour son
jour du DAG.

## POST `/v1/game/settle`

```json
{ "asset_id": "edenite", "batch_id": "2026-12-19-0001", "day": 20806,
  "payouts": [{ "address": "8e1…", "amount": "10" }, { "address": "8e1…", "amount": "20.5" }],
  "service_pubkey_hex": "04…", "service_signature_b64": "MEUCIQ…" }
```

Réponse `201` :

```json
{ "status": "settled", "ledger_id": "eden", "asset_id": "edenite",
  "batch_id": "2026-12-19-0001", "block_id": "ebe96ce2…" }
```

| Code | Statut | Quand |
|---|---|---|
| `3074` | 403 | interrupteur `game_settlement` éteint sur ce ledger |
| `5031` | 503 | kill-switch d'émission (`mint_enabled = false`) : création suspendue |
| `2010` / `2030` | 400 | adresse illisible / liste de paiements vide ou montant non positif |
| `1050` | 403 | clé de service non enregistrée pour l'actif |
| `4001` | 401 | signature du service invalide |
| `3050` | 409 | lot déjà réglé (rejouer un lot est sans effet) |
| `3077` | 422 | lot refusé pour une autre raison (plafond par paiement, taille du lot, mauvais jour, paiement verrouillé ou d'un autre actif, adresse gelée) |
| `5041` | 429 | budget du jour épuisé — réessayer au jour suivant |
| `5042` | 429 | un joueur du lot dépasserait son plafond du jour |

Un `5041` / `5042` refuse le lot entier : rien n'est créé. Le service doit
retirer ou reporter les paiements concernés et signer un nouveau lot (nouveau
`batch_id`).

## GET `/v1/game/budget?asset_id=edenite`

```json
{ "ledger_id": "eden", "asset_id": "edenite", "enabled": true, "day": 20806,
  "daily_budget": "100", "emitted": "30.5", "remaining": "69.5",
  "max_per_output": "30", "max_outputs_per_batch": 5,
  "max_per_wallet_per_day": "40", "service_keys": ["04…"] }
```

`emitted` est le total que le consensus compare au budget. Un lot en cours de
validation peut encore le changer : c'est une aide pour composer un lot, le
consensus décide. `404` si l'actif n'a pas de politique de jeu.
