# PMS — Sponsorisation du gaz par l'émetteur de token (protocole 2.9)

> **Statut** : spec, non implémentée.
> **Cible** : v0.33.0 · `CURRENT_VER` 13→14 · `DAG_VERSION` 3.16.0→3.17.0 · `API_VERSION` +1
> **Principe** : l'utilisateur d'un token custom ne détient jamais de PMS. C'est
> l'émetteur du token qui provisionne une réserve de PMS ; quand elle est vide,
> les transactions de ce token sont refusées.

---

## 1. Constat — l'état actuel est cassé sur quatre points

### 1.1 Le fee d'un token custom est calculé sur un montant qui n'est pas du PMS

`crates/pms-server/src/api_fn/transaction.rs:114-129` somme **tous** les outputs
non-change sans filtrer `asset_id`, puis passe ce nombre à `FeePolicy::compute_fee`
dont le résultat est exigé **en PMS brûlé**.

Avec les valeurs par défaut (`crates/pms-config/src/runtime.rs:192-193` :
`fee_rate_bps = 300`, `base_fee = "0.0000001"`) :

| Transfert | `expected_fee` exigé | Nature |
|---|---|---|
| 0,01 EDN | 0,0003001 PMS | l'utilisateur doit détenir du PMS |
| 100 EDN | 3,0000001 PMS | idem |
| 1 000 000 EDN | 30 000,0000001 PMS | inatteignable |

Mêmes sites : `transaction.rs:372-375` (`prepare_tx`),
`wallet_factory.rs:526-530` (`send-simple`).

### 1.2 Le fee est annulé quand l'utilisateur n'a pas de PMS

`crates/pms-server/src/api_fn/wallet_factory.rs:596-605` et
`crates/pms-server/src/api_fn/market.rs:270-276` :

```rust
Err(_) => {
    // No PMS available — waive protocol fee for this custom-asset transfer.
    fee_dec = Decimal::ZERO;
}
```

Introduit en v0.5.12 pour résoudre l'amorçage d'un ledger custom (personne n'a de
PMS au jour 0). Conséquence non voulue : **vider son solde PMS suffit à transiger
gratuitement**, et combiné à 1.1 c'est le cas nominal en production.

Asymétrie aggravante : `prepare_tx` (`transaction.rs:455-458`) **ne waive pas**, il
échoue en `422`. Deux portes d'entrée, deux politiques économiques.

### 1.3 Le `GasPool` existant est du crédit non adossé

- `POST /admin/gas-pool/deposit` → `deposit_gas` (`crates/pms-server/src/api_fn/gas_pool.rs:61`)
  est un `put_cf` direct. **Aucun PMS n'est débité de qui que ce soit, aucun bloc DAG
  n'est forgé.** Viole la règle « toute mutation d'état persistante DOIT être un bloc
  DAG » (CLAUDE.md).
- Keyé par `ledger_id`, pas par asset. `GasPool` n'a **pas** de champ `asset_id`
  (`crates/pms-types-economics/src/lib.rs:9-19`).
- Admin-only : le créateur du token ne peut pas l'approvisionner.
- `try_consume_gas` (`crates/pms-server/src/api_fn/tx_helpers/fee_policy.rs:310-339`)
  consomme **à la tentative, pas au succès** — 8 call sites, tous en première ligne
  de handler, aucun refund sur échec ultérieur. Et son read-modify-write n'est
  protégé par aucun lock : deux transactions concurrentes sur le même ledger lisent
  le même solde et le dépensent deux fois.

### 1.4 `dynamic_fee_multiplier` est mort

`crates/pms-server/src/api_fn/tx_helpers/fee_policy.rs:158-170` est calculé mais
n'est appliqué à `fee_dec` dans **aucun** chemin de transfert.

---

## 2. Modèle cible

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

Trois modes par token, dans `TokenMetadata` :

| Mode | Comportement | Cas d'usage |
|---|---|---|
| `Disabled` (défaut) | l'utilisateur paie en PMS, sinon refus | tokens spéculatifs, DeFi |
| `Preferred` | l'utilisateur paie s'il peut, sinon le pool | migration douce |
| `Required` | le pool paie toujours | token d'entreprise, UX sans crypto |

Le PMS natif (`asset_id = None`) n'est **jamais** sponsorisé.

---

## 3. Formule de gaz pour un actif custom

```
gas_pms(X, montant) = clamp(
    floor_pms,
    montant × gas_rate(X) × fee_rate_bps / 10_000,
    max_fee_per_tx_pms
)
```

- **`gas_rate(X)`** — nouveau champ `TokenMetadata.gas_rate: Option<String>`, décimal
  8 chiffres, « combien de PMS vaut 1 unité de X ». Déclaré par le créateur,
  modifiable via `SponsorPolicyUpdate` (§5.3). `None` ⇒ composante proportionnelle
  nulle, seul le plancher s'applique.
- **`floor_pms`** — gouverné réseau (`RuntimeConfig.gas_floor_pms`, défaut
  `"0.0000001"` = la `base_fee` actuelle). Anti-spam : un coût marginal strictement
  nul rend le DAG spammable à l'infini. À 1e-7 PMS, 1 PMS = 10 M de transactions —
  la micro-transaction reste viable.
