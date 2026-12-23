# Sécurité (B7) — note de conception

> Statut : périmètre validé par le propriétaire le 2026-12-20 : **tests + correction
> de tout ce qui reste ouvert**, tests de propriétés avec `proptest` (dépendance
> de dev). Branche `feature/security-audit-b7`, version cible **0.38.0**.
> Base : l'audit `documentation/security/security-audit-2026-06-15.md` et
> l'inventaire du 2026-12-20 (ci-dessous), fait sur `main` en 0.37.0.
> Avancement : B7a (note), B7b (codes stables, tests du chemin chiffré), B7c
> (gel par identité, gels et mode restreint fail-closed), B7d (plafonds de
> taille, `Decimal` vérifié, borne des montants demandés), B7e (bornes du
> listener P2P), B7f (propriétés de conservation, refus high-S épinglé) et
> B7g (revue de sécurité de la branche, un contournement du gel refermé, 0.38.0)
> faits.

## 1. Objectif

1. Chaque garde de sécurité du chemin chiffré (`POST /v1/wallet/tx/send`) a un
   test qui **échoue quand on retire la garde**, et qui affirme la **raison**
   du refus (code stable) et l'état inchangé.
2. Les failles encore ouvertes sont corrigées, chacune derrière un test rouge
   avant le correctif.
3. La conservation de la valeur est vérifiée par des **tests de propriétés** sur
   les deux chemins de persistance.
4. Ce qui reste ouvert à la fin est listé (§5).

## 2. Inventaire (2026-12-20, `main` 0.37.0)

### 2.1 Les quatre tests du chemin chiffré (`wallet_send_tx_e2e.rs`)

| Test | Faiblesse | Garde qu'il doit prouver |
|---|---|---|
| `duplicate_input_cannot_inflate_via_encrypted_path` | `fee: "0"` et sortie = entrée : le contrôle de frais le refuse déjà ; et la garde de claim du commit-point (`try_mark_spent`) aussi | `validations/transactions.rs` (dédoublonnage des inputs) |
| `frozen_sender_cannot_spend_via_encrypted_path` | n'affirme que le statut | `persist.rs` (gel de l'émetteur, `validate_plain_txutxo`) |
| `frozen_recipient_rejected_via_encrypted_path` | idem | `persist.rs` (gel du destinataire) |
| `timelocked_input_cannot_be_spent_early_via_encrypted_path` | `fee: "0"` : le contrôle de frais le refuse déjà | `check_input_time_locks` |

Communs : le helper `submit()` jette le corps de la réponse, et le handler ne
renvoie aucun code (`{"error": "transaction validation failed"}`), donc
« refusé par la garde » et « refusé pour une autre raison » sont
indiscernables. MultiSig/HashLock n'ont aucun test sur le chemin chiffré.

### 2.2 Failles

| Réf. | Faille | État au 2026-12-20 |
|---|---|---|
| F1 | Le gel compare l'**adresse brute** (`frozen_set.contains(address)`), alors que la propriété d'un UTXO se juge par **identité** (`address_identity` : pubkey hex et bech32m donnent le même hash20, depuis 0.32.0). Une adresse gelée reçoit et dépense sous son autre forme. | **ouverte** |
| F2 | Le chargement du cache des gels au démarrage échoue en silence (avertissement) : le nœud démarre avec un ensemble vide ou partiel. | **ouverte** |
| F3 | Mode restreint global lu `unwrap_or(false)` sur une config illisible (fail-open), alors que le commentaire en fait le filet de sécurité. | **ouverte** |
| F4 | `max_inputs` / `max_outputs` / `max_tx_bytes` ne sont appliqués que par le validateur hérité, retiré du chemin chaud. En production, seuls les 64 Kio du payload bornent une tx ; sur le chemin chiffré, la vérification ECDSA par input tourne avant tout plafond, sur un corps jusqu'à 1 Mio. | **ouverte** (audit E2) |
| F5 | Arithmétique `Decimal` non vérifiée dans `pms-contracts` (`*`, `+=`, `-`) sur un montant choisi par l'utilisateur : panique, rattrapée en `500`. | **ouverte** (audit E3) |
| F6 | `wallet_send_tx` (et `prepare_tx`) répondent en JSON ad hoc : pas de code, montants et raisons internes renvoyés tels quels (`double-spend: outpoint …`, `encrypt failed: …`). | **ouverte** (audit C2) |
| F7 | P2P : `GetBlocks` et `GetTips{limit}` servent sans plafond ; le listener TLS ignore `strict_whitelist` ; `max_connections` n'est pas appliqué (TCP : pas de permis pris ; TLS : permis rendu dès les tâches lancées). | **corrigée en B7e** |
| F8 | Signatures high-S : **refusées** par `k256` (`verify_prehashed` → `s.is_high()`), mais aucun test ne l'épingle. | **épinglée en B7f** |
| — | `BridgeLock` qui détruit le rendu de monnaie | corrigée (0.35.0 A8) |
| — | Conservation de `Seize` / `Reverse` | corrigée sous `closed_loop` (0.35.0 A8), inerte en `open` par choix (rejeu du testnet) |
| — | Propriétés | aucune dans le workspace |

