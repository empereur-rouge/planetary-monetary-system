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
publique du Coordinator et l'empreinte publiée (`GET /v1/liabilities/latest`) :

1. **Son solde est compté.** Chaque part `(actif, identité, rang, montant)` de
   son solde est dans l'arbre engagé, et ses parts somment exactement à son
   solde (§3).
2. **Le total publié contient son solde.** Chaque nœud interne porte la somme
   de ses deux enfants, et chaque somme est ≥ 0. Une feuille négative qui
   « effacerait » une dette est donc impossible.
3. **L'opérateur s'est engagé sur cette racine.** Le Coordinator signe
   l'engagement, et le DAG ancre le bloc qui le porte.
4. **C'est l'engagement publié.** La signature ne couvre pas le `block_id` :
   il dérive du payload qui porte l'engagement. Sans comparaison avec
   l'empreinte publiée, un engagement signé mais **jamais ancré** se
   vérifierait aussi. Ce serait le cas d'un arbre qui sous-estime le passif,
   puisque le consensus ne l'a jamais confronté à la supply.
   - Avec `--latest`, le vérificateur exige que la preuve porte exactement le
     bloc publié, et un engagement dont l'empreinte est `commitment_id`.
   - Sans `--latest`, il affiche le bloc comme « revendiqué » (revue de
     sécurité B5).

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
  - La parade : l'empreinte la plus récente est publique (`GET
    /v1/liabilities/latest`, ouverte même sous `closed_loop`). Chacun compare
    le `block_id` et l'empreinte qu'il voit avec ceux des autres, puis vérifie
    sa preuve contre cette réponse (`--latest`).

**Ce qui n'est jamais public** : aucun wallet, aucun solde, aucune adresse,
ni le total d'un actif, ni le nombre de détenteurs, ni la liste des actifs.
L'empreinte engage tout cela sans en révéler rien (§7).

## 3. Soldes et parts

Un **solde** agrège, pour un actif, tous les UTXOs dont l'adresse a la même
`address_identity` (pms-types-transaction).

- Les deux formes d'une même clé (pubkey hex et bech32m) font **un seul**
  solde. C'est la règle du gel (B7c).
- Les UTXOs time-lockés comptent : ils sont dus.
- Un solde nul n'est pas émis.
- Les adresses non-clé (multisig, formes inconnues) gardent leur identité
  préfixée `nonkey:`. Elles sont comptées, mais seul l'opérateur peut lire
  leur preuve (règle A5 des lectures de propriétaire).
- Les wallets de l'opérateur (Coordinator, trésorerie, pool de frais) sont
  des soldes comme les autres. Le passif engagé est donc la supply entière,
  pas seulement la part des clients. C'est un choix conservateur : rien n'est
  retranché.

**Chaque solde est découpé en parts**, une feuille par part.

- **Le problème.** Le frère d'une feuille, dans une preuve, révèle sa somme.
  Avec un solde par feuille, chaque preuve montrait à son détenteur le solde
  exact d'un autre utilisateur, sans son nom.
- **La parade connue** (« Broken proofs of solvency », Chalkias et al.) : des
  parts de montants aléatoires, placées à des positions pseudo-aléatoires.
  Aucun montant d'une preuve n'est alors le solde de quelqu'un. Et le nombre
  de feuilles ne donne plus le nombre de détenteurs.

Le découpage est déterministe pour un sel donné, et se recalcule depuis le
fichier du snapshot :

```
échelle S de l'arbre : max(échelle la plus fine des soldes, 8), réduite (jamais sous
           l'échelle la plus fine) tant que le total × 10^S dépasse 96 bits
unités U : le solde en entiers à l'échelle S
n        = min(2 + h[0] mod 3, U)     h = SHA-256("pms-liabilities-split-v1" ‖ sel ‖ lp(actif) ‖ lp(identité))
coupures : n − 1 valeurs distinctes de [1, U − 1] ; la j-ième candidate vaut
           u128(SHA-256("pms-liabilities-cut-v1" ‖ sel ‖ lp(actif) ‖ lp(identité) ‖ j)[..16]) mod (U − 1) + 1
parts    : les écarts entre 0, les coupures triées et U ; chacune > 0
```

Un solde d'une seule unité (0,00000001) n'a qu'une part.

**Toutes les sommes sont exactes.** `rust_decimal` n'échoue pas quand une
somme dépasse 96 bits de mantisse : il réduit l'échelle et **arrondit**.
Testé : 7 × 10²⁸ + 0,5 donne 7 × 10²⁸. Une somme d'arbre arrondie ne serait
plus égale à la supply, et le consensus refuserait tous les snapshots du
ledger (revue de sécurité B5). D'où trois règles :

- l'échelle des parts est bornée par le total de l'arbre ;
- toute addition de l'arbre, du vérificateur et de la supply passe par
  `exact_add`, qui refuse un arrondi ;
- le moteur vérifie, avant de forger le bloc, que chaque arbre totalise
  exactement la supply de son actif.

**Nonce.** Chaque part porte un nonce de 32 octets :

```
nonce = SHA-256("pms-liabilities-nonce-v1" ‖ sel ‖ lp(actif) ‖ lp(identité) ‖ part)
```

- Le sel fait 32 octets aléatoires par snapshot. Seul l'opérateur le
  connaît : il est dans le fichier du snapshot, pas dans le bloc.
- Sans le nonce, le hash d'une feuille voisine ne révèle ni l'identité ni le
  montant de son propriétaire. Chacun ne reçoit que les nonces de ses
  propres parts.

## 4. Arbre

Il y a un arbre par actif. Les feuilles sont triées par hash de feuille ;
l'ordre est donc pseudo-aléatoire, mais déterministe pour un sel donné.

```
feuille = SHA-256("pms-liabilities-leaf-v1" ‖ lp(actif) ‖ lp(identité) ‖ part ‖ parts ‖ nonce ‖ lp(montant))
nœud    = SHA-256("pms-liabilities-node-v1" ‖ h_g ‖ lp(somme_g) ‖ h_d ‖ lp(somme_d))
```

- `lp(x)` : longueur sur 4 octets big-endian, suivie des octets de `x`.
- `part`, `parts` : rang de la part et nombre de parts, sur 4 octets
  big-endian. Une feuille engage donc le nombre de parts du solde : une
  preuve à laquelle il manque une part est refusée.
- `actif` : `""` pour le natif du ledger, sinon l'`asset_id`.
- `montant` et `somme` : `Decimal` normalisé, en texte (`"1.5"`, jamais
  `"1.50"`).
- Les tags des feuilles et des nœuds sont distincts : une feuille ne peut pas
  passer pour un nœud.
- À un niveau impair, le dernier nœud monte tel quel, sans hash.
- La racine est le couple `(hash, somme)` du sommet. Sa somme est le total
  de l'actif.

**Preuve d'inclusion** : une par part. La feuille, puis, du bas vers le
haut, chaque frère `(côté, hash, somme)`. Un niveau où le nœud est monté
seul n'ajoute pas d'étape. Le vérificateur refuse :

- un lot où les parts d'un actif ne sont pas toutes là (`0..parts`), ou en
  double ;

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
  assets: [ { asset_id, root, total, leaf_count } ],   // triés, uniques ; leaf_count = nombre de parts
  signer_pk, signature                                  // Coordinator
}
```