- **`fee_rate_bps`** — le ratio réseau existant, inchangé (300 = 3 %).
- **`max_fee_per_tx_pms`** — borne haute, gouvernée. Protège le pool contre une
  transaction unique démesurée et borne l'exposition au multiplicateur de congestion.

**Couloir gouverné sur `gas_rate`** : validé à l'écriture registre contre
`[gas_rate_min, gas_rate_max]` de la `RuntimeConfig`.
Justification : en mode `Disabled`/`Preferred` c'est **l'utilisateur** qui paie, donc
un créateur malveillant pourrait déclarer un `gas_rate` énorme pour faire brûler le
PMS de ses propres utilisateurs. À l'inverse, sous-déclarer ne nuit qu'au réseau et
le plancher couvre ce cas. Le couloir ferme les deux côtés.

Le PMS natif garde la formule actuelle (`base_fee + montant × ratio`), inchangée.

**Correctif 1.1** : `taxable_amount` doit être calculé **par asset**. Les outputs
portant un `asset_id` ne contribuent jamais au calcul du fee natif.
**Correctif 1.4** : appliquer `dynamic_fee_multiplier` au résultat, avant le clamp
haut.

---

## 4. La réserve

### 4.1 Adresse

Dérivée déterministiquement de l'`asset_id`, calquée sur `multisig_address`
(`crates/pms-core/src/validations/conditions.rs:67-78`) :

```
SPONSOR_POOL_DOMAIN_TAG = b"pms-sponsor-pool-v1"
SPONSOR_POOL_PREFIX     = "spool1"

sponsor_pool_address(asset_id) =
    "spool1" || hex(SHA256(SPONSOR_POOL_DOMAIN_TAG || asset_id)[..20])
```

Propriétés :
- **Publiquement dérivable** — n'importe qui peut calculer l'adresse et vérifier le
  solde. Le dépôt est adressable sans lookup.
- **Aucune clé n'existe** — `unlock_matches_address` retourne `false` pour cette
  forme (`crates/pms-core/src/validations/ownership.rs:39-60`). Un `TxUtxo` normal ne
  peut donc **jamais** dépenser la réserve. `address_identity` la classe `nonkey:`
  (`ownership.rs:102-124`), ce qui en fait un trou noir — sauf par les deux payloads
  coordinator-only de §5.
- Auditable en une ligne : `Σ UTXOs des adresses spool1 == Σ (déposé − réglé)`.
  Se branche directement sur `ReserveSnapshot` / proof-of-reserves.

### 4.2 État persisté — CF `sponsor_pools`

```rust
pub struct SponsorPool {
    pub asset_id: String,
    pub deposited: Decimal,        // cumul des dépôts réels
    pub franchise: Decimal,        // crédit offert par le réseau, NON retirable
    pub consumed: Decimal,         // cumul consommé (franchise + dépôts)
    pub settled: Decimal,          // cumul déjà brûlé depuis les UTXOs de la réserve
    pub version: u64,              // anti-replay monotone des retraits/updates
    pub created_at: i64,
}
```

Soldes dérivés :

```
disponible  = franchise + deposited − consumed     // ce qui peut encore payer du gaz
retirable   = deposited − max(0, consumed − franchise)
non_réglé   = consumed − settled                   // dette de burn envers le réseau
```

### 4.3 Invariants

```
I1   Σ UTXOs(spool1(X))  ==  deposited(X) − settled(X)
I2   settled  ≤  consumed  ≤  franchise + deposited
I3   retirable calculé sur `consumed`, JAMAIS sur `settled`
I4   la franchise n'entre jamais dans `retirable`
I5   valeur_franchise  <  token_creation_fee   (sur les EffectiveFees résolues)
```

**I3 est le plus subtil et c'est celui qui empêche le vol.** Si le retrait était
plafonné sur `deposited − settled`, le créateur pourrait retirer, dans la fenêtre
entre deux règlements, du PMS déjà consommé par ses utilisateurs. Le réseau aurait
rendu le service sans être payé.

**I4** : sans ça, créer un token → retirer la franchise → recommencer est un faucet.

**I5** : sans ça, créer 10 000 tokens est un moyen rentable de farmer de la capacité
DAG gratuite. À vérifier sur les `EffectiveFees` résolues, pas sur la config globale
— les deux valeurs sont surchargeables par ledger (`LedgerFeesOverride`).

### 4.4 Pourquoi la consommation ne dépense pas d'UTXO

Si chaque transaction sponsorisée dépensait un UTXO de la réserve :
- point chaud UTXO (un consommé + un change créé **par transaction**) ;
- surtout, deux transactions concurrentes du même token se disputent le même UTXO →
  conflit de double-spend → sérialisation. Rédhibitoire sur un moteur à 10k TPS.

Le moteur résout déjà exactement ce problème pour les frais : `FeePool` accumule en
RAM, réglé périodiquement en **un** bloc (`crates/pms-server/src/fee_distribution/distribute.rs:94-108`).
On applique la même forme : **consommation = incrément de compteur, règlement =
burn consolidé périodique**.

---

## 5. Payloads

