# B5 — Snapshot vérifiable et preuve de passif

Note de conception de la phase B5 du plan `closed_loop` (cible 0.39.0).

## 1. Ce qui manquait

Le bloc `ReserveSnapshot` (protocole 2.6) ancre un `state_root` : un SHA-256
**à plat** de tout le CF `utxo`. Il prouve que deux copies de l'état sont
identiques, mais pas le solde d'un utilisateur :

- pour vérifier son solde, il faut l'état complet ;
- sous `closed_loop`, les lectures publiques sont fermées (A5) : un tiers ne
  peut plus recalculer quoi que ce soit lui-même.

Il manquait :

- un format versionné ;
- un arbre de Merkle à somme ;
- une preuve d'inclusion par utilisateur ;
- un vérificateur qui tourne sans le moteur.

## 2. Ce que la preuve établit

Pour un snapshot donné, un détenteur peut vérifier, avec sa preuve, la clé
publique du Coordinator et l'engagement publié (`GET /v1/liabilities/latest`) :

1. **Son solde est compté.** La feuille `(actif, identité, montant)` est dans
   l'arbre dont la racine est publiée.
2. **Le total publié contient son solde.** Chaque nœud interne porte la somme
   de ses deux enfants, et chaque somme est ≥ 0. Une feuille négative qui
   « effacerait » une dette est donc impossible.
3. **L'opérateur s'est engagé sur cette racine.** Le Coordinator signe
   l'engagement, et le DAG ancre le bloc qui le porte.
4. **C'est la racine publiée.** La signature ne couvre pas le `block_id` : il
   dérive du payload qui porte l'engagement. Sans comparaison avec
   l'engagement publié, un engagement signé mais **jamais ancré** se
   vérifierait aussi. Ce serait le cas d'un arbre qui sous-estime le passif,
   puisque le consensus ne l'a jamais confronté à la supply. Le vérificateur
   exige donc, avec `--latest`, que la preuve porte exactement le bloc et
   l'engagement publiés. Sans `--latest`, il affiche le bloc comme
   « revendiqué » (revue de sécurité B5).

Au consensus, le total de chaque arbre est égal à la supply du même actif
dans le même bloc. Les deux viennent de la même passe sur le même instantané
RocksDB.

**Ce que la preuve n'établit pas :**

- **Les réserves.** Sous `closed_loop`, il n'existe pas d'argent réel en face
  (`docs/CLOSED_LOOP.md`). Le passif est la supply.
- **L'absence d'équivocation.** Seul le DAG garantit une racine par bloc ;
  le vérificateur hors ligne ne lit pas le DAG.
  - L'opérateur pourrait signer plusieurs engagements, ou servir des réponses
    différentes selon le client.
  - La parade : la racine la plus récente est publique (`GET
    /v1/liabilities/latest`, ouverte même sous `closed_loop`). Chacun compare
    le `block_id` et la racine qu'il voit avec ceux des autres, puis vérifie
    sa preuve contre cette réponse (`--latest`).

## 3. Feuilles

Une feuille agrège, pour un actif, tous les UTXOs dont l'adresse a la même
`address_identity` (pms-types-transaction).

- Les deux formes d'une même clé (pubkey hex et bech32m) font **une seule**
  feuille. C'est la règle du gel (B7c).
- Les UTXOs time-lockés comptent : ils sont dus.
- Une feuille de solde nul n'est pas émise.
- Les adresses non-clé (multisig, formes inconnues) gardent leur identité
  préfixée `nonkey:`. Elles sont comptées, mais seul l'opérateur peut lire
  leur preuve (règle A5 des lectures de propriétaire).
- Les wallets de l'opérateur (Coordinator, trésorerie, pool de frais) sont
  des feuilles comme les autres. Le passif publié est donc la supply entière,
  pas seulement la part des clients. C'est un choix conservateur : rien n'est
  retranché.

**Nonce.** Chaque feuille porte un nonce de 32 octets :

```
nonce = SHA-256("pms-liabilities-nonce-v1" ‖ sel ‖ actif ‖ identité)
```

- Le sel fait 32 octets aléatoires par snapshot. Seul l'opérateur le
  connaît : il est dans le fichier du snapshot, pas dans le bloc.