**Message signé** : texte ligne par ligne, chaque chaîne libre en hex, pour
qu'aucun caractère ne puisse simuler un séparateur.

```
pms-liabilities-commitment-v1
network=<hex>
ledger=<hex>
signer=<pk hex minuscule>
computed_at_ms=<n>
assets=<n>
asset=<hex ou ->;root=<hex>;total=<décimal>;leaves=<n>
```

**Empreinte** (`commitment_id`) : SHA-256 hex de ce message. Elle engage
tous les champs signés, sans en révéler aucun. C'est ce qui est publié.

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
- **une ligne par solde** : `{"asset_id","identity","amount"}`. Les parts et
  les nonces se recalculent depuis le sel.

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
| `GET` | `/v1/liabilities/latest` | **toujours publique** | `{block_id, computed_at_ms, version, commitment_id}`, rien d'autre |
| `GET` | `/v1/wallet/{address}/liabilities/proof` | propriétaire (A5) | Engagement complet et preuves de toutes les parts de `{address}` dans le dernier snapshot |

- **Sans snapshot** : `GET /v1/liabilities/latest` répond `404 3040` (code « non trouvé » existant).
- **Sans engagement** : un snapshot ancré avant 0.39.0 n'en porte pas ; la
  réponse est aussi `404 3040`.
- **Fichier du snapshot introuvable ou illisible** : `9xxx`.
- **Aucune donnée du ledger n'est publique.** Totaux, nombre de feuilles et
  identifiants d'actifs ne sont servis qu'au propriétaire d'une preuve,
  dans l'engagement complet. Le public ne voit que l'empreinte. Celle-ci
  suffit à comparer les engagements entre détenteurs, sans rien en révéler.
- **`/v1/reserves/latest`** (clé API sous `closed_loop`) ne porte, lui aussi,
  que l'empreinte (`liabilities: {commitment_id}`). Avant la revue, cette
  route servait les racines et le nombre de feuilles.
  - La supply par actif y reste, comme sur `/v1/supply`, aux seuls
    détenteurs d'une clé API.
  - Le bloc brut `ReserveSnapshot` porte l'engagement complet. Seuls
    l'opérateur, les auditeurs `ledger_read` et les nœuds pairs autorisés
    le lisent.
- **Adresse absente du snapshot** : `200` avec `proofs: []` (solde nul à
  l'instant du snapshot).

**Cache.** Le dernier arbre est gardé en RAM par ledger, construit à la
première demande depuis le fichier. Une preuve se sert donc en `O(log n)`
sans relire la base. Coût mémoire : un nœud de 48 octets par feuille et par
niveau, plus 12 octets d'index par feuille, plus chaque identité une fois.
Mesuré en B6 (`docs/PERF_B6.md` §3.5).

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
  - additionne les parts de chaque actif, et exige qu'aucune ne manque ;
  - avec `--latest` (la réponse de `GET /v1/liabilities/latest`), exige le
    bloc publié et un engagement de l'empreinte publiée ;
- `snapshot <fichier.jsonl> --coordinator <pk>` : recharge un snapshot
  complet sans le moteur, recalcule chaque racine et chaque total, et les
  compare à l'engagement signé de l'en-tête.

## 9. Limites assumées

- **Les sommes des frères restent visibles**, mais ce sont des sommes de
  parts aléatoires, et non des soldes. Un détenteur apprend qu'une fraction
  inconnue d'un solde inconnu existe ; il n'apprend ni à qui, ni combien elle
  représente de ce solde.
  - Test : `no_proof_reveals_another_holders_balance`, 200 détenteurs.
  - Résultat : aucune des 6 000 sommes de frères n'est un solde réel.
- **Le nombre de détenteurs se devine grossièrement.** Le propriétaire d'une
  preuve voit le nombre de feuilles, soit 2 à 4 par détenteur. Le public ne
  le voit pas.
- **Le lien avec les UTXOs n'est vérifiable que par l'opérateur et un
  auditeur.** Le fichier de feuilles se recoupe avec le `state_root` en
  recalculant depuis la base, avec des clés.
- **Seul le dernier snapshot sert des preuves.** Les fichiers retenus restent
  disponibles pour l'audit.