Quatre nouvelles variantes de `PlainPayload`. Chacune impose la plomberie de
classification complète (§9.3).

### 5.1 `SponsorDeposit { asset_id, tx }`

Approvisionne la réserve. `tx` est une transaction UTXO **normale** : le déposant
signe ses propres inputs, `validate_transaction_full` s'applique intégralement.

Arm consensus :
1. `resolve_asset_metadata_strict(asset_id)` — fail-closed.
2. `validate_plain_txutxo(tx, ...)` — chemin identique à `TxUtxo`.
3. La somme des outputs adressés à `sponsor_pool_address(asset_id)` et portant
   `asset_id: None` est le montant crédité. Doit être `> 0`.
4. Aucun autre output non-change autorisé (empêche de masquer un transfert).
5. `deposited += montant` dans le `WriteBatch` du bloc.

Autorité : **aucune signature détachée requise.** Les inputs sont déjà signés par
leur propriétaire. N'importe qui peut abonder le pool d'un token — c'est un cadeau,
et un cadeau non retirable par le donateur (§5.4 borne le retrait au créateur).

### 5.2 `SponsorWithdraw { asset_id, inputs, outputs, auth_pubkey_hex, auth_signature_b64 }`

Retire du PMS de la réserve vers une adresse choisie par le créateur.

C'est la seule brique sans précédent direct — mais elle est la **composition exacte
de deux patterns existants** :
- dépense d'UTXOs **sans `unlocks`**, autorisée par le seul fait que le bloc est
  signé par le coordinateur : `BridgeLock` (`crates/pms-core/src/validations/authority.rs:90-108`,
  delta à `persist.rs:1981-1991`), `Seize`, `Reverse` ;
- **signature détachée du créateur** vérifiée au consensus avec compteur monotone
  anti-rejeu : `RoyaltyUpdate` (`persist.rs:1247-1363`).

Arm consensus :
1. `resolve_asset_metadata_strict(asset_id)` — fail-closed.
2. `msg = sponsor_withdraw_signing_message(network_id, asset_id, amount, to, version)`
   avec `version = pool.version` courante. Domaine `"pms-sponsor-withdraw-v1"`.
3. `verify_detached_signature(msg, auth_pubkey_hex, auth_signature_b64)`.
4. `unlock_matches_address(auth_pubkey_hex, &meta.creator)` — **le créateur, pas le
   `mint_authority`** : c'est son argent, pas son autorité d'émission.
5. `amount ≤ retirable` (§4.2). Rejet sinon.
6. Tous les `inputs` doivent appartenir à `sponsor_pool_address(asset_id)`.
7. `validate_output_conditions(&outputs)` — **appel explicite obligatoire**. Les
   payloads coordinator-only (`BridgeMint`, `Seize`, `Reverse`, `Reward`) ne passent
   pas par cette validation ; un `MultiSig` malformé écrit dans l'UTXO set devient
   définitivement indépensable.
8. `deposited -= amount`, `version += 1` — atomique avec le bloc.

### 5.3 `SponsorPolicyUpdate { asset_id, mode, gas_rate, limits, auth_pubkey_hex, auth_signature_b64 }`

Clone verbatim de `RoyaltyUpdate` : domaine `"pms-sponsor-policy-v1"`, signature du
`creator`, compteur `version` monotone, écriture registre dans le **même ordre de
résolution que la lecture** (token puis classe SFT — `persist.rs:1317-1323`).

Champs mutables : `gas_sponsor_mode`, `gas_rate`, `sponsor_limits`.
Validation : couloir `gas_rate` (§3), bornes des limites (§7).

### 5.4 `SponsorSettle { asset_id, inputs }`

Burn périodique de la dette `non_réglé`. Coordinator-only, sans `unlocks`, calqué
structurellement sur `BridgeLock` : `UtxoDelta { spend: inputs, create: change }`.

Arm consensus :
1. Le montant brûlé est **re-dérivé par le consensus** depuis `consumed − settled`,
   jamais lu depuis le payload. Même discipline que la royalty dans `MarketSettle`.
2. Tous les `inputs` appartiennent à `sponsor_pool_address(asset_id)`.
3. Change éventuel recréé à la même adresse, `validate_output_conditions` explicite.
4. `settled += montant`.

Déclenché par une tâche de fond calquée sur `spawn_fee_distributor_task`
(`crates/pms-server/src/api/tasks.rs:19-95`), avec **obligatoirement** le garde
`if state.read_only.is_armed() { continue; }` (CLAUDE.md, CRITICAL), et le pattern
swap/`merge_from` de `distribute.rs:94-108` / `:444-459`.

---

## 6. Consommation dans le chemin chaud

### 6.1 Décision

```
asset_id == None                      → chemin PMS natif inchangé
mode == Disabled                      → l'utilisateur paie, sinon refus 3001
mode == Preferred et user a du PMS    → l'utilisateur paie
sinon (Preferred sans PMS, Required)  → disponible ≥ gas_pms ?
                                           oui → consumed += gas_pms
                                           non → refus 5011
```