## 3. Décisions

### F1 — gel par identité

Le registre en mémoire devient `identité → formes gelées` (`DashMap<String,
Vec<String>>`). La CF `compliance_frozen` reste indexée par la forme brute
gelée, donc pas de changement de schéma.

- `is_frozen(a)` regarde `address_identity(a)` ;
- geler une forme quand l'identité est déjà gelée est refusé (« already frozen ») ;
- dégeler n'importe quelle forme dégèle l'identité (toutes ses formes) ;
- `get_freeze_entry` résout la forme stockée via l'identité.

C'est une règle de consensus : un bloc historique qui aurait dépensé depuis
l'autre forme d'une identité gelée serait refusé au rejeu. `DAG_VERSION`
passe en MINOR (3.36.0). Upgrade coordonné, comme pour B4e.

### F2, F3 — échouer fermé

- Le chargement du cache des gels qui échoue **refuse le démarrage du ledger**.
- Le mode restreint global sur une config illisible est **activé** (refuse le
  transfert), comme l'autorité froide et la politique par actif.

### F4 — plafonds de taille au consensus et au handler

- `persist_block` applique `max_inputs`, `max_outputs` et `max_tx_bytes` à tout
  `TxUtxo` en clair, avec les valeurs de `ValidatePolicy` (même source que le
  validateur hérité).
- Le handler chiffré les applique **avant** l'appariement et la vérification
  des signatures, puis le moteur les revérifie.
- Code d'erreur : `2xxx` (validation de requête).

### F5 — `Decimal` vérifié

`checked_mul` / `checked_add` / `checked_sub` dans `pms-contracts`. Un
dépassement devient une erreur d'évaluation propre (`400`), pas une panique.

### F6 — `wallet_send_tx` et `prepare_tx` en `ApiError`

Chaque chemin d'erreur passe par un code stable :
- signature, appariement, ownership : `4xxx` ;
- gel, time-lock, double dépense, accepteur : `3xxx`, avec un message
  public vague ;
- frais insuffisants : code existant ;
- erreurs internes : `9xxx`, détail uniquement dans les logs.

Un test vérifie qu'aucun détail interne (montant, outpoint) n'apparaît dans le
message public.

### F7 — P2P

- `GetBlocks` sert au plus `MAX_BLOCKS_PER_REQUEST` ids (512, la même borne
  que la réception) ; `GetTips{limit}` est plafonné.
- Le listener TLS applique `strict_whitelist` comme le listener TCP.
- `max_connections` est un vrai sémaphore, dont le permis est tenu pendant toute
  la vie de la connexion (TCP et TLS).

**Fait en B7e.** `listener.rs` : une seule admission (`admit_inbound`) pour TCP
et TLS, avant tout octet lu et avant la poignée de main TLS — liste blanche,
puis créneau. La poignée de main TLS est bornée à 5 s. `peer.rs` : la tâche de
lecture tient le créneau ; à sa fin (EOF, erreur, délai, pair renvoyé) le pair
quitte `peers` (par son numéro de connexion, pas par l'adresse), l'écriture vide
sa file (2 s au plus) puis s'arrête, et le créneau est rendu. Trou trouvé en
route : la fin de lecture ne retirait pas le pair, si bien qu'un pair qui ne
fermait que son sens d'écriture gardait son créneau et son entrée pour toujours.
`GetBlocks` : ids dédoublonnés puis 512 au plus ; `GetTips` : 128 tips par
ledger au plus. Le format des messages ne change pas (`protocol_version`
inchangé). Tests : `pms-server/tests/p2p_limits.rs` (vrai `Server::run`, TCP et
TLS à certificat auto-signé), 7 gardes dans `scripts/prove-guards-red.sh`.

### F8 — épingler le refus high-S

Un test signe, retourne `s` en `n − s` et vérifie que les vérificateurs du
système refusent : transaction, signature détachée, bloc.

**Fait en B7f.** `pms_testkit::high_s_b64` / `high_s_hex` fabriquent la
jumelle `(r, n − s)` d'une signature de wallet ; chaque test vérifie d'abord que
c'est la même signature (la retourner à nouveau rend l'originale, acceptée).
Refusées : signature détachée, unlock d'une transaction (un input et quatre
inputs, branche `rayon`) à l'unité et au vrai `persist_block`, signature d'un
bloc au vrai `persist_block`, liste signée des trésoreries
(`pms-core/tests/high_s_signatures_test.rs`) ; et aux deux portes HTTP réelles,
`/wallet/tx/send` (`401/4001`) et `/submit/block` (`401`)
(`wallet_send_tx_e2e::high_s_signatures_are_refused_at_both_http_doors`). Le
refus vient de `k256` 0.13.4 (`verify_prehashed`) : aucune garde du code n'est
à neutraliser, ces tests épinglent la bibliothèque.