- Sans le nonce, le hash d'une feuille voisine ne révèle ni l'identité ni le
  montant de son propriétaire. Chacun ne reçoit que son propre nonce.

## 4. Arbre

Il y a un arbre par actif. Les feuilles sont triées par hash de feuille ;
l'ordre est donc pseudo-aléatoire, mais déterministe pour un sel donné.

```
feuille = SHA-256("pms-liabilities-leaf-v1" ‖ lp(actif) ‖ lp(identité) ‖ nonce ‖ lp(montant))
nœud    = SHA-256("pms-liabilities-node-v1" ‖ h_g ‖ lp(somme_g) ‖ h_d ‖ lp(somme_d))
```

- `lp(x)` : longueur sur 4 octets big-endian, suivie des octets de `x`.
- `actif` : `""` pour le natif du ledger, sinon l'`asset_id`.
- `montant` et `somme` : `Decimal` normalisé, en texte (`"1.5"`, jamais
  `"1.50"`).
- Les tags des feuilles et des nœuds sont distincts : une feuille ne peut pas
  passer pour un nœud.
- À un niveau impair, le dernier nœud monte tel quel, sans hash.
- La racine est le couple `(hash, somme)` du sommet. Sa somme est le total
  de l'actif.

**Preuve d'inclusion** : la feuille, puis, du bas vers le haut, chaque frère
`(côté, hash, somme)`. Un niveau où le nœud est monté seul n'ajoute pas
d'étape. Le vérificateur refuse :

- une somme négative, ou un montant qui n'est pas un décimal canonique ;
- une addition qui déborde ;
- un chemin plus long que 64 étapes ;
- une racine ou un total qui ne correspondent pas à l'engagement.

## 5. Engagement

L'engagement est porté par le bloc, en champ **optionnel** du
`ReserveSnapshot` : les anciens blocs gardent leur id.

```
LiabilityCommitment {
  version: 1,
  network_id, ledger_id, computed_at_ms,
  assets: [ { asset_id, root, total, leaf_count } ],   // triés, uniques
  signer_pk, signature                                  // Coordinator
}
```

**Message signé** : texte ligne par ligne, chaque chaîne libre en hex, pour
qu'aucun caractère ne puisse simuler un séparateur.

```
pms-liabilities-commitment-v1
network=<hex>
ledger=<hex>
computed_at_ms=<n>
assets=<n>
asset=<hex ou ->;root=<hex>;total=<décimal>;leaves=<n>
```