Le waiver de §1.2 est **supprimé** aux deux sites, et `prepare_tx` est aligné sur la
même logique (fin de l'asymétrie).

### 6.2 Trois pièges à ne pas reproduire

**① Ne pas copier `add_to_fee_pool`.** `crates/pms-core/src/net_adapter/persist.rs:1892-1925`
fait un `put_cf` nu **hors du `WriteBatch`**, **avant** le garde anti-double-spend,
avec l'erreur avalée en `tracing::warn!`. Si le bloc est rejeté 200 lignes plus loin,
le Treasury a été crédité pour un bloc qui n'existe pas. *(Bug latent préexistant, à
traiter séparément — hors périmètre de cette spec.)*

**② Placer le débit après la boucle de claim des inputs.** Le seul rollback vivant du
pipeline est `unmark_spent` (`persist.rs:2109`), qui défait les claims partiels sur
conflit de double-spend. Un `TxUtxo` **a** des `spend` : débiter avant la boucle fait
fuiter le débit sur rejet. Emplacement correct : **après `persist.rs:2121`, avant
`apply_diff` (`:2144`)**.

**③ Le `WriteBatch` ne garde que le dernier `put_cf` d'une même clé.**
`dag_storage_impl.rs:789-792`. Le chemin de production groupe jusqu'à 256 blocs.
Deux transactions sponsorisées du même token dans le même batch, écrites en valeur
absolue → un débit perdu silencieusement. Il faut porter la valeur post-débit depuis
l'autorité RAM, comme `parent_counts` avec son max courant (`:793-805`). Aucun merge
operator RocksDB n'est configuré dans le repo.

### 6.3 Lock par pool

