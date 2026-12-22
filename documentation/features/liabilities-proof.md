---
tags: [feature, security, api]
created: 2026-12-22
updated: 2026-12-22
version: v0.39.0
---

# Preuve de passif (snapshot vérifiable)

## Résumé

Chaque bloc `ReserveSnapshot` porte l'**engagement signé** d'un arbre de
Merkle à somme par actif. La racine engage tous les soldes, et son total
engage la supply de l'actif.

Chaque solde est découpé en 2 à 4 parts de montants aléatoires, une feuille
par part : aucune preuve ne montre le solde d'un autre utilisateur. Le
public ne voit que l'**empreinte** de l'engagement, jamais un wallet, un
solde, un total ou un nombre de détenteurs.

N'importe quel détenteur vérifie, avec sa preuve, la clé publique du
Coordinator et l'empreinte publiée :

- que son solde est compté ;
- que le total publié le contient ;
- que l'opérateur a signé cette racine.

Pourquoi : sous `closed_loop`, les lectures publiques sont fermées (A5). Le
`state_root` existant est un hash à plat : il ne prouve rien à un utilisateur
seul. Cette preuve est ce qui reste vérifiable par chacun.

Spécification complète : `docs/LIABILITIES_B5.md`. Page publique :
`docs/CLOSED_LOOP.md` (« Checking that your balance is counted »).

## Configuration

| Clé | Défaut | Rôle |
|---|---|---|
| `[reserves] enabled` | `false` | Tâche périodique de snapshot (sans elle : `POST /admin/reserves/snapshot`) |
| `[reserves] interval_secs` | `3600` | Intervalle des snapshots |
| `[reserves] liabilities` | `true` | Engagement de passif dans chaque snapshot, plus le fichier qui sert les preuves |
| `[reserves] liabilities_retain` | `3` | Fichiers de snapshot gardés sur disque (minimum 1) |

**Fichiers.** `<parent du dossier rocks>/liabilities/<prefix>/<block_id>.jsonl`.

- En Docker : `/home/pms/data/liabilities/`, sur le volume de données.
- Le fichier contient toutes les identités et tous les soldes : il est aussi
  privé que la base. C'est l'artefact à remettre à un auditeur.

## Crates et Fichiers

| Crate | Fichier | Rôle |
|---|---|---|
| `pms-liabilities` | `src/tree.rs` | Arbre à somme, découpage en parts (`split_balance`), nonces, `LiabilityBuilder` (agrégation par identité) |
| `pms-liabilities` | `src/commitment.rs` | `LiabilityCommitment` : message signé, empreinte (`id`), forme, signature |
| `pms-liabilities` | `src/proof.rs` | `AssetProof`, `ProofBundle`, vérification complète |
| `pms-liabilities` | `src/snapshot.rs` | Fichier JSON Lines versionné, rechargement sans le moteur |
| `pms-liabilities` | `src/bin/pms-liabilities-verify.rs` | Vérificateur en ligne de commande |
| `pms-types-payload` | `src/payload.rs` | Champ optionnel `ReserveSnapshot.liabilities` |
| `pms-core` | `src/validations/authority.rs` | `validate_liability_commitment` : règle de consensus (DAG 3.37.0) |
| `pms-server` | `src/api_fn/reserves.rs` | Une seule passe sur les UTXOs : `state_root`, supply et arbres |
| `pms-server` | `src/api_fn/liabilities.rs` | Fichier (écriture avant ancrage, rétention), cache, endpoints |
| `scripts` | `liabilities-reference.py` | Implémentation de référence indépendante (valeurs « golden » des tests) |

## Fonctions Clés

| Fonction | Fichier | Description |
|---|---|---|
| `AssetTree::build` | `pms-liabilities/src/tree.rs` | Construit l'arbre d'un actif ; refuse les feuilles nulles, négatives ou en double |
| `share_scale` | `pms-liabilities/src/tree.rs` | Échelle des parts d'un arbre, bornée par son total : aucune somme ne s'arrondit |
| `split_balance` | `pms-liabilities/src/tree.rs` | Découpe un solde en 2 à 4 parts > 0 de somme exacte, dérivées du sel |
| `exact_add` | `pms-liabilities/src/encoding.rs` | Addition qui refuse l'arrondi silencieux de `rust_decimal` |
| `AssetTree::proof_for` | `pms-liabilities/src/tree.rs` | Preuves de toutes les parts d'une identité, en `O(log n)` chacune |
| `LiabilityCommitment::id` | `pms-liabilities/src/commitment.rs` | Empreinte publiée : SHA-256 du message signé |
| `LiabilityCommitment::verify` | `pms-liabilities/src/commitment.rs` | Forme, signataire, réseau et signature (high-S refusée) |
| `ProofBundle::verify` | `pms-liabilities/src/proof.rs` | Vérification complète d'un lot : toutes les parts, identité de l'adresse, empreinte publiée |
| `LiabilitySnapshot::read_jsonl` | `pms-liabilities/src/snapshot.rs` | Recharge un fichier et exige qu'il recalcule son engagement |
| `validate_liability_commitment` | `pms-core/src/validations/authority.rs` | Totaux égaux à `total_supply`, réseau, signataire du bloc, signature |
| `compute_reserves` | `pms-server/src/api_fn/reserves.rs` | Passe unique ; un montant illisible fait échouer le calcul |
| `perform_reserve_snapshot` | `pms-server/src/api_fn/reserves.rs` | Engagement signé, bloc forgé, fichier écrit, bloc persisté, fichier publié |
| `liabilities::publish` | `pms-server/src/api_fn/liabilities.rs` | Renommage atomique, rétention, mise en cache |