La signature est faite par la même clé, et le même signataire (logiciel ou
PKCS#11, B4), que le bloc. Elle permet de vérifier la racine sans le
moteur : la clé publique du Coordinator suffit.

**Règles de consensus** (DAG 3.37.0), quand `liabilities` est présent :

- `version == 1`, et `network_id` égal au réseau du bloc ;
- racines en 64 hex, totaux en décimaux canoniques ≥ 0, `leaf_count ≥ 1` ;
- actifs triés et uniques ;
- l'ensemble des actifs et leurs totaux sont exactement ceux de
  `total_supply`, hors actifs à supply nulle ;
- `signer_pk` est le signataire du bloc, et la signature est valide.

## 6. Fichier du snapshot (opérateur)

Format JSON Lines versionné, écrit dans
`<parent du dossier rocks>/liabilities/<prefix>/<block_id>.jsonl`, sur le
même volume que les données (comme `backups/`) :

- **ligne 1, l'en-tête** : `{"format":"pms-liabilities","version":1,"block_id",
  "salt", "commitment"}` ;
- **une ligne par feuille** : `{"asset_id","identity","amount"}`. Les nonces
  se recalculent depuis le sel.

Le fichier contient toutes les identités et tous les soldes. Il est aussi
privé que la base elle-même, et c'est l'artefact à remettre à un auditeur.

L'engine garde les `[reserves] liabilities_retain` derniers fichiers (3 par
défaut). Seul le dernier sert les preuves.

**Ordre d'écriture**

1. Calcul.
2. Écriture dans un fichier temporaire.
3. Ancrage du bloc.
4. Renommage du fichier en `<block_id>.jsonl`.
5. Pointeur de commodité.

Si l'écriture échoue, rien n'est ancré : on ne publie pas une racine dont on
ne peut pas servir les preuves. Si l'ancrage échoue, le fichier temporaire
est supprimé.

**Un snapshot à la fois par ledger** (verrou `snapshot_lock`). La tâche
périodique saute son tour ; `POST /admin/reserves/snapshot` répond `409`.
Sans ce verrou, la publication d'un snapshot pouvait effacer le fichier en
cours d'un autre, ensuite ancré sans fichier (revue de sécurité B5).

**Le pointeur n'avance qu'avec un fichier publié.** Si le renommage échoue
après l'ancrage, le pointeur reste sur le snapshot précédent, qui sert
toujours ses preuves. Le fichier temporaire reste sur le disque.

**Les fichiers temporaires orphelins** (arrêt entre l'écriture et la
publication) sont traités au snapshot suivant, sous le verrou :

- leur bloc est ancré : renommés en `<block_id>.jsonl`, les données de la
  racine ancrée sont gardées pour l'audit ;
- leur bloc n'existe pas : supprimés.

## 7. API

| Méthode | Chemin | Classe `closed_loop` | Rôle |
|---|---|---|---|
| `GET` | `/v1/liabilities/latest` | **toujours publique** | Dernier engagement et son `block_id` |
| `GET` | `/v1/wallet/{address}/liabilities/proof` | propriétaire (A5) | Preuves de `{address}` dans le dernier snapshot, un par actif |

- **Sans snapshot** : `GET /v1/liabilities/latest` répond `404 3040` (code « non trouvé » existant).
- **Sans engagement** : un snapshot ancré avant 0.39.0 n'en porte pas ; la
  réponse est aussi `404 3040`.
- **Fichier du snapshot introuvable ou illisible** : `9xxx`.
- **Exception A5 assumée** : sous `closed_loop`, `/v1/supply` demande une clé
  API, mais `GET /v1/liabilities/latest` publie à tous, pour chaque actif :
  - le total ;
  - le nombre de feuilles, c'est-à-dire le nombre de détenteurs à solde non
    nul ;
  - l'horodatage.

  C'est la « racine et le total publiés » du plan. Et la signature, qui
  couvre ces champs, doit pouvoir être vérifiée par tous.
- **Adresse absente du snapshot** : `200` avec `proofs: []` (solde nul à
  l'instant du snapshot).

**Cache.** Le dernier arbre est gardé en RAM par ledger, construit à la
première demande depuis le fichier. Une preuve se sert donc en `O(log n)`
sans relire la base. Coût mémoire : environ 48 octets par feuille et par
niveau, mesuré en B6.

## 8. Vérificateur indépendant

La crate `pms-liabilities` porte le format, l'arbre et la vérification.

- **Dépendances** : `sha2`, `k256`, `hex`, `base64`, `rust_decimal`, `serde`
  et `pms-types-transaction`, pour dériver l'identité d'une adresse. Ni
  `pms-storage` ni `pms-core`.
- Le moteur construit l'arbre avec le **même** code que le vérificateur
  utilise.

Binaire `pms-liabilities-verify` :

- `proof <proof.json> --coordinator <pk> [--latest <latest.json>]
  [--address <a>] [--network <id>]` :
  - vérifie la signature de l'engagement, le chemin, la racine, le total et
    l'identité de l'adresse ;
  - avec `--latest` (la réponse de `GET /v1/liabilities/latest`), exige que
    la preuve porte cet engagement exact ;
- `snapshot <fichier.jsonl> --coordinator <pk>` : recharge un snapshot
  complet sans le moteur, recalcule chaque racine et chaque total, et les
  compare à l'engagement signé de l'en-tête.

## 9. Limites assumées

- **Les sommes des frères sont visibles.** Au premier niveau, la preuve
  révèle le solde d'**un** autre détenteur, sans son identité. Le découpage
  des feuilles ou le bourrage pour masquer ces montants est hors périmètre.
- **Le lien avec les UTXOs n'est vérifiable que par l'opérateur et un
  auditeur.** Le fichier de feuilles se recoupe avec le `state_root` en
  recalculant depuis la base, avec des clés.
- **Seul le dernier snapshot sert des preuves.** Les fichiers retenus restent
  disponibles pour l'audit.