`check → debit` doit être sérialisé par asset, sinon deux transactions concurrentes
lisent le même solde et le dépensent deux fois (le bug exact de `consume_gas`
aujourd'hui). Copier `custodial_mint_locks` :

- `pub(crate) sponsor_pool_locks: DashMap<String, Arc<tokio::sync::Mutex<()>>>` sur
  `CoreAdapter` (`crates/pms-core/src/core_adapter.rs:190`), initialisé dans les
  **deux** constructeurs (`:263`, `:375`).
- `let mut sponsor_pool_guard: Option<OwnedMutexGuard<()>> = None;` déclaré tôt.
- `.entry(asset).or_insert_with(...).clone()` **puis** `.lock_owned().await` — le
  `.clone()` est load-bearing : il libère le `RefMut` DashMap avant le `.await`,
  sinon deadlock de shard (`persist.rs:758-762, 774-779`).
- `drop(sponsor_pool_guard);` à côté du `drop(custodial_mint_cap_guard)` (`:2150`).

### 6.4 Écriture durable

Ajouter le `put_cf` sponsor dans **les deux** builders de `WriteBatch` :
`append_block_atomic_with_utxo` (`dag_storage_impl.rs:635`) **et**
`append_blocks_batch` (`:835`). Une seule des deux = bug de divergence dual-layer.

Pré-filtre par substring avant le parse JSON, comme `block_anti_replay_markers`
(`dag_storage_impl.rs:32-55`) : >99 % des blocs ne sont pas concernés.

---

## 7. Franchise d'amorçage

La franchise **est du crédit déposé dans le pool à la création du token**, pas une
règle d'exemption séparée. Un seul mécanisme de consommation, aucun cas particulier
dans le chemin chaud.

- Montant gouverné réseau : `RuntimeConfig.gas_franchise_pms`, `0` pour désactiver.
- Créditée une fois, à la création du token (`admin_create_token` et
  `create_token_custodial`), dans le bucket `franchise`.
- **Non retirable** (I4) et **consommée en premier** — l'argent réel du créateur est
  préservé le plus longtemps possible.
- **`franchise < token_creation_fee`** (I5), vérifié sur les `EffectiveFees`
  résolues. Créer un token doit coûter strictement plus cher que ce qu'il rapporte.
- Le règlement (§5.4) ne brûle **que** la part `consumed` imputée aux dépôts. La part
  franchise n'a pas de contrepartie UTXO — elle est une subvention nette du réseau,
  comptabilisée dans `total_burned` comme une émission négative implicite.

---

## 8. Garde-fous anti-vidange

Un pool qui paie pour n'importe qui est vidable : un attaquant détenant 1 unité du
token spamme des transferts de poussière et brûle les PMS du créateur. C'est le
problème classique des paymasters ERC-4337. **Sans limites, la feature est une faille
de DoS financier.**

```rust
pub struct SponsorLimits {
    pub daily_cap_pms: Option<String>,       // plafond de dépense glissant 24 h
    pub per_address_daily_tx: Option<u32>,   // quota par adresse / 24 h
    pub min_transfer_amount: Option<String>, // montant minimum éligible, en token
    pub max_fee_per_tx_pms: Option<String>,  // borne l'exposition par tx
    pub allowlist_only: bool,                // seules les adresses approuvées
}
```

Persistance des compteurs :
- **`daily_cap_pms` est durable** (CF `sponsor_pools`, fenêtre glissante) — c'est de
  l'argent, il ne doit pas se réinitialiser au restart.
- **`per_address_daily_tx` reste en RAM** (`DashMap`, purge périodique). Perdre le
  compteur au restart est acceptable pour un rate limit ; l'exposition résiduelle
  reste bornée par le `daily_cap_pms` durable. Compromis assumé : une écriture CF par
  transaction sponsorisée et par adresse serait une amplification d'écriture
  inacceptable dans le chemin chaud.

L'allowlist vit dans une CF dédiée `sponsor_allowlist` (`asset_id\0identity → ()`),
alimentée par `PlainPayload::SponsorAllowlistUpdate` — un **bloc DAG** signé par
le créateur, pas un write CF direct : l'allowlist décide qui dépense la réserve,
c'est une mutation d'état engageant des fonds et elle doit être auditable
(`CLAUDE.md`). Elle partage le compteur `sponsor_version` avec la politique, si
bien que les deux s'invalident mutuellement — voulu : deux autorisations
préparées en parallèle par le même émetteur ne doivent pas pouvoir s'appliquer
toutes les deux, la seconde ayant été signée sur un état qui n'existe plus.

La clé stockée est une **identité** (`address_identity`), pas l'adresse soumise :
une même clé apparaît sous trois formes dans le protocole (bech32m, pubkey hex
compressée, non compressée), et inscrire l'une pour voir arriver l'autre
refuserait silencieusement de sponsoriser un utilisateur pourtant inscrit. La
normalisation est faite par les appelants, **après** vérification de signature —
normaliser avant ferait vérifier autre chose que ce qui a été signé.

**Ordre des deux garde-fous au commit-point.** Le quota est *vérifié*
(`would_exceed`) avant le débit de la réserve mais *consommé* seulement après
que `try_charge` a réussi. Consommer d'abord ferait qu'une réserve vide
grignoterait le quota journalier d'utilisateurs parfaitement honnêtes : le bloc
est rejeté, mais leur unité serait partie. Les deux opérations sont sous le même
`sponsor_pool_locks`, donc rien ne se glisse entre elles.

---

## 9. Migration & remplacement

### 9.1 Les soldes actuels ne sont pas migrables

`GasPool` n'a pas de champ `asset_id` et il n'existe aucune table ledger→token. Une
heuristique via `LedgerDef.symbol` qui se tromperait sur un pool approvisionné serait
une perte de fonds.

Mais ces soldes **ne sont adossés à rien** (§1.3) : ce sont des crédits écrits en base
par l'admin sans qu'un seul PMS n'ait été débité. Les migrer vers un pool à réserve
réelle transformerait du crédit fictif en créance réelle sur le réseau.

**Décision : pas de migration, remise à zéro.** Nouvelle CF `sponsor_pools`,
`gas_pools` vidée et retirée du code. Les pools existants (testnet uniquement, le
mainnet n'est pas déployé) repartent de zéro et doivent être approvisionnés en vrai
PMS.

### 9.2 `mig_13_to_14`

Migration **transformante**, pas additive — `mig_12_to_13` (`migration.rs:660-679`)
est le mauvais template pour le corps ; utiliser la forme itère-et-réécrit de
`mig_2_to_3` / `mig_3_to_4` (`:166-325`).

1. `crates/pms-storage/src/migrations.rs:18` → `CURRENT_VER = 14`.
2. `migrations.rs:114` → `DAG_VERSION = "3.17.0"` + paragraphe explicatif (template
   3.14→3.15 aux lignes 96-103). Nouveaux payloads = additif ⇒ MINOR.
3. `crates/pms-storage/src/rocks_store/migration.rs:74` → `13 => self.mig_13_to_14().await?,`.
4. Corps : purge de `gas_pools` (`WriteBatch` de `delete_cf`, cf. `retention.rs:106`),
   touch idempotent de `sponsor_pools` et `sponsor_allowlist`. Idempotent — le test
   `ensure_schema` rembobine la version et rejoue.
5. Enregistrer les nouvelles CFs dans **les deux** listes : le `required` de
   `RocksStore::new` (`store.rs:288-336`) **et** `CF_NAMES` (`:460-499`). Une seule
   des deux ⇒ panic au bootstrap sur les stores single-prefix (bug historique
   documenté `store.rs:315-319`).

### 9.3 Plomberie par nouveau payload (×4)

Chaque variante doit être inscrite partout, sinon le bloc devient invisible ou mal
étiqueté :

| Concern | Fichier |
|---|---|
| Discriminant de block-id | `crates/pms-utils/src/block_id.rs:55` |
| Label adapter | `crates/pms-core/src/net_adapter/helpers.rs:26` |
| Extraction d'adresses | `crates/pms-storage/src/helpers/classify.rs:46,177,453` |
| Historique wallet | `crates/pms-wallet/src/history.rs:128,178,254` |
| Classification activité | `crates/pms-server/src/api_fn/activity/classify.rs:294,741` |
| `PlainPayload::outputs()` | `crates/pms-types-payload/src/payload.rs:441-471` |
| `PlainPayload::tx()` | `crates/pms-types-payload/src/payload.rs:478-485` |
| Gate d'autorité | `crates/pms-core/src/validations/authority.rs` |
| Chemin sync legacy | `crates/pms-core/src/validations/check.rs` |

---

## 10. API

| Méthode | Path | Auth | Description |
|---|---|---|---|
| `GET` | `/v1/sponsor-pool/{asset_id}` | public | soldes, disponible, retirable, non réglé |
| `GET` | `/v1/sponsor-pool/{asset_id}/address` | public | adresse `spool1…` dérivée |
| `POST` | `/v1/sponsor/deposit` | API-key | forge un `SponsorDeposit` |
| `POST` | `/v1/sponsor/withdraw/prepare` | API-key | renvoie `message_hex` + `version` |
| `POST` | `/v1/sponsor/withdraw` | API-key | forge un `SponsorWithdraw` |
| `POST` | `/v1/sponsor/policy/prepare` | API-key | renvoie `message_hex` + `version` |
| `POST` | `/v1/sponsor/policy` | API-key | forge un `SponsorPolicyUpdate` |
| `POST` | `/v1/sponsor/allowlist` | API-key | ajoute/retire des adresses (signé créateur) |

Toutes les routes qui forgent un bloc vont dans **`admin_writable`** (gated
read-only). `GET /v1/gas-pool/{ledger_id}` et `/admin/gas-pool/*` sont **supprimés**.

Nouveaux codes d'erreur (`crates/pms-server/src/api_error.rs`, + les 4 match
exhaustifs + test `codes_are_unique` + `documentation/api/error-codes.md`) :

| Code | Statut | Variante | Message public |
|---|---|---|---|
| `5011` | 503 | `SponsorPoolEmpty { asset_id }` | `Service temporarily unavailable` |
| `5012` | 429 | `SponsorQuotaExceeded { asset_id }` | `Rate limit exceeded` |
| `5013` | 422 | `SponsorNotEligible { asset_id }` | `Operation failed` |

`5010 GasPoolEmpty` est retiré en même temps que le gas pool per-ledger.

---

## 11. Découpage en phases

Un commit atomique par phase, chacun compilant avec ses tests verts, `/simplify`
entre chaque (CLAUDE.md).

| # | Contenu | Livre de la valeur seul ? |
|---|---|---|
| **0** | Fix `taxable_amount` par asset (§1.1) + branchement de `dynamic_fee_multiplier` (§1.4) | **Oui** — corrige un bug de facturation en production |
| **1** | `gas_rate`, `gas_sponsor_mode`, `sponsor_limits` sur `TokenMetadata`/`SftClass` + `SponsorPolicyUpdate` + couloir gouverné. Registre uniquement, aucun argent | Non |
| **2** | CF `sponsor_pools`, adresse `spool1`, `SponsorDeposit`, consommation atomique (§6), suppression du waiver, franchise (§7) | **Oui** — la feature marche |
| **3** | `SponsorSettle` + tâche de règlement + `SponsorWithdraw` | Oui |
| **4** | Garde-fous anti-vidange (§8) + allowlist + métriques Prometheus | Oui |
| **5** | Doc Obsidian, rustdoc, SDK TS, correction des versions périmées du vault | — |

**Phase 2 ne doit pas être déployée sans la 4** sur un réseau ouvert : entre les
deux, un pool sponsorisé est vidable par spam de poussière.

Versions à bumper : `Cargo.toml` 0.32.0 → 0.33.0 · `CURRENT_VER` 13→14 ·
`DAG_VERSION` 3.16.0→3.17.0 · `API_VERSION` +1 · `protocol_version` P2P inchangé.

Pre-deploy obligatoire : `CARGO_TARGET_DIR=/tmp/dag-pms-target cargo build --release --bin bin`
— `cargo check --workspace --lib` ne couvre pas `bin/src/main.rs`.

---

## 12. Tests

Sandbox (`crates/pms-server/tests/dag_sandbox.rs`,
`cargo test --release -p pms-server --test dag_sandbox -- --ignored --nocapture`) :

1. Transfert custom avec pool approvisionné : l'utilisateur a **0 PMS**, la tx passe,
   `consumed` augmente exactement de `gas_pms`, le solde PMS de l'utilisateur reste 0.
2. Pool vide → `5011`, et **assertion sur le code**, pas seulement sur l'échec.
3. Micro-transfert : `gas_pms == floor_pms` exactement (valeur golden hardcodée, pas
   re-dérivée par la même formule que la prod).
4. Gros transfert : `gas_pms` proportionnel, et clampé par `max_fee_per_tx_pms`.
5. `retirable` après consommation partielle — vérifie **I3** : retrait de
   `deposited − settled` refusé, retrait de `deposited − consumed` accepté.
6. Franchise non retirable (**I4**) : token neuf, tentative de retrait immédiat → refus.
7. **I5** : config avec `franchise ≥ token_creation_fee` → refus au démarrage.
8. Double-spend concurrent sur le même pool : deux tx simultanées, une seule débite
   (couvre §6.3).
9. Rejet post-débit : bloc rejeté pour double-spend → `consumed` inchangé (couvre §6.2②).
10. Deux tx sponsorisées du même token dans le même `WriteBatch` → les deux débits
    survivent (couvre §6.2③).
11. `SponsorWithdraw` rejoué (même signature, `version` déjà consommée) → refus.
12. `SponsorWithdraw` signé par le `mint_authority` mais pas le `creator` → refus.
13. Un `TxUtxo` normal tentant de dépenser un UTXO de `spool1…` → refus.
14. Invariant I1 après une séquence dépôt/consommation/règlement/retrait.
15. Migration : pools `gas_pools` présents → après `ensure_schema`, CF vide et
    `sponsor_pools` opérationnelle.

Chaque test affiche ses valeurs clés en `println!` et n'est validé que sur la sortie.

---

## 13. Points laissés ouverts

1. **Oracle / AMM** — `gas_rate` déclaré par le créateur est la solution v1. Le
   remplacement par un prix de marché (`oracle-pms`, `amm-pms`) est un chantier
   distinct. Le couloir gouverné (§3) est ce qui rend la v1 tenable en attendant.
2. **Sponsorisation des NFT/SFT** — cette spec couvre les transferts de tokens
   fongibles. Étendre `mint_nft`/`burn_nft` au pool est mécaniquement identique.
   **Décision prise en phase 1 : le pool est PAR CLASSE, pas par collection.**
   `SftClass` porte ses propres champs de sponsorisation et
   `to_token_metadata()` les propage tels quels, donc chaque `collection:class`
   a sa politique et aura son pool. Justification : une classe est déjà un asset
   à part entière pour le moteur UTXO (supply, royalty, demurrage propres), et
   deux classes d'une même collection peuvent avoir des économies très
   différentes. Revenir à un pool par collection après la phase 2 coûterait une
   migration de la CF `sponsor_pools` — c'est le moment de contredire ce choix,
   pas après.
3. **`add_to_fee_pool` hors WriteBatch** (§6.2①) — bug latent préexistant, à traiter
   dans un ticket séparé.
4. **Cross-ledger** — un token bridgé vers un autre ledger n'y a pas de pool. Refus
   explicite ou pool par (ledger, asset) ? À trancher avant la phase 3.
5. **Cache de politique d'asset — à construire EN phase 2, pas après.** La phase 2
   lit la politique de sponsorisation à chaque transaction sponsorisée, côté
   serveur (facturation) ET côté consensus. Or `get_token` est un point-read
   RocksDB non caché suivi d'un `serde_json::from_slice` de tout le
   `TokenMetadata`, et chaque montant de politique est une `String` re-parsée à
   chaque transaction : une passe JSON + quatre parses décimaux par transaction,
   sur un moteur qui tient 10k TPS. La forme visée est un
   `DashMap<String, Arc<ResolvedAssetPolicy>>` de valeurs **pré-parsées**,
   invalidé dans `put_token` et `put_sft_class` — les deux seuls écrivains, donc
   l'invalidation est close par construction. À bâtir avec la facturation :
   les compteurs RAM de la phase 4 (`per_address_daily_tx`) et le lookup
   d'allowlist auront besoin du même point d'accroche, et glisser un cache sous
   un chemin de facturation déjà vivant est le pire moment pour le faire.
6. **`SftClass::to_token_metadata()` clone toute la struct pour lire un champ.**
   Le résolveur de demurrage (`persist.rs`, par asset custom distinct et par
   `TxUtxo`) matérialise un `TokenMetadata` entier pour ne lire que
   `demurrage_bps_per_day`. Pré-existant, mais la phase 1 l'aggrave : une classe
   sponsorisée ajoute jusqu'à 4 allocations (~150-250 ns/tx). Le correctif est un
   résolveur à portée de champ, à faire **avec** le cache du point 5 — pas avant,
   sinon on le refait deux fois.
10. **RÉSOLU — `SponsorWithdraw` invisible dans l'activité : c'était le CACHE,
    pas la classification.** Le cache d'activité (`api_fn/activity/cache.rs`,
    TTL 30 s) est keyé par `(adresse, filtres, pagination)` et ne porte **aucune
    information de contenu**. `ActivityCache::invalidate_address` existait mais
    n'avait **zéro appelant** dans tout le workspace. Conséquence : la première
    réponse calculée pour une adresse gelait son activité pendant 30 s, et tout
    bloc ultérieur la touchant restait invisible bien que correctement persisté
    ET correctement indexé. Le dépôt passait parce qu'il était la 1ʳᵉ requête
    (cache froid) ; le retrait échouait parce qu'il était la 2ᵉ. Asymétrie
    d'**ordre**, pas de payload — n'importe quel payload en 2ᵉ position aurait
    disparu de la même façon.

    **Preuve** : même adresse, `limit` différent (donc clé de cache différente)
    → `["sponsor_withdraw", "sponsor_deposit"]` immédiatement.

    Portée bien plus large que la sponsorisation : **toute** activité de
    **toute** adresse était périmée jusqu'à 30 s. Corrigé par
    `run_cache_invalidation_loop`, branchée sur `BlockPersisted` (qui porte déjà
    `involved_addresses`), avec flush complet sur `RecvError::Lagged` — un cache
    froid coûte des lectures, un cache périmé ment.

    **Trou latent corrigé dans la foulée** : `extract_involved_addresses` et ses
    trois miroirs de `pms-wallet` dérivaient l'adresse de réserve des `outputs`.
    Or `sponsor_withdraw` n'émet le change vers la réserve que si `change > 0` :
    un retrait qui **vide** le pool n'en produit aucun, donc l'opération qui
    compte le plus pour un émetteur aurait été invisible pour son propre pool.
    La réserve est désormais dérivée de l'`asset_id`. Et `addrs.dedup()` était
    appelé sans tri préalable — `Vec::dedup` ne retire que les doublons
    consécutifs, alors que ces arms en produisent de non consécutifs.