### Propriétés de conservation (§1.3) — fait en B7f

- **Chemin clair** (`pms-core/tests/conservation_props.rs`, 256 cas) : sur le
  vrai `persist_block`, des transactions générées sur PMS natif, `gold`,
  `silver` (1 à 6 inputs, 8 décimales, brûlé de 0 à 50 %, 1 à 3 sorties par
  actif), honnêtes ou altérées (sortie gonflée, réduite, retirée, changée
  d'actif dont `copper` jamais minté, input dupliqué). La règle écrite dans le
  test (aucune valeur créée : natif `Σout ≤ Σin`, token `Σout = Σin`, pas
  d'actif sans input, pas d'input dupliqué) décide du verdict ; l'état réel
  (supply par actif, soldes au 10⁻⁸ près, inputs dépensés ou intacts) doit
  suivre.
- **Chemin chiffré** (`wallet_send_tx_e2e::encrypted_path_conserves_value_per_asset`,
  32 cas) : sur le vrai `/wallet/tx/send`, natif + `gold`, honnête (accepté,
  état exact) ou altéré (gonflé, `copper`, input dupliqué, aucun frais : refusé
  `2050` / `3080` / `3083`, rien ne bouge).
- Graine : tirée et affichée à chaque passe (`PROPTEST_RNG_SEED` la rejoue) ;
  `prove-guards-red.sh` fixe la sienne.
- Gardes prouvées : conservation par actif, pas d'actif sans input
  (`transactions.rs`), inputs dépensés dans le delta chiffré
  (`build_encrypted_utxo_delta`), plancher de frais du handler chiffré.

## 4. Découpage

| Phase | Contenu | Versions |
|---|---|---|
| **B7a** | cette note | — |
| **B7b** | F6 (`wallet_send_tx` / `prepare_tx` en `ApiError`) ; helper de test qui rend le corps ; les 4 tests réparés (vrai frais, code, état inchangé) ; MultiSig / HashLock sur le chemin chiffré ; chaque test vu rouge garde retirée | API |
| **B7c** | F1, F2, F3, chacune avec son test rouge d'abord | DAG MINOR |
| **B7d** | F4, F5 | DAG MINOR (même bump), API |
| **B7e** | F7, sur le vrai `Server::run` | P2P (si le format change) |
| **B7f** | Propriétés `proptest` : conservation par actif sur le chemin clair et le chemin chiffré, sur des tx générées (montants, nombre d'inputs/outputs, frais, actifs) ; F8 | — |
| **B7g** | docs (fiches, error-codes, trust-model, MOC), CHANGELOG, `/simplify`, revue de sécurité, version 0.38.0 | logiciel |

Chaque phase est un commit qui compile et dont les tests passent.

## 5. Ouvert à la fin (mis à jour en B7g)

### Revue de sécurité de la branche (B7g)

La revue de B7a→B7f contre `main` a trouvé **un contournement du gel**, refermé
avant la version :

- **Préfixe `0x` répété.** La dépense (`unlock_matches_address`) retirait tous
  les `0x` d'une adresse pubkey-hex, mais l'identité (`address_identity`) un
  seul. Une sortie `0x0x<pk>` était donc dépensable par `pk` sans être son
  identité : une identité gelée s'y faisait payer, puis la dépensait.
  Reproduit au vrai `persist_block` (`Inserted`). Désormais les deux règles
  passent par une seule normalisation, `strip_hex_prefix` (un préfixe
  `0x`/`0X` au plus), et une sortie `0x0x<pk>` n'appartient à aucune clé.
  - Test : `freeze_identity_test::a_frozen_key_cannot_spend_through_a_repeated_0x_prefix`.
  - Garde prouvée : `spend-prefix-matches-identity`.
  - Règle de consensus de `DAG_VERSION` 3.36.0, qui n'était pas encore
    publiée.

Le reste a été vérifié sans faille : gel (toutes formes, gel et dégel, cache
au boot), portée de l'alias `/v1/wallet/tx/send`, messages publics des
nouveaux codes, ordre des plafonds de taille, admission P2P, arithmétique des
contrats, bornes de montants, mode restreint.

### Restes, hors périmètre de B7

**Fermés en 0.40.0** (DAG 3.38.0, API 70, `CHANGELOG` 0.40.0). Chaque garde a
son test, vu rouge sans elle par `scripts/prove-guards-red.sh` :

- **Borne des montants au consensus** (relevé en B7d). Tout montant écrit par
  un payload clair est borné par 10^18 (`validations::output_form::MAX_AMOUNT`,
  la même constante que `MAX_REQUEST_AMOUNT` des routes). C'est vrai des
  outputs créés (`PlainPayload::outputs`) et des autres montants
  (`PlainPayload::scalar_amounts` : frais, montant brûlé, bloqué ou retiré,
  prix, quantité). Les deux `match` sont exhaustifs. La transaction déchiffrée
  du chemin chiffré passe la même règle. Avec ≤ 64 outputs de ≤ 10^18, aucune
  somme d'une transaction ne déborde plus `Decimal`. Refus :
  `output form: amount:` → `2020`. Garde `amount-bound`.
- **Adresses de sortie dépensables** (revue B7g). Un output créé doit aller
  vers une forme qu'une clé dépense : bech32m ; pubkey secp256k1 hex de 33 ou
  65 octets, avec au plus un `0x`, dans toute casse ; `msig1…` **sous sa
  condition MultiSig** ; réserve `spool1…`. Le destinataire d'un `BridgeLock`
  suit la même règle. Refus : `output form: unspendable address:` → `2010`.
  Gardes `output-address-form` et `msig-needs-its-condition`. Les routes
  restent plus strictes : `api_fn::recipient` est la même règle plus deux
  restrictions, et un test épingle l'inclusion. Les producteurs du moteur
  suivent la règle :
  - le registre des nœuds ignore un wallet indépensable ;
  - la trésorerie des blocs `Reward` et de la distribution est filtrée ;
  - `validate_treasury_config` signale au boot une adresse de trésorerie
    qu'aucune clé ne dépense. Le paiement vers `0x0x<pk>` de la revue B7g est désormais
  refusé à la création ; la règle de dépense d'un préfixe unique reste prouvée
  par `ownership::tests::a_repeated_0x_prefix_belongs_to_no_key`.
- **MultiSig et HashLock liés au gel** (antérieur à B7). Une partie est gelée
  si son adresse l'est, ou si une clé de son ensemble MultiSig l'est
  (`net_adapter::freeze::frozen_party_of`). Une dépense est refusée si une clé
  qui la signe, principale ou cosignataire, est gelée (`frozen_signer_of`).
  Cela ferme deux voies :
  - la clé gelée qui connaît le secret d'un HashLock ;
  - le membre gelé d'un ensemble, y compris quand les autres membres signent
    seuls.

  Ces règles s'appliquent aux transferts (clairs et chiffrés), au mint
  custodial, au `BridgeLock`, au burn et au `GameSettle`. Le registre est lu
  fail-closed. Le `Mint` admin du Coordinator ne consulte toujours aucun gel,
  par conception (cf. mint custodial, « plus strict que le Mint admin »).
  Gardes `freeze-multisig-keys` et `freeze-signing-keys`.
- **Réception P2P bornée** (relevé en B7e). Un `Inv` ou un `Tips` reçu n'est
  lu que sur ses 4 096 premiers ids distincts (`limits::MAX_ANNOUNCED_IDS`).
  Nos nœuds annoncent ≤ 100 ids par `Inv`. Gardes `p2p-inv-cap` et
  `p2p-tips-cap`.
- **Délai d'écriture** (B7e). Chaque écriture et chaque flush vers un pair est
  borné par `[p2p] peer_write_timeout_ms` (défaut 30 s). Un pair qui ne lit
  plus perd sa connexion et son créneau. Garde `p2p-write-deadline`.
- **Connexions par IP** (B7e). `[p2p] max_connections_per_ip` (défaut 8,
  l'ancienne constante `MAX_CONN_PER_IP` jamais appliquée) est compté dans
  `admit_inbound` avec le créneau de `max_connections` et rendu avec lui
  (`listener::InboundSlot`). Garde `p2p-per-ip`.

**Encore ouverts :**

- `peers` est indexé par adresse : deux connexions sortantes vers la même
  adresse se partagent une entrée. Le retrait de fin, lui, est déjà fait par
  numéro de connexion.
- La connexion sortante réelle (`connect_to_peer`) ne consulte pas la liste
  blanche : elle compose vers les pairs configurés par l'opérateur.
- **Un input absent se distingue d'un input d'autrui** (revue B7g, sous le
  seuil) : `3080` (dépensé ou inconnu) contre `4001` (signature). Qui connaît
  un `txid:index` peut savoir s'il est encore dépensable. C'est le prix de la
  règle « divergence d'état ≠ erreur transitoire » des clients ; à revoir si
  l'énumération des UTXO doit être fermée sous `closed_loop`.
- **Une clé compressée et la même non compressée** ont deux identités
  distinctes, par construction (même règle que la dépense).
- `GET /v1/version` rend `dag_version: "1.0.0"` quand la version stockée ne se
  lit pas : un repli trompeur, sans enjeu de sécurité.
