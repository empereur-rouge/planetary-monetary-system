---
tags: [feature, security, consensus, governance]
created: 2026-12-20
updated: 2026-12-20
version: v0.37.0
---

# Autorité froide (approbations M-of-N)

## Résumé

La clé Coordinator (« clé chaude ») signe tous les blocs, mais une fois un
**ensemble d'approbateurs** `{m, clés}` installé sur un ledger, elle ne peut
plus seule desserrer la gouvernance, saisir, inverser, transférer un ledger,
tourner sa propre clé, ajouter des accepteurs ni livrer un mint de bridge. Ces
actes portent les signatures de `m` approbateurs, détenues hors du VPS
(YubiHSM ou enveloppe hors ligne), et **le consensus les vérifie** : un bloc
privilégié non approuvé est rejeté par le primaire, par chaque suiveur et au
rejeu. Une clé chaude volée peut donc gêner (resserrer, geler) mais pas
prendre. Si elle est perdue, l'autorité froide la remplace sans elle
(rotation de récupération). Conception complète : `docs/KEY_CUSTODY.md` §4–§6.

## Configuration

- Pas de section TOML : l'ensemble est un paramètre gouverné
  (`RuntimeConfig.authority`) posé par `ConfigUpdate::SetAuthority`, palier
  Constitution. L'installer resserre (instantané) et exige un quorum du
  **nouvel** ensemble. Le changer ou le retirer desserre : 45 jours, quorum
  courant + nouveau.
- Tant qu'aucun ensemble n'est installé, rien ne change (ledgers de dev/test).
- L'enact d'un desserrage exige que l'ensemble **en vigueur** ait approuvé la
  proposition à l'annonce (`GovernanceProposalRecord.approved_under`). Une
  proposition annoncée avant l'installation, ou sous un autre ensemble, ne
  desserre plus rien : il faut l'annuler ou la re-proposer avec ses
  approbations. L'auto-enact ne la retente pas.
- Un `LedgerOwnershipTransfer` n'est valide que sur `main`, sous l'ensemble de
  `main`, au consensus comme à la soumission.
- Procédure : runbook [[runbooks/key-custody]] §6.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|-------|---------|------|
| `pms-config` | `src/authority.rs` | `AuthoritySet` (validation, direction tighten/loosen) |
| `pms-config` | `src/runtime.rs` | `RuntimeConfig.authority`, `ConfigUpdate::SetAuthority` |
| `pms-types-payload` | `src/authority.rs` | `AuthorityAuthorization`, `approval_message`, `AuthorityRequest` (document de la cérémonie), `ApprovedAct` |
| `pms-types-payload` | `src/payload.rs` | champ `authorization` des 7 payloads privilégiés, `approval_subject` |
| `pms-core` | `src/validations/cold_authority.rs` | règles pures : ensembles requis, vérification, rotation de récupération |
| `pms-core` | `src/net_adapter/persist.rs` | vérification avant application, consommation du `request_id` au commit-point |
| `pms-storage` | `src/authority_request_store.rs` | registre permanent des `request_id` (clé `r ‖ id`, CF `transfer_limits`) |
| `pms-server` | `src/api_fn/authority.rs` | demandes (cache RAM), `GET`/`submit`, hook de refus |
| `pms-server` | `src/api_fn/tx_helpers/block_ops.rs` | `rejected_reply` (compliance) : refus → 3078/3079 ou 422 |
| `pms-server` | `src/api_fn/bridge.rs` | mint refusé → demande (`mint_pending_reply`), mint approuvé (`submit_approved_mint`) |
| `pms-server` | `src/api_fn/ledger.rs` | `apply_ownership_transfer` (route et soumission approuvée) |
| `pms-bridge` | `src/engine.rs` | `retry_mint(…, authorization)`, `RefusedMint` (mint refusé porté par `MintPending`), `pending_mint` |
| `tools-cli` | `src/authority.rs` | `authority-approve` (clé ou PKCS#11) |
| `tools-cli` | `src/main.rs` | `rotate-coordinator-key --request-out / --approvals / --recovery` |

## Fonctions Clés

| Fonction | Fichier | Description |
|----------|---------|-------------|
| `required_sets` | `pms-core/src/validations/cold_authority.rs` | Ensembles dont le quorum est exigé pour un payload |
| `verify` | idem | Approbations valides, une par clé, seuils atteints, pas d'antidatage |
| `is_recovery_rotation` | idem | Rotation signée par sa nouvelle clé |
| `approving_set` | idem | L'ensemble courant si la mise à jour desserre : quorum exigé à l'annonce, `approved_under`, enact |
| `enact_authorized` | idem | L'enact d'un desserrage exige l'approbation de l'ensemble en vigueur |
| `auto_enactable` | `pms-server/src/api/tasks.rs` | L'auto-enact ne retente pas un desserrage que l'ensemble en vigueur n'a pas approuvé |
| `AuthorityRequest::message` / `act` | `pms-types-payload/src/authority.rs` | Message recalculé depuis le sujet ; acte reconstruit et vérifié en aller-retour |
| `block_refusal_error` / `refusal_error` | `pms-server/src/api_fn/authority.rs` | Refus du consensus sur un chemin admin : « approval required » → demande ouverte et `3078` (avec `request_id`), autre refus de l'autorité froide → `3079`, sinon `None` |
| `admin_submit_authority_request` | idem | Document complété → acte forgé avec ses approbations |
| `propose_at` | `pms-server/src/api_fn/governance.rs` | Forge une proposition annoncée à un instant donné (propose, et soumission approuvée) |
| `run_authority_approve` | `tools-cli/src/authority.rs` | Affiche l'acte, signe, vérifie, ajoute au fichier |

## Endpoints API

| Méthode | Path | Description |
|---------|------|-------------|
| `GET` | `/admin/authority/requests` | Demandes ouvertes (7 jours, 256 au plus) — recovery |
| `GET` | `/admin/authority/requests/{id}` | Le document à approuver, avec son message — recovery |
| `POST` | `/admin/authority/submit` | Le document complété → l'acte (`200`, ou `201` pour un mint de bridge) ; `3079` si le consensus refuse — writable |

Les routes privilégiées existantes (`/admin/governance/propose`,
`/admin/compliance/{seize,reverse}`, `/admin/ledgers/{id}/transfer-ownership`,
`/admin/acceptors`, `/admin/bridge/{transfer,retry}`) répondent
`409 {"code": 3078, "request_id": …}` tant que l'acte n'est pas approuvé.

## Interactions

[[gouvernance-timelock]] (le desserrage approuvé garde son timelock),
[[compliance]] (saisie, inversion), [[bridge]] (mint), [[multi-ledger]]
(un ensemble par ledger), [[validation-consensus]] (portail single-writer et
rotation de récupération), [[wallet-encryption]] (clé scellée, PKCS#11).