11. **P2f — arbitrage `market_settle` : LIVRÉ, avec une portée à connaître.**
    Le waiver du chemin marché (frais annulé quand l'acheteur n'a pas de PMS)
    est supprimé. Règle : la réserve de l'actif de PAIEMENT paie en priorité —
    c'est son `gas_rate` qui a converti le prix en PMS — sinon celle de l'actif
    VENDU, sinon l'acheteur paie, sinon la vente est REFUSÉE (`5011`).
    L'arbitrage décide QUI paie, jamais COMBIEN : si le montant dépendait du
    payeur, un vendeur choisirait le sponsor le moins cher et ferait baisser la
    recette du réseau à transaction identique.

    **Ce que P2f NE ferme PAS.** Le contrôle ne s'applique qu'aux règlements
    dont le prix est libellé dans un actif custom. Pour un prix en **PMS natif**,
    le consensus ne vérifie aucun plancher de frais — `validate_transaction_full`
    ne contrôle que `fee <= max_fee_per_tx`, jamais un minimum. Ce n'est pas
    une régression de P2f : c'est vrai de **tout** transfert natif, et le moteur
    s'en remet au serveur coordinateur, seul autorisé à produire des blocs
    (`enforce_single_writer`). Le jour où le réseau deviendrait multi-writer,
    ce plancher devrait être re-dérivé au consensus — pour le natif comme pour
    le reste.

    **Limite économique héritée** : un prix libellé dans un actif sans
    `gas_rate` déclaré ne coûte que le plancher réseau, quel que soit le
    montant (§3). Un émetteur peut donc sponsoriser des ventes à très bas coût
    en les libellant dans un actif non coté. Propriété générale du modèle de
    frais, pas du marché — mais elle devient visible ici.