## Endpoints API

| Méthode | Path | Classe `closed_loop` | Description |
|---|---|---|---|
| GET | `/v1/liabilities/latest` | toujours publique | `block_id`, `computed_at_ms`, `version`, `commitment_id` — rien d'autre ; `404/3040` sans snapshot qui en porte un |
| GET | `/v1/wallet/{address}/liabilities/proof` | propriétaire (A5) | Engagement complet et preuves de toutes les parts de l'adresse ; `proofs: []` si le solde était nul |
| POST | `/admin/reserves/snapshot` | admin (`admin_writable`) | Snapshot immédiat ; la réponse porte `liabilities` |
| GET | `/v1/reserves/latest` | clé API | Pointeur du dernier snapshot, `liabilities` compris |

## Vérifier une preuve

```bash
pms-liabilities-verify proof proof.json --coordinator <pk> --latest latest.json --address <adresse> [--network <id>]
pms-liabilities-verify snapshot <block_id>.jsonl --coordinator <pk>   # auditeur
```

Codes de sortie : `0` vérifié, `1` refusé (la raison est affichée), `2`
usage.

## Points d'attention

- **Lier la preuve à la racine publiée.** Le `block_id` n'est pas signé.
  `--latest`, qui prend la réponse de `GET /v1/liabilities/latest`, exige
  l'engagement exact ; sans lui, le bloc est seulement « revendiqué ».
- **Un snapshot à la fois par ledger.**
  - `POST /admin/reserves/snapshot` concurrent : `409`.
  - Le pointeur n'avance qu'avec un fichier publié.
  - Les `.tmp` orphelins sont récupérés si leur bloc est ancré, supprimés
    sinon.
- **Rien du ledger n'est public.** `/v1/liabilities/latest` ne publie que
  l'empreinte de l'engagement. `/v1/reserves/latest` (clé API) n'en porte
  que l'empreinte aussi. Totaux, nombre de feuilles et actifs ne sont servis
  qu'au propriétaire d'une preuve.
- **Sommes exactes.** `rust_decimal` arrondit au lieu d'échouer au-delà de
  96 bits. L'échelle des parts est donc bornée par le total de l'arbre, et
  toute somme passe par `exact_add`.

- **Une preuve par identité, pas par forme d'adresse.** Les formes bech32m
  et pubkey hex d'une même clé font une seule feuille (règle du gel). Le
  solde HTTP (`/v1/balance`, `get_balance`) se lit, lui, par forme : la
  somme des deux formes est égale au montant prouvé (vérifié par
  `test_liabilities_proof_end_to_end`).
- **Le passif publié est la supply entière.** Les wallets de l'opérateur
  sont des feuilles comme les autres.
- **Les sommes des frères sont visibles**, mais ce sont des sommes de parts
  aléatoires, jamais un solde. Vérifié : sur 200 détenteurs, aucune des 6 000
  sommes de frères n'est un solde réel.
- **Seul le dernier snapshot sert des preuves.** Après un redémarrage, la
  preuve se sert depuis le fichier, rechargé et revérifié.

## Tests

| Test | Ce qu'il prouve |
|---|---|
| `pms-liabilities/tests/liabilities_tree.rs` | Racines et découpages égaux à la référence Python, aucune preuve ne révèle un solde, falsifications refusées avec leur raison, parts complètes, empreinte, fichier, propriétés (proptest) |
| `pms-liabilities/tests/verify_cli.rs` | Le vrai binaire : codes de sortie et messages |
| `pms-core/tests/liabilities_consensus_test.rs` | Règle de consensus sur le vrai `persist_block` |
| `dag_sandbox::test_liabilities_proof_end_to_end` | Bout en bout sur le moteur complet |
| `closed_loop_profile::reads_and_peers_are_gated` | Racine publique ; preuve au propriétaire seul sous `closed_loop` |
| `scripts/prove-guards-red.sh` (`liab-*`) | 15 gardes, chacune vue rouge une fois retirée |

## Interactions

- [[launch-profile]] : classes de lecture sous `closed_loop`.
- [[trust-model]] : ce qu'un utilisateur peut vérifier seul.
- [[protocol-primitives]] : `ReserveSnapshot` (preuve de réserves 2.6).
- [[address-forms-canonical]] : identité d'une adresse.
- [[compliance]] : même identité que le gel.
- [[validation-consensus]] : règle d'autorité du payload.