7. **RÉSOLU — `SponsorPolicyUpdate` / `SponsorAllowlistUpdate` sont désormais
    visibles**, indexés sur l'adresse de RÉSERVE (`direction: "info"`, aucun
    montant). Pas sur l'adresse du créateur : le payload ne porte que sa pubkey
    secp, dont on ne peut pas reconstruire son adresse bech32m (elle embarque
    aussi sa clé x25519), et la couche de classification n'a aucun accès au
    registre. Conséquence assumée : ces mutations apparaissent dans le flux du
    POOL — celui que l'émetteur surveille — et non dans son flux personnel.
    Ancien libellé : `SponsorPolicyUpdate` est invisible dans l'activité.**
   Les cinq sites de classification (`pms-storage/helpers/classify.rs`,
   `pms-wallet/history.rs`, `pms-server/api_fn/activity/classify.rs`) ont un
   catch-all `_ =>`, donc le nouveau payload compile sans y apparaître : aucune
   erreur, aucun test rouge. Sans conséquence en phase 1 (aucun mouvement de
   fonds), **inacceptable en phase 3** où `SponsorDeposit` / `SponsorWithdraw` /
   `SponsorSettle` déplacent du PMS et doivent apparaître dans l'historique du
   créateur. Le correctif durable n'est pas d'ajouter cinq lignes mais de rendre
   ces `match` exhaustifs (retirer les `_ =>`), pour que le compilateur refuse
   d'oublier les payloads de la phase 3. À faire au début de la phase 3, avec
   l'adresse à indexer choisie et testée (attention aux formes d'adresse :
   `auth_pubkey_hex` est une pubkey, pas la forme canonique bech32m du créateur).
8. **`admin_create_token` pose une politique de sponsorisation sous token admin,
   sans signature du créateur.** Défendable — sur ce chemin le créateur EST le
   coordinateur — mais ça fait deux voies d'entrée à deux modèles de confiance
   pour le même champ, et une seule est vérifiée au consensus. À revoir si le
   chemin admin doit survivre à la phase 2. Ce handler renvoie aussi ses erreurs
   en `{"error": ...}` au lieu de l'enveloppe `{"code", "message"}` — dette
   pré-existante du handler entier, à traiter dans sa migration `ApiError`.
9. **Multiplicateur de congestion non opposable au client** (constaté en phase 0) —
   `apply_fee_multiplier` s'applique aux chemins de cotation et de construction, pas
   au chemin de validation `wallet_send_tx`, qui reste un plancher hors congestion.
   L'y appliquer rejetterait une transaction honnêtement cotée par `prepare_tx`
   quelques secondes plus tôt si le TPS a grimpé entre-temps — le client n'a aucun
   moyen de re-signer à temps. Conséquence : un client qui bâtit lui-même sa
   transaction paie le tarif hors congestion. Fermer le trou exige que la transaction
   s'engage sur une **cotation signée à durée de vie bornée** (quote token), ce qui
   change le format de la requête `wallet/tx/send` et donc le SDK. Hors périmètre
   v0.33.0. Avant v0.33.0 le multiplicateur n'était appliqué nulle part : l'état
   actuel est une amélioration stricte, pas une régression.
