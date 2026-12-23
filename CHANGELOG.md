# Changelog

All notable changes to the PMS DAG will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.40.3] - 2026-12-23 — Rechargement du monitoring à l'upgrade mainnet

### Fixed

- **fix(ops, mainnet)**: `upgrade-mainnet.sh` envoyait `prometheus.mainnet.yml`,
  les règles et `alertmanager.mainnet.yml` sans les faire relire : la config
  n'était prise qu'au prochain redémarrage manuel de Prometheus ou de
  l'alertmanager, et un service de monitoring manquant n'était pas recréé.
  Même piège que celui du testnet en 0.40.1, pas encore rencontré (mainnet
  non déployé). Il lance maintenant, comme le testnet, l'application du
  monitoring ci-dessous.

### Infrastructure

- **ops**: le bloc de monitoring de `upgrade-testnet.sh` devient
  `scripts/remote/apply-monitoring.sh <testnet|mainnet>`, partagé par les deux
  upgrades : envoyé avec la config dans `/opt/pms/scripts/`, lancé dans le
  shell distant (son code non nul, cible pas `up`, n'arrête pas l'upgrade).
  `docker compose up -d prometheus alertmanager cadvisor`, attente de
  `/-/ready` puis `/-/reload` de Prometheus et de l'alertmanager, état des
  cibles après découverte et premier scrape. Plus de copie du bloc dans un
  heredoc à échapper. Exécuté sur le testnet : rien de recréé, les deux
  configs rechargées (« Completed loading of configuration file »), 5 cibles
  `up`, en 1 s.
- **ops**: `scripts/test-apply-monitoring.sh`, harnais sans VPS (faux `docker`
  et `curl` sur le PATH) : noms de conteneurs et de compose par stack,
  attente d'une liste de cibles vide puis d'un premier scrape (3 appels),
  cible en 401, aucune cible, reload en échec, stack inconnue. Il échoue sur
  l'ancienne condition d'attente de 0.40.1.
- **ops**: `check-prometheus-config.sh` exige aussi que `upgrade-<env>.sh`
  envoie et lance `apply-monitoring.sh <env>` (rouge si l'appel mainnet est
  retiré), et `deploy-mainnet.sh` / `upgrade-mainnet.sh` le lancent en
  pré-vol comme les scripts testnet.

## [0.40.2] - 2026-12-23 — Rapport des cibles Prometheus à l'upgrade

### Fixed

- **fix(ops, testnet)**: l'état des cibles Prometheus que `upgrade-testnet.sh`
  affiche après avoir appliqué le monitoring restait vide quand Prometheus
  venait d'être recréé. Juste après son `/-/ready`, Prometheus répond avec
  `activeTargets: []` (cibles pas encore découvertes) : l'attente s'arrêtait
  tout de suite et une liste vide passait pour « toutes les cibles up », sans
  avertissement. Vu au déploiement de 0.40.1. L'attente dure maintenant jusqu'à
  ce que la liste soit non vide et qu'aucune cible n'attende son premier
  scrape (au plus 45 s), et une liste vide déclenche l'avertissement rouge.
  Vérifié sur le testnet en redémarrant Prometheus : liste vide au `ready`,
  puis les cinq cibles `up` après 21 s. Scripts seulement : le testnet en
  0.40.1 n'a pas besoin d'être redéployé.

## [0.40.1] - 2026-12-23 — Prometheus du testnet

### Fixed

- **fix(ops, testnet)**: **Prometheus testnet ne collectait plus rien
  depuis juillet** : ses deux cibles (engine, gateway) répondaient
  `401 Unauthorized`, aucune règle d'alerte n'était chargée et l'alertmanager
  n'était pas branché. Cause : le testnet montait le même
  `etc/prometheus/prometheus.yml` que le compose de test local ; le commit
  `dcb109a` (2026-07-09) l'avait réduit pour ce dernier (plus de token admin,
  de `rule_files`, d'`alerting`, de jobs simulateur/alertmanager/cAdvisor), et
  `upgrade-testnet.sh` poussait ce fichier sur le VPS. Le testnet a maintenant
  son fichier, `etc/prometheus/prometheus.testnet.yml` (le contenu d'avant
  `dcb109a` : `/metrics/all` de l'engine et `/metrics` du gateway avec
  `credentials_file: /etc/prometheus/admin_token`, règles, alerting,
  simulateur, alertmanager, cAdvisor), monté par `docker-compose.testnet.yml`
  et envoyé par `deploy-testnet.sh` et `upgrade-testnet.sh`, comme
  `prometheus.mainnet.yml` pour le mainnet. `prometheus.yml` ne sert plus
  qu'aux compose locaux et le dit en tête de fichier.
- **fix(ops, testnet)**: `deploy-testnet.sh` ne génère plus sur le VPS un
  `prometheus.yml` de secours, qui n'envoyait pas le token au gateway et ne
  chargeait pas les règles : il envoie `prometheus.testnet.yml`.

### Infrastructure

- **ops(testnet)**: `upgrade-testnet.sh` applique la config de monitoring
  quand il met la config à jour : `docker compose up -d prometheus
  alertmanager cadvisor` (recréation seulement si leur définition a changé ;
  ils restent hors de la liste des services forcés à se recréer), puis
  attente bornée de `/-/ready` puis `/-/reload` de Prometheus et de
  l'alertmanager, puis l'état de chaque cible (`job`, `up`/`down`, dernière
  erreur) après leur premier scrape, avec un avertissement en rouge si l'une
  n'est pas `up`. Avant, un fichier de scraping envoyé n'était relu qu'au
  prochain redémarrage manuel de Prometheus.
- **ops(testnet)**: l'alertmanager et cAdvisor ne tournaient plus sur le
  testnet : `deploy-testnet.sh` ne démarrait que l'engine, le gateway, Caddy et
  Prometheus, et l'upgrade ne les démarrait pas. Le deploy les démarre
  maintenant avec les services de cœur, et l'upgrade les crée s'ils manquent.
  Les alertes du testnet repartent vers le canal Telegram configuré.
- **ops(testnet)**: `deploy-testnet.sh` et `upgrade-testnet.sh` lancent
  `scripts/check-prometheus-config.sh` en pré-vol, avant tout build ou envoi,
  et s'arrêtent s'il échoue.
- **ops**: `scripts/check-prometheus-config.sh` vérifie les configs des
  stacks déployées : `promtool check config` (image de la stack, règles
  comprises, token factice monté), token admin exigé sur les jobs
  `pms-engine` et `pms-gateway`, sections `rule_files` et `alerting`, montage
  de son fichier par chaque compose déployé, envoi de ce fichier par les
  quatre scripts de déploiement. Il échoue sur le fichier réduit de `dcb109a`.

## [0.40.0] - 2026-12-23 — Restes de sécurité B7 et récompenses aux détenteurs (B3)

### Added

- **feat(consensus, B3b)**: **politiques de récompense aux détenteurs**
  (DAG 3.39.0). Rien n'est encore versé (B3c→B3e) ; tout est interdit sous
  `closed_loop`.
  - `PlainPayload::HolderRewardPolicySet` : la politique d'un actif custom
    (`rate_bps`, `period_days`, `period_budget`, `min_lock_amount`) et le jour
    du DAG de l'inscription (`day`, égal au jour courant : le jour d'effet ne
    dépend que du bloc), signée
    par son `creator` sur `holder_reward_policy_signing_message` (réseau,
    ledger, actif, politique, version du calendrier). Le Coordinator forge le
    bloc mais ne peut pas fixer la politique d'un actif qui n'est pas le sien.
  - Le consensus exige l'interrupteur `holder_rewards`, un jour du DAG, la
    signature à la version courante (un rejeu est mort), le `creator`, et le
    couloir du ledger, vérifié sur la supply en circulation de l'actif. La
    config est relue sous le verrou du calendrier, que prend aussi toute mise à
    jour de config (brute ou enact — rares, aucune liste à tenir) : une inscription concurrente d'une entrée en `closed_loop` ne
    passe pas sur une copie périmée de la config.
  - **Effet au début de la période suivante**, jamais pendant une période
    commencée (`HolderRewardSchedule`) ; une politique compte ses périodes
    depuis son premier jour, un retrait laisse courir la période en cours.
  - `ConfigUpdate::SetHolderRewardCorridor` (palier Constitution) : bornes du
    taux, du budget en part de la supply, de la longueur de période. Sans
    couloir, aucune politique n'est admise.
  - `ConfigUpdate::SetNativeHolderRewardPolicy` (palier Constitution) : la
    politique du PMS natif, sur le ledger main seulement, refusée sous
    `closed_loop` (entrer en `closed_loop` la retire **et l'arrête
    sur-le-champ**, période en cours comprise). Sinon son effet suit le même
    calendrier, planifié sous le verrou d'écriture de config par l'enact ou le
    `ConfigUpdate` brut ; un enact hors couloir est refusé ; un calendrier qui
    porte déjà la cible n'est pas un refus (un désaccord config/calendrier ne
    bloque jamais un resserrage).
  - Calendrier par actif sous le préfixe `h` du CF `transfer_limits`
    (`CURRENT_VER` inchangé).
  - La tâche du jour du DAG tourne aussi sur les ledgers dont l'interrupteur
    est allumé, qui ont un couloir ou une politique native
    (`RuntimeConfig::needs_chain_day`, qui réunit aussi les conditions des
    limites et du jeu).
- **feat(api, B3b)**: routes des politiques (API 71).
  - `POST /v1/holder-rewards/policy/prepare` : message à signer, version
    engagée, jour d'effet.
  - `POST /v1/holder-rewards/policy` : signature pré-calculée (vérifiée avant
    de forger) ou clé custodiale (refusée en mode restreint).
  - `GET /v1/holder-rewards/{asset_id}` (public) : calendrier, politique en
    vigueur, période courante, couloir, interrupteur.
  - Codes : `3073`, `3074`, `3085` (hors couloir ou sans couloir, nouveau),
    `3086` (autre refus, nouveau), `4001`, `1050`.
- **fix(consensus, B3e)**: **revue de sécurité de B3c→B3e** — aucun double
  versement trouvé ; corrigé :
  - versement de PMS natif sous le verrou des mouvements de PMS natif jusqu'à
    l'insertion, config relue sous ce verrou (sous le verrou d'émission pour
    un actif custom) — plus de versement jugé sur la config d'avant une
    entrée en `closed_loop` ou un kill-switch concurrent ;
  - un blocage dépensé avant la fin d'une période (saisie, annulation,
    bridge) ne compte pas pour elle : `spent_day` remplace `spent`, règle
    unique `HolderRewardLock::eligible_for` ;
  - index rempli depuis le set UTXO à la première ouverture d'une base
    d'avant 0.40.0 (`ensure_holder_reward_index`, marqueur `i`) ;
  - entrer en `closed_loop` n'est jamais bloqué par un état indisponible ;
  - total éligible sans borne de 96 bits ;
  - réserves `spool1…` exclues de l'index ;
  - montant d'une ligne comparé à la chaîne du dû ;
  - index par propriétaire des blocages et des dus ; activité (`holder_reward`)
    et wallet SDK voient les versements.
- **feat(server, B3e)**: **tâche de versement et lectures** (API 72).
  - `spawn_holder_reward_payout_task` (30 s, Coordinator seulement, jamais en
    lecture seule ; spawnée en prod et dans les deux sandbox) : par ledger,
    jusqu'à 16 versements par passage, ≤ 250 dus d'une période chacun, sans
    destinataire gelé.
  - PMS natif : le lot est réservé dans le budget d'émission partagé
    (`EmissionGate`, nouvelle voie `HolderReward`) avant de forger, relâché si
    le bloc n'est pas inscrit ; budget épuisé, les dus attendent.
  - Un lot refusé ne bloque pas les autres périodes (un budget natif épuisé
    laisse verser les actifs custom).
  - `GET /v1/holder-rewards/{asset}` ajoute les 10 dernières clôtures et les
    dus non réglés ; `GET /v1/holder-rewards` (PMS natif, politique votée) ;
    `GET /v1/wallet/{address}/holder-rewards` (blocages et dus de l'adresse,
    au plus 1 000 de chaque, `truncated` sinon ; les dus sont indexés par
    identité du destinataire, la lecture ne parcourt pas tout le registre sous
    le verrou que le consensus prend).
  - `Voie::claim` rend une `Option` (la voie `HolderReward` ne forge pas de
    `Mint`).
- **feat(consensus, B3d)**: **clôture des périodes et versement des
  récompenses**.
  - Au `ChainDay` qui termine une période (un `ChainDay` en retard les clôt
    toutes, dans l'ordre), chaque nœud recalcule les dus : taux et budget
    bornés au couloir en vigueur et à sa part de la supply à la clôture
    (décision du propriétaire) ; éligibles : blocages créés avant le début,
    bloqués jusqu'à la fin, d'au moins `min_lock_amount`, non gelés.
  - Dus exacts en entiers non bornés (`num-bigint`) : taux plein si le budget
    suffit, sinon `⌊m × budget / T⌋` ; arrondi vers le bas aux décimales de
    l'actif ; jamais au-delà du budget. Interrupteur éteint, `closed_loop` ou
    pas de couloir : clôture vide, raison à l'appui.
  - `PlainPayload::HolderRewardPayout { asset_id, start_day, lines }`,
    Coordinator seulement, ≤ 250 lignes : chaque ligne est exactement un dû non
    réglé ; aucun destinataire gelé ; `max_supply` d'un actif custom sous son
    verrou d'émission ; kill-switch `mint_enabled` (`5031`). Dus réglés
    atomiquement au commit-point (anti-rejeu).
  - Clôtures (vides comprises : la dernière d'un actif dit jusqu'où il est
    clôturé) et dus : RAM autoritaire + `WriteBatch` du bloc, rechargés au
    démarrage (préfixes `k`, `u` du CF `transfer_limits`).
- **feat(consensus, B3c)**: **index des blocages** et état RAM autoritaire
  des récompenses.
  - Tout output créé avec `locked_until` et sans condition de dépense (ou
    `PubKey`) est indexé, dans tout actif, interrupteur allumé ou non :
    `{txid, index, actif, adresse, montant, locked_until, jour de création,
    dépensé}`. Crochet unique à l'application du delta UTXO dans
    `persist_block` (payloads clairs et chiffrés), sous le verrou du jour.
  - Un `ChainDay` retire ce qui ne peut plus compter pour une période ouverte
    (dépensé, ou débloqué avant le jour).
  - Calendriers et index : RAM autoritaire, mutations dans le `WriteBatch` du
    bloc (`HolderRewardWrites`), rechargement au démarrage ; rechargement
    illisible ⇒ toute opération de récompense refusée. Les calendriers de B3b
    ne s'écrivent plus hors du batch : l'inscription s'applique au
    commit-point du bloc.
  - `NetDagAdapter::holder_reward_schedule` / `holder_reward_locks` ; les
    routes lisent la RAM.
  - `ConsensusEngine::restart` (testkit) : vrai chemin de redémarrage sur le
    même RocksDB.
- **feat(consensus, B3b)**: **les autorisations du `creator` expirent**
  (décision du propriétaire, §8bis.5 de la note). Le payload et le message
  signé portent `valid_until_day` ; au-delà de ce jour du DAG, l'autorisation
  est refusée (`3086`), même si la version du calendrier n'a pas avancé. La
  route `prepare` propose le jour courant + 7 par défaut. Vecteurs golden
  recalculés hors de Rust ; garde `hr-valid-until` (64).

### Fixed

- **fix(consensus, B7h)**: **montants bornés au consensus** (DAG 3.38.0).
  - Tout montant écrit par un payload clair est refusé au-delà de 10^18,
    ainsi qu'un montant mal formé :
    - outputs créés ;
    - frais ;
    - montant brûlé, bloqué ou retiré ;
    - prix et quantité d'un `MarketSettle` ;
    - `burned` d'un `Reward`.
  - La transaction déchiffrée du chemin chiffré passe la même règle.
  - Seules les routes de transfert bornaient ; un bloc soumis par
    `/submit/block` ou reçu en P2P pouvait porter jusqu'à ~7,9 × 10^28, assez
    pour qu'une somme déborde.
  - `PlainPayload::scalar_amounts` (nouveau, `match` exhaustif) et
    `PlainPayload::outputs` portent la couverture.
  - `MAX_REQUEST_AMOUNT` des routes est désormais la constante du consensus
    (`validations::output_form::MAX_AMOUNT`).
  - Refus `output form: amount:` → `2020`.
- **fix(consensus, B7h)**: **plus d'outputs qu'aucune clé ne dépense**.
  - Un output créé doit aller vers :
    - une adresse bech32m ;
    - une pubkey secp256k1 hex de 33 ou 65 octets (au plus un `0x`, toute
      casse) ;
    - `msig1…` sous sa condition MultiSig ;
    - la réserve `spool1…`.
  - Le destinataire d'un `BridgeLock` aussi.
  - Avant, `0x0x<pk>`, une faute de frappe ou un `msig1…` sans condition
    créaient des fonds perdus.
  - Refus `output form: unspendable address:` → `2010` ; `/wallet/tx/send` →
    `2010`.
  - Les producteurs du moteur n'écrivent plus de telles adresses :
    - le registre des nœuds ignore une adresse de wallet indépensable, et la
      part du nœud revient à la trésorerie ;
    - la distribution des frais et les blocs `Reward` ne retiennent que les
      adresses de trésorerie dépensables ;
    - `validate_treasury_config` signale au boot une adresse de trésorerie
      indépensable.
  - La validation HTTP d'un destinataire (`api_fn::recipient`) est désormais
    la règle du consensus plus ses deux restrictions (pas de `spool1`, hex en
    minuscules) : tout ce que la route accepte, le bloc l'accepte. Un test
    l'épingle.
- **fix(compliance, B7h)**: **le gel couvre les clés MultiSig et HashLock**.
  - Une partie est gelée si son adresse l'est ou si une clé de son ensemble
    MultiSig l'est.
  - Une dépense est refusée si une clé qui la signe (principale ou
    cosignataire) est gelée : la clé gelée qui connaît le secret d'un HashLock
    ne dépense plus, et le membre gelé d'un ensemble bloque la sortie.
  - S'applique aux transferts clairs et chiffrés, au mint custodial, au
    `BridgeLock`, au burn et au `GameSettle`.
  - Registre lu fail-closed (`net_adapter::freeze`).
- **fix(p2p, B7h)**: **réception et connexions bornées**.
  - `Inv` et `Tips` reçus : au plus 4 096 ids distincts lus par message
    (`MAX_ANNOUNCED_IDS`).
  - Chaque écriture et chaque flush vers un pair est borné par
    `[p2p] peer_write_timeout_ms` (défaut 30 s) : un pair qui ne lit plus perd
    sa connexion et son créneau.
  - `[p2p] max_connections_per_ip` (défaut 8) est appliqué : compté avec le
    créneau de `max_connections`, rendu avec lui (`InboundSlot`). La
    constante `MAX_CONN_PER_IP`, jamais appliquée, est retirée.
  - Format des messages inchangé (`protocol_version` inchangé).

### Changed

- **test(B3b)**:
  - `pms-config` : forme, couloir, sens de gouvernance, calendrier (P+1,
    remplacement, retrait, nouvelle longueur de période), invariant
    `closed_loop` de la politique native ;
  - `pms-types-payload` : message canonique (vecteurs golden calculés hors de
    Rust), chaque champ lié ;
  - `pms-core/tests/holder_reward_policy_test.rs` (7 tests sur le vrai
    `persist_block`) : calendrier, rejeu, intrus, falsification, autre ledger,
    jour déclaré, couloir, `closed_loop`, politique native gouvernée et arrêtée
    à l'entrée en `closed_loop`, écriture de calendrier perdue, ledger custom ;
  - `pms-server/tests/holder_rewards_e2e.rs` (sandbox, routes réelles, vraie
    tâche du jour du DAG) ; helper sandbox `govern_tier_on` ;
  - 12 gardes de plus dans `scripts/prove-guards-red.sh` (63).
  - B3c : `pms-core/tests/holder_reward_index_test.rs` (indexation, MultiSig
    exclu, dépense, purge, actif custom, blocage expiré, redémarrage) ; le
    calendrier passe un redémarrage ; 6 gardes de plus (70).
  - B3d : `pms-config` (dus exacts au-delà de 96 bits, prorata, arrondi,
    couloir à la clôture, périodes à clôturer) ;
    `pms-core/tests/holder_reward_payout_test.rs` (3 tests : prorata ½, blocage
    pris en cours de période, débloqué avant la fin, sous le minimum, gelé ;
    versement exact, refus, rejeu ; `ChainDay` en retard ; couloir resserré ;
    clôture vide ; PMS natif ; kill-switch ; redémarrage) ; 12 gardes de plus
    (82).
  - B3e : `pms-server/tests/holder_rewards_task.rs` (non ignoré : la vraie
    tâche, les vraies routes, le vrai budget d'émission — versement exact une
    fois, lecture seule, budget natif réservé puis épuisé, actif custom versé
    quand même) ; e2e sandbox `holder_rewards_are_paid_by_the_running_task`
    (la tâche de fond verse, sans appel direct) ; revue de sécurité : règle
    d'éligibilité testée (saisie le dernier jour), réserve non indexée,
    remplissage de l'index depuis le set UTXO ; 6 gardes de plus (88).
  - Revue de sécurité de la phase : config périmée sous course, arrêt à
    l'entrée en `closed_loop`, idempotence du crochet natif, jour porté par le
    bloc, `ChainDay` avec une politique native — corrigés ; expiration des
    autorisations, durabilité hors `WriteBatch`, ordre des verrous pour B3d —
    notés au §9 de la note.
- **docs(B3b)**: `docs/HOLDER_REWARDS_B3.md` §4bis (livré) et §9 (point ouvert
  pour B3d : couloir resserré après l'inscription), fiche
  `documentation/features/holder-rewards.md`, codes `3085`/`3086` dans
  `documentation/api/error-codes.md`, `journey-map.html` (parcours « inscrire la
  politique de récompense d'un actif »).
- **docs(config)**: la doc de `ConfigUpdate::SetGamePolicy` était collée sur
  `SetAuthority` ; remise à sa place.

- **test(security, B7h)**:
  - `output_form_test.rs` (4 tests sur le vrai `persist_block` et la
    validation du chemin chiffré) ;
  - 4 tests P2P sur le vrai `Server::run` dans `p2p_limits.rs` ;
  - le test B7g `0x0x` asserte le refus à la création, et la règle de dépense
    à préfixe unique passe dans un test unitaire d'`ownership` ;
  - la saisie à `2 × Decimal::MAX` est refusée par la borne.
  - `prove-guards-red.sh` : 10 gardes de plus, `frozen-sender` et
    `frozen-recipient` recalées sur le nouveau code, 51 gardes. L'expéditeur
    gelé est désormais refusé deux fois (adresse de l'input et clé qui
    signe) ; chaque garde a son test qui ne passe que par elle (dépense
    MultiSig par un membre non gelé, HashLock signé par une clé gelée).
- **test(fixtures, B7h)**:
  - `pms_testkit::test_addr(name)` donne une adresse bech32m dépensable et
    déterministe ;
  - les tests qui payaient des adresses inventées (`"8e1recipient"`,
    `"dummy-address-for-test"`, `"0xdeadbeef"` comme destinataire de bridge)
    l'utilisent ;
  - le test custodial « près de Decimal::MAX » asserte désormais la borne,
    puis le plafond de supply à 10^18 + 1.
- **fix(infra)**: `scripts/run-tests.sh` passe `--no-fail-fast`. Avant, le
  premier binaire de test rouge d'un crate arrêtait les suivants : leurs échecs
  n'apparaissaient qu'au run d'après.
- **docs(security)**: `docs/SECURITY_B7.md` §5 — les restes fermés en 0.40.0,
  ceux encore ouverts.
- **docs(B3a)**: `docs/HOLDER_REWARDS_B3.md`, note de conception des
  récompenses aux détenteurs (en attente de l'accord du propriétaire sur ses
  choix §8).
- Versions : logiciel 0.40.0, `DAG_VERSION` 3.38.0, `API_VERSION` 70 ;
  `CURRENT_VER` et `protocol_version` inchangés.

---

## [0.39.0] - 2026-12-22 — Preuve de passif (B5) et performance (B6)

### Added

- **feat(liabilities, B5)**: **preuve de passif** (note
  `docs/LIABILITIES_B5.md`, fiche [[liabilities-proof]]).
  - Chaque `ReserveSnapshot` porte un engagement signé : une racine d'arbre
    de Merkle à somme par actif, son total et son nombre de feuilles.
  - Un solde agrège une `address_identity` : les formes bech32m et pubkey hex
    d'une clé font un seul solde, comme pour le gel.
  - **Chaque solde est découpé en 2 à 4 parts** de montants aléatoires, une
    feuille par part, à des positions pseudo-aléatoires.
    - Le découpage est dérivé du sel privé du snapshot.
    - Aucune preuve ne montre le solde d'un autre utilisateur. Sur 200
      détenteurs, aucune des 6 000 sommes de frères n'est un solde réel.
    - Le nombre de feuilles ne donne pas le nombre de détenteurs.
  - Un nonce par part, dérivé du même sel, cache les identités voisines.
  - Le moteur calcule `state_root`, supply et arbres dans **une seule passe**
    sur le même instantané RocksDB.
- **feat(crate)**: nouvelle crate `pms-liabilities`, sans `pms-storage` ni
  `pms-core`.
  - Contenu : format versionné, arbre, engagement, preuves, fichier JSON
    Lines, et le binaire `pms-liabilities-verify` (`proof` pour un
    détenteur, `snapshot` pour un auditeur).
  - Codes de sortie : `0` vérifié, `1` refusé (raison affichée), `2` usage.
- **feat(api)**: deux routes, `API_VERSION` 69.
  - `GET /v1/liabilities/latest` est **toujours publique**, même sous
    `closed_loop`, et ne publie que `block_id`, `computed_at_ms`, `version`
    et `commitment_id`, l'empreinte SHA-256 de l'engagement signé. Aucun
    wallet, solde, total, nombre de détenteurs ni actif n'est public. Elle
    répond `404/3040` tant qu'aucun snapshot ne porte d'engagement.
  - `GET /v1/wallet/{address}/liabilities/proof` est une lecture de
    propriétaire sous `closed_loop`. Elle rend l'engagement complet et les
    preuves de toutes les parts, ou `proofs: []` pour un solde nul.
  - `/v1/reserves/latest` et `POST /admin/reserves/snapshot` renvoient aussi
    `liabilities`.
- **feat(config)**: `[reserves] liabilities` (défaut `true`) et
  `liabilities_retain` (défaut 3), déclarés dans les configs testnet et
  mainnet. `enabled` reste `false`.
- **feat(storage)**: fichiers de snapshot dans
  `<données>/liabilities/<prefix>/<block_id>.jsonl`, sur le volume des
  données, via `RocksStore::data_sibling_dir`, partagé avec `backups/`.
  - Le fichier est écrit **avant** l'ancrage. S'il ne s'écrit pas, rien n'est
    ancré. Si l'ancrage est refusé, le fichier temporaire est supprimé.
  - Les `.tmp` orphelins sont nettoyés à la publication suivante.
  - Le dernier arbre reste en cache. Après un redémarrage, il est rechargé
    depuis le fichier une seule fois, et revérifié contre l'engagement ancré.
- **test(liabilities)**: `scripts/liabilities-reference.py`, une
  implémentation de référence indépendante, écrite depuis la spécification.
  Elle fournit les racines attendues des tests.
  - `pms-liabilities` : 11 tests, dont un proptest, plus 2 tests qui lancent
    le vrai binaire.
  - `liabilities_consensus_test` : 4 tests sur le vrai `persist_block`.
  - `dag_sandbox::test_liabilities_proof_end_to_end`.
  - `closed_loop_profile::reads_and_peers_are_gated` : racine publique,
    preuve réservée au propriétaire (`1001`, `1060`, `1050`, puis `200`).
  - `prove-guards-red.sh` : 15 gardes `liab-*` de plus, 41 au total.

- **perf(B6)**: **banc de performance reproductible**.
  - Fichiers : `crates/pms-server/tests/perf_b6.rs` et
    `scripts/perf-b6.sh`.
  - Le moteur est complet, en process, en profil `closed_loop`, sur 1 à 4 M
    d'UTXOs préchargés (64 adresses chaudes, jusqu'à 1 M de détenteurs).
  - La charge est en boucle ouverte : la latence se compte depuis l'heure
    prévue.
  - Scénarios :
    - `engine` : `persist_block` ;
    - `http` : `POST /wallet/tx/send` avec une clé API ;
    - `game` : profil B1, lots `prepare` et `settle` plus les transferts ;
    - `snapshot` : la preuve de passif B5.
  - Rapport : `docs/PERF_B6.md`. Rapports bruts dans `docs/perf-b6/`.
  - Chiffres sur un M4 Pro :
    - moteur : ≈ 25 000 tx/s, limité par l'écriture RocksDB de fond ;
    - HTTP : ≈ 14 500 à 15 000 tx/s, limité par le CPU ;
    - 4 000 tx/s tiennent sur les trois chemins ;
    - **le disque est le vrai plafond d'un débit soutenu** : ≈ 4,1 Ko par
      transfert sur le chemin de production (2,7 Ko en clair), jamais
      élagués ; 4 000 tx/s, c'est ≈ 1,4 To par jour.
- **feat(storage, B6)**: `[rocks] max_total_wal_size_mb`, le plafond du WAL
  de RocksDB.
  - Défaut : **1024 MB**, dans le code et en clair dans `config.testnet.toml`
    et `config.mainnet.toml`. Toute config qui ne le précise pas (`prod`,
    `vps-test`, le modèle d'opérateur) reçoit donc aussi le plafond.
  - `0` rend la valeur de RocksDB, le comportement d'avant.
  - Mesuré : 20 Gio de WAL sans plafond, ≤ 750 Mio avec, débit inchangé.
  - Garde : `wal_cap_defaults_to_1024_and_is_set_in_deployed_configs`.
  - Le banc le fait varier avec `PERF_WAL_MB` (champ `SandboxOptions::max_total_wal_size_mb`).

### Changed

- **feat(consensus, B5)**: `DAG_VERSION` 3.37.0 (MINOR, sans effacement,
  sans changement de schéma).
  - Le champ optionnel `ReserveSnapshot.liabilities` est absent du JSON quand
    il vaut `None` : les anciens blocs gardent leur id.
  - Quand il est présent, le consensus exige :
    - une forme valide (version 1, racines en hex minuscule, totaux
      canoniques > 0, actifs triés et uniques) ;
    - le réseau du bloc ;
    - une signature par le signataire du bloc (high-S refusée) ;
    - des totaux égaux à `total_supply`, hors actifs à supply nulle.
- **fix(security, B5 review)**: la revue de sécurité de B5 a relevé deux
  points, corrigés avant la version.
  - **Deux snapshots simultanés pouvaient ancrer une racine sans fichier.**
    Le cas : la tâche périodique et `POST /admin/reserves/snapshot` en même
    temps ; la publication de l'un effaçait le fichier en cours de l'autre.
    Corrigé :
    - un verrou par ledger, l'appel admin concurrent reçoit `409` ;
    - le pointeur n'avance qu'avec un fichier publié ;
    - un `.tmp` orphelin dont le bloc est ancré est récupéré, sinon il est
      supprimé.
  - **Une preuve n'était pas liée à la racine publiée.** Le `block_id` n'est
    pas signé : un engagement signé mais jamais ancré se vérifiait.
    - `pms-liabilities-verify proof --latest <GET /v1/liabilities/latest>`
      exige l'engagement exact (`NotPublished` sinon).
    - Sans `--latest`, le bloc est affiché comme « revendiqué ».
  - Demande du propriétaire, avant le merge : aucun wallet public.
    - L'endpoint public est réduit à l'empreinte de l'engagement.
    - Les soldes sont découpés en parts.
    - 2 gardes de plus (`liab-all-shares`, `liab-share-bounds`).
  - **Revue de sécurité du découpage** : deux points moyens, corrigés.
    - **Arrondi silencieux.** `rust_decimal` arrondit au lieu d'échouer
      au-delà de 96 bits de mantisse : 7 × 10²⁸ + 0,5 donne 7 × 10²⁸. Avec
      des parts à 8 décimales, un actif de supply ≥ 7,9 × 10²⁰ aurait fait
      arrondir les sommes de l'arbre, et le consensus aurait refusé tous les
      snapshots du ledger. Correctifs :
      - l'échelle des parts est bornée par le total de l'arbre
        (`share_scale`) ;
      - toute somme passe par `exact_add`, qui refuse un arrondi, dans
        l'arbre, le vérificateur et la supply ;
      - le moteur vérifie avant de forger le bloc que chaque arbre totalise
        la supply.
    - **Fuite par `/v1/reserves/latest`.** Cette route servait encore les
      racines et le nombre de feuilles aux clés API. Elle ne sert plus que
      l'empreinte.
    - 3 gardes de plus (`liab-exact-add`, `liab-share-scale`,
      `liab-trees-cover-supply`).
- **fix(reserves)**: un montant d'UTXO illisible ou une supply qui déborde
  fait échouer le snapshot. Avant, le montant comptait pour zéro dans le
  total ancré.
- **docs**:
  - `docs/CLOSED_LOOP.md` : nouvelle section « Checking that your balance is
    counted », et la racine ajoutée aux lectures publiques ;
  - `trust-model` : ce qu'un détenteur vérifie seul sous `closed_loop` ;
  - fiches `launch-profile`, `protocol-primitives`, `error-codes` ;
  - nouveau parcours `verify-balance-is-counted` dans `journey-map.html`.

## [0.38.0] - 2026-12-21 — Sécurité (B7)

### Added

- **docs(security, B7a)**: `docs/SECURITY_B7.md`, note de conception de B7.
  - Inventaire au 2026-12-20 :
    - deux des quatre tests du chemin chiffré sont refusés pour une autre
      raison (`fee: "0"`), et aucun n'affirme de code ;
    - un gel est contournable par l'autre forme d'une même adresse ;
    - le cache des gels démarre vide si son chargement échoue, et le mode
      restreint s'ouvre sur une config illisible ;
    - les plafonds d'inputs et d'outputs ne sont pas appliqués en production ;
    - l'arithmétique `Decimal` des contrats n'est pas vérifiée ;
    - les erreurs de `wallet_send_tx` laissent fuir l'état interne ;
    - résidus P2P ; refus high-S non épinglé ; aucun test de propriétés.
  - Décision pour chacun, découpage B7a→B7g, versions touchées.
- **feat(api, B7b)**: **codes stables sur les transactions**
  (`API_VERSION` 68).
  - `POST /wallet/tx/send`, `POST /v1/tx/prepare` et le refus de validation
    de send-simple répondent `{"code", "message"}` au lieu d'un JSON ad hoc.
  - Codes :
    - `2020` montant ;
    - `2050` montants déséquilibrés ;
    - `3001` solde insuffisant ;
    - `3060` gel ;
    - `3080` input dépensé, inconnu ou dupliqué : divergence d'état côté
      client, il faut oublier l'UTXO ;
    - `3081` time-lock ;
    - `3082` destinataire non accepteur ;
    - `3083` frais sous le minimum ;
    - `3084` autre règle ;
    - `4001` signature, ownership, MultiSig ou HashLock non satisfaits.
  - Les statuts changent en conséquence (`409`, `422`, `401` au lieu de
    `400`/`403`).
  - Les messages publics sont vagues, et un test vérifie qu'aucun outpoint,
    adresse ou montant n'y apparaît.
  - Mécanisme : `NetDagAdapter::validate_txutxo_full` renvoie un
    `TxRejection { kind, detail }` typé. Le `kind` choisit le code, la raison
    du consensus reste dans les logs et dans `persist_block`.
- **fix(api, B7b)**: `POST /v1/wallet/tx/send` est maintenant servi (même
  handler et mêmes couches que `/wallet/tx/send`). C'est le chemin qu'emploie
  `client.send()` du SDK, qui recevait un `404` faute de route. La CLI
  (`pms_utils::send_tx_http_to`) affiche le code et le message des refus.
- **security(api, B7b)**: `POST /v1/tx/prepare` ne renvoie plus
  `insufficient balance: available=X` pour une adresse `from` quelconque. Avant,
  n'importe quel appelant lisait ainsi le solde d'un tiers. Le refus est
  maintenant `3001`, vague.
- **test(B7b)**: les tests d'audit du chemin chiffré (`wallet_send_tx_e2e`)
  sont réparés.
  - Chaque test paie maintenant un vrai frais, affirme le **code**, et vérifie
    les deux soldes. Le doublon d'input et le time-lock étaient auparavant
    refusés pour frais nul, quelle que soit la garde. Le test de l'émetteur
    gelé était, lui, refusé par le contrôle du destinataire, à cause du rendu
    de monnaie vers l'émetteur.
  - Nouveaux tests : MultiSig 2-of-2 et HashLock sur le chemin chiffré, avec
    un témoin accepté dans chaque cas.
  - Nouveau test `spend_conditions::a_duplicated_input_is_refused_by_validation`
    pour le dédoublonnage seul. Le doublon a deux couches de protection : la
    validation et la claim du commit-point.
- **simplify(B7b)**:
  - Les refus « course perdue sur un input » (`DOUBLE_SPEND_REJECTION`,
    `INPUT_UNAVAILABLE_REJECTION`, constantes de pms-core) sont classés en
    `3080` par `from_consensus_rejection` : sur toutes les routes
    (`/wallet/tx/send`, send-simple, `/submit/block`), pas sur une seule.
  - La table `ValidationError → TxRejectKind` est exhaustive : une nouvelle
    variante doit recevoir son code.
  - `resolve_scope` classe `/v1/wallet/tx/send` en portée `wallet`. Sans ça,
    l'alias tombait dans `/v1/wallet/` (portée `nft`) : une clé `wallet`
    était refusée et une clé `nft` acceptée.
  - `pms_testkit::sign_tx_condition` est partagé par les tests MultiSig et
    HashLock des deux chemins.
- **security(consensus, B7c)**: **le gel porte sur l'identité d'une adresse**
  (`DAG_VERSION` 3.36.0).
  - La faille, vue sur le vrai `persist_block` avant le correctif : une
    adresse gelée sous sa forme bech32m dépensait l'UTXO qu'elle détenait
    sous sa forme pubkey hex (`Inserted`), et pouvait y recevoir des fonds.
    Les deux formes ont la même `address_identity` et possèdent les mêmes
    UTXO, mais le gel comparait la chaîne brute.
  - Correctif : `frozen_set` devient `identité → formes gelées`. Le contrôle,
    le gel, le dégel et `get_freeze_entry` passent par l'identité. Geler une
    seconde forme d'une identité gelée est refusé (« already frozen »), et
    dégeler n'importe quelle forme dégèle l'identité. La CF
    `compliance_frozen` reste indexée par la forme gelée, donc pas de
    changement de schéma.
  - `address_identity`, `pubkey_hash20` et `decode_address` descendent dans
    `pms-types-transaction` (source unique, sous la couche de stockage).
    `pms-core` et `pms-wallet` les ré-exportent sous les mêmes chemins.
- **security(boot, B7c)**: un ledger dont les gels ne se lisent pas refuse
  de démarrer. Avant, `load_frozen_cache` qui échouait ne faisait que logger
  un avertissement, et le nœud tournait avec un ensemble vide ou partiel.
  Le chargement est maintenant en tout ou rien.
- **security(consensus, B7c)**: le mode restreint global refuse le transfert
  quand la config gouvernée est illisible, au lieu de l'ouvrir. Le refus
  vaut au persist et dans la validation en clair des handlers chiffrés,
  avec le code `3084`.
- **perf(simplify, B7c)**: `is_frozen` répond `false` sur une seule lecture
  atomique quand rien n'est gelé (le cas normal), sans dériver l'identité.
  `freeze_address` vérifie et insère en un seul `entry()`.
- **test(B7c)**: `pms-core/tests/freeze_identity_test.rs` (vrai
  `persist_block`, toutes les formes ; mode restreint sur config illisible) et
  `pms-ledger/tests/multi_ledger_test.rs::a_ledger_with_unreadable_freezes_refuses_to_start`.
  Chacun a été vu rouge avant son correctif, et `prove-guards-red.sh` couvre
  maintenant 9 gardes, toutes prouvées. Le séparateur du script passe à `~`,
  car `|` apparaît dans les closures.
- **security(consensus, B7d)**: **plafonds de taille d'une transaction
  appliqués en production.**
  - Avant, `max_inputs` / `max_outputs` / `max_tx_bytes` (64 / 64 / 64 Kio)
    n'étaient vérifiés que par le validateur hérité, retiré du chemin chaud.
    En production, seuls les 64 Kio du payload bornaient une transaction. Sur
    le chemin chiffré, la vérification ECDSA de chaque input tournait avant
    tout plafond, sur un corps HTTP jusqu'à 1 Mio.
  - Maintenant :
    - `check_tx_shape` (inputs et outputs) est vérifié au consensus pour toute
      `TxUtxo` ;
    - `check_tx_bytes` est vérifié à l'entrée des handlers chiffrés
      (`validate_txutxo_full`), avant toute signature ou lecture d'UTXO ;
    - sur le chemin clair, la taille reste bornée par le plafond du payload,
      ce qui évite de sérialiser la transaction sur le chemin chaud ;
    - nouveau code `2041` (`413`).
  - `POST /admin/consolidate-utxos` est borné au plafond du consensus (au
    lieu de 256), sinon le consensus aurait refusé la consolidation.
- **security(api, B7d)**: **plus de panique de dépassement `Decimal`.**
  - Le moteur de contrats calcule en arithmétique vérifiée.
    `evaluate_transfer` renvoie une erreur (`2020`) au lieu de paniquer ou
    de sauter le frais en silence. Un `MintNative` qui déborde ne mint rien.
  - `/v1/tx/prepare`, `/v1/estimate-fee` et send-simple refusent un montant
    au-delà de `10^18` (`2020`). Avant, `Decimal::MAX` faisait paniquer le
    calcul des frais (`500`).
- **simplify(B7d)**:
  - Un seul `utxo_rejection` construit les refus de validation : la nature du
    refus vient de `tx_reject_kind`, même pour les plafonds.
  - `check_tx_shape` passe avant la résolution du demurrage.
  - `TransferFeeError` typée : `Overflow` donne `2020` (montant de
    l'appelant), `InvalidFormula` donne `9999` (contrat mal configuré, en
    log).
  - `tx_helpers::parse_request_amount` est le parseur unique de `tx/prepare`
    et de send-simple, ce qui supprime le `{"error"}` ad hoc. Send-simple
    borne le montant **avant** sa cotation de gaz : la formule sponsorisée
    multipliait le montant sans vérification.
- **test(B7d)**:
  - `pms-core/tests/tx_size_caps_test.rs` passe par le vrai `persist_block` :
    65 inputs ou 65 outputs sont refusés, 64 inputs sont acceptés. À l'entrée
    chiffrée, une transaction trop grosse, aux signatures fausses et aux UTXO
    inexistants est refusée pour sa taille.
  - Deux tests de dépassement dans `pms-contracts`.
  - `wallet_send_tx_e2e::absurd_amounts_are_refused_not_overflowed`.
  - `prove-guards-red.sh` prouve maintenant **14 gardes**.
- **security(p2p, B7e)**: **`max_connections` est appliqué, en TCP comme en
  TLS.** Avant, le listener TCP ne prenait aucun créneau : il regardait
  seulement s'il en restait. Le listener TLS rendait le sien dès que les
  tâches du pair étaient lancées, si bien que la limite ne bornait rien. Une
  admission commune (`Server::admit_inbound`) prend maintenant le créneau avant
  tout octet lu ou toute poignée de main TLS, et la connexion le tient jusqu'à
  sa fin.
- **security(p2p, B7e)**: **le listener TLS applique la liste blanche**
  (`strict_whitelist` + `allowed_peer_ips`). Elle est vérifiée avant la
  poignée de main TLS, comme en TCP. Aucune config livrée ne change de
  comportement : seul `config.prod.template.toml` active la liste, et sa liste
  vide admet tout le monde.
- **security(p2p, B7e)**: **la poignée de main TLS d'un pair entrant est
  bornée à 5 s** (`TLS_ACCEPT_TIMEOUT_MS`). Avant, une socket muette gardait
  son créneau indéfiniment.
- **fix(p2p, B7e)**: **une connexion terminée quitte la table des pairs et rend
  son créneau.** La fin de lecture (EOF ou erreur) ne retirait pas le pair : un
  pair qui fermait seulement son sens d'écriture gardait son entrée dans
  `peers` et sa tâche d'écriture pour toujours. Maintenant la fin de lecture
  retire le pair par son numéro de connexion (`PeerState::conn_id`, pas par
  l'adresse). L'écriture vide sa file, au plus 2 s, ce qui laisse passer un
  refus motivé, puis s'arrête.
- **security(p2p, B7e)**: **`GetBlocks` sert au plus 512 blocs, sans doublon,
  et `GetTips` au plus 128 tips par ledger.** Avant, un pair pouvait demander
  des milliers d'ids, ou 600 fois le même, et recevoir autant de blocs. Le
  format des messages ne change pas : `protocol_version` est inchangé.
- **simplify(B7e)**:
  - Les trois boucles d'acceptation (TLS, `listen`, `listen_ready`) partagent
    `accept_next` et `accept_plain`.
  - Une seule règle de liste blanche (`Server::whitelist_refuses`) sert à
    l'admission entrante et à `dial`. La connexion sortante ne prend pas de
    créneau entrant.
  - Il n'y a plus qu'un seul nettoyage, dans la tâche de lecture. Elle se
    termine aussi dès que l'écriture s'arrête (socket cassée), au lieu de
    garder le créneau jusqu'à 60 s d'inactivité.
  - `GetBlocks` ne copie que les ids nouveaux : au plus 512 copies, même pour
    une ligne de 10 Mio remplie du même id.
- **test(B7e)**: `pms-server/tests/p2p_limits.rs`, 7 tests sur le vrai
  `Server::run`, en TCP et en TLS avec un certificat auto-signé :
  - créneaux tenus puis rendus ;
  - pair à demi fermé qui quitte la table ;
  - liste blanche en TLS, avec un témoin admis ;
  - socket muette libérée en 5 s ;
  - `GetBlocks` (600 ids donnent 512 blocs, 600 fois la genèse en donne 1) ;
  - `GetTips` (`limit` de 1 000 000 donne 128 tips, `limit` de 5 en donne 5).

  Outils de test dans `pms-testkit` :
  - `spawn_node_rocks_with_extras` et `NodeExtras` (TLS du listener, mode
    single-writer) ;
  - `self_signed_tls` (`rcgen`, dépendance de test seulement) ;
  - `RawPeer::connect_tls` et `RawPeer::half_close`.

  `prove-guards-red.sh` prouve maintenant **21 gardes**.
- **test(security, B7f)**: **la conservation de la valeur par actif est
  vérifiée par des tests de propriétés `proptest`**, sur les deux chemins de
  persistance.
  - Chemin clair (`pms-core/tests/conservation_props.rs`, 256 cas, vrai
    `persist_block`) : transactions générées sur PMS natif, `gold` et
    `silver`, honnêtes ou altérées. Les altérations : sortie gonflée, réduite,
    retirée ou changée d'actif (dont `copper`, jamais minté), et input
    dupliqué. Le verdict doit suivre la règle écrite dans le test (aucune
    valeur créée, natif `Σout ≤ Σin`, token `Σout = Σin`). L'état réel doit
    suivre aussi : supply par actif, soldes au 10⁻⁸ près, inputs dépensés ou
    intacts. Avec la graine fixe, 148 acceptées et 108 refusées ; dix sorties
    gonflées passent à juste titre, couvertes par le frais brûlé.
  - Chemin chiffré (`wallet_send_tx_e2e::encrypted_path_conserves_value_per_asset`,
    32 cas, vrai `/wallet/tx/send`) sur PMS natif et `gold`. Une transaction
    honnête est acceptée et l'état bouge exactement. Une transaction altérée
    est refusée avec son code (`2050`, `3080` ou `3083`) et rien ne bouge.
  - La graine est tirée et affichée à chaque passe ; `PROPTEST_RNG_SEED` la
    rejoue.
- **test(security, B7f)**: **le refus des signatures high-S est épinglé**
  (F8). `pms_testkit::high_s_b64` et `high_s_hex` fabriquent la jumelle
  `(r, n − s)` d'une signature valide, vérifiée comme étant la même
  signature. Elle est refusée par :
  - la signature détachée ;
  - les unlocks d'une transaction (1 et 4 inputs), à l'unité et au vrai
    `persist_block` ;
  - la signature d'un bloc au vrai `persist_block` ;
  - la liste signée des trésoreries ;
  - `/wallet/tx/send` (`401/4001`) et `/submit/block` (`401`).

  La forme basse est acceptée à chaque fois. Le refus vient de `k256` 0.13.4 :
  ces tests épinglent la bibliothèque.
- **infra(test, B7f)**:
  - `pms_testkit::props_config` et `props_config_with` : graine reproductible,
    nombre de cas, réduction bornée à 64 pas.
  - `pms_testkit::run_props` : lanceur partagé des deux propriétés.
  - `high_s_twin_b64` : jumelle high-S vérifiée.
  - `make_test_ctx_with_settings` : réglage des `Settings` de l'API par
    l'appelant (nœud Coordinator, limiteur HTTP).
  - Dépendance de test `proptest` 1.12, déclarée dans
    `[workspace.dependencies]`.
  - `prove-guards-red.sh` compile d'abord (`cargo test --no-run`). Une
    neutralisation qui ne compile pas est signalée « non prouvée » au lieu de
    compter comme rouge ; la première version de la garde du delta chiffré
    tombait dans ce cas. Le script fixe aussi la graine `proptest` et
    désactive la réduction.
  - Quatre gardes nouvelles : conservation par actif, pas d'actif sans input,
    inputs dépensés dans le delta chiffré, plancher de frais du handler
    chiffré. Le script prouve maintenant **25 gardes**.
- **security(consensus, B7g)**: **revue de sécurité de la branche : un
  contournement du gel refermé.**
  - Le défaut : la dépense d'une sortie pubkey-hex retirait **tous** les
    préfixes `0x`, alors que l'identité d'adresse (qui porte le gel) n'en
    retirait qu'un. Une sortie `0x0x<pk>` était donc dépensable par `pk` sans
    être son identité : une identité gelée s'y faisait payer puis la
    dépensait. Reproduit au vrai `persist_block`.
  - Le correctif : une seule normalisation, `strip_hex_prefix` (un préfixe
    `0x`/`0X` au plus), sert à `address_identity` et à
    `unlock_matches_address`. Une sortie `0x0x<pk>` n'appartient plus à aucune
    clé, et une sortie `0X<pk>`, jusque-là indépensable, revient à `pk`.
  - Règle de `DAG_VERSION` 3.36.0, pas encore publiée. Aucun wallet ni SDK ne
    produit ces formes.
  - Test `freeze_identity_test::a_frozen_key_cannot_spend_through_a_repeated_0x_prefix`,
    vu rouge avant le correctif.
  - Les autres remarques de la revue sont listées dans
    `docs/SECURITY_B7.md` §5.
- **infra(test, B7g)**: `prove-guards-red.sh` compile maintenant dans le
  `target/` du dépôt, sans compilation incrémentale. Son ancien cache par
  défaut, `/tmp/dag-pms-target`, sur le disque système, avait atteint
  205 Gio et rempli ce disque. La garde `spend-prefix-matches-identity` porte
  le total à **26 gardes prouvées**.
- **docs(B7g)**:
  - `documentation/trust-model.md` : ce que le moteur vérifie sur chaque
    transaction, et la limite assumée du chemin chiffré (validé par le seul
    Coordinator).
  - MOC (logiciel 0.38.0, entrée « Audit B7 »).
  - `docs/SECURITY_B7.md` §5 : revue de la branche et restes hors périmètre.
- **infra(test, B7b)**: `scripts/prove-guards-red.sh` neutralise chaque garde
  dans la copie de travail, exige que son test échoue, puis restaure le
  fichier. Six gardes sont prouvées : dédoublonnage, gel de l'émetteur, gel du
  destinataire, time-lock, MultiSig, HashLock. Le script a trouvé le test creux
  de l'émetteur gelé.

## [0.37.0] - 2026-12-20 — Garde des clés : clé chaude + autorité froide (B4)

### Added

- **docs(key-custody)**: `docs/KEY_CUSTODY.md`, note de conception de B4. Elle
  dresse l'inventaire des rôles de la clé Coordinator (signature de tous les
  blocs, autorité de tous les payloads privilégiés, X25519, racine des shards)
  et de ses copies en clair (`coordinator.key`, `node.key`, `coordinator.json`
  avec mnémonique, `treasury-keys/`, sauvegarde locale, lecture de la clé
  privée par `supply.rs`). Elle justifie avec les chiffres des fournisseurs
  pourquoi un HSM par bloc est infaisable (YubiHSM 2 ≈ 14 sig/s, AWS KMS
  1 000 req/s et ≈ 5 000 $/jour à 4 000 tx/s). Elle fixe l'architecture :
  clé chaude bornée par le protocole et autorité froide M-of-N par ledger,
  vérifiée au consensus pour les desserrages de gouvernance, rotations,
  transferts de ledger, saisies et renversements, `BridgeMint` et inscriptions
  d'accepteurs. Elle prévoit une rotation de récupération signée par la
  nouvelle clé, la séparation des secrets dérivés sans changement d'adresse,
  un backend PKCS#11 et un exercice de restauration. SLIP-39 et le secondaire
  en lecture sont seulement décrits.

- **feat(key-custody, B4b)**: passphrase de l'enveloppe lue dans un **fichier**
  — `PMS_COORDINATOR_KEY_PASSPHRASE_FILE` (secret Docker monté en lecture seule,
  permissions vérifiées, seul le saut de ligne final retiré). La variable
  directe `PMS_COORDINATOR_KEY_PASSPHRASE` reste acceptée hors mainnet ; les
  deux à la fois sont refusées (`pms-wallet/src/node_key.rs`).
- **feat(key-custody, B4b)**: politique de démarrage de la clé du nœud
  (`pms-server/src/node_identity.rs`, appelée par `bin/main.rs`). Une enveloppe
  configurée mais absente fait refuser le démarrage (il n'y a plus de repli
  silencieux sur le `node.key` en clair). En **mainnet** : seule l'enveloppe
  est acceptée, une clé claire posée à côté fait refuser le démarrage, la
  passphrase doit venir d'un fichier, et les permissions 0600/0400 sont imposées
  quel que soit `strict_key_permissions`.
- **feat(tools-cli, B4b)**: `gen-coordinator --sealed` génère la clé
  directement dans une enveloppe (jamais écrite en clair, relue avant d'écrire
  la clé publique) et un `coordinator.json` **public** (adresse, clés publiques,
  ni clé privée ni mnémonique). `treasury-sign` et `rotate-coordinator-key`
  acceptent une enveloppe ; `encrypt-coordinator-key` lit la passphrase dans un
  fichier, exige 12 caractères et vérifie que l'enveloppe rouvre.
- **feat(deploy, B4b)**: `scripts/lib/mainnet-key-init.sh`, lancé sur le VPS
  par `deploy-mainnet.sh`. Il crée la passphrase une seule fois (0600,
  propriétaire uid 1000), scelle la clé, signe la trésorerie avec l'enveloppe
  et supprime les copies claires héritées (`node.key`, `coordinator.key`,
  `treasury-keys/`). Il refuse de remplacer une clé en service sans Clean
  Reset.
- **test(key-custody, B4b)**: `scripts/test-mainnet-key-init.sh` (vrai chemin).
  Il rejoue l'init avec le vrai `tools-cli` dans une copie de `/opt/pms`,
  démarre le **vrai binaire en mode mainnet** sur l'enveloppe (moteur
  Coordinator, signature de trésorerie vérifiée), puis vérifie trois refus :
  copie claire, passphrase en variable, passphrase 0644.
  `crates/pms-server/tests/node_identity_boot.rs` contient 8 cas de la
  politique sur de vrais fichiers ; `pms-wallet` `node_key` contient 7 tests.
- **test(recovery, B4b)**: exercice de restauration
  `crates/pms-server/tests/recovery_drill.rs`. Un checkpoint est pris par la
  fonction de production et recopié dans un dossier vide ; le test vérifie que
  `state_root` (calcul de `ReserveSnapshot`), totaux, UTXOs et blocs sont
  identiques. Un moteur neuf démarre dessus avec la clé rechargée depuis son
  enveloppe par la vraie politique de démarrage ; il sert les mêmes soldes, se
  reconnaît Coordinator et persiste un nouveau bloc signé par cette clé. La
  sandbox gagne `SandboxOptions::{rocks_path, node_key_envelope}`.
- **feat(key-custody, B4c)**: l'identité du nœud ne donne plus accès à la clé
  de signature brute (`pms-wallet/src/identity.rs`). Le trait
  [`BlockSigner`] couvre la signature, la clé publique et le nom du backend ;
  `SoftwareSigner` (k256 en mémoire) est la première implémentation, B4d
  ajoute PKCS#11. `NodeIdentity` réunit un signataire et `NodeSecrets`, et
  remplace `Wallet` dans `AppState.node_wallet`, `Server`, `BridgeEngine`,
  `forge_and_sign_block` et la consolidation, avec les mêmes noms de méthodes.
  Plus aucun chemin du serveur ne lit `private_key_b64` de la clé du nœud.
- **feat(key-custody, B4c)**: **secrets du nœud séparés** — `NodeSecrets`
  contient la clé X25519 et les 256 graines de shards, dans une enveloppe
  distincte (AAD `pms/node-secrets/v1`, même passphrase, une enveloppe
  n'ouvre pas l'autre). `[secrets].node_secrets_encrypted_path` est le défaut
  mainnet ; `tools-cli export-node-secrets` les calcule **avec les
  dérivations v1** depuis la clé existante et vérifie qu'elles reproduisent
  sa clé X25519 et ses shards. **Aucune adresse ne change** : le test réel le
  prouve sur le vrai moteur (clé X25519 et 32 shards identiques avec et sans
  le fichier). Une rotation ne change donc plus les shards ni la clé X25519.
  Sans le fichier, le comportement d'avant est conservé : dérivation depuis la
  clé logicielle. Le moteur refuse au démarrage des secrets dont la clé X25519
  diffère de `coordinator_x25519_public_key` quand il porte la clé
  Coordinator configurée. `mainnet-key-init.sh` exporte ces secrets,
  `upgrade-mainnet.sh` exige leur présence, et la sauvegarde les rapatrie
  scellés.
- **refactor(wallet, B4c)**: `key_encryption::{seal_bytes, open_bytes}`
  (enveloppe générique liée à un domaine AAD) ; `encrypt_key`/`decrypt_key`
  s'appuient dessus, le format est inchangé et les tests existants passent
  tels quels. `shard_derivation::{shard_seed_v1, shard_wallet_from_seed}` ;
  nouvelle variante `SignError::Backend`. Le helper de test
  `forge_signed_wire_block_for_test` accepte tout `BlockSigner` (`Wallet`,
  `NodeIdentity`, `Arc<_>`).
- **simplify(B4c)**: corrections issues de la revue `/simplify` à quatre angles :
  - `Wallet` et `NodeIdentity` implémentent eux-mêmes `BlockSigner` (avec une
    implémentation générique pour `Arc<T>`), ce qui supprime l'énumération
    `ConsolidationKey` et le trait de test `TestBlockSigner` ;
  - `SoftwareSigner` garde une `SigningKey` analysée une fois, au lieu de
    décoder le base64 et de reconstruire la clé à chaque bloc ; ses signatures
    restent identiques octet pour octet à celles du wallet (RFC 6979, testé) ;
  - les secrets du nœud sont **liés à la clé publique de leur signataire**
    (dans le texte clair de la v1), et `NodeIdentity::new` refuse des secrets
    d'une autre clé : la règle devient un invariant de l'identité, et non plus
    seulement un contrôle de config ;
  - la politique de démarrage produit un signataire abstrait et une source v1
    optionnelle ; « ni fichier de secrets ni clé logicielle » devient un refus,
    prêt pour B4d ;
  - aides partagées `seal_bytes_to_file` / `open_bytes_from_file`,
    `x25519_secret_v1` et `shard_seeds_v1` (une seule extraction HKDF pour les
    256 graines) ;
  - champs privés et secret X25519 en `Zeroizing` ;
  - le journal de démarrage indique le backend et l'origine des secrets ;
  - `coordinator_x25519_public_key = ""` vaut « non configuré ».
- **test(B4c)**: `identity` (4 tests : adresses et shards inchangés,
  signature vérifiable comme celle d'un wallet, aller-retour et séparation des
  domaines, fichier tronqué refusé) ; `node_identity_boot` +2 (secrets du
  nœud fidèles aux adresses v1 ; secrets d'une autre clé ou absents refusés).
- **feat(key-custody, B4d)**: **signataire PKCS#11** (`pms-wallet/src/pkcs11.rs`,
  feature `pkcs11`, désactivée par défaut, dépendance `cryptoki` 0.12.1). La clé
  du nœud reste dans un token : le moteur ne tient qu'une session et un handle.
  - Signature : SHA-256 calculé localement, puis `CKM_ECDSA` sur le condensat
    (`CKM_ECDSA_SHA256` n'est pas offert par SoftHSM 2.6.1). La signature est
    normalisée en **low-S**, vérifiée contre la clé publique avant d'être
    émise, puis encodée en DER.
  - Au démarrage, la courbe est vérifiée (secp256k1, `CKA_EC_PARAMS`) et une
    signature d'auto-test doit être valide.
  - `import_key` importe une clé existante, non extractible et sensible, avec
    les mêmes adresses ; `generate_key` génère la clé dans le token, avec des
    secrets du nœud neufs (`NodeSecrets::generate`). Un second objet sous le
    même label est refusé.
  - Config : `[secrets.pkcs11] { module_path, token_label, key_label }`, PIN
    lu dans `PMS_PKCS11_PIN_FILE` (0600). Une seule clé de signature est
    admise : enveloppe **ou** PKCS#11. En mainnet, PKCS#11 suffit à la place
    de l'enveloppe, et le fichier de secrets du nœud est obligatoire.
  - Un moteur construit sans la feature refuse une config PKCS#11 en donnant
    la cause.
  - `tools-cli pkcs11-import` / `pkcs11-keygen`. Le `Dockerfile` accepte
    `--build-arg CARGO_FEATURES="--features bin/pkcs11,tools-cli/pkcs11"`.
- **simplify(B4d)**: corrections issues de la revue `/simplify` à quatre angles :
  - en mainnet avec PKCS#11, **toute copie logicielle** de la clé est refusée à
    côté des secrets du nœud, enveloppe `node.key.enc` comprise, puisque sa
    passphrase est montée pour les secrets ; le message nomme le backend ;
  - « PKCS#11 sans fichier de secrets » devient une règle de config
    (`config_violation`), vérifiée avant d'ouvrir le token ;
  - après `create_object`, la copie de la clé brute contenue dans le gabarit
    d'import est effacée ;
  - import et génération « tout ou rien » : un échec ne laisse aucun objet
    dans le token, le label reste libre ; `generate_key` reçoit la fonction de
    scellement ;
  - une session perdue (déconnexion, redémarrage du HSM) est rouverte une fois
    (testé : déconnexion par une autre session) ;
  - la vérification se fait sur le condensat signé par le token
    (`verify_prehash`) ;
  - un seul lecteur de fichier secret (`node_key::read_secret_file`, pour la
    passphrase et le PIN) et `PKCS11_PIN_FILE_ENV` dans `pms-wallet` ;
  - les attributs de garde de la paire de clés sont communs à l'import et à la
    génération ;
  - les commandes `tools-cli pkcs11-*` lisent `[secrets.pkcs11]` dans **la
    config du moteur** (une seule source de vérité) ;
  - `upgrade-mainnet.sh` connaît le backend de clé, et `deploy-mainnet.sh`
    refuse une config PKCS#11 (mise en place manuelle, runbook §5) ;
  - les tests passent par le vrai code de session ; la vérification du double
    import dans le script échoue désormais vraiment.
- **fix(key-custody, B4d)**: en mainnet, la passphrase du **fichier de secrets
  du nœud** doit elle aussi venir d'un fichier ; la règle ne s'appliquait
  qu'à l'enveloppe de clé (`required_passphrase`, partagée).
- **test(B4d)**: `scripts/test-pkcs11.sh` lance un conteneur Debian trixie avec
  SoftHSM2 2.6.1 (rien n'est installé sur l'hôte, dépôt monté en lecture
  seule). Il exécute :
  - `pms-wallet/tests/pkcs11_softhsm.rs` (7 tests, dont le retour en arrière
    d'une génération ratée et la réouverture d'une session perdue) : clé importée, adresses
    inchangées, 32 signatures valides et low-S ; clé générée dans le token et
    illisible (`CKA_VALUE` absent, `Extractable(false)`) ; refus (label en
    double, clé ou token inconnus, mauvais PIN) ; débit mesuré **682 sig/s**
    (SoftHSM2, une session) ;
  - `pms-server/tests/node_identity_pkcs11.rs` (2 tests) : démarrage mainnet
    par la vraie politique avec un signataire PKCS#11, un bloc signé par le
    token **inséré par le vrai chemin de consensus** (`persist_block`) et la
    même signature sur un autre bloc rejetée (`invalid signature`) ; refus
    (sans secrets du nœud, passphrase en variable, sans PIN, deux clés
    configurées) ;
  - la vraie CLI : `pkcs11-keygen`, `pkcs11-import`, double import refusé.

  Hors conteneur : refus d'une config PKCS#11 sur un moteur sans la feature
  (`node_identity_boot`).
- **feat(consensus, B4e)**: **autorité froide M-of-N au consensus**
  (`pms-core/src/validations/cold_authority.rs`, `DAG_VERSION` 3.35.0).
  - Ensemble d'approbateurs par ledger, gouverné : `RuntimeConfig.authority`,
    modifié par `ConfigUpdate::SetAuthority` (palier Constitution).
    L'installer resserre (instantané) ; le changer ou le retirer desserre
    (45 jours). Une installation porte toujours un quorum du **nouvel**
    ensemble (preuve de possession), et un `SetAuthority` en `ConfigUpdate`
    brut est refusé.
  - Les payloads privilégiés portent un champ optionnel `authorization`
    `{ request_id, not_before_ms, approvals }`, absent du JSON quand il est
    vide : aucun id de bloc historique ne change, ce que vérifie un test sur
    des JSON d'avant 0.37.
  - Quorum exigé :
    - pour un `GovernanceProposal` qui desserre, et pour toute installation
      d'ensemble ;
    - pour `CoordinatorKeyRotate`, `LedgerOwnershipTransfer`, `Seize`,
      `Reverse` et `BridgeMint` ;
    - pour un `AcceptorUpdate` qui ajoute.
  - Le resserrage, le `ConfigUpdate` brut resserrant, l'enact et l'annulation
    restent à la clé chaude : le frein d'urgence reste instantané.
  - Message signé : `pms/authority-approval/v1 ‖ network_id ‖ ledger_id ‖
    {kind, subject, request_id, not_before_ms}`. Le sujet d'une proposition
    est sa décision (`update`, `tier`, `reason`), et le consensus exige
    `announced_at_ms >= not_before_ms`, ce qui empêche d'antidater une
    proposition approuvée.
  - Chaque approbation doit venir d'un ensemble requis, une seule fois, et
    être valide ; chaque ensemble doit atteindre son seuil.
  - Le `request_id` est consommé une fois au commit-point (verrou RAM pour les
    blocs en vol, plus une écriture permanente dans le batch du bloc, préfixe
    `r` du CF `transfer_limits`, `CURRENT_VER` inchangé).
  - **Rotation de récupération** : un `CoordinatorKeyRotate` signé par
    `new_pk` passe le portail single-writer s'il porte le quorum et une
    fenêtre de grâce nulle, ce qui révoque immédiatement une clé chaude perdue
    ou volée.
- **test(B4e)**: `validations::cold_authority` (7 tests unitaires) et
  `pms-core/tests/cold_authority_consensus.rs` (4 tests sur le vrai
  `persist_block`, single-writer actif pour la récupération). Ils couvrent
  l'installation (avec preuve de possession, et le refus en brut), la saisie
  (quorum, approbateur étranger, rejeu refusé, registre écrit), le
  desserrage (refus d'antidater, frein d'urgence instantané) et la rotation
  de récupération (la clé chaude seule, un intrus ou une rotation avec grâce
  sont refusés ; ensuite l'ancienne clé est révoquée et la nouvelle écrit).
  `ConsensusEngine::{with_single_writer, persist_signed_by}` ajoutés au
  testkit.
- **feat(api, B4e)**: **cérémonie d'approbation** de l'autorité froide
  (`pms-server/src/api_fn/authority.rs`, `API_VERSION` 67).
  - Un acte privilégié forgé sans approbation alors qu'un ensemble est
    installé répond `409 {"code": 3078, "request_id": …}`. Cela vaut pour
    propose (desserrage ou installation), seize, reverse, transfert d'un
    ledger, ajout d'accepteurs et mint du bridge (transfert ou relance).
    Les chemins admin qui forgent (`authority::block_refusal_error`, appelé
    là où chaque route traduit le refus du consensus) ouvrent la demande sur
    le refus `cold authority: approval required` et renvoient l'erreur typée.
    Le bridge fait de même à partir du `RefusedMint` que lui rend l'engine.
    Aucun coût sur le chemin chaud : seul un bloc déjà refusé est relu. Les
    routes publiques (`/v1/submit/block`…) gardent leurs codes.
  - `GET /admin/authority/requests[/{id}]` sert le document à approuver :
    réseau, ledger, acte, sujet, ensembles requis et message. Il est gardé en
    RAM 7 jours, au plus 256 demandes, en recovery.
  - `POST /admin/authority/submit` (writable) prend le document complété. Il
    reconstruit l'acte depuis le sujet, vérifie l'aller-retour (le payload
    reconstruit redonne le même sujet), puis forge. Une proposition est
    annoncée à la soumission (`announced_at_ms = max(now, not_before_ms)`), un
    `BridgeMint` passe par la relance du bridge, qui relit le lock. Un
    transfert de ledger est persisté **puis appliqué**
    (`ledger::apply_ownership_transfer`, partagé avec la route), avec la paire
    de clés du nouveau propriétaire lue dans le bloc approuvé, que le
    Coordinator déchiffre. `OwnershipTransferData` porte pour cela
    `new_owner_x25519_pubkey`, un champ optionnel, chiffré, absent des blocs
    antérieurs. La soumission est **autonome** : un redémarrage du moteur
    entre la demande et la soumission ne perd rien.
  - Des approbations refusées répondent `422/3079` avec la raison du
    consensus : quorum, clé étrangère, signature invalide, demande déjà
    utilisée.
  - Partagés par le moteur et la CLI, dans `pms-types` :
    `AuthorityRequest`, `ApprovedAct`, `ProposalDecision`.
- **feat(cli, B4e)**: `tools-cli authority-approve <request.json> (--key
  <fichier> | --pkcs11 <approbateur.toml>) [--yes]`.
  - L'outil recalcule le message depuis le sujet et refuse un fichier dont le
    `message` diffère. Il affiche l'acte et demande confirmation ; sans
    terminal, il exige `--yes`.
  - Il refuse une clé qui n'est pas approbatrice, signe avec une clé claire,
    une enveloppe scellée ou un token PKCS#11 (YubiHSM : section `[pkcs11]`
    ou `[secrets.pkcs11]`), vérifie sa propre signature et l'ajoute au
    fichier (une approbation par clé).
  - `rotate-coordinator-key` gagne `--request-out` (écrit la demande d'une
    rotation), `--approvals` (y joint les approbations, refusées si elles
    portent sur une autre rotation), `--recovery` (signée par la **nouvelle**
    clé, grâce 0, `--old-pk` suffit) et `--ledger-id`.
- **feat(bridge, B4e)**: `BridgeEngine::retry_mint` accepte les approbations
  de la destination ; `MintPending` porte le `RefusedMint` quand le consensus
  de la destination a refusé le mint (aucune relecture du lock pour ouvrir la
  demande) ; `BridgeEngine::pending_mint` renvoie le mint (sujet à approuver)
  d'un lock.
- **perf(B4e, simplify)**:
  - `RuntimeConfig.authority` est en `Arc` : la config est clonée de son
    cache à chaque bloc, l'ensemble (jusqu'à 16 clés) ne l'est plus.
  - `PlainPayload::approval_kind`, un simple `match`, sert de liste unique
    des payloads privilégiés. Le consensus ne sérialise plus le payload pour
    savoir s'il est concerné, et le sujet est construit sans cloner le
    payload.
  - Le portail single-writer ne décode le payload d'un signataire refusé que
    s'il peut être une rotation de taille admise.
  - `check_cold_authority` regroupe la règle dans `persist.rs` ;
    `governance::propose_at` est partagé par propose et la soumission.
- **test(B4e)**:
  - `pms-server/tests/cold_authority_e2e.rs` est la cérémonie complète en
    HTTP sur la sandbox :
    - installation (preuve de possession, 2/3) puis enact ;
    - saisie : 1/3 → 3079 quorum ; 2/3 → victime vidée ; même document →
      « already used » ; sujet modifié après signature → signature invalide ;
    - retrait de l'ensemble : approuvé, timelock de 45 jours conservé ;
    - ensemble installé sur un ledger custom par `/l/vault/...`, puis mint du
      bridge vers ce ledger : 3078, approuvé, livré (201), relivraison → 3050.
  - `tools-cli/tests/authority_cli.rs` lance le vrai binaire : approbations
    vérifiées, refus (intrus, `message` falsifié, pas de terminal), rotation
    de récupération signée par la nouvelle clé et acceptée par la règle du
    consensus.
  - `scripts/test-pkcs11.sh` : une approbation signée **dans le token
    SoftHSM2** (`authority-approve --pkcs11`).
- **docs(ops, B4b)**: runbook `documentation/runbooks/key-custody.md`
  (premier déploiement, migration d'une clé claire, exercice de restauration
  trimestriel, rotation par ledger) ; fiches `wallet-encryption`,
  `deployment-operations`, MOC, checklist mainnet de `CLAUDE.md`.

### Changed

- **feat(key-custody, B4b)**: la clé Coordinator **en vigueur** (rotations
  comprises, `NetDagAdapter::current_coordinator_pk`, `AppState::coordinator_public_key`)
  remplace la clé statique du TOML pour « ce nœud est-il le Coordinator ? »,
  pour la vérification de la liste de trésorerie au démarrage (après une
  rotation, il faut la re-signer avec la nouvelle clé), pour le créateur d'un
  token et l'émetteur NFT autorisé, et pour `GET /v1/coordinator/info`. Avant,
  le serveur divergeait du consensus après une rotation.
  `closed_loop_survives_a_coordinator_key_rotation` le vérifie.
- **ops(mainnet, B4b)**: `config.mainnet.toml` / `config.prod.template.toml`
  `[secrets]` : `node_identity_key_encrypted_path` + `strict_key_permissions`,
  plus de chemin clair. `docker-compose.mainnet.yml` monte
  `secrets/coordinator-key-passphrase` et pose `PMS_COORDINATOR_KEY_PASSPHRASE_FILE`.
  `deploy-mainnet.sh` génère les clés de trésorerie sur le poste de l'opérateur
  (seules les adresses partent sur le VPS). Il rapatrie l'enveloppe scellée,
  mais pas de clé claire, et la passphrase dans un fichier séparé. Son récapitulatif
  n'affiche plus la clé privée ni la mnémonique. `upgrade-mainnet.sh` refuse de
  redémarrer le moteur si l'enveloppe ou la passphrase manque, ou si une clé
  claire traîne.
- **config(B4b)**: `[secrets].admin_wallet_file` est ignoré (avertissement au
  chargement) et retiré des configs livrées ; `node_identity_key_path` devient
  facultatif.
- **api**: `API_VERSION` 65 → 66.
- **simplify(B4b)**: corrections issues de la revue `/simplify`, à quatre
  angles :
  - le moteur mainnet refuse aussi un `node.key` / `coordinator.key` laissé à
    côté de l'enveloppe quand aucun chemin clair n'est configuré (cas de la
    config livrée) ;
  - la règle de config a un seul propriétaire,
    `SecretSettings::config_violation`, partagée par `Settings::validate` et
    la politique de démarrage ;
  - une seule fonction `effective_coordinator_pk` énonce « clé tournée, sinon
    TOML », et les comparaisons de clé sont insensibles à la casse comme au
    consensus (y compris pour l'émetteur NFT) ;
  - `admin_balance` sur le Coordinator est l'adresse du nœud, donc suit la clé
    tournée ;
  - `seal_wallet_to_file` rouvre l'enveloppe et compare lui-même, ce qui
    supprime les deux copies dans `tools-cli`, et l'enveloppe n'est plus
    analysée qu'une fois (`Wallet::from_encrypted_envelope`) ;
  - `deploy-mainnet.sh` ne génère plus de `node.key` clair « au cas où » : sur
    un VPS scellé, cela aurait fait échouer chaque redéploiement ;
  - `mainnet-key-init.sh` ne passe `--force` que pour un Clean Reset ;
  - `treasury-generate` crée ses fichiers directement en 0600.

### Fixed

- **security(consensus, B4f)**: **une proposition annoncée avant
  l'installation de l'autorité froide ne desserre plus rien après.**
  - La faille (revue de sécurité B4f) : l'enact ne vérifiait que le préavis.
    Une proposition annoncée quand le ledger n'avait pas d'ensemble restait en
    attente et s'appliquait une fois l'ensemble installé, sans son quorum.
    Elle pouvait retirer l'ensemble (`SetAuthority{None}` resserre quand aucun
    ensemble n'existe), le remplacer par celui de l'attaquant (preuve de
    possession faite avec ses propres clés), ou desserrer n'importe quel
    paramètre. Les auto-enacts du nœud honnête l'auraient même appliquée
    après une rotation de récupération.
  - Correctif : `GovernanceProposalRecord.approved_under` retient l'ensemble
    dont le quorum a été vérifié à l'annonce. Le champ JSON est optionnel,
    donc les records existants restent lisibles. L'enact d'un desserrage sur
    un ledger doté d'un ensemble exige que ce soit l'ensemble **en vigueur**
    (`cold_authority::enact_authorized`, vérifié sous le verrou d'écriture de
    la config, au primaire comme au rejeu). Le resserrage reste instantané.
    L'auto-enact ne retente pas une proposition ainsi bloquée.
- **security(consensus, api, B4f)**: **un transfert de ledger n'est valide
  que sur `main`.**
  - La faille : `/admin/authority/submit` forgeait l'acte sur le ledger que
    nommait le document, et le consensus de ce ledger ne vérifiait que son
    propre ensemble. Un opérateur pouvait installer sur un ledger custom (même
    créé pour l'occasion) un ensemble à lui, puis lui faire approuver le
    `LedgerOwnershipTransfer` d'un autre ledger. Il en devenait propriétaire
    (part de frais, droits de propriétaire) sans le quorum de `main`.
  - Correctif : le consensus d'un ledger custom refuse tout
    `LedgerOwnershipTransfer` (« recorded on the main ledger only »), et la
    soumission refuse un document qui n'est pas ancré sur `main` (`400/2030`).
    Aucun bloc historique n'est concerné : la route forgeait déjà ces blocs
    sur `main`.
- **test(B4f)**:
  - `cold_authority_consensus` (6 tests) reproduit les deux attaques sur le
    vrai `persist_block` : trois propositions d'avant l'installation refusées
    à l'enact, l'ensemble installé survit, un desserrage approuvé par
    l'ensemble en vigueur passe, et un transfert sur un ledger custom est
    refusé alors qu'il est accepté sur `main`.
  - `cold_authority_e2e` essaie la prise de contrôle par HTTP (un transfert
    ancré sur `vault`, approuvé par l'ensemble de `vault`) : `400/2030`, le
    propriétaire ne change pas. Le payload de l'attaque est celui de la
    vraie route, réancré sur `vault`.
- **simplify(B4f)**:
  - `cold_authority::approving_set` est la seule source de la règle
    « l'ensemble courant approuve un desserrage ». Il sert au quorum exigé à
    l'annonce, à `approved_under` et à l'enact.
  - `tasks::auto_enactable` est partagé par le réveil des ledgers custom et
    l'auto-enact. Un ledger dont la seule proposition échue est bloquée ne
    construit plus d'état à chaque tick.

- **fix(supply, B4b)**: `GET /v1/supply` → `admin_balance` valait toujours 0. Le
  handler désérialisait `admin_wallet_file` (clé privée et mnémonique comprises)
  à **chaque requête** dans un `Wallet` dont les noms de champs ne
  correspondent pas à `coordinator.json`, et l'échec était silencieux. Le
  solde vient maintenant de `[admin].wallet_addresses[0]`, et aucune clé n'est
  plus lue.
- **fix(tools-cli, B4b)**: `encrypt-coordinator-key` scellait un fichier de 32
  octets bruts comme clé privée, alors que le moteur lit ce même fichier comme
  une graine (`from_seed`). L'enveloppe contenait donc une autre clé que celle
  du nœud. Le fichier est maintenant lu exactement comme le fait le moteur.
- **fix(deploy, B4b)**: l'injection de `fees.treasury_addresses` par
  `deploy-mainnet.sh` échouait toujours (elle lisait `wallets[0]['address']`
  sur une liste de chaînes, et l'erreur était avalée).
- **docs(trust-model)**: la procédure de rotation recommandait
  `/admin/consolidate-utxos` pour « vider les shards ». C'est faux : la
  consolidation fusionne les UTXOs d'une adresse sur elle-même. La procédure
  est corrigée et renvoie au runbook.

## [0.36.1] - 2026-12-20 — Le simulateur testnet configure à nouveau son jeu

### Fixed

- **fix(simulator)**: `simulator.testnet.toml` avait perdu son en-tête
  `[[simulation.games]]` dans la réécriture de B1e (le remplacement avait visé
  l'occurrence du nom de table dans un commentaire) : les champs du jeu
  tombaient sous `[simulation]`, qui les ignore, et le simulateur du testnet
  démarrait **sans aucun jeu** (vu au déploiement du 2026-12-20 : « cubes
  minted: 0 », aucun appel au service). En-tête rétabli ; simulateur **0.3.0 →
  0.3.1**.
- **test(simulator)**: `shipped_config_tests::every_shipped_config_declares_the_game_service`
  charge les trois configs livrées (dev, docker, testnet) et exige un jeu
  `eden` avec `service_url` et `service_token`. Rouge sur la config fautive
  (0 jeu), vert après correction.
- **ops(testnet)**: déployé le 2026-12-20 avec la 0.36.0 — moteur, gateway,
  `edenite-postgres`, `edenite-pms` et simulateur ; `eden` transféré à la clé du
  service, amorçage fait, propositions `SetFeature game_settlement` et
  `SetGamePolicy` (budget 1 500 EDN/jour, 10 EDN par wallet et par jour, 5 par
  paiement, 250 paiements par lot) applicables le 2027-01-04 00:45 UTC.

## [0.36.0] - 2026-12-20 — Règlement des gains de jeu (B1) et sortie du jeu hors du moteur

> Cible de merge `0.36.0`, branche `feature/game-settlement`. Objectif : le
> moteur ne contient plus aucune règle de jeu ; le jeu des cubes devient le
> service séparé `global-pms/edenite-pms`, qui règle les EDN par lots signés
> sous un budget gouverné. Note de conception : `docs/GAME_SETTLEMENT.md`.

### Added (phase B1a — conception)

- **docs**: `docs/GAME_SETTLEMENT.md` — choix du propriétaire (service séparé
  Axum + PostgreSQL, mint direct sous budget fixe par jour du DAG, ancien chemin
  `AccumulateRefund` supprimé), relevé de l'existant (EDN sans aucune borne
  d'émission, gains en RAM déclenchés par le seul HTTP), primitives moteur
  (`GamePolicy` gouvernée, payload `GameSettle`, règles de consensus, CF
  `game_settlement`, routes `/v1/game/*`, codes), service de jeu (règles des
  cubes, API, worker de règlement, amorçage), phases B1a→B1e.

### Added (phase B1b — primitives du moteur)

- **feat(config)**: `GamePolicy` par actif (`RuntimeConfig.game_settlement`) —
  clés de service, `daily_budget`, `max_per_output`, `max_outputs_per_batch`
  (≤ 250), `max_per_wallet_per_day`. `ConfigUpdate::SetGamePolicy`, palier
  **Policy** : créer une politique ou desserrer une borne attend 15 jours,
  resserrer ou retirer est immédiat ; un `ConfigUpdate` brut ne peut que
  resserrer.
- **feat(payload)**: `PlainPayload::GameSettle { asset_id, batch_id, day,
  outputs, service_pubkey_hex, service_signature_b64 }` et
  `game_settle_signing_message` (sha256 du JSON canonique, domaine
  `pms-game-settle-v1`, lie réseau, ledger, actif, lot, jour et paiements).
- **feat(consensus)**: admission d'un `GameSettle` dans `persist_block` — bloc
  signé par le coordinateur, interrupteur `game_settlement` et `mint_enabled`
  allumés, clé de service enregistrée, signature vérifiée, `day` = jour courant
  du DAG, taille du lot et plafond par paiement, paiements de l'actif, en clair
  et non verrouillés, destinataires non gelés (fail-closed), lot jamais réglé
  (RAM et RocksDB), puis sous un verrou par actif tenu jusqu'à `apply_diff` :
  budget du jour, plafond par identité, `max_supply`. Compteurs réservés au
  point de commit, purgés au `ChainDay` suivant.
- **feat(storage)**: lots réglés, total créé par jour et reçu par identité et
  par jour, sous trois nouveaux préfixes (`b`, `e`, `w`) du CF existant
  `transfer_limits` — pas de CF de plus par ledger, pas de migration —, écrits
  dans le `WriteBatch` du bloc ; le `ChainDay` purge leurs jours révolus avec
  les compteurs de transferts.
- **feat(consensus)**: verrou d'émission par actif et contrôle `max_supply` /
  collatéral extraits (`net_adapter/asset_supply.rs`) et **partagés** par le
  mint custodial et le règlement de jeu : un lot de jeu et un mint custodial du
  même actif ne peuvent pas dépasser le plafond ensemble.
- **feat(api)**: `POST /v1/game/settle/prepare`, `POST /v1/game/settle`,
  `GET /v1/game/budget` (préfixe `/l/{id}` pour un ledger custom). Sous
  `closed_loop` : clé API, scope `["/v1/game"]`.
- **feat(api)**: codes `5041` (budget du jour épuisé, 429), `5042` (plafond
  d'un joueur, 429), `3077` (lot refusé, 422) ; un refus de lot est aussi
  rendu en `3050` (rejeu), `1050` (clé inconnue), `4001` (signature), `3074`
  (interrupteur éteint), `5031` (kill-switch).
- **feat(activity)**: un gain apparaît chez le joueur comme `game_reward`
  (`in`, catégorie `reward`) dans l'activité serveur, l'index RocksDB et
  l'historique / les UTXOs du wallet.
- **feat(tasks)**: la tâche du jour du DAG forge aussi un `ChainDay` sur un
  ledger qui a une politique de jeu.
- **docs**: fiche `documentation/features/game-settlement.md`, référence
  `documentation/api/game.md`, MOC, profil de lancement, codes d'erreur.

### Fixed (phase B1b)

- **fix(payload)**: `PlainPayload::outputs()` renvoyait `None` pour un
  `BridgeLock` : la monnaie rendue (`change`, ajoutée en A8) n'apparaissait
  pas dans l'historique du wallet ni dans l'index d'activité. Le `match` est
  désormais exhaustif (plus de `_`) : une nouvelle variante doit dire si elle
  crée des UTXOs.
- **fix(compliance)**: l'inversion (`/admin/compliance/reverse`) retrouve
  l'output d'origine d'un input par `PlainPayload::outputs()` au lieu d'une
  liste de variantes à la main : un input créé par un mint custodial, un gain
  de jeu, un règlement de marché, un mouvement de sponsorisation, une monnaie
  rendue de burn ou de bridge n'est plus refusé « cannot resolve original
  output ».
- **fix(tests)**: `deployed_configs_keep_tightened_rate_limits` exempte
  `config.closed-loop-sandbox.toml` (écrit, git-ignoré, par la sandbox A8) :
  le garde échouait après tout run de `closed_loop_profile`.

### Changed (phase B1b)

- **versions**: DAG `3.34.0` (nouveau payload), API `64` ; schéma inchangé
  (`18`).

### Tests (phase B1b)

- `pms-core/tests/game_settlement_test.rs` : refus de chaque garde avec sa
  raison, chaque borne au dernier centime (budget 100 exact, plafond 40 sur
  deux adresses d'un même joueur), kill-switch / gel / retrait de politique,
  réouverture au jour suivant et rejeu refusé après redémarrage, 8 lots
  concurrents de 20 sur un budget de 100 → 5 acceptés, 3 refusés (8 acceptés
  si l'on retire le verrou de l'actif) ; 4 lots de jeu + 4 mints custodiaux de
  20 sous `max_supply` 30, cinq manches → 1 création par manche (supply 40,
  rouge, avec deux verrous distincts).
- `closed_loop_profile::a_game_service_settles_its_gains_within_the_budget` :
  parcours HTTP complet sur le ledger `eden` sous `closed_loop` (soldes,
  activité `game_reward`, `3050`, `3077`, `5042`, `5041`, budget, scope de la
  clé).
- `pms-types-payload` : message signé golden, `outputs()` d'un `GameSettle` et
  d'un `BridgeLock` (avec / sans rendu) ; `api_error` : mapping de chaque refus
  de lot.

### Removed (phase B1c — retrait de l'ancien chemin du jeu)

- **contracts**: l'action `AccumulateRefund` (remboursement crédité au burner
  d'un NFT) est retirée. `ContractAction::validate` la refuse pour tout asset
  (`ACCUMULATE_REFUND_RETIRED`) : `POST /admin/contracts`, `PUT` (si des
  actions sont fournies) et `POST /admin/contracts/simulate` répondent `400`.
  Le variant et `MintFormula` restent dans le type, à leur place, pour relire
  les contrats déjà stockés et rejouer les blocs `ContractRegister` du testnet.
  Le consensus ne refuse toujours que le remboursement en PMS natif : un nœud
  qui rejoue le DAG du testnet accepte le `edenite-cube-burn` en `edenite`,
  sans effet (le bloc n'écrit pas le store de contrats, l'action n'est jamais
  évaluée).
- **contracts**: le listener EventBus (`spawn_contract_listener`, trait
  `RefundSink`), `evaluate_nft_burn` (avec ses formules) et la requête de store
  `ContractStorage::find_nft_burn_contracts`. Plus aucun contrat ne s'exécute
  sur un burn de NFT : le trigger `OnNftBurn` est refusé à l'enregistrement et à
  la simulation (`ContractTrigger::validate`, `400 trigger: OnNftBurn is
  retired…`, `ON_NFT_BURN_RETIRED`) ; une simulation `NftBurn` répond
  `matched: false` avec cette raison, sans parcourir le store. `pms-contracts`
  ne dépend plus de `pms-event`, `tokio` ni `serde_json`.
- **server**: `FeePoolRefundSink`, `FeePool.burn_refunds` (et
  `add_burn_refund` / `get_burn_refunds` / `total_burn_refunds`), l'étape
  « burn refunds » de la distribution des frais (un output par wallet et
  actif dans le bloc `Reward`). Le pool ne porte plus que des frais en PMS
  natif ; la série `pms_fees_distributed_total{recipient_type="burn_refund"}`
  ne croît plus.
- **api**: `GET /v1/fee_pool` ne renvoie plus `total_burn_refunds` ni
  `burn_refund_count` (ni le SDK ni le dashboard ne les lisent).
- **event / nft**: `PmsEvent::ContractFulfilled` (émis par le seul listener) et
  `ContractFailed` (jamais émis). `PmsEvent::NftBurnProcessed` et son émission par les trois
  routes de burn NFT, qui déchiffraient pour lui les métadonnées du NFT depuis
  le DAG à chaque burn (travail sans consommateur une fois le listener retiré).
- **simulator**: il n'enregistre plus le contrat `edenite-cube-burn` (refusé) ;
  `CubeAttributes::obfuscated_attr_names` (qui ne servait qu'à ce contrat) est
  retiré.
  Jusqu'au branchement d'`edenite-pms` (B1e), un burn de cube ne paie rien.

### Changed (phase B1c)

- **versions**: inchangées par rapport à B1b — DAG `3.34.0` (aucune règle de
  consensus modifiée), schéma `18`, API `64` (même version non publiée ; la
  note `v64` de `version.rs` décrit le retrait).
- **docs**: fiches `smart-contracts`, `event-system`, `fee-distribution`,
  `node-rewards`, `nft-system`, `budget-emission`, `game-settlement`, API
  `supply` (`/v1/fee_pool` : la réponse documentée ne correspondait plus au
  code, corrigée), `docs/GAME_SETTLEMENT.md` §4.6, `CLAUDE.md` (section
  Edenite), moment `game-burn-cube` de la journey map.

### Tests (phase B1c)

- `pms-types-contract` : `AccumulateRefund` refusée en natif comme en
  `edenite` (message exact) ; le JSON du contrat `edenite-cube-burn` du testnet
  se relit à l'identique.
- `pms-contracts` : une simulation `NftBurn` ne crédite rien, même avec un
  contrat de remboursement hérité actif en base (`matched: false`, raison
  exacte).
- `pms-core/tests/contract_validation` : un `ContractRegister` hérité en
  `edenite` passe toujours le consensus (rejeu), le natif reste refusé.
- `pms-types-contract` : trigger `OnNftBurn` refusé (avec et sans filtre),
  `OnTransfer` / `OnTokenBurn` valides. `pms-storage` : les tests de filtrage du
  store (asset, scope, désactivé, wildcard) portés sur
  `find_transfer_contracts`, avec un contrat hérité `OnNftBurn` qui ne remonte
  jamais. Helper sandbox générique `create_and_mint_token`.
- `dag_sandbox::test_edn_transfer_fee_flow` réécrit : contrat `OnNftBurn`
  refusé (`400 trigger: …`), contrat de remboursement hérité injecté actif dans le
  store, 5 cubes brûlés + deux distributions → `0` EDN (le même test sur B1b
  donne `1.00` : rouge), puis 0,5 EDN par mint admin, transfert, frais de 5 %
  et conservation exacts. `test_supply_endpoint_edn_balances` réécrit sur un
  mint admin (supply EDN `0.5`, solde coordinateur `0.2625` exacts au lieu de
  `> 0`). `closed_loop_profile` : remboursement refusé en natif et en
  `edenite`.
- `fee_pool` / `automated_distribution_test` : tests réécrits sur des frais.

### Added (phase B1d — service `edenite-pms` et gouvernance par ledger)

- **game / edenite-pms**: nouveau service `global-pms/edenite-pms` (dépôt séparé,
  Axum + PostgreSQL/SQLx, version 0.1.0), sans aucune dépendance de code vers
  dag-pms. Il possède les règles des cubes, émet les cubes par `/v1/nft/mint`
  signé de sa clé (propriétaire du ledger `eden`), vérifie chaque burn en
  relisant son bloc sur le moteur (le service ne voit jamais la clé d'un
  joueur) et règle les gains par lots `GameSettle` dans les bornes du budget.
  Détail : son `README.md` et `docs/GAME_SETTLEMENT.md` §5.
- **governance**: `POST /l/{id}/admin/governance/{propose,enact/{id},cancel/{id}}`
  : la config d'un ledger custom (interrupteur `game_settlement`,
  `SetGamePolicy`) se gouverne sur SON DAG. Avant, la gouvernance n'existait
  que sur `main` : aucun opérateur ne pouvait allumer le jeu sur `eden` par
  l'API (les tests B1b soumettaient des blocs bruts). Trouvé par l'e2e réel.
- **governance**: la tâche d'application automatique traite aussi chaque
  ledger custom (`enact_due_proposals` par ledger).

### Fixed (phase B1d)

- **game/consensus**: l'anti-rejeu d'un lot `GameSettle` est revérifié SOUS le
  verrou d'émission de l'actif. Avant, une copie du même lot (renvoi d'un
  service après un envoi sans réponse) qui attendait ce verrou pendant que le
  premier envoi s'appliquait lisait un total du jour qui l'incluait déjà, et
  était refusée pour budget (`5041`) ou plafond (`5042`) au lieu de rejeu
  (`3050`) — un service qui relâche ses gains sur `5041` les aurait payés deux
  fois. Trouvé par la revue de sécurité d'`edenite-pms`.
  `game_settlement_test::a_resent_batch_racing_its_first_send_is_refused_as_replay`
  : 8 copies d'un lot de 60 pour un budget de 100 → 1 insérée, 7 rejeux,
  supply 60 (rouge 6 fois sur 10 sans le correctif, vert 10 sur 10 avec).
- **governance**: les routes de gouvernance de `main` et d'un ledger custom
  partagent une seule définition (`governance_admin_routes`) ; la tâche
  d'application ne construit l'état d'un ledger que s'il a une proposition
  échue.

### Tests (phase B1d)

- `edenite_e2e::the_game_service_pays_burned_cubes_through_the_real_engine` :
  le VRAI binaire `edenite-pms` (processus séparé, Postgres réel) contre la
  sandbox `closed_loop` — amorçage idempotent (ledger créé à la clé du service,
  token, clé API `0600`, propositions), cubes émis et signés vérifiés par le
  moteur, burn par le joueur, déclaration (rejouée → `3003`), solde EDN du
  joueur = gain annoncé au centime, activité `game_reward` exacte, aucun lot
  au-delà du budget du jour puis règlement exact une fois le budget relevé,
  clé du service refusée hors de ses scopes (`403`). Une commande :
  `../edenite-pms/scripts/e2e.sh`. Config git-ignorée
  `etc/config/config.edenite-e2e-sandbox.toml` (exemptée du test des configs
  déployées).
- `closed_loop_profile::a_custom_ledger_is_governed_on_its_own_dag` :
  proposition forgée sur `eden` et pas sur `main`, `enact` anticipé `3071`,
  application par la vraie tâche, config de `main` intacte (rouge vu sans la
  boucle sur les ledgers : proposition restée `Pending`).

---

### Changed (phase B1e — le simulateur joue par `edenite-pms`)

- **feat(simulator)**: le simulateur n'a plus aucune règle de jeu. Ses agents
  font émettre leurs cubes par le service (`POST /v1/players/{a}/cubes`, par
  paquets de `cubes_per_request`), les brûlent sur le moteur avec leur clé
  (`/l/eden/v1/nft/burn-batch-simple`) et déclarent le bloc de burn au service
  (`POST /v1/players/{a}/burns`) ; les EDN arrivent par le règlement
  `GameSettle` du service. Une déclaration échouée de façon transitoire est
  réessayée au tour suivant (`pending_claims`) ; `3002`/`3003`, ou `3001` après
  3 essais, l'abandonnent ; un `3003` au réessai d'un envoi sans réponse
  lisible compte comme déjà crédité (règle état / transitoire). Nouveau
  `src/edenite.rs` ; `game.rs` réduit à une façade (vérifie le service et
  l'actif du jeu, verse la réserve de gaz). Retirés : tirage des attributs,
  rareté, ids, formule de gain, registre local des cubes, création du ledger /
  du token / du contrat de frais (c'est `edenite-pms bootstrap`), mint admin
  des cubes. `[[simulation.games]]` : `service_url`, `service_token`
  (`env:EDENITE_GAME_TOKEN`), `asset_id`, `cubes_per_request`,
  `gas_pool_deposit` optionnel ; champs inconnus refusés. Simulateur
  **0.2.1 → 0.3.0** (config incompatible).
- **fix(simulator)** (trouvé par l'e2e réel) : la réponse de déclaration porte
  `cubes` comme une liste d'ids ; décodée comme un nombre, chaque déclaration
  réussie passait pour un échec, puis `3003` au réessai.
- **feat(metrics)**: `pms_tx_total{ledger}` et `pms_balance_updates_total{ledger}`
  (`pms-core/src/metrics.rs`), comptés au point unique de `persist_block` au
  succès : un bloc qui déplace de la valeur vaut 1 tx, chaque input dépensé ou
  output créé 1 mise à jour de solde (un `GameSettle` de 250 bénéficiaires : 1
  et 250). Les payloads chiffrés arrivent avec leur delta
  (`persist_block_with_delta`) et sont comptés ; seul un bloc persisté sans
  aucun delta ne l'est pas.
- **fix(consolidation)**: la tâche de fond ne tourne plus que sur le
  Coordinator, se met en pause en read-only (elle forge des blocs), sonde son
  seuil par une lecture bornée à `min_utxos` au lieu de cloner toute
  l'adresse, et consolide aussi chaque **shard** du Coordinator (les frais de
  transaction y tombent en round-robin). La sélection est bornée
  (`consolidate_address`, au plus `4 × max_inputs` UTXOs lus, UTXOs
  verrouillés dans le temps écartés) : avant, une cible `Decimal::MAX` ratait
  toujours le chemin rapide de `select_utxos` et parcourait toute l'adresse.
  `POST /admin/consolidate-utxos` utilise la même fonction (réponse
  inchangée).
- **infra(deploy)**: `docker-compose.testnet.yml` gagne `edenite-postgres`
  (interne, volume `edenite_pg_testnet_data`) et `edenite-pms` (interne +
  public, port 8095 non publié, uid de l'hôte, secrets montés depuis
  `etc/edenite/`) ; le simulateur reçoit `EDENITE_GAME_TOKEN` et attend le
  service. `etc/edenite/edenite.testnet.toml` (sans secret) ; `.gitignore`
  exclut tout le reste de `etc/edenite/`. `scripts/upgrade-testnet.sh` construit
  `edenite-pms:testnet` depuis `EDENITE_PMS_DIR` (défaut `../edenite-pms`), et
  ne démarre le service et le simulateur que si les secrets existent sur le
  VPS. Runbook [[runbooks/edenite-deploy]] : secrets, transfert du ledger `eden`
  du testnet (possédé par le Coordinator) à la clé du service, amorçage,
  démarrage.
- **chore(e2e)**: `e2e.sh` d'`edenite-pms` construit aussi le simulateur
  (`PMS_SIMULATOR_BIN`).
- **API_VERSION 64 → 65** (`/admin/consolidate-utxos` : sélection bornée).
  DAG_VERSION et CURRENT_VER inchangés. Workspace **0.35.0 → 0.36.0**.
- **test**: `pms-core/tests/tx_metrics_test.rs` (vrai `persist_block` : mint 3
  outputs → +1 / +3, transfert → +1 / +3, config et bloc refusé → 0) ; sandbox
  `test_auto_consolidation_covers_shards_and_respects_read_only` (shards
  dérivés comme en prod, faucet réel : read-only → rien ; shard à 4 UTXOs → 1
  de 19.3999999 PMS ; shard sous le seuil intact) ; simulateur
  `edenite::tests` (codes du service, format réel de la réponse) ; **étape 6
  de l'e2e réel `edenite_e2e.rs`** : le binaire du simulateur joue 25 s contre
  la sandbox et le service — 10 burns, 10 déclarations, et l'émission du jeu
  au moteur augmente exactement de la somme créditée vue par le simulateur
  (0.03483723 EDN).
- **refactor (revue `/simplify`)** : la consolidation passe une cible nulle à
  `utxos_for_selection` (arrêt dès `max_inputs` UTXOs : même sélection, sans
  lire `4 ×` plus d'entrées ; sonde du seuil idem) et déplace ses inputs au
  lieu de les cloner ; `CoreAdapter::ledger_label()` partagé par le règlement
  de jeu et les métriques ; simulateur : `GameEngine` immuable partagé en
  `Arc` (plus de `RwLock` ni de cache client), `SimError::api_code()` seul
  parseur du `{"code": N}`, une seule incrémentation de `cube_claim` ; garde
  du script : un secret doit être un FICHIER non vide (un point de montage
  manquant devient un répertoire root).
- **connu, non traité** : le funder et le refuel du simulateur envoient en
  parallèle depuis le même wallet (double-spend au second envoi, non fatal) ;
  sous `closed_loop`, les lectures d'EDN d'un agent exigent une preuve de
  propriétaire que le simulateur ne signe pas (testnet en `open`).
- **docs**: [[simulator]], [[game-settlement]], [[metrics-monitoring]],
  [[deployment-operations]], `docs/GAME_SETTLEMENT.md`, `CLAUDE.md` (section
  Edenite), `journey-map.html` (moments `game-mint-cube`, `game-burn-cube`),
  MOC.

## [0.35.0] - 2026-12-19 — Profil de lancement `closed_loop`

> Mergé dans `main` le 2026-12-19 avec 0.33.0 et 0.34.0 (branches empilées). Objectif : un profil de lancement
> **`closed_loop`** qui rend vérifiable, et refuse de démarrer sinon, l'absence de
> tout ce qui ferait sortir la monnaie de la boucle (fiat, chaîne externe, prix,
> intérêt, vote contraignant, lecture publique, mint hors budget). Distinct du mode
> restreint 2.10 (qui reste disponible, éteint au lancement). Plan en phases A0→A8.

### Infrastructure (phase A0 — hygiène du repo public)

- **chore(scripts)**: les scripts `deploy*`, `upgrade*`, `check_caddy_logs`,
  `debug_*` ne contiennent plus ni IP du VPS, ni user SSH par défaut, ni nom de
  clé SSH, ni chemin du dossier de backup des clés. Ils chargent
  `scripts/lib/operator-env.sh`, qui lit un fichier **hors git**
  (`~/.config/pms/deploy.env`, ou `PMS_DEPLOY_ENV`) : `PMS_VPS_USER`,
  `PMS_SSH_KEY`, `PMS_KEY_BACKUP_DIR`. Sans user SSH (ni argument, ni variable),
  le script s'arrête avec un message clair au lieu de supposer un compte. Sans
  `PMS_KEY_BACKUP_DIR`, les backups `--yes` retombent sur `backups/` (git-ignoré),
  comme avant quand le disque externe était absent.
- **chore(docs)**: IP, user SSH, nom de clé et chemin de backup retirés de
  `CLAUDE.md`, `documentation/trust-model.md`,
  `documentation/runbooks/alerting.md`,
  `documentation/features/deployment-operations.md` et d'une entrée historique de
  ce CHANGELOG ; remplacés par `<VPS_IP>`, `<USER>`, `<SSH_KEY>`,
  `$PMS_KEY_BACKUP_DIR`. Les valeurs vivent dans la note privée de l'opérateur.
- **chore(git)**: `.gitignore` couvre désormais tout `etc/pms/` sauf les
  `*.template`, `logs/`, `*.p12`, `id_rsa*`, `id_ed25519*`,
  `pms-{testnet,mainnet}-*.json`, `admin_token`, `test_output*.txt`, `deploy.env`.
- **security(report)**: scan complet de l'historique git (404 commits, toutes
  branches). Des clés privées, mnémoniques et un token admin hexadécimal
  apparaissent dans des commits **anciens déjà poussés** (aucun dans HEAD sauf des
  fixtures de dev). L'historique n'a **pas** été réécrit : décision laissée au
  propriétaire (réécriture + force-push + purge du cache GitHub). Détail dans la
  note privée de l'opérateur, pas ici.

### Fixed (phase A1 — le timelock n'était pas protocolaire)

- **fix(consensus,governance)**: un bloc `PlainPayload::ConfigUpdate` **brut**
  signé par le Coordinator était appliqué par `persist_block` sans aucun délai,
  quel que soit son sens. Soumis via `/submit/block` ou le P2P, il contournait
  tout le cycle `GovernanceProposal` → timelock → `GovernanceEnact` : la clé
  Coordinator pouvait **lever le mode restreint** (45 j de préavis promis) ou
  **changer les frais** (7 j) instantanément. Reproduit avant le correctif :
  `202 Accepted` puis `restricted_mode = false` ; frais 300 → 1 bps.
  Désormais l'arm 1.z de `persist_block` n'admet un `ConfigUpdate` brut que si
  `governance_policy::direction(update, current) == Tighten` (couper le mint,
  fermer la boucle, baisser un plafond) ; tout autre changement est rejeté
  (`raw ConfigUpdate must tighten…`). Un `BatchUpdate` mixte est rejeté en bloc ;
  une config illisible vaut refus. L'historique de config est horodaté avec la
  même horloge que le reste de la validation du bloc (`now_ms_for_signers`).
- **fix(storage)**: `apply_config_update` faisait lecture → modification →
  écriture **sans verrou** : deux mises à jour concurrentes partaient de la même
  config et la plus lente écrasait l'autre. Nouveau
  `ConfigStorage::apply_config_update_checked(update, …, check)` : la
  vérification et l'écriture se font sous le verrou d'écriture de `RocksStore`,
  sur la valeur exacte que la mise à jour modifie ; un refus renvoie
  `ConfigApplyError::Refused` et n'écrit rien. Le `ConfigUpdate` brut et le
  `GovernanceEnact` l'utilisent tous les deux, avec **une seule règle** :
  `pms_config::notice_elapsed` (`now ≥ max(enact_after, annonce + préavis requis
  par la config courante)` ; un bloc brut = annonce à l'instant). Prouvé par contention réelle
  (8 threads, 320 tentatives) : sans le verrou, 313 mises à jour acceptées mais
  seulement 67 valeurs de départ distinctes (≈ 246 validées contre une valeur
  périmée) ; avec, 281 acceptées et 281 distinctes.
- **fix(governance)**: une proposition « resserrante » (timelock 0) laissée en
  attente pouvait être enactée **après** que la config avait bougé au point d'en
  faire un desserrage (plafond d'accepteurs proposé à 50, abaissé à 5, puis
  enact du 50 → 5 → 50 sans les 45 jours). L'enact exige désormais aussi que le
  préavis requis **par la config courante** soit écoulé depuis l'annonce
  (`required_timelock_ms` re-dérivé sous le verrou) ; sinon rejet
  (`the config changed since the proposal … re-propose it`). Bug antérieur à
  0.35.0, révélé par la revue de A1.
- **fix(governance)**: `direction(SetEmissionCorridor)` ne comparait que
  `ceiling_bps` et `target_bps`. Hausser le **plancher** (qui clampe le taux
  effectif vers le haut) ou changer la **durée d'epoch** (qui déplace l'index
  d'epoch, donc peut ouvrir un budget neuf) passait pour un resserrage —
  instantané en proposition comme, depuis A1, en bloc brut. Les quatre champs
  sont maintenant comparés ; un couloir partiellement posé vaut desserrage.
- **test(api)**: `test_version_response_serialization` et
  `get_v1_version_returns_full_version_payload` attendaient encore
  `API_VERSION = 52` alors que 0.34.0 l'a porté à 56 — rouges sur la branche
  parente, réalignés.
- **DAG_VERSION 3.26.0 → 3.27.0** (nouvelles règles de consensus, MINOR, pas de
  wipe, upgrade coordonné des nœuds). CURRENT_VER inchangé (17), API inchangée.
- **test**: `raw_config_update_{tighten_still_applies_instantly,
  cannot_lift_restricted_mode, fee_change_is_rejected, mixed_batch_is_rejected_whole}`
  (`crates/pms-core/tests/governance_timelock_test.rs`, chemin `persist_block`
  réel), `stale_instant_proposal_cannot_loosen_at_enact` (même fichier),
  `concurrent_tighten_only_updates_are_serialized`
  (`crates/pms-storage/tests/config_write_lock_test.rs`), les cas plancher /
  epoch de `emission_corridor_is_constitution_and_directional`, et
  `test_raw_config_update_cannot_bypass_timelock` (sandbox, HTTP
  `/submit/block`). Chaque test de garde a été vu ROUGE avec son correctif
  neutralisé, puis vert.
- **docs**: `trust-model`, `gouvernance-timelock`, `config-system` ne décrivent
  plus le `ConfigUpdate` brut comme un hot-swap instantané.

### Added (phase A2 — profil de lancement et interrupteurs gouvernés)

- **feat(config,governance)**: `RuntimeConfig.launch_profile` (`open` |
  `closed_loop`, défaut `open`) et `RuntimeConfig.features` (interrupteurs
  `fiat_onramp`, `fungible_market`, `market_pools`, `holder_rewards`,
  `binding_votes`, `weighted_votes`, `game_settlement`), changés uniquement par
  deux nouvelles variantes gouvernées : `ConfigUpdate::SetLaunchProfile` (palier
  Constitution : entrer instantané, quitter 45 j) et `ConfigUpdate::SetFeature`
  (éteindre instantané ; allumer = palier de l'interrupteur, 45 j pour tout ce
  que `closed_loop` interdit, 15 j pour `game_settlement`). Défauts en profil
  `open` : `fiat_onramp` et `fungible_market` allumés (ils existent), le reste
  éteint.
- **feat(consensus)**: invariant du profil dans `RuntimeConfig::apply_update` —
  sous `closed_loop`, aucune config résultante ne peut avoir un interrupteur
  interdit allumé, quel que soit le chemin (bloc brut, enact, batch caché).
  Entrer en `closed_loop` éteint d'office ces interrupteurs. La liste interdite
  est une constante du code (`Feature::forbidden_by_closed_loop`), non
  gouvernable. Une proposition qui violerait le profil est refusée dès
  l'annonce, au consensus (`persist_block`) comme dans le handler.
- **feat(boot)**: `[launch] profile` (obligatoire en testnet/mainnet ; une clé
  inconnue dans `[launch]` fait échouer le chargement) et `[features]`
  (facultatif) dans le TOML déclarent l'attendu. Deux points de contrôle :
  `bin/main.rs` (étape 4b) vérifie juste après l'ouverture de RocksDB, **avant
  tout réseau** (P2P, sync, API interne, API HTTP), et arrête le processus en
  nommant la cause si le DAG diverge ; puis `enforce_launch_profile`, dans
  `serve_api` avant de servir HTTP, revérifie et adopte `closed_loop` par la voie
  de gouvernance (proposition + enact, timelock nul) quand le TOML le demande sur
  un DAG encore ouvert. Le TOML ne peut jamais faire QUITTER la boucle. Un
  suiveur ne forge rien et attend la synchronisation.
- **chore(deploy)**: `deploy-mainnet.sh` affiche le profil déclaré dans la
  config déployée et rappelle qu'au premier démarrage `closed_loop` est écrit au
  DAG (45 j pour en sortir) — l'engagement est visible avant de continuer.
- **refactor(server)**: `AppState::is_coordinator()` remplace six copies du même
  test (`tasks.rs`, `distribute.rs`, `inflation.rs`, `coordinator.rs`,
  `milestone.rs`, `fee_accumulation.rs`).
- **feat(api)**: code stable **`3073` `FeatureForbidden`** (403, message public
  explicite : le profil est une propriété publique du réseau). Renvoyé par
  `POST /admin/governance/propose` et `POST /admin/config` pour une mise à jour
  interdite par le profil. `GET /v1/config` expose `launch_profile` et `features`.
- **chore(config)**: `[launch] profile = "closed_loop"` dans
  `config.mainnet.toml`, `config.prod.template.toml`, `pms-config-user.toml` ;
  `profile = "open"` dans les configs testnet (le passage du testnet en boucle
  fermée reste une décision de l'opérateur).
- **DAG_VERSION 3.27.0 → 3.28.0** (MINOR, pas de wipe, upgrade coordonné),
  **API_VERSION 56 → 57**. CURRENT_VER inchangé (17) : les champs sont
  `#[serde(default)]`, une config antérieure se relit en `open`.
- **test**: `launch.rs` (5 tests dont les 5 règles de démarrage),
  `runtime.rs` (3), `governance_policy.rs` (goldens 0 / 45 j / 15 j),
  `pms-core/tests/governance_timelock_test.rs` (2, consensus sans handler),
  `pms-server/tests/launch_profile_guard.rs` (5, vrai `enforce_launch_profile`
  et vrai routeur). Les trois gardes (invariant, refus à l'annonce au consensus,
  refus `3073` du handler) ont chacune été neutralisées pour voir leurs tests
  rouges.
- **test(e2e)**: `scripts/e2e-launch-profile.sh` — harnais réutilisable sur le
  **vrai binaire** (base jetable, ports dédiés) : adoption au premier démarrage,
  `403/3073` sur `POST /admin/config`, redémarrage conforme, refus de démarrer
  (exit 1) si le TOML dit `open` contre un DAG fermé ou si `[features]` diverge,
  et ce refus tombe avant tout API / P2P. Résultat : 8/8 ; avec la vérification
  de `main.rs` neutralisée, les deux derniers contrôles tombent (6/8).
- **chore(bin)**: `PMS_NO_BROWSER=1` saute l'ouverture automatique du dashboard
  dans un navigateur (exécutions headless, CI, harnais).
- **docs**: nouvelle fiche [[launch-profile]], MOC, renvoi depuis
  [[restricted-mode]], grille `error-codes.md`.

> **Écart au plan** : le faucet n'est pas un interrupteur (un interrupteur
> gouverné imposerait un timelock avant chaque chaîne de dev neuve) ; il sera lié
> au mode réseau et au profil en A3.

### Fixed (phase A3 — l'émission de PMS natif est bornée au consensus)

- **fix(consensus,emission)**: le budget d'émission ne tenait qu'au moment de
  forger (gate du serveur). Un `Mint` signé par le Coordinator et soumis par
  `/submit/block` ou le P2P créait du PMS natif sans budget, plafonné seulement
  par une constante de 1 000 000 par bloc. Désormais `persist_block` applique la
  règle (`pms-core/src/net_adapter/native_emission.rs`) :
  - **tous profils** : une voie budgétée est refusée si `mint_enabled = false`
    (le kill-switch tient au consensus, plus seulement dans le gate) ;
  - **sous `closed_loop`** : tout mint natif déclare sa voie
    (`PlainPayload::Mint.claim`, nouveau `MintClaim`). `Baseline` et
    `TokenConversion` consomment le budget de la période ; `FeeRecycle` ne
    consomme rien mais ne peut rendre que ce que les frais ont détruit ;
    `Faucet` et `OnRamp` (interrupteur `fiat_onramp`, interdit) sont refusés ;
    un mint sans voie est refusé. Invariant tenu : `supply native ≤ supply à
    l'entrée en boucle + Σ émissions budgétées` (`ClosedLoopSupply`, figé au bloc
    qui fait entrer en `closed_loop`).
  - **sous `closed_loop`** : `Reward`, `EncryptedReward` et le `Milestone` qui
    distribue le pool de frais du store aux nœuds sont refusés.
- **fix(consensus,emission)**: un verrou dédié des mints natifs (clé réservée de
  `custodial_mint_locks`) est tenu de la règle jusqu'à l'application du delta
  UTXO. Reproduit sans lui : huit recyclages parallèles portaient la supply à
  111–125 pour un plafond de 100 (5 essais sur 5) ; avec, 97 à chaque fois.
- **fix(contracts)**: un contrat `AccumulateRefund` en PMS natif est refusé au
  consensus (`ContractRegister`), comme il l'était déjà côté HTTP, et n'est plus
  honoré à l'évaluation (contrats enregistrés avant le correctif B2).
- **fix(token)**: sous `closed_loop`, `admin_mint_token` n'ajoute plus la sortie
  de frais de mint en PMS natif — elle était créée de rien (aucun input ne la
  payait). Hors `closed_loop`, comportement inchangé (à corriger à part).
- **refactor(emission)**: la formule du budget et la règle de rollover vivent
  dans `pms_config::emission_budget` (pur), partagées par le gate et le
  consensus. Le budget du consensus se calcule sur le plafond (≥ supply en
  circulation) : un mint honnête passé par le gate n'est jamais refusé.
- **changed(mint)**: le plafond par bloc de `validate_mint_policy` est
  `RuntimeConfig::max_mint_per_block` (gouverné, même défaut 1 000 000) au lieu
  d'une constante `TODO`.
- **feat(api)**: `POST /admin/onramp` exige `fiat_onramp` (`3073` sous
  `closed_loop`, nouveau **`3074` `FeatureDisabled`** en `open` éteint).
  `POST /admin/faucet` est refusé en mode `mainnet` et sous `closed_loop`
  (nouveau **`3075` `FaucetUnavailable`**). Les
  blocs du serveur portent leur voie : inflation `Baseline`, voie B
  `TokenConversion`, distribution des frais `FeeRecycle`, faucet `Faucet`.
- **fix(simulator)**: le funder tente le faucet ; sur `3075` il finance les
  agents sur le solde existant du coordinateur au lieu d'échouer.
- **feat(launch)**: allocation initiale d'un réseau `closed_loop` —
  `[launch] genesis_supply = "N"`. Sans elle, un réseau neuf restait à 0 PMS
  pour toujours (budget = % de la supply). Le montant est ENREGISTRÉ DANS LE DAG
  par l'entrée en boucle (`ConfigUpdate::SetLaunchProfile.genesis_supply` →
  `RuntimeConfig.genesis_supply`) : tous les nœuds le lisent de là, pas de leur
  TOML (qui n'est plus qu'une attente vérifiée au démarrage, règle 6). Le
  Coordinator minte ensuite EXACTEMENT ce montant vers la trésorerie, voie
  `MintClaim::Genesis` ; le consensus refuse tout autre montant, toute seconde
  genèse (même après sortie et ré-entrée) et toute genèse après une émission
  budgétée. Exempte du plafond par bloc SEULEMENT sous `closed_loop` avec des
  sorties toutes natives. Prouvé en process (2 500 000 en trésorerie, rien au
  redémarrage, TOML divergent ⇒ refus) et sur le vrai binaire.
- **fix (revue de A3)** :
  - les voies budgétées portent leur période (`MintClaim::Baseline { epoch }`,
    etc., celle réservée par le gate) : le consensus ne dépend plus de
    l'horloge du nœud pour choisir la période — rejouer l'historique plus tard
    donne le même résultat. Une période close ou en avance de plus de 5 min
    (`EPOCH_CLOCK_TOLERANCE_MS`) est refusée ;
  - le kill-switch exempte SEULEMENT `FeeRecycle` : un mint sans voie n'y
    échappe plus ;
  - le verrou des mints natifs est tenu jusqu'à l'insertion dans le DAG et la
    règle re-vérifie la présence du bloc : une seconde livraison simultanée ne
    consomme pas le budget deux fois (scénario non reproduit en test, fenêtre
    fermée par construction) ;
  - le plafond figé à l'entrée attend un mint natif en cours (même verrou) ;
  - le bridge déplace le plafond : `BridgeLock` natif le baisse, `BridgeMint`
    natif le relève — APRÈS la claim anti-replay du bridge (un `BridgeMint`
    rejoué en parallèle ne relève pas le plafond deux fois) ;
  - verrou dédié `CoreAdapter::native_mint_lock` (au lieu d'une clé réservée
    dans `custodial_mint_locks`) ; une seule fonction de règle,
    `pms_core::net_adapter::closed_loop_admit`, partagée par le consensus et par
    le pré-contrôle du serveur ; `MintClaim::Faucet` sans période (jamais
    budgété) ; `AppState::treasury_address()` remplace deux copies ;
  - la conversion voie B pré-vérifie la règle du consensus
    (`AppState::closed_loop_admits`, même `admit` sur une copie) AVANT de
    brûler les tokens ;
  - le distributeur de frais ne recycle que ce qui tient sous le plafond
    (`cap_native_outputs`) : des frais en attente au moment d'entrer en boucle
    restent brûlés au lieu de bloquer la distribution à chaque cycle (sandbox :
    0.90000029 recyclés pour 0.9000003 de place, supply sous le niveau
    d'entrée) ;
  - le faucet redevient disponible en testnet tant que le profil est `open`
    (refusé en mainnet et sous `closed_loop`, code `3075`).
- **DAG_VERSION 3.28.0 → 3.29.0** (MINOR, pas de wipe, upgrade coordonné),
  **API_VERSION 57 → 58**. CURRENT_VER inchangé (17) : nouvel état sous une clé
  du CF existant `node_fee_pool`, champ `claim` en `serde(default)`.
- **test**: `pms-config` (`emission_budget` : golden 82.19178082, invariant,
  budget consensus ≥ gate, round-trip) ;
  `pms-core/tests/closed_loop_emission_test.rs` (6 tests au `persist_block`
  réel : voies refusées, budget, recyclage borné, parallélisme, kill-switch,
  plafond figé + payloads refusés) ; `contract_validation` (refund natif refusé) ;
  `pms-contracts` (`legacy_native_refund_contract_is_not_honored`) ;
  `pms-server/tests/closed_loop_emission_http.rs` (vraie inflation comptée par le
  consensus, codes 3073/3074/3075) ; sandbox
  `test_closed_loop_emission_end_to_end` (transferts + distribution : supply
  revenue au niveau d'entrée, jamais au-dessus ; voie B +15 ; mints bruts refusés) ;
  harnais réel `scripts/e2e-launch-profile.sh` étendu (13/13, genèse
  comprise). Chaque garde
  (règle, verrou, refus Reward/Milestone, plafond figé à l'entrée) a été
  neutralisée pour voir ses tests rouges.
- **docs**: [[budget-emission]] (règle au consensus), amendement §3.2 de
  `pms-spec-emission-budget.md`, [[trust-model]] (pouvoir de mint du
  Coordinator borné sous `closed_loop`), [[launch-profile]], [[simulator]],
  `error-codes.md` (3074, 3075).

### Added (phase A4 — garde-fous : pas de rachat, pas de chaîne externe, pas de prix)

- **feat(consensus)**: tant que l'interrupteur `fungible_market` est éteint — ce
  qu'impose `closed_loop` —, un `MarketSettle` ne vend qu'un **item** : un
  `asset_sold` qui n'est pas une classe SFT enregistrée est rejeté au
  `persist_block` (`MarketSettle may only sell items …`), y compris en bloc brut
  ou P2P. Même règle que le handler, dans les deux profils. Fail-closed si la
  config ou le registre est illisible. Les items se vendent comme avant, royalty
  comprise. Profil `open` par défaut (interrupteur allumé) inchangé. La config
  est lue une seule fois par bloc `MarketSettle` (réutilisée pour le frais
  sponsorisé).
- **feat(api)**: `POST /v1/market/settle` d'un actif fongible passe par
  `require_feature(FungibleMarket)` : `403` `3073` sous `closed_loop`, `3074` en
  `open` si l'interrupteur est éteint.
- **feat(consensus)**: la destination d'un `BridgeLock` doit être un **autre
  ledger interne enregistré**, quel que soit le profil
  (`BridgeLockResolver::is_internal_bridge_destination`, méthode requise,
  implémentée par `LedgerStoreResolver` sur le registre de ledgers du nœud).
  Sans registre câblé : rejet. Contrôle fait avant la lecture des inputs ; les
  trois contrôles du `BridgeLock` sont regroupés en un seul bras. Avant, seul le handler (`BridgeEngine`) vérifiait
  la destination ; un `BridgeLock` brut signé Coordinator vers un identifiant
  inconnu passait le consensus, sans contrepartie possible pour les fonds.
- **feat(types)**: `PlainPayload::value_reach()` → `ValueReach::{WithinLedger,
  OtherInternalLedger}`, match exhaustif sans joker sur les 35 variantes : seuls
  `BridgeLock` / `BridgeMint` atteignent un autre ledger (interne) ; une future
  variante de paiement sortant ne compile pas sans être classée. La doc de
  `PlainPayload` énonce que les soldes ne sont pas rachetables.
- **docs**: les interrupteurs `binding_votes` / `weighted_votes` sont déclarés
  sans code de vote existant (tout futur vote passera par eux) ;
  [[launch-profile]] (section « Ce que la monnaie ne fait pas », ligne faucet
  corrigée : disponible en testnet tant que le profil est `open`), [[bridge]],
  [[marketplace-royalty]].
- **DAG_VERSION 3.29.0 → 3.30.0** (MINOR, deux règles de consensus nouvelles,
  upgrade coordonné), **API_VERSION 58 → 59** (`/v1/market/settle` peut renvoyer
  `3073`/`3074`). CURRENT_VER inchangé (17).
- **test**: `pms-types-payload/tests/closed_loop_guards.rs` (classification,
  démurrage `None` par défaut pour tokens et classes SFT) ; sandbox
  `test_closed_loop_market_items_only_and_internal_bridge` (vrai moteur : item
  vendu sous `closed_loop`, token fongible refusé en `3073` sans mouvement de
  solde, même vente en bloc brut rejetée avec sa raison, `BridgeLock` vers un
  ledger inconnu rejeté).
- **docs(rustdoc)**: deux liens de doc cassés corrigés (`pms-types-payload` :
  `NftMetadata` ; `pms-interface` : `[DEPRECATED]` échappé) —
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` passe sur les crates touchées.
- **test**: `activity_bridge_lock_in_appears` câble désormais un registre de
  ledgers (le `BridgeLock` vers `side-ledger` est refusé sans). Chaque garde
  (marché, destination du bridge) a été neutralisée pour voir le test sandbox
  rouge : sans la garde du bridge, un `BridgeLock` vers `some-outside-chain` est
  **accepté** (`202`).

### Added (phase A5a — qui lit quoi sous `closed_loop`)

- **feat(api,security)**: sous `closed_loop`, la lecture n'est plus publique.
  Chaque route de lecture a une classe (`api::read_gate::ReadClass`), posée une
  seule fois dans `build_ledger_scoped_routes` / `build_api_router` par
  `closed_loop_read_gate` — donc identique sur `/l/{id}/*`. Profil lu sur le
  main, **fail-closed** (illisible ⇒ `closed_loop`). En profil `open`, rien ne
  change.
  - **publiques** : `/livez`, `/live`, `/healthz`, `/ready`,
    `/v1/governance/{pending,history}`, `/v1/acceptors` ;
  - **clé API** (`1001` sans, `1002` inconnue) : tout le reste — supply,
    config, version, tokens, SFT, sponsor, dag status/tips, estimate-fee,
    nodes, peers, ledgers, bridge, coordinator info, NFT par id, `…/prepare` ;
  - **registre brut** — `/v1/blocks/{id}`, `/v1/blocks/range`,
    `/v1/transaction/{id}`, `/blocks/stream`, `/v1/history/{plain,encrypted}` :
    nouveau scope d'opérateur **`ledger_read`** (`403/1040` sinon). Il s'ajoute
    au scope de la route ; le joker `"*"` (scope par défaut d'une clé neuve) ne
    le contient pas (`api_keys::has_ledger_read`). C'est ce qui garde un
    `MarketSettle` hors de vue des tiers ;
  - **données d'une adresse** — `/v1/wallet/{a}/{utxos,nfts,activity,
    activity/stream}`, `/v1/activity/stream?addresses=`, `/v1/balance`,
    `/wallet/{balance,history}`, `/v1/tx/prepare` (le brouillon renvoie les
    UTXOs de l'expéditeur) : `ledger_read`, ou une clé API **plus la preuve du
    propriétaire** — en-têtes `X-PMS-Owner-{Pubkey,Ts,Sig}` sur
    `owner_read_signing_message` (réseau, méthode, chemin + query **tels
    qu'envoyés**, SHA-256 du corps, pubkey, ts). Fenêtre ±5 min ; une preuve ne
    sert qu'une fois (cache indexé par le message signé, pas par la signature
    ECDSA malléable) ; la clé doit contrôler CHAQUE adresse désignée (chemin,
    `addresses=` — toutes ses occurrences —, `address`, `public_key_hex`,
    `bech32_addr`, `from`). Nouveau code **`1060` `OwnerProofRequired`** (401) ;
    `4001` signature, `4002` périmée ou rejouée, `1050` clé étrangère.
- **feat(api)**: le store de clés vide du mode Dev (qui laisse tout passer en
  `open`) n'ouvre aucune lecture gardée sous `closed_loop` : seul le token admin
  ou une vraie clé passe.
- **refactor(api)**: `middleware::authenticate_api_key` est la source unique de
  l'authentification par clé ; `require_api_key` pose son `ReadPrincipal` en
  extension, que la garde relit sans ré-authentifier.
- **fix(api)**: `/l/{id}/*` transmet l'URI envoyée (`OriginalUri`) au routeur
  interne — la preuve signe le chemin que le client a réellement envoyé.
- **fix (revue de A5a)** :
  - `/v1/nft/transfer/prepare` re-chiffrait les métadonnées de N'IMPORTE QUEL
    NFT vers une clé X25519 choisie par l'appelant, pour toute clé API. Le
    handler exige désormais que `from_address` soit le propriétaire actuel
    (`403/1050`, dans les deux profils) ; sous `closed_loop`, la preuve doit en
    plus couvrir `from_address`. `/v1/nft/{id}` (propriétaire d'un token, la
    recherche inverse d'une route d'adresse) passe en classe registre brut ;
  - le flux `/v1/wallet/{a}/activity/stream?x25519_sk_hex=…` émettait chaque
    enveloppe chiffrée indéchiffrable du ledger, soit le fil global des blocs
    chiffrés : il n'émet plus que celles qui concernent l'adresse ;
  - le cache anti-rejeu est partitionné par clé API (20 000 preuves par clé) :
    une clé ne peut plus le saturer pour toutes les autres. Avance maximale
    d'une preuve : 1 min (5 min dans le passé) ;
  - un TOML `[launch] profile = "closed_loop"` garde les lectures avant que le
    DAG l'ait adopté (suiveur pas encore synchronisé, config absente = `open`) ;
  - `/debug/slow` exige une clé sous `closed_loop` ; le CORS de l'engine
    autorise les en-têtes de preuve.
- **API_VERSION 60 → 61**. DAG_VERSION et CURRENT_VER inchangés (aucune règle
  de consensus, aucun schéma).
- **test**: `pms-server/tests/closed_loop_reads.rs` (4 tests, vrai routeur et
  vraies clés : codes exacts, rejeu, preuve d'un autre chemin, clé étrangère,
  sujet caché dans le corps ou dans une query multi-adresses, profil `open`
  inchangé, store Dev vide). Garde neutralisée ⇒ 3 tests sur 4 rouges. Sandbox
  `test_closed_loop_reads_over_http` (vrai serveur TCP, clé créée par
  `/admin/api-keys`, `/l/eden/…` : preuve signée sur le chemin interne
  refusée `4001`, bonne preuve → 7 EDN sur eden, 10 PMS sur main). Les helpers
  de solde de la sandbox (`get_balance`, `get_supply`, `get_utxos`,
  `get_utxo_refs`) lisent au token opérateur. Harnais réel
  `scripts/e2e-launch-profile.sh` étendu (lectures A5 sur le vrai binaire).
- **docs**: [[launch-profile]] (section « Qui lit quoi »),
  [[api-key-authentication]] (scope `ledger_read`), `error-codes.md` (`1050`,
  `1060`), [[trust-model]] (vérifiable publiquement en `open` seulement),
  [[payment-rail-integration]].

### Added (phase A5b — le P2P n'est plus une seconde voie de lecture)

- **fix(p2p,security)**: le `Hello` n'était pas signé (`node_id` simplement
  déclaré), un `HelloAck{ok:true}` envoyé sans `Hello` suffisait à passer la
  poignée de main, et toute socket entrante recevait les blocs diffusés, même
  avant la poignée de main, jusqu'au timeout d'inactivité (60 s). Le serveur
  TLS P2P n'exige pas de certificat client (pas de mTLS, contrairement à ce
  que disait [[p2p-network]]).
- **feat(p2p)**: preuve de possession de la clé de nœud.
  `Hello.wants_auth` (`serde(default)`) demande au pair un
  `NetMsg::HelloAuth { sig }` : sa signature sur
  `server::p2p_auth_message(network_id, nonce de NOTRE Hello, son node_id,
  NOTRE node_id)` — défi frais par connexion, vérifieur désigné, preuve
  mutuelle. **Le dialer prouve le premier** ; le côté entrant ne signe
  qu'après avoir vérifié la preuve du dialer. Revue de A5b : sans cet ordre ni
  le vérifieur dans le message, un nœud autorisé signait le défi de n'importe
  quel pair entrant et servait d'oracle — un attaquant relayait le défi d'une
  victime et s'y faisait passer pour lui (test `a_relayed_proof_is_useless`,
  rouge avec l'ancien ordre). Au plus 2 vérifications de preuve par
  connexion (anti-DoS ECDSA) ; le statut `closed_loop` est relu au plus une
  fois par seconde côté P2P (un passage en boucle fermée s'applique aux pairs
  ≤ 1 s plus tard ; au démarrage, le TOML le couvre). Sous `closed_loop` (DAG du main,
  ou TOML qui l'attend — `Server::expect_closed_loop`, posé par `bin/main.rs` ;
  illisible ⇒ oui) : la clé doit figurer dans le nouveau
  **`[p2p] allowed_node_keys`** (`HelloAck{ok:false, "node key not allowed"}`
  sinon), la poignée de main ne s'achève que sur une preuve valide, une liste
  vide refuse tout pair (fail-closed), et un pair non prouvé qui envoie autre
  chose que `Ping`/`Pong` est déconnecté — y compris si le profil change
  après sa connexion.
- **fix(p2p)** (tous profils): aucune diffusion à un pair avant sa poignée de
  main (`PeerState::{handshaked, authenticated}`,
  `receives_broadcasts`) ; avant la poignée de main, le délai de lecture est
  le délai de handshake (1,5 s).
- **feat(interface)**: `NetDagAdapter::closed_loop_status` (défaut
  `Ok(false)`, implémenté par `CoreAdapter` sur la config de son store).
- **compat**: en profil `open`, la poignée de main historique (sans
  `wants_auth`, ni preuve) est inchangée ; un nœud ancien qui reçoit
  `HelloAuth` n'y voit qu'une ligne non parsée (tolérée). `Hello.proto` reste
  `1` et `Network.protocol_version` n'est **pas** bumpé : il est aussi porté
  par chaque bloc (`WireMeta`) et le changer invaliderait l'historique ; le
  changement de message est additif.
- **chore(config)**: `allowed_node_keys = []` documenté dans
  `config.mainnet.toml` et `config.prod.template.toml` (Coordinator seul :
  aucun pair, c'est voulu).
- **résidus connus (hors A5b)** : le listener TLS ne consulte pas
  `strict_whitelist` (IP) ; `max_connections` n'est pas réellement appliqué
  (permis relâché dès les tâches lancées) ; l'état des pairs est indexé par
  `SocketAddr` (deux connexions vers la même adresse partagent une entrée) ;
  `GetBlocks` ne plafonne pas le nombre d'ids servis — tous antérieurs, à
  traiter avec B7.
- **test**: `pms-server/tests/p2p_closed_loop.rs` (8 tests, vrai `Server::run`
  sur TCP et RocksDB, entrée en `closed_loop` par un `ConfigUpdate` brut signé
  Coordinator, clients bruts message par message). `p2p_auth_required`
  neutralisé ⇒ 4 tests sur 6 rouges (les deux autres prouvent ce qui vaut dans
  tous les profils). Nouveau helper testkit `spawn_node_rocks_with_p2p`
  (config `[p2p]` imposée).
- **docs**: [[p2p-network]] (authentification, correctif mTLS, `HelloAuth`),
  [[launch-profile]].

### Fixed (phase A5c — le gateway ne sert plus de données lui-même)

- **fix(gateway,security)**: `/v1/tips`, `/v1/utxos/{a}`, `/v1/blocks/{id}`,
  `/submit/block` et `/v1/config` étaient servies par le gateway via
  `/internal/*`, **sans transmettre aucun en-tête** : pointé sur le port
  interne (sans auth), il donnait à n'importe qui les UTXOs d'une adresse et
  les blocs bruts, hors de toute garde ; pointé sur le port public (compose
  actuels), ces routes répondaient 502. Retirées : elles passent par le
  fallback vers les routes publiques de l'engine, derrière ses gardes
  (`/v1/blocks/{id}`, `/submit/block`, `/v1/config` à l'identique ; UTXOs :
  `/v1/wallet/{a}/utxos` ; tips : `POST /v1/dag/tips`).
- **fix(gateway)**: le fallback refuse (`404`, sans appel amont) `/internal/*`
  et tout chemin à segment `.`/`..` ou encodé (`%2e`, `%2f`) — revue de A5c :
  le fallback proxifiait aussi `/internal/*`, ouvert à tous avec
  `docker-compose.vps.yml` (`ENGINE_URL` = port interne). Test
  `internal_api_is_never_proxied` (l'engine compte ses requêtes : une seule,
  `/v1/supply`, l'atteint).
- **fix(gateway)**: `FORWARDED_HEADERS` transmet `X-Admin-Token` et la preuve
  `X-PMS-Owner-{Pubkey,Ts,Sig}` ; le CORS restreint autorise `X-API-Key` et ces
  en-têtes. Sans eux, aucune lecture d'adresse ne passait le gateway sous
  `closed_loop`.
- **chore(scripts)**: `verify_vps.sh`, `docker_test.sh` sondent
  `/v1/governance/pending` (public dans tous les profils) au lieu de
  `/v1/tips`.
- **test**: `gateway_keeps_closed_loop_reads_gated` — le VRAI `build_app`
  devant le VRAI routeur engine en `closed_loop` servi sur TCP : `1001`,
  `1040`, `1060` transmis, alias UTXO retiré (`404`), preuve de propriétaire
  traversant le proxy (`200`).
- **docs**: [[gateway]].

### Changed (revue `/simplify` de A5)

- **refactor(api)**: cache anti-rejeu à plat (unicité en O(1) toutes clés
  confondues, compteur par clé, purge des expirées toutes les 30 s au lieu d'un
  balayage par requête) ; la garde reprend le `ReadPrincipal` posé par
  `require_api_key` sans le cloner et n'authentifie plus en copiant les
  en-têtes ; `LEDGER_READ_SCOPE` vit dans `api_keys` (une seule constante) ;
  les lectures globales (nœuds, pairs, ledgers, bridge, debug) sont sous UNE
  garde — une route ajoutée au groupe en hérite.
- **refactor(p2p)**: une seule prise en charge de `HelloAuth` (avant comme
  après la poignée de main).
- **refactor(gateway)**: noms des en-têtes de preuve partagés entre le forward
  et le CORS ; `EngineClient::post` et la dépendance `pms-wire`, devenus
  morts, retirés. `nft/transfer/prepare` d'un token inconnu rend `404/3040`.
- **docs(rustdoc)**: `api_keys::resolve_scope` (bloc `text`), lien privé de
  `read_gate`. `pms-server` garde 10 liens cassés antérieurs, hors A5.
- **non retenu** : passer l'attente `closed_loop` du TOML à `Server::new`
  (≈ 15 sites d'appel), un amont distinct pour la santé du gateway, des
  helpers testkit communs aux tests A5, un helper de hachage partagé avec
  `/v1/register` et le bridge — à reprendre hors de cette phase.

### Fixed (les ledgers custom suivent `closed_loop` — trou commun à A3 et A4)

- **fix(launch)**: les règles `closed_loop` du consensus lisent le profil dans la
  config de CHAQUE ledger, et un ledger custom restait en `open` quand le main
  entrait en boucle fermée. Un bloc brut signé Coordinator sur `/l/{id}/…`
  échappait donc au budget d'émission (A3) — puis le bridge portait ce PMS vers le
  main en relevant son plafond — et à la règle « items seulement » du marché (A4).
  Reproduit en sandbox : sur eden encore ouvert, un mint natif brut sans voie est
  accepté (`202`).
- **fix(launch)**: chaque ledger porte désormais son profil dans **son propre
  DAG** (pas de lecture du main au consensus, qui rendrait le rejeu d'un suiveur
  dépendant de l'état courant d'un autre ledger). Le Coordinator fait entrer
  chaque ledger custom en `closed_loop` par proposition `Constitution` + enact sur
  ce ledger (`launch_guard::sync_ledger_profiles` / `align_ledger_profile`, même
  helper `enter_closed_loop_by_governance` que l'adoption du main) : au
  démarrage (refus de démarrer si un ledger ne peut pas suivre), dès que le profil
  du main change — nouvel événement `PmsEvent::LaunchProfileChanged`, émis par
  `CoreAdapter::note_launch_profile_change`, le point unique de TOUS les chemins
  (`ConfigUpdate` brut, enact, synchro), donc sans fenêtre —, à la création d'un
  ledger (`POST /admin/ledgers/create` renvoie `ledger.launch_profile`, `500` si
  l'alignement échoue), et en reprise toutes les 30 s (événement perdu, échec à
  retenter). Une seule tâche, `spawn_ledger_profile_sync_task` (Coordinator
  seulement, en pause sous read-only, spawnée dans `serve.rs` et les deux sites de
  la sandbox), écoute l'événement et le minuteur. Un suiveur ne forge rien et
  attend la synchro.
- **fix(consensus)**: sous `closed_loop`, un mint `Genesis` n'est admis que sur le
  ledger main (`CoreAdapter::is_main_ledger`) : un `SetLaunchProfile` brut avec
  `genesis_supply` sur un ledger custom n'ouvre plus de mint hors budget.
  L'identité du ledger est donnée à l'adapter à sa construction
  (`NetDagAdapter::set_ledger_id`, appelé par `LedgerInstance::bootstrap` avant
  tout bloc), indépendamment du câblage du bridge.
- **refactor(api)**: `AppState::for_ledger` construit l'état ciblant un ledger
  custom ; le routage `/l/{id}/*`, le distributeur de frais et l'alignement
  l'utilisent (le distributeur en avait une copie manuscrite).
  `pms_config::MAIN_LEDGER_ID` remplace le littéral `"main"` sur ces chemins
  (`tasks.rs`, `state.rs`, `LedgerManager::default_ledger`).
- **docs**: [[launch-profile]] (section « Ledgers custom »), [[budget-emission]]
  (plafond et budget par ledger, genèse sur le main ; la description du verrou
  natif, périmée depuis A3, est corrigée), [[multi-ledger]].
- **DAG_VERSION 3.30.0 → 3.31.0** (MINOR, règle de genèse), **API_VERSION 59 →
  60**. CURRENT_VER inchangé (17).
- **test**: `genesis_is_refused_outside_the_main_ledger` (pms-core : même bloc
  refusé sur eden, accepté sur main) ; sandbox
  `test_custom_ledgers_follow_closed_loop` (eden ouvert accepte le mint brut ;
  après l'entrée du main PAR UN BLOC BRUT, eden est `closed_loop` dans son propre
  historique de gouvernance, son mint brut sans voie et sa vente fongible brute
  sont refusés ; un ledger créé ensuite naît `closed_loop`) et
  `test_boot_guard_aligns_a_ledger_left_open` (ledger ajouté sans alignement sous
  un main fermé : le vrai `enforce_launch_profile` l'aligne, un second passage ne
  forge rien). L'émission de l'événement a été neutralisée pour voir le premier
  test rouge (eden reste `open`). La sandbox garde son `AppState`
  (`Sandbox::state`) ; ses helpers `tips_on` / `submit_wire_block(ledger, …)` /
  `submit_raw_plain_on` visent un ledger custom.
- **docs(rustdoc)**: liens de doc cassés corrigés dans `pms-event` (URLs nues),
  `pms-config` (`[rocks]`/`[network]`, lien vers un module privé) — ces crates
  passent `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`. `pms-core` et
  `pms-server` gardent une dette rustdoc antérieure (≈ 25 liens, hors de ce
  changement).

### Added (phase A6 — limites de transfert gouvernées)

- **feat(consensus)**: trois limites de transfert **par adresse** (identité
  d'adresse : formes hex et bech32m confondues), chacune facultative, appliquées
  dans `persist_block` — donc aussi aux blocs bruts de `/submit/block` et aux
  blocs reçus d'un pair :
  - plafond par transfert, par actif (`max_native_per_transfer`,
    `max_asset_per_transfer`) ;
  - nombre de transferts par **jour du DAG** (`max_transfers_per_day`) ;
  - délai d'une adresse neuve (`new_address_cooldown_days`) : créditée pour la
    première fois le jour `D`, elle ne peut rien envoyer avant `D + n`.
  Sont des transferts : `TxUtxo` clair ou chiffré (le consensus lit
  l'émetteur dans le delta UTXO fourni par le handler), `MarketSettle`
  (l'acheteur envoie le prix, le vendeur l'item), `SponsorDeposit`, `BridgeLock`
  (`transfer_limits::is_transfer`, `match` exhaustif sans joker). Rendu de
  monnaie, frais brûlés et destinataires exemptés ne comptent pas. Exemptés
  d'office : clé Coordinator courante, adresses de frais du protocole,
  accepteurs inscrits ; plus la liste gouvernée `exempt`. Inerte tant
  qu'aucune limite n'est posée : rien n'est lu ni écrit.
- **feat(consensus)**: nouveau payload `PlainPayload::ChainDay { day }`
  (Coordinator seulement) — le **jour du DAG**. Un bloc ne porte pas
  d'horodatage signé : compter les transferts sur l'horloge du nœud ferait
  rejeter par un suiveur qui rattrape l'historique des blocs que le Coordinator
  a acceptés. Le jour est strictement croissant et jamais en avance de plus de
  5 min sur l'horloge du validateur (personne ne l'avance plus vite que le temps
  réel). Sans `ChainDay`, les compteurs s'accumulent : plus strict, jamais plus
  lâche. Tâche `spawn_chain_day_task` (Coordinator, en pause sous read-only,
  spawnée dans `serve.rs` et les deux sites de la sandbox) : forge le jour UTC,
  une minute au plus après minuit, sur chaque ledger dont les limites en
  dépendent.
- **feat(config,governance)**: `RuntimeConfig.transfer_limits`
  (`TransferLimits`, défaut « aucune limite ») et
  `ConfigUpdate::SetTransferLimits`, palier **Policy** : poser ou baisser une
  limite, allonger le délai, retirer une exemption = instantané ; relever,
  retirer, raccourcir, ajouter une exemption = 15 jours. Depuis « aucune
  limite », toute config (exemptions comprises) est un resserrage.
- **feat(boot)**: `[launch.limits]` (clés inconnues refusées). Premier démarrage
  sur un DAG sans limite : le Coordinator les écrit (proposition Policy au
  timelock nul + enact) et ajoute ses propres adresses aux exemptions (nœud,
  trésorerie, shards, adresses de frais — `coordinator_owned_addresses`). Ensuite
  le DAG doit les égaler, **dans les deux sens** — plus lâche ou plus strict,
  le TOML fait refuser le démarrage : un fichier n'annule pas une décision de
  gouvernance au redémarrage (`limits_adoption`, règle 7 de
  `check_launch_expectations`). La garde de démarrage adopte désormais profil
  puis limites, une étape à la fois.
- **feat(storage)**: CF `transfer_limits` à trois espaces de clés (jour du DAG,
  compteurs `jour ‖ identité`, premier crédit) — un CF au lieu des deux prévus,
  pour ne pas payer deux jeux de memtables par ledger. Écrit dans le
  `WriteBatch` du bloc (`BlockWrite.transfer_limits`, valeurs absolues) ; un
  `ChainDay` purge d'un `delete_range` les jours révolus. **CURRENT_VER 17 →
  18** (`mig_17_to_18`, additif).
- **feat(core)**: autorité RAM (`TransferLimitState` : jour, compteurs du jour,
  premiers crédits récents ; RocksDB au redémarrage et hors cache). Vérification
  AVANT toute consommation irréversible (claims des inputs, anti-rejeu bridge
  et custodial, plafond natif du bridge) : un refus ne laisse rien à défaire.
  Tout bloc à delta UTXO prend le verrou du jour en lecture, PUIS lit la config,
  et le tient jusqu'après son `apply_diff` ; un transfert y ajoute les verrous
  de ses identités imputées (64, pris dans l'ordre). Un `ChainDay` et
  l'instantané d'activation du délai prennent le verrou en écriture.
  **Instantané d'activation** : quand une config fait passer le délai de 0 à
  `n`, chaque identité qui détient un solde est notée ancienne (jour 0), lue
  dans les caches de solde (`ShardedUtxoSet::holder_addresses`, complets) —
  sans lui, une poussière envoyée à un ancien porteur lui imposait le délai.
  `NetDagAdapter::chain_day`. Métrique `pms_transfer_limit_rejections_total`.
- **feat(api)**: code stable **`5040` `TransferLimitExceeded`** (429, message
  public vague « Transfer limit reached » : laquelle a joué, et l'âge de
  l'adresse, restent internes) sur `/submit/block`, `/v1/wallet/tx/send`,
  `/v1/wallet/send-simple`, `/v1/market/settle`
  (`ApiError::from_consensus_rejection`, `ApiError::into_json_reply`).
  `GET /v1/config` expose `transfer_limits` quand elles sont posées.
- **chore(config)**: `[launch.limits]` prudentes dans `config.mainnet.toml`,
  `config.prod.template.toml`, `pms-config-user.toml` (10 000 PMS par transfert,
  100 transferts/jour, 1 jour de délai), à revoir avant le premier démarrage.
- **fix(tests)**: `multi_ledger_test`, `bridge_test`, `bridge_e2e_test` ne
  compilaient plus depuis A5b (`P2pConfig` littéral sans `allowed_node_keys`) :
  `..P2pConfig::default()`.
- **DAG_VERSION 3.31.0 → 3.32.0** (MINOR, pas de wipe ; upgrade coordonné avant
  de poser une limite), **CURRENT_VER 17 → 18**, **API_VERSION 61 → 62**.
- **test**: `pms-config` (sens, adoption, TOML, règle 7, goldens 0 ms / 15 j du
  palier), `pms-core` unitaires (`outflows` : paiement, `MarketSettle`,
  co-dépense ; `admit` : plafond, délai, compte, remise à zéro),
  `pms-core/tests/transfer_limits_test.rs` (vrai `persist_block`, RocksDB :
  plafond et état inchangé, relèvement brut refusé, compte suivant `ChainDay`
  et `ChainDay` qui recule / se répète / anticipe refusés, purge persistée,
  délai d'adresse neuve, exemptions, chemin chiffré, 8 transferts concurrents
  pour 3 permis ⇒ exactement 3, poussière sur un ancien porteur sans effet —
  rouge sans l'instantané), `pms-server/tests/transfer_limits_http.rs`
  (vraie garde de démarrage, vraie `chain_day_tick`, `/admin/config`,
  `/submit/block` → `429/5040`). Règle neutralisée ⇒ 5 tests de consensus sur 7
  rouges ; verrous d'identité neutralisés ⇒ 4 à 8 transferts acceptés au lieu
  de 3.
- **docs**: nouvelle fiche [[transfer-limits]], MOC, [[launch-profile]],
  `error-codes.md` (5040), [[block-payloads]] (`ChainDay`), [[storage-rocksdb]]
  (CF `transfer_limits`).

- **fix (revue de A6)** : l'ancienneté d'une adresse était lue dans
  `address_index`, qui suit le cache LRU (évictions, reconstruction au
  démarrage) : verdict différent d'un nœud à l'autre, et un ancien porteur
  hors cache recevant une poussière se voyait imposer le délai → remplacé par
  l'instantané d'activation. La vérification était placée après les
  anti-rejeux bridge/custodial et l'ajustement du plafond natif du bridge, non
  défaits en cas de refus → déplacée avant. Un TOML plus strict que le DAG
  défaisait silencieusement un relèvement enacté par la gouvernance → refus de
  démarrer. Un input disparu entre la validation et la vérification renvoyait
  `5040` → message sans préfixe de limite. Les transferts de NFT restent hors
  périmètre (pas de monnaie déplacée ; une vente passe par `MarketSettle`).
- **perf (mesure)**: bench `bench_transfer_limit_overhead` (release, 20 000
  transferts parallèles par `persist_block`, jusqu'à la file de persistance) :
  limites éteintes ≈ 33 900 tx/s en moyenne de 3 runs, les trois limites
  actives (pire cas : un premier crédit par transfert) ≈ 32 800 tx/s, soit
  ≈ −3 % dans un bruit de ±8 % entre runs. L'écriture RocksDB de fond n'est pas
  mesurée ici.

- **refactor (revue `/simplify` de A6)** :
  - un état des limites illisible (RocksDB, config, montant) refuse toujours le
    bloc mais sans le préfixe de limite : plus de `429/5040` ni d'incrément de
    `pms_transfer_limit_rejections_total` sur une panne
    (`TRANSFER_LIMIT_STATE_UNAVAILABLE`, test `only_transfer_limits_map_to_5040`) ;
  - le compteur du jour ne lit plus RocksDB pour une adresse absente de la RAM
    une fois qu'un `ChainDay` a été appliqué par le processus (RAM complète
    pour ce jour) ; les exemptions par accepteur sont mémoïsées par bloc ;
  - `ChainDay` forgé par `market::forge_persist_plain` (plus de copie) ;
    `CHAIN_DAY_CLOCK_TOLERANCE_MS` = `EPOCH_CLOCK_TOLERANCE_MS` ;
    `demurrage::DAY_MS` = `pms_config::DAY_MS` ; `counter_key` réutilise
    `counter_day_start` ; doc de `mig_16_to_17` remise en place.
  - non retenu : un `PutResult` typé pour les limites au lieu du préfixe (touche
    tous les `match` du moteur — `internal_api`, `consolidation` et le
    `BridgeEngine` gardent leur mapping générique) ; garder en RAM les
    identités anciennes (mémoire ∝ porteurs) ; regrouper les atomiques des deux
    voies d'application de config (motif `was_closed` existant de A3) ;
    déplacer le harnais `Engine` des tests de consensus dans `pms-testkit`
    (A8) ; les exemptions automatiques du Coordinator ne sont ajoutées qu'à
    l'amorçage TOML (une proposition manuelle les liste explicitement).
- **test(e2e)**: `scripts/e2e-launch-profile.sh` étendu sur le vrai binaire —
  `[launch.limits]` écrit au DAG avec les adresses du Coordinator exemptées,
  `ChainDay` du jour écrit au démarrage, redémarrage sans réécriture, TOML plus
  lâche refusé avant tout réseau : **24/24**.

> **Écarts au plan** : (1) le plan supposait un « horodatage de bloc » qui
> n'existe pas — d'où `ChainDay` ; (2) un CF au lieu de deux ; (3) le délai
> d'adresse neuve se compte en jours du DAG (pas en secondes) ; (4) les ledgers
> custom ne sont pas amorcés par `[launch.limits]` (gouvernance par ledger).
> **Limite connue** : deux blocs frères persistés par un suiveur dans un autre
> ordre que le Coordinator, de part et d'autre d'un `ChainDay`, pourraient être
> comptés sur des jours différents ; un suiveur ne voit pas les payloads
> chiffrés — même classe que la validation chiffrée elle-même.

### Added (phase A7 — la page publique et les docs disent ce que fait le code)

- **docs**: nouvelle page publique **`docs/CLOSED_LOOP.md`** (anglais simple,
  sans affirmation juridique) : ce qu'on peut faire sous `closed_loop`, ce que
  le moteur refuse et avec quel code, les 7 interrupteurs, comment le profil
  tient (DAG, 45 j de préavis pour sortir, refus de démarrer, `ConfigUpdate`
  brut resserrant seulement, ledgers custom), la borne de l'émission, qui lit
  quoi, les limites de transfert, ce que le profil ne change PAS (un seul
  opérateur, gel / saisie / inversion, surface custodiale, règles appliquées
  par le logiciel que l'opérateur exécute, vérification réservée aux détenteurs
  d'une clé `ledger_read`) et comment vérifier. Lien depuis `README.md`.
- **test(docs)**: `crates/pms-config/tests/closed_loop_doc.rs` (3 tests) —
  échoue si la page emploie un vocabulaire de placement ou juridique (listes
  `BANNED_WORD_STARTS` / `BANNED_PHRASES` ; le détecteur est sondé sur 10
  formes, dont une expression coupée par un retour à la ligne), si un interrupteur de `Feature::ALL` manque au tableau ou y porte
  un autre statut que `Feature::forbidden_by_closed_loop`, ou si un fichier cité
  n'existe plus. Chacune des trois gardes a été vue rouge (mot interdit
  ajouté, `game_settlement` marqué interdit, chemin renommé), puis verte.
- **fix(storage,ledger)**: `[rocks] checkpoint_interval_secs` n'était lu
  nulle part : `LedgerInstance::bootstrap` passait `None` à
  `RocksStore::from_shared_db`, donc l'engine faisait un checkpoint toutes les
  24 h quel que soit le TOML (`config.{mainnet,testnet}.toml` déclarent 3600).
  La valeur est maintenant transmise par `LedgerManager` (démarrage et
  `add_ledger`). Le défaut a une seule source,
  `pms_config::DEFAULT_CHECKPOINT_INTERVAL_SECS` (24 h, utilisé par les deux
  constructeurs de `RocksStore`) ; la rétention est nommée (`CHECKPOINTS_KEPT`
  = 3). **Effet au déploiement** : un engine testnet/mainnet passe de 1 à 24
  checkpoints par jour (liens physiques RocksDB, 3 gardés). Test
  `checkpoint_interval_from_settings_reaches_every_store` (pms-ledger), vu rouge
  avec le `None` remis (86400 s au lieu de 3600 s).
- **test(docs)**: `crates/pms-server/tests/doc_versions.rs` compare le tableau
  « Versions » du MOC à `CARGO_PKG_VERSION`, `CURRENT_VER`, `DAG_VERSION` et
  `API_VERSION` (vu rouge sur une valeur périmée). La copie des numéros dans
  `storage-rocksdb` est remplacée par un renvoi au MOC.
- **docs(trust-model)**: la section « Backups » annonçait un cron quotidien à
  03:00 UTC, un volume séparé et 30 jours de rétention. Le code fait un
  checkpoint toutes les `checkpoint_interval_secs` (1 h en testnet/mainnet
  depuis le correctif ci-dessus, 24 h si absent ; toujours 24 h avant 0.35.0),
  garde les **3 derniers**, sur le **même volume** que la base, et aucun script
  ne copie hors du VPS — corrigé, ainsi que le RPO du tableau SPOF. La comparaison Bitcoin/Ethereum (« mint arbitraire », « tout le DAG
  est public ») et le paragraphe CGV distinguent désormais `open` et
  `closed_loop` (le paragraphe CGV reste à faire relire par un conseil). La
  preuve de passif est dite prévue (B5), pas publiée.
- **docs**: `storage-rocksdb` (défaut réel du checkpoint et rétention), rustdoc de
  `Rocks::checkpoint_interval_secs` (« défaut 21600 » était faux : 86400),
  MOC (tableau des versions réaligné :
  il annonçait 0.33.0 / 16 / 3.21.0 / 52), `WHITEPAPER.md` §4.3 (la config
  n'est plus « hot-swappable » depuis A1 : resserrage instantané, le reste par
  proposition + préavis), [[launch-profile]] (page publique, test, taux de
  conversion voie B).
- **docs(journey-map)**: nouveau `journey-map.html` à la racine (skill
  `journey-mapper`) — 5 acteurs, 11 parcours, 35 moments : wallet et premiers
  fonds, envoi, lecture signée par une app, jeu des cubes et conversion EDN,
  vente d'item, lancement `closed_loop`, gouvernance, gel/saisie/inversion,
  audit `ledger_read`, sortie du read-only, nœud suiveur. Les colonnes
  « thinking / pain / opportunity » sont des hypothèses (`[Assumption]`),
  « evidence » est vide. Vérifié dans un navigateur (rendu, aucune erreur
  console).

> **Écart constaté (non corrigé en A7)** : la décision 4 du plan voulait un taux
> de conversion EDN → PMS « fixé par la gouvernance ». Le taux R vit dans un
> contrat `OnTokenBurn` → `MintNative` que l'opérateur enregistre ; le changer
> ne passe par aucun préavis. La page publique le dit tel quel.

- **docs(CLAUDE.md, plan.md)**: wording aligné sur `closed_loop`, après accord
  de l'utilisateur. `CLAUDE.md` décrit un moteur de ledger custodial à opérateur
  unique sans entrée ni sortie d'argent réel (au lieu de « moteur bancaire
  crypto ») ; la checklist mainnet vérifie le profil au premier démarrage au
  lieu de « Stripe / fiat on-ramp activé ». `plan.md` : « monnaie de réserve »
  → « monnaie du réseau », valeur « adossée à la demande » → « ne s'échange pas
  contre de l'argent réel ; quantité bornée par le budget d'émission » ; la
  Phase 1 (§3.2 et roadmap) devient genèse + émission de base budgétée, la voie A
  étant interdite tant que le profil est `closed_loop` (45 j de préavis pour en
  sortir). Suite : le titre de section « Crypto Banking Engine » et la phrase
  « Ce projet gère de l'argent réel » de `CLAUDE.md` sont réécrits ; dans
  `plan.md`, le schéma §5 remplace l'acheteur fiat par la genèse et l'émission
  de base, et la question ouverte n°3 ne cite plus l'on-ramp.


### Added (phase A8 — matrice de bout en bout `closed_loop`)

- **test(e2e)**: `crates/pms-server/tests/closed_loop_profile.rs` (7 tests
  sandbox, `#[ignore]`) — un réseau qui NAÎT fermé : TOML `[launch] profile =
  "closed_loop"`, `genesis_supply = "1000000"`, `[launch.limits]`, écrits au DAG
  par la vraie garde de démarrage ; jamais de faucet ni de profil `open`. Une
  ligne par promesse de `docs/CLOSED_LOOP.md` :
  - démarrage : historique public (entrée `constitution` avec genèse, limites),
    genèse unique à la trésorerie, plafond 1 000 000 ; TOML `open`, `[features]
    fiat_onramp = true`, autre genèse, limites plus lâches ⇒ refus de démarrer ;
    garde rejouée sans effet ;
  - items 1–8 avec le code exact ET l'état inchangé : on-ramp `3073` (+ voie
    brute), faucet `3075` (+ voie brute), mint sans voie, 2e genèse, budget
    dépassé (`remaining=82.19178082`), `Reward`, `Milestone` distribuant,
    contrat de remboursement natif, les 6 interrupteurs interdits par 5 chemins,
    sortie du profil (45 j, enact `3071`, bloc brut refusé), marché fongible,
    bridge vers une autre chaîne ;
  - item 9 : publics / `1001` / `1002` / `1040` / `1060` / `4002` / `1050`, et
    le P2P sur le listener de la sandbox (clé hors liste refusée, clé listée
    prouvée servie) ;
  - item 10 : `429/5040` (message vague), compte du jour, délai d'adresse neuve,
    relèvement temporisé 15 j ;
  - ce qui reste allumé : émission de base (golden 82.19178082, une fois par
    période), transferts custodial et signé, frais, tokens, SFT et royalty
    (20 %), NFT, gel / dégel / saisie, inversion, ledger custom né fermé,
    cession d'un ledger, gouvernance ; rotation de la clé Coordinator (l'autorité
    passe, le profil reste).
- **test(harness)**: la sandbox sort de `dag_sandbox.rs` vers le module partagé
  `crates/pms-server/tests/sandbox/mod.rs` (`mod sandbox;`), avec
  `boot_sandbox_with(SandboxOptions)` : section `[launch]` remplacée, fichier de
  config par binaire, listener P2P avec `allowed_node_keys`, trésorerie = wallet
  de l'opérateur ; `Sandbox::use_api_key`. Chaque démarrage de sandbox exécute
  désormais la vraie garde `enforce_launch_profile` (comme `serve_api`) et
  `expect_closed_loop` (comme `bin/main.rs`). Les 65 tests de `dag_sandbox`
  passent inchangés.
- **test(harness)**: `pms_testkit::ConsensusEngine` — le moteur de consensus de
  test (RocksDB temporaire + vrai `CoreAdapter` + Coordinator de test), dupliqué
  dans `closed_loop_emission_test` et `transfer_limits_test`, vit dans
  `pms-testkit` (`mint_outputs`, `mint_claimed`, `govern` avec le bon
  `enact_after`, `send`, `chain_day`, …). Les deux fichiers l'utilisent (11 + 8
  tests verts).

### Fixed (phase A8 — trouvé par la matrice)

- **fix(consensus,compliance)**: sous `closed_loop`, un `Seize` ou un `Reverse`
  signé Coordinator ne créait aucune garantie de conservation : seuls la
  signature et des inputs/outputs non vides étaient vérifiés. Reproduit : un
  `Seize` brut de 1 000 PMS versant 2 000 était **accepté** (`202`), soit
  1 000 PMS mintés hors budget. Nouvelle règle (`net_adapter/compliance_moves.rs`,
  après le gate structurel, avant toute écriture) : inputs non dépensés, chacun
  une fois, hors réserves de sponsorisation ; `Seize` ⇒ inputs de
  `from_address` ; `Reverse` ⇒ inputs = outputs de `original_block_id` ;
  `Σ outputs = Σ inputs` par actif (valeur effective, `≤`, pour un actif à
  démurrage ; sommes contrôlées) ; outputs passés à `validate_output_conditions`.
  **Inerte en profil `open`** : avant A8, `/admin/compliance/reverse` rendait
  les frais brûlés, et un suiveur qui rejoue un historique testnet divergerait.
  Un refus ne laisse plus d'entrée « seize » / « reverse » au journal de
  conformité (revue A8).
- **fix(api,compliance)**: `/admin/compliance/reverse` rend les inputs
  d'origine MOINS ce que la transaction a brûlé (`refunds_net_of_burn`, retranché
  au plus gros remboursement de l'actif, déterministe) ; un input crédité par un
  bloc chiffré renvoie `422` au lieu de `500`.
- **version 0.34.0 → 0.35.0** (`Cargo.toml` du workspace, MOC) : A8 est le
  dernier commit de la branche `feature/closed-loop-profile`.
- **DAG_VERSION 3.32.0 → 3.33.0** (MINOR, pas de wipe ; upgrade coordonné des
  nœuds avant d'utiliser le bridge — un nœud 3.32 recalcule l'id d'un
  `BridgeLock` sans son `change`, refuse le bloc et cale),
  **API_VERSION 62 → 63** (inversion, bridge : `fee`, `3076`, `/admin/bridge/retry`).
  CURRENT_VER inchangé (18).
- **test**: `pms-core/tests/compliance_conservation_test.rs` (5 tests, vrai
  `persist_block`) — 3/3 des premiers vus ROUGES avec la règle neutralisée ;
  matrice sandbox (probes `Seize`/`Reverse` qui créent de la valeur) vue rouge
  avant le correctif ; `reverse_refund_tests` (3, goldens). Couverts aussi :
  réserve de sponsorisation, débordement, output indépensable, journal de
  conformité inchangé après un refus, règle inerte en `open`. Non couvert par
  un test : la branche démurrage (exige de vieillir un UTXO, pas d'horloge
  injectable).
- **chore**: imports inutilisés retirés (`persist.rs`, `tasks.rs`).
- **docs**: [[launch-profile]] (matrice), [[compliance]] (règle, limite de
  l'inversion), `CLAUDE.md` (chemins de la sandbox).

### Changed (revue `/simplify` de A8)

- **refactor(consensus)**: la règle `Seize`/`Reverse` réutilise la validation
  canonique des transactions au lieu d'en recopier une : `fetch_spent_outputs`
  (existence, unicité) et `check_conservation` (sommes contrôlées, démurrage),
  extraits de `fetch_input_outputs` / `check_asset_conservation_with_demurrage`
  sur des listes nues, avec `native_may_burn` (`true` pour une transaction,
  `false` pour un mouvement de conformité). Un seul résolveur de taux de
  démurrage (`CoreAdapter::demurrage_rates`) pour les deux chemins ; le profil
  est lu par `closed_loop_status()`. Les raisons de rejet reprennent les
  libellés canoniques (`double dépense`, `input missing in block`, `asset
  balance mismatch …`).
- **refactor(api)**: `refunds_net_of_burn` groupe les émetteurs par actif une
  seule fois (plus de filtre par actif ni de `retain`) ; le handler bâtit ses
  remboursements dans une `BTreeMap` et ses outputs d'un `collect`.
- **refactor(test)**: client P2P brut partagé `pms_testkit::RawPeer` (+
  `peer_hello`, `RawPeer::proof`), repris par `p2p_closed_loop.rs` (8 tests
  verts) ; `pms_testkit::{signed_transfer, rejected_for}` ; sandbox :
  `submit_plain_signed_by`, `OwnerProof::{sign, apply}` (toute méthode, tout
  corps), `sandbox_client` (un seul réglage du client HTTP),
  `upsert_fees_key` pour la trésorerie ; matrice : `native_utxo`, `notice_ms`
  (soustraction contrôlée), `pms_config::DAY_MS`, assertion exacte sur la
  saisie d'un UTXO inexistant, `#![allow(dead_code)]` retiré.
- **non retenu** : remplacer les attentes fixes de la matrice par un
  sondage (~9 s par passage, tests `#[ignore]`) ; dériver les remboursements
  d'une inversion des clés des `unlocks` (lèverait la limite des crédits
  chiffrés — phase dédiée) ; valoriser au démurrage côté handlers
  (`admin_seize`/`admin_reverse` somment le nominal : sous `closed_loop`, la
  saisie d'un actif à démurrage déjà décoté est REFUSÉE au consensus — rien
  n'est créé —, comme un transfert du même actif ; le serveur n'a pas de
  résolveur de taux public).

### Fixed (phase A8 — le bridge interne détruisait des fonds)

- **fix(bridge)**: `BridgeEngine` signait ses blocs avec le `network_id`
  déclaré du ledger (`eden-net` pour un ledger créé par `/admin/ledgers/create`),
  alors que l'adapter de chaque ledger valide contre le `network_id` du nœud : le
  `BridgeMint` vers un tel ledger était refusé. Il signe désormais avec la meta
  de l'adapter visé (`NetDagAdapter::wire_meta`, nouvelle méthode, `None` par
  défaut pour les adapters de test — fail-closed).
- **fix(consensus,bridge)**: le `BridgeLock` dépensait les UTXOs sélectionnés en
  entier et ne créait rien : l'excédent sur `amount` était détruit. Nouveau
  champ `PlainPayload::BridgeLock.change` (omis s'il est vide : les blocs
  antérieurs gardent leur id), créé par le delta UTXO (et par la reconstruction
  `bootstrap_utxos`). `validate_bridge_lock` (sur les inputs résolus) : actif du
  transfert ; rendu destiné au propriétaire des inputs (identité unique), sans
  verrou ni condition de dépense ; et, sous `closed_loop` ou dès qu'il y a un
  rendu, inputs déverrouillés (`check_input_time_locks`) et simples (ni MultiSig
  ni HashLock), puis la conservation canonique `check_conservation` entre les
  inputs et `change + amount` — valeur EFFECTIVE d'un actif à démurrage (le rendu
  n'est pas une décote remise à neuf), égalité stricte pour un token, frais
  natif brûlé autorisé. Un bloc antérieur hors `closed_loop` garde l'ancienne
  règle (`Σ inputs ≥ amount`) pour se rejouer à l'identique. Le traqueur d'UTXOs
  du wallet (`pms-wallet`) crédite le rendu.
- **fix(bridge)**: la sélection de coins ne prend que des UTXOs LIBRES (ni
  time-lock en cours, ni condition autre que la clé) : un UTXO en vesting n'est
  plus « libéré » par un bridge.
- **fix(bridge)**: un `BridgeMint` refusé après le lock laissait les fonds sans
  recours. `execute_transfer` renvoie un résultat typé
  (`TransferOutcome::{Minted, MintPending}`) ; le handler répond **`503` `3076
  BridgeMintPending`** avec le `lock_block_id`, et la nouvelle route **`POST
  /admin/bridge/retry`** (`{"from_ledger", "lock_block_id"}`, admin, gardée par
  le read-only, le mode restreint et — pour du PMS natif — le kill-switch
  d'émission) livre le mint relu dans le bloc du lock, une fois au plus :
  `409/3050` si déjà livré (CF `bridge_consumed` de la destination OU index de
  statut), `404/3040` si ce n'est pas un lock, `503/3076` si le mint est encore
  refusé (`RetryOutcome`). Un échec d'écriture de l'index de statut APRÈS le
  mint n'est plus présenté comme un mint en attente.
- **fix(consensus)**: un `BridgeMint` refusé par la comptabilité native du
  bridge sous `closed_loop` APRÈS avoir pris la claim anti-rejeu de son lock la
  rend (`unconsume_bridge_lock`) : sinon toute relance de ce lock était refusée
  comme rejeu jusqu'au redémarrage.
- **fix(api,fees)**: le frais cross-ledger était crédité au pool de frais sans
  que personne ne le paie (puis re-minté par la distribution). Il est coté avant
  le transfert, BRÛLÉ dans le `BridgeLock` (sélection de coins de `amount +
  fee`), puis crédité au pool du ledger SOURCE ; un bridge de token n'en paie
  pas (un lock ne dépense qu'un actif). La réponse porte `fee`. Le kill-switch
  d'émission illisible vaut désormais « coupé » (fail-closed).
- **test**: `the_internal_bridge_moves_value_without_loss` (matrice, vert) —
  main → eden 50 : 500 → 446.9999998 (50 + frais golden 3.0000002), eden reçoit
  50 et le dépense ; rendu à un tiers, verrouillé, dans un autre actif ou
  au-delà des inputs refusé ; un UTXO bloqué un jour n'est ni sélectionné (« have
  415.9999998 ») ni accepté en input d'un lock brut (vu rouge avec le contrôle
  neutralisé : accepté) ; lock brut sans mint livré par `/admin/bridge/retry`,
  seconde relance `409/3050`. Vu rouge avant le correctif (mint refusé, solde 500
  → 0). `bridge_full_lifecycle` attendait l'ancienne destruction (0 UTXO après un
  bridge de 100 sur 500) : il vérifie le rendu (400, 300) et un frais de 1 au
  niveau de l'engine (249 rendus, 200 intacts).
  `bridge_mint_pending_names_the_lock_not_the_reason` (`3076` : id du lock
  public, raison interne).
- **docs**: [[bridge]] (mécanisme, rendu au consensus, retry), `api/bridge.md`,
  `error-codes.md` (3076).
- **non retenu** (revue `/simplify` du bridge) : porter la meta de fil sur
  `LedgerInstance` plutôt que sur l'adapter (d'autres chemins lisent encore
  `def.network_id` : genèse d'un ledger, `AppState::for_ledger`, routage P2P par
  `network_id` — à aligner dans une phase dédiée) ; factoriser les dix boucles
  « outputs gagnés » de `pms-wallet/utxo_store.rs` ; réutiliser
  `select_utxos_dec` (il ne filtre pas les UTXOs verrouillés) ; afficher le rendu
  et la sortie de l'émetteur dans son flux d'activité.

> **Limite restante** : l'inversion ne s'applique qu'aux transactions claires
> dont les inputs viennent de blocs clairs — sous `closed_loop`, presque jamais
> pour un utilisateur. Le flux d'activité de l'émetteur d'un `BridgeLock`
> n'affiche pas le rendu (le solde, lui, est juste).

---

## [0.34.0] - 2026-12-19 — Mode restreint « boucle fermée » (protocole 2.10)

> `Cargo.toml` workspace `0.33.0 → 0.34.0` (feature MINOR).
> `DAG_VERSION 3.21.0 → 3.26.0`, `API_VERSION 52 → 56`, `CURRENT_VER 16 → 17`
> (un seul CF ajouté en phase 3 ; les champs de config et de métadonnées sont
> `#[serde(default)]`, donc relus sans migration).
> Feature livrée en 5 phases. Objectif : permettre au réseau de se comporter comme
> une **boucle fermée** (pas de custody, pas de pair-à-pair, pas de bridge), et
> rendre cet engagement **coûteux à révoquer** plutôt que révocable à volonté.

### Added (phase 1 — le paramètre gouverné)

- **`RuntimeConfig::restricted_mode: bool`** (défaut `false`) et
  **`ConfigUpdate::SetRestrictedMode { enabled }`**. Le drapeau ne décrit pas un
  réglage d'exploitation mais **ce que les porteurs ont le droit de faire de leurs
  avoirs** — d'où son traitement en gouvernance.
- **Palier `Constitution`** dans `governance_policy::min_tier` — la classe
  inviolable, au même rang que le couloir d'émission. `validate_tier` refuse toute
  proposition déclarée en `Operator` ou `Policy`.
- **Asymétrie tighten-now / loosen-later** câblée dans `governance_policy::direction` :
  - **fermer** la boucle (`enabled: true`) = resserrage ⇒ **timelock 0**, effet
    immédiat. On n'attend pas 45 jours pour tenir un engagement de restriction.
  - **l'ouvrir** (`enabled: false`) = desserrage ⇒ **3 888 000 000 ms = 45 jours**
    de préavis public, ancré dans le DAG, que `persist_block` refuse d'abréger.
    C'est le desserrage le plus lourd du moteur : il rend négociables des avoirs
    qui ne l'étaient pas, pour tous les porteurs, sans leur accord — le préavis
    leur ouvre un droit de sortie.
- **Défaut ouvert, délibérément** : un défaut à `true` basculerait en boucle fermée
  tout déploiement existant au premier redémarrage. Le mode restreint est un
  engagement que l'opérateur **prend**, jamais un état qu'il subit.

### Tests (phase 1)

- `restricted_mode_is_constitution_and_asymmetric` — palier, direction, et
  **valeurs golden hardcodées** du timelock (`0` / `3_888_000_000`), plus le refus
  nommé (`requires at least tier constitution`) sur les deux paliers courts.
- `lifting_the_restriction_cannot_hide_in_a_batch` — scénario d'attaque : un
  `BatchUpdate([couper le mint (tighten), lever le mode (loosen)])` ne doit pas
  hériter du passe-droit instantané. Le batch reste `Loosen`, palier `Constitution`,
  45 j. Le batch tout-resserrage reste bien instantané (pas de faux positif).
- `restricted_mode_defaults_open_and_round_trips` — défaut ouvert, aller-retour
  `true`/`false`, et non-régression du reste de la config.
- `legacy_config_without_the_field_deserializes_open` — une config JSON écrite
  avant 2.10 se relit en mode ouvert. C'est ce test qui **justifie de ne pas
  bumper `CURRENT_VER`**.
- `restricted_mode_description_is_explicit` — la description alimente l'historique
  de config et les blocs de gouvernance publics ; elle doit nommer le paramètre et
  son sens.

### Added (phase 2 — la surface custodiale se ferme)

- **Code d'erreur stable `3072` `RestrictedMode { surface }`** (HTTP **403**).
  Explicite et non-vague, contrairement aux autres `3xxx` : le mode restreint est
  une propriété **publique** du réseau (lisible dans `GET /v1/config` et
  `/v1/governance/history`), donc vaguer ne protégerait rien et rendrait le refus
  indébuggable. **403 et non 404** : l'endpoint existe, il est refusé par une
  politique. Documenté dans [`api/error-codes.md`](documentation/api/error-codes.md)
  avec l'action attendue côté client.
- **Groupes `custodial_read` / `custodial_write`** dans `build_ledger_scoped_routes`,
  portant le layer `reject_when_restricted`. **10 routes** fermées en mode
  restreint : `/v1/wallet/{create,canonical-address,send-simple,token/burn}`,
  `/v1/market/settle`, `/v1/sponsor/deposit`, `/v1/sft/classes`,
  `/v1/tokens/create`, `/v1/nft/burn-{simple,batch-simple}`. Ce sont exactement
  celles dont le champ clé privée est un `String` requis — les fermer ne retire
  aucune capacité qui ne soit atteignable autrement.
- **Le layer est posé à UN seul endroit** (d'où le nouveau paramètre `state` de
  `build_ledger_scoped_routes`), pas dans chacun des deux appelants : deux
  applications manuscrites finiraient par diverger, exactement la classe de bug
  dont le durcissement v0.30.1 a tiré les leçons.
- **Surfaces duales préservées** : `/v1/royalty/update`,
  `/v1/sponsor/{policy,allowlist,withdraw}`, `/v1/{sft,tokens}/mint` restent
  OUVERTES. Les fermer casserait leur voie non-custodiale, qui est justement celle
  qu'on veut. C'est `resolve_authorization` — chokepoint unique des six — qui y
  refuse la branche « clé privée » via un nouveau paramètre `restricted` ; le
  compilateur force chaque appelant à se prononcer, donc un futur appelant ne peut
  pas l'oublier. `custodial_mint` porte le même garde-fou en propre (il n'utilise
  pas `resolve_authorization`, à cause de son `mint_nonce`).
- **Bridge fermé, y compris à l'opérateur** (`surface = "bridge"`). Un transfert
  cross-ledger fait sortir l'actif de la boucle ; l'autoriser « parce que c'est
  l'admin » viderait l'engagement de son sens — c'est justement l'opérateur qu'il
  contraint. Le message de `3072` n'indique alors **aucune** voie de remplacement :
  il n'y en a pas, et en suggérer une serait faux.
- **`AppState::is_restricted()`** — source unique de lecture du drapeau, pour que
  la lecture ne soit pas recopiée dans chaque handler. Config illisible ⇒ mode
  **ouvert** : on ferme la boucle sur une décision de gouvernance, jamais sur une
  erreur de lecture transitoire.
- **`pms_testkit::make_test_app_with_store(admin_token)`** — routeur + store, pour
  les tests qui doivent muter la config runtime et observer l'effet **sur le même
  routeur** (`set_runtime_config` est write-through, donc pas de TTL à attendre).

### Tests (phase 2)

- `restricted_mode_closes_the_custodial_surface_and_keeps_the_rest` — exerce le
  MÊME routeur avant/après bascule, ce qui prouve que c'est la config qui décide
  et non deux constructions différentes. Vérifie les trois propriétés : en mode
  ouvert aucune route ne renvoie 3072 (la bascule ne « marche » pas parce que tout
  serait cassé) ; en mode restreint les 10 routes renvoient 403 + 3072 + un message
  qui nomme la voie de remplacement ; `/v1/tx/prepare` et `/wallet/tx/send` ne sont
  **jamais** refusés — sans quoi on n'aurait pas restreint le réseau, on l'aurait
  éteint. Puis retour en arrière sur le même routeur.
- `restricted_mode_closes_the_bridge_even_for_authorized_callers` — avec un token
  opérateur **valide** et un corps bien formé (un `{}` partirait en 422 sur
  l'extracteur `Json` sans jamais atteindre le contrôle : le test vérifierait la
  désérialisation, pas la restriction).
- Testé par le **routeur** et non par les handlers : le refus vient d'un
  `route_layer`, donc un test de handler passerait au vert avec le layer retiré.

### Added (phase 3 — le registre d'accepteurs, règle de consensus)

- **`PlainPayload::AcceptorUpdate { add, remove }`** — coordinator-only, comme
  `Freeze`/`Seize`. C'est l'opérateur qui contracte avec ses accepteurs : aucun
  tiers n'a de signature qui aurait un sens ici. Contrairement à
  `SponsorAllowlistUpdate` (qui appartient au `creator` d'un asset), ce registre
  décrit **le réseau** — il relève donc de qui l'opère. `remove` est appliqué
  après `add` (fail-closed sur demande contradictoire).
- **Pas de timelock sur la composition de la liste** : inscrire un accepteur sous
  contrat est un acte d'exploitation courant, 45 jours le rendraient inutilisable.
  Ce qui est gouverné, c'est **l'existence de la règle** (`restricted_mode`), pas
  la liste. L'auditabilité vient d'ailleurs : chaque mouvement est un bloc DAG
  signé et horodaté, donc la composition du réseau à toute date passée est
  reconstructible et une expansion massive est visible.
- **CF `acceptors`** + trait `AcceptorStorage` (`is_acceptor` / `set_acceptor` /
  `list_acceptors`), ajouté au supertrait `EngineStorage`. Clés = **identités**
  (`ownership::address_identity`), pas des adresses brutes : sans ça, un accepteur
  inscrit en bech32m ne serait pas reconnu quand une sortie vise sa forme
  pubkey-hex, et un paiement légitime serait rejeté.
- **`CURRENT_VER 16 → 17`** (`mig_16_to_17`, purement additive). Le registre
  démarre **vide** — c'est voulu : `restricted_mode` étant `false` par défaut, un
  registre vide n'a aucun effet. Fermer la boucle sans avoir inscrit d'accepteur
  refuse tous les transferts vers un tiers, ce qui est la lecture correcte.
- **`DAG_VERSION 3.22.0 → 3.23.0`**, `API_VERSION 53 → 54`.
- **La règle vit dans `validate_plain_txutxo`**, pas dans un handler. C'est la
  source unique de validation TxUtxo, partagée par le hot path de persistance
  (donc `/submit/block` **et** l'ingestion P2P) et par les payloads chiffrés via
  `validate_txutxo_full`. Un contrôle posé dans un handler HTTP serait contourné
  par un bloc soumis directement ou reçu d'un pair.
- **Trois sorties restent légitimes** (`enforce_acceptor_only`) : l'accepteur
  inscrit ; toute identité qui possède déjà un input de la transaction (**rendu de
  monnaie** — l'interdire rendrait indépensable tout UTXO supérieur au prix) ; et
  les adresses de `policy.allowed_fee_addresses` (**frais réseau** — les refuser
  bloquerait toute transaction dès `fee_rate_bps > 0`). Cette dernière liste est
  celle que le moteur utilise déjà pour valider le destinataire des frais :
  la réutiliser évite une seconde définition de « qui est le réseau ».
- **Fail-closed** : une erreur de lecture du registre vaut « non inscrit ».
- **`POST /admin/acceptors`** (admin, forge un bloc) et **`GET /v1/acceptors`**
  (**public**) — la composition du réseau est précisément ce qu'un partenaire ou un
  régulateur doit pouvoir vérifier sans permission : c'est elle qui rend
  l'engagement « réseau limité » opposable. La réponse porte aussi
  `restricted_mode`, sans quoi un client ne saurait pas si la liste contraint quoi
  que ce soit.

### Tests (phase 3)

- **`test_restricted_mode_enforces_acceptor_only`** (sandbox, `--ignored`) —
  tout passe par **`/submit/block`** avec des blocs forgés à la main : c'est le
  chemin qui n'emprunte aucun handler métier, donc le seul qui prouve que la règle
  vit bien au consensus. Si elle avait été posée dans un handler HTTP, ce test
  échouerait. Il exerce le même chokepoint que l'ingestion P2P.
  1. **Mode ouvert** : le pair-à-pair passe (bob reçoit 10). Sans cette étape, un
     rejet ultérieur ne prouverait rien — il pourrait venir du harnais.
  2. **Fermeture par la vraie voie de gouvernance** (`propose` + `enact`), avec
     assertion que `enact_after == announced_at` — le test protège donc aussi
     l'asymétrie de la phase 1 : si fermer la boucle était un jour reclassé
     `Loosen`, l'enact immédiat échouerait.
  3. **Pair-à-pair rejeté** avec la raison exacte (`not a registered acceptor`) —
     pas un rejet fortuit — et **balance inchangée**.
  4. Inscription d'un accepteur → bloc `AcceptorUpdate` forgé, listé par le
     `GET /v1/acceptors` public.
  5. **Paiement vers l'accepteur accepté** ; la transaction porte un **rendu de
     monnaie** vers l'émetteur, donc son succès prouve la 2ᵉ exception (alice
     9989 → 9963 = −25 de paiement −1 de frais).
  6. Inscrire `shop` **n'ouvre pas** `bob` : l'allowlist est par adresse, pas un
     interrupteur global.
- Frais **brûlés** (`in > out`) dans le harnais : le test ne dépend donc pas de la
  configuration de `allowed_fee_addresses`.

### Added (phase 4 — la politique de transfert par actif, irréversible)

- **`TransferPolicy { Open, AcceptorsOnly }`** sur `TokenMetadata` **et**
  `SftClass` (`#[serde(default)] = Open`, reprise par `to_token_metadata` — le
  moteur applique donc la même règle aux tokens et aux classes SFT). Un actif
  existant se relit `Open` : **`CURRENT_VER` reste 17**, pas de migration RocksDB.
- **La différence avec `restricted_mode`, et c'est tout l'objet de la phase** :
  le mode réseau est gouverné, donc il se lève en 45 jours — un régulateur qui
  demande « pouvez-vous rouvrir ? » obtient « oui, en 45 jours ». La politique
  d'actif, une fois gravée, **contraint quel que soit l'état du mode global** et
  aucun chemin du protocole ne la retire : la réponse devient « non ».
- **L'irréversibilité est structurelle, pas vérifiée.** Il n'existe aucune
  opération qui écrit `Open` : `AssetTransferPolicySet` ne sait que graver
  `AcceptorsOnly`. Il n'y a donc pas de contrôle « interdit de desserrer » qu'un
  refactor pourrait perdre — **le desserrage n'est pas représentable**. Le payload
  ne porte même pas de champ « politique cible », pour la même raison.
- **`PlainPayload::AssetTransferPolicySet { asset_id, auth_pubkey_hex,
  auth_signature_b64 }`** — signé par le `creator`, même modèle que
  `RoyaltyUpdate`. Pas de compteur anti-replay : l'opération est
  idempotente-par-refus, un rejeu tombe sur « déjà gravé ». Domaine de signature
  distinct (`pms-asset-transfer-policy-v1`) : une signature de royalty ou de
  politique de sponsorisation ne peut pas être détournée pour graver un actif.
- **Tout actif naît `Open`**, y compris les nouveaux : graver est un acte
  explicite et séparé. Un actif ne devient jamais restreint par un défaut de
  configuration, et un actif déjà en circulation ne change pas de nature dans le
  dos de ses porteurs (choix « migration explicite »).
- **`POST /v1/asset/transfer-policy/prepare`** (message canonique) et
  **`POST /v1/asset/transfer-policy`** (gravure). **Voie non-custodiale
  exclusive** : graver la nature d'un actif de façon irréversible ne doit pas
  pouvoir se faire en confiant une clé au serveur.
- **`enforce_acceptor_only` devient `enforce_transfer_policy`**, appelé
  systématiquement et décidant **par sortie** : contrainte si le mode global est
  actif OU si l'actif de cette sortie est gravé. Court-circuit du chemin chaud —
  hors mode global, une transaction qui ne porte que du PMS natif sort
  immédiatement (le natif n'a pas de `TokenMetadata`, donc aucune politique). Le
  message de rejet distingue les deux origines, pour qu'un intégrateur sache s'il
  attend 45 jours ou si c'est définitif.
- **`DAG_VERSION 3.23.0 → 3.24.0`**, `API_VERSION 54 → 55`.

### Tests (phase 4)

- **`test_asset_transfer_policy_is_irreversible`** (sandbox, `--ignored`) — tourne
  **mode global ÉTEINT de bout en bout**, avec assertion explicite que
  `restricted_mode == false` : si la restriction n'était qu'un effet du drapeau
  réseau, le test échouerait.
  - avant gravure, l'actif circule librement ;
  - un **tiers** ne peut pas graver l'actif d'autrui ; le `creator` le peut ;
  - après gravure, mode global toujours éteint : `alice → bob` **rejeté**, avec
    une raison qui nomme *la politique d'actif* et non le mode réseau ;
  - le **PMS natif circule toujours** — la politique est bien **par actif** ;
  - `alice → shop` (accepteur inscrit) passe, shop reçoit 20 LOY ;
  - **irréversibilité** : le `prepare` refuse de re-préparer, et le **consensus**
    refuse une seconde gravure même en rejouant la signature valide du créateur —
    c'est ce qui rend la gravure définitive et non « défendue par le handler ».
- Le rejet est lu via **`/submit/block`** : `send_asset` enveloppe la raison du
  consensus dans un `400 "transaction validation failed"` générique, si bien qu'un
  test bâti dessus passerait au vert sur n'importe quel rejet.
- **Suite sandbox complète : 60/60 verte.**

### Fixed — revue /simplify du 2.10

- **fix(docs) — deux variants de `PlainPayload` avaient perdu leur doc-comment.**
  Les blocs de doc de `AcceptorUpdate` et `AssetTransferPolicySet` avaient été
  insérés ENTRE la doc de `SponsorAllowlistUpdate` et son item : trois docs se
  concaténaient sur un seul variant, et deux variants se retrouvaient nus — dont
  `SponsorAllowlistUpdate`, qui en avait une avant 2.10. **Régression introduite
  par cette feature.** Réflexe à garder : après insertion d'un variant, vérifier
  que le `///` précédent n'a pas été capturé.
- **fix(restricted) — `/admin/wallet/restore/{mnemonic,private-key}` restaient
  ouvertes en mode restreint.** Ce sont pourtant les deux endpoints qui font
  circuler un secret long terme d'utilisateur (mnémonique BIP39) **dans les deux
  sens** — l'argument qui ferme le bridge « même à l'opérateur » s'y applique mot
  pour mot. La liste des routes custodiales passe de 10 à **12**, et le test avec.
  L'oubli s'est matérialisé avant la première release, pas dans un futur
  hypothétique : c'est la faiblesse d'une liste curée à la main.
- **test(payload) — vecteurs golden pour `asset_transfer_policy_signing_message`.**
  C'était la seule des six fonctions de message canonique sans couverture. Ses
  deux appelants (le handler `prepare` et le consensus) appellent la MÊME
  fonction : un réordonnancement des champs restait vert au consensus tout en
  invalidant d'un coup toutes les signatures produites par un SDK. Tautologie
  `f(x) == f(x)` interdite par le `CLAUDE.md`. Hashes calculés indépendamment.
- **refactor — `reject_when_restricted` recopiait `AppState::is_restricted()`**,
  dont le doc-comment dit littéralement qu'il « existe pour que la lecture ne
  soit pas recopiée ». Le middleware ÉTAIT cette copie.
- **refactor(test) — `submit_asset_transfer_via_raw_block` réimplémentait
  `pms_testkit::sign_tx_inputs`** ; `post_admin` recopiait `post_json` à un header
  près (un corps unique, deux façades nommées).

### Added (phase 5 — les deux écarts refermés)

La revue `/simplify` avait mis au jour deux trous **dans la promesse**, pas dans
le confort. Ils sont refermés, et le protocole passe `DAG_VERSION 3.24.0 → 3.25.0`,
`API_VERSION 55 → 56` (`CURRENT_VER` reste 17).

- **`ConfigUpdate::SetMaxAcceptors { max: Option<u32> }`** — plafond **gouverné**
  du registre d'accepteurs, palier `Constitution`. `None` = illimité (défaut,
  rétrocompatible).
  `AcceptorUpdate` reste hors gouvernance — inscrire un commerçant sous contrat
  est un acte d'exploitation, 45 jours le rendraient inutilisable. Mais **sans
  borne, l'opérateur annulait l'effet de la boucle fermée instantanément** en
  inscrivant tous les porteurs comme accepteurs, pendant que `restricted_mode`
  affichait toujours `true` : l'engagement se serait affiché comme tenu, sa
  substance disparue. C'était le seul point où l'écart affiché/garanti était
  structurel.
  Le plafond ne *prouve* pas qu'un réseau est limité (200 accepteurs peuvent être
  200 porteurs déguisés) — il **borne** l'abus, et le relever exige 45 jours de
  préavis public. La nullification silencieuse devient impossible. Même palier que
  la levée du mode, sinon le plafond serait lui-même la sortie à bas coût.
  Asymétrie : **poser ou baisser** = instantané ; **hausser ou retirer** = 45 j
  (retirer est le desserrage maximal, il rouvre l'illimité).
  Vérifié **avant toute écriture**, sur l'ensemble résultant : un bloc refusé ne
  laisse pas le registre partiellement muté — contrairement aux autres arms de
  `persist.rs` qui écrivent puis rejettent. Fail-closed : registre illisible ⇒
  refus d'élargir.
- **Règle des accepteurs appliquée aux transferts NFT.** Les NFT ont un registre
  d'ownership **distinct** du moteur UTXO : leur cession ne traverse pas
  `validate_plain_txutxo`, donc le pair-à-pair NFT — précisément ce que le mode
  ferme — restait ouvert. Second point d'application dans la branche
  `NftAction::Transfer`.
  **Invariant à tenir** : la règle vit désormais à **deux endroits, un par
  registre d'ownership**. Ce n'est pas une source unique et il ne faut pas le
  croire — un troisième registre exigerait un troisième point. Seul le mode
  **global** s'y applique (un NFT n'a pas de `TokenMetadata`, même situation que
  le PMS natif), et pas d'exception « rendu de monnaie » : un NFT est indivisible.

### Tests (phase 5)

- `acceptor_cap_closes_the_cheap_exit` — palier `Constitution` ; poser la première
  borne est un **resserrage** (le défaut `None` vaut « aucune limite ») ; baisser
  et « égal » resserrent ; hausser et **retirer** desserrent ; goldens `0` /
  `3_888_000_000`.
- `test_restricted_mode_closes_nft_and_caps_acceptors` (sandbox, `--ignored`) —
  cession NFT via bloc brut **signé par le propriétaire** : passe en mode ouvert,
  rejetée en mode restreint avec sa raison exacte, repasse une fois le
  destinataire inscrit. Côté plafond : `+2` accepteurs (= max) accepté, `+1`
  refusé, et `GET /v1/acceptors` reste à **2** — preuve qu'aucune écriture
  partielle n'a eu lieu.
- **Suite sandbox : 61/61 verte.**

### Fixed — « fonds piégés » NFT (hors 2.10, `DAG_VERSION 3.25.0 → 3.26.0`)

- **`validate_nft_action` attribuait la propriété par chaîne brute.** Une même clé
  a trois formes dans le protocole (bech32m canonique, pubkey hex compressée, non
  compressée). Comparer les chaînes rendait un NFT **définitivement immobile** dès
  que le mint et la cession n'employaient pas la même forme : minté en bech32m, il
  ne pouvait plus bouger si le propriétaire signait en pubkey-hex — ce que fait le
  SDK. C'est la classe « fonds piégés » corrigée pour le market settle et le token
  burn en **v3.16.0** ; ce fichier avait été oublié. Trouvé en écrivant les tests
  du mode restreint, pas par une revue.
- **8 comparaisons** corrigées (Mint, Transfer, Use, Burn, BatchBurn) : identité
  d'adresse via `ownership::{address_identity, unlock_matches_address}`. Les 5
  comparaisons restantes sont pubkey↔pubkey (coordinateur) et sont légitimes.
- **Desserrage pur** : `eq_ignore_ascii_case(a,b)` vrai implique
  `address_identity(a) == address_identity(b)` — pour les pubkeys, les bech32m et
  les formes inconnues (keyées `nonkey:…`). Aucun bloc existant ne devient
  invalide, `CURRENT_VER` reste 17.
- **`test_nft_transfer_accepts_equivalent_address_forms`** (sandbox, `--ignored`) —
  les deux sens (bech32m→pubkey-hex et l'inverse) ET, surtout, qu'**un tiers reste
  refusé**. Sans cette troisième assertion, « accepter plus de formes » aurait pu
  vouloir dire « accepter n'importe qui ».
- ⚠️ **Mixed-version P2P** : un nœud 3.25.x REJETTE une cession que 3.26.x accepte
  → divergence de consensus. Upgrade coordonné requis avant d'émettre de tels blocs.

### Infrastructure

- **`scripts/deploy-{testnet,mainnet}.sh` demandent le mode restreint.** Question
  ajoutée au bloc « Select Actions », **défaut `N` y compris sous `--yes`** :
  fermer la boucle est un engagement que l'opérateur prend, un déploiement
  non-interactif ne doit pas le prendre à sa place — et le lever coûte 45 jours.
- L'activation passe par **`propose` + `enact`** après le check de connectivité,
  pas par une écriture de config : `restricted_mode` est un paramètre gouverné,
  l'écrire dans le TOML n'aurait aucun effet. L'enact est immédiat parce que
  fermer est un resserrage (timelock nul).
- Le script **ne fait pas confiance au code retour** de l'enact : il relit
  `GET /v1/acceptors` et n'annonce le succès que si `restricted_mode == true`.
- En cas de succès il rappelle les deux pièges d'ordonnancement : le registre
  d'accepteurs est **vide**, donc aucun paiement à un tiers n'est possible avant
  d'en inscrire ; et la levée coûtera 45 jours de préavis public.

### Note d'exploitation (phase 3)

- **Upgrade coordonné OBLIGATOIRE avant d'activer le mode restreint** : un nœud
  3.22.x n'applique pas la règle et accepterait des blocs qu'un 3.23.x rejette —
  divergence de consensus.

### Limites connues (phase 1)

- Le drapeau est **posé mais pas encore appliqué** : les phases 2 à 4 lui donnent
  ses effets (fermeture de la surface custodiale et du bridge ; allowlist des
  accepteurs au chokepoint de validation ; `TransferPolicy` immuable par actif).
- 45 jours d'engagement public **ne valent pas de l'immuabilité**. Pour qu'un actif
  soit définitivement en boucle fermée, la restriction doit être portée par l'actif
  et gravée à son enregistrement — c'est la phase 4, sur le modèle de `royalty_bps`.

---

## [0.33.0] - 2026-12-19 — Sponsorisation du gaz par l'émetteur de token (protocole 2.9)

> `Cargo.toml` workspace `0.32.0 → 0.33.0` (feature MINOR). Feature livrée en
> 6 phases — voir [`pms-spec-gas-sponsorship.md`](pms-spec-gas-sponsorship.md).
> Objectif : l'utilisateur d'un token custom ne détient jamais de PMS ; c'est
> l'émetteur qui provisionne une réserve, et quand elle est vide les
> transactions de ce token sont refusées.

### Fixed — le trust model affirmait le contraire du code (audit custody 2026-07-25)

- **fix(docs/trust-model) — l'affirmation la plus dangereuse du vault était fausse** :
  `documentation/trust-model.md` déclarait, dans « Ce que le Coordinator **ne peut
  pas** faire », que « le Coordinator ne peut pas signer à sa place ». Le code dit
  l'inverse sur la majeure partie de sa surface : **73 champs `private_key_b64` /
  `private_key_hex` répartis sur 6 fichiers de handlers de production**, et un SDK
  qui exporte délibérément la clé du wallet pour la placer dans le corps HTTP
  (`toBase64(fromHex(wallet.exportPrivateKey()))`). Le document se présente lui-même
  comme destiné « aux utilisateurs finaux et aux régulateurs » et sert de source au
  « résumé pour CGV » — le publier en l'état exposait à une qualification de pratique
  commerciale trompeuse (art. L.121-2 C. conso.), en plus de ruiner la crédibilité
  du dossier en cas de dialogue avec un régulateur.
- **docs(trust-model) — nouvelle section « Custody »** en tête de document, qui
  classe la surface API en **trois familles** vérifiables à la ligne près :
  **(1) custodiale obligatoire** — le champ clé privée est un `String` requis, aucune
  voie alternative : `/v1/wallet/send-simple`, `/v1/wallet/token/burn`,
  `/v1/nft/burn-simple`, `/v1/nft/burn-batch-simple`, `/v1/market/settle` (les **deux**
  parties), `/v1/sft/classes`, `/v1/tokens/create`, `/v1/sponsor/deposit`,
  `/v1/wallet/canonical-address` ; plus `/v1/wallet/create` (le serveur **génère** la
  clé et la renvoie) et `/admin/wallet/restore/mnemonic` (le secret circule dans les
  deux sens) ; **(2) duale** — `Option<String>` : clé custodiée **ou** signature
  détachée pré-calculée, via `resolve_authorization` (`market.rs:147`) ;
  **(3) non-custodiale** — les `*/prepare` renvoient un `message_hex` signé côté client.
- **docs(trust-model) — portée de la garantie « pas de forge de signature » corrigée** :
  elle est vraie *sans détention de la clé*, donc sur la famille 3 et sur la famille 2
  en mode pré-signé — jamais sur la famille 1. Même correction sur « surfaces vérifiées
  saines : custody », qui parlait du **consensus** (chaque dépense est signature-bound
  à l'owner) et se lisait comme une réponse à *qui détient la clé* : les deux énoncés
  sont compatibles, la note interdit désormais de citer l'un pour l'autre.
- **docs(trust-model) — résumé CGV** : ajout d'un paragraphe « Détention de vos clés »
  qui énonce que l'application transmet la clé privée aux serveurs, que l'opérateur
  dispose alors du moyen d'accès à l'intégralité des fonds de l'adresse *sans limite de
  montant ni de durée*, et que les avoirs ne sont donc pas sous contrôle exclusif de
  l'utilisateur. Avertissement de relecture juridique ajouté en tête du bloc.
- **docs(trust-model)** : ligne « Clés utilisateur » ajoutée au tableau comparatif
  Bitcoin/Ethereum ; item de roadmap « Sortie de la custody sur la famille 1 » (le seul
  qui change la **nature** du service et non son degré de fiabilité) ; règle d'entretien
  en tête du document — toute affirmation doit être vérifiable dans le code à la ligne
  près. `MOC` mis à jour.

### Documentation & Removed (phase 5 — le manuel rattrape le code)

- **docs(vault) — nouvelle fiche [[gas-sponsorship]]** : modèle, formule,
  franchise d'amorçage, réserve et invariant I1, garde-fous anti-vidange, les
  trois signing messages, tables crates/fonctions/endpoints, les 9 séquences
  prouvées par les tests e2e, et une section **Limites connues** explicite.
- **docs(MOC) — le tableau de versions avait dérivé de très loin** : il annonçait
  `Software 0.8.0`, `CURRENT_VER 10`, `DAG_VERSION 2.0.0`, `API_VERSION 12`, soit
  respectivement 25, 6, 21 et 40 incréments de retard. Corrigé, avec une note
  rappelant que le vérifier fait partie de la checklist de fin de conversation.
- **docs(economics) — la fiche décrivait tout un sous-système SUPPRIMÉ** : le gas
  pool per-ledger, ses quatre fichiers source (tous inexistants depuis P2e), ses
  trois endpoints (tous retirés), sa CF et son `try_consume_gas`. C'est la forme
  de doc périmée la plus dangereuse : elle décrit un système que le lecteur
  essaierait d'utiliser. Sections marquées SUPPRIMÉ avec le pourquoi du
  remplacement, lignes de tables pointant vers des fichiers absents retirées.
- **docs** : `token-system` documente les quatre champs de sponsorisation ;
  `activity-system` documente la catégorie `Sponsor`, les nouveaux types
  d'activité et le correctif du cache ; `storage-rocksdb` cite les deux nouveaux
  traits de stockage. Les deux fiches qui recopiaient une valeur de `CURRENT_VER`
  renvoient désormais au MOC — c'est ce recopiage qui les avait figées.
- **docs(api/error-codes)** : voir la section P4b — `5010` marqué retiré,
  `5011`/`5012`/`5013` documentés avec l'action attendue côté client.

### Removed

- **`gas_per_tx` et `gas_pool_min_balance` retirés de la configuration**
  (`FeesSettings`, `LedgerFeesOverride`, `EffectiveFees`). Plus aucun code de
  production ne les lisait depuis P2e — seules des fixtures de test les
  initialisaient à `None`. Les laisser lisibles dans un TOML laissait croire à un
  opérateur qu'ils avaient encore un effet sur la facturation, alors qu'ils n'en
  avaient plus aucun. Aucune config livrée ne les portait, donc pas de breaking
  change opérationnel.

### Fixed (P2f — le dernier waiver du moteur est mort)

- **fix(market) — `market_settle` n'offre plus de ventes gratuites** : quand
  l'acheteur n'avait pas de PMS, le frais était purement et simplement annulé —
  vider son solde suffisait donc à acheter sans rien payer. C'était le DERNIER
  waiver du moteur ; il avait survécu à toutes les phases de 2.9 parce qu'un
  règlement touche **deux** actifs custom (l'objet et le paiement) alors que le
  résolveur du chemin ordinaire abandonne dès qu'il en voit deux. Remplacé par
  un arbitrage explicite (`arbitrate_market_sponsor`, source UNIQUE partagée par
  le serveur et le consensus) : la réserve de l'actif de **paiement** paie en
  priorité — c'est son `gas_rate` qui a converti le prix en PMS — sinon celle de
  l'actif **vendu**, sinon l'acheteur paie, sinon la vente est **refusée**
  (`5011`). L'arbitrage décide QUI paie, jamais COMBIEN : si le montant dépendait
  du payeur, un vendeur choisirait le sponsor le moins cher et ferait baisser la
  recette du réseau à transaction identique. Le consensus ne fait AUCUNE
  confiance au serveur — il re-dérive le verdict avec la même fonction depuis le
  registre.
- **sec(market) — l'allowlist de l'émetteur vaut aussi sur le chemin marché** :
  la première version de l'arbitrage ne la consultait pas (trouvée par
  `/simplify`), si bien qu'un émetteur en `allowlist_only` voyait sa réserve
  vidée par n'importe quel acheteur passant par `/v1/market/settle`, alors que
  le chemin de transfert ordinaire l'a toujours vérifiée. Le contrôle porte sur
  l'**acheteur** — c'est lui qui consomme le service — des deux côtés, avec un
  test de non-régression e2e.
- **fix(consensus) — résolution de politique fail-CLOSED sur le chemin marché** :
  `resolve_asset_policy(...).ok().flatten()` transformait une erreur transitoire
  de store en « pas de politique », donc en frais ramené au simple plancher, et
  laissait passer un règlement sous-facturé. Aligné sur la royalty du même arm
  (audit F5) et sur `resolve_sponsored_charge`.

### Fixed (deux bugs signalés au tour précédent)

- **fix(api) — `GET /v1/sponsor/allowlist/{asset_id}` répond 404 sur un asset
  inconnu** au lieu d'un `200 {"count": 0}` : un client ne pouvait pas
  distinguer « personne n'est inscrit » de « cet asset n'existe pas », donc une
  faute de frappe dans l'`asset_id` se lisait comme une allowlist vide et
  l'émetteur en concluait que ses inscriptions n'avaient pas pris. Aligné sur
  `GET /v1/sponsor/policy/{asset_id}`.
- **fix(activity) — `SponsorPolicyUpdate` et `SponsorAllowlistUpdate` sont
  visibles** dans l'activité, indexés sur l'adresse de RÉSERVE
  (`direction: "info"`, aucun montant — ce sont des entrées d'audit, pas des
  mouvements). Pas sur l'adresse du créateur : le payload ne porte que sa pubkey
  secp, dont son adresse bech32m ne peut pas être reconstruite (elle embarque
  aussi sa clé x25519), et la couche de classification n'a aucun accès au
  registre. Ces mutations apparaissent donc dans le flux du pool — celui que
  l'émetteur surveille.

### Changed

- `API_VERSION` 51 → 52.

### Added (P4b — garde-fous anti-vidange : quota par adresse et allowlist)

- **feat(sponsor) — quota de transactions sponsorisées par adresse** : le
  plafond journalier (P4a) borne la perte TOTALE d'un émetteur, il ne dit rien
  de sa RÉPARTITION — un attaquant seul peut absorber le budget du jour et
  priver tous les vrais utilisateurs, transformant le vol en déni de service.
  `sponsor_limits.per_address_daily_tx` borne désormais ce qu'UNE adresse peut
  extraire. Compteurs en RAM (`pms-core/src/sponsor_quota.rs`, `DashMap`,
  fenêtre fixe de 24 h, purge opportuniste au-delà de 10 000 entrées) : une
  écriture RocksDB par transaction et par adresse serait une amplification
  d'écriture inacceptable dans le chemin chaud, et l'exposition résiduelle au
  redémarrage reste bornée par le `daily_cap_pms`, lui durable. Correct
  uniquement parce que PMS est single-writer — documenté comme tel.
  Le quota est **vérifié** avant le débit de la réserve mais **consommé** après
  que celui-ci a réussi : consommer d'abord ferait qu'une réserve vide
  grignoterait le quota d'utilisateurs honnêtes sur un bloc finalement rejeté.
- **feat(sponsor) — allowlist par asset** (`PlainPayload::SponsorAllowlistUpdate`,
  CF `sponsor_allowlist`, `POST /v1/sponsor/allowlist{,/prepare}`,
  `GET /v1/sponsor/allowlist/{asset_id}`). Un **bloc DAG signé par le `creator`**,
  pas un write CF direct : l'allowlist décide qui dépense la réserve, donc c'est
  une mutation d'état engageant des fonds et elle doit être auditable. Les clés
  stockées sont des **identités** (`address_identity`) — une même clé apparaît
  sous trois formes dans le protocole, et inscrire l'une pour voir arriver
  l'autre refuserait silencieusement de sponsoriser un inscrit. La normalisation
  a lieu APRÈS vérification de signature : l'inverse ferait vérifier autre chose
  que ce qui a été signé. `remove` est appliqué après `add`, donc une adresse
  présente dans les deux listes finit retirée (repli sûr). Un update vide est
  rejeté : il consommerait une `sponsor_version` et invaliderait les
  autorisations en vol pour zéro effet — déni de service gratuit.
- **feat(metrics)** : `pms_sponsor_charges_total{asset_id}`,
  `pms_sponsor_refusals_total{asset_id,reason}` (`pool_exhausted`, `daily_cap`,
  `per_address_quota`, `not_allowlisted` — les quatre causes appellent des
  réactions opposées, les confondre mène à la mauvaise) et
  `pms_sponsor_quota_entries`.
- **feat(api)** : les pré-contrôles serveur rendent des codes STABLES (`5012`
  quota, `5013` non éligible) au lieu d'un rejet consensus remonté en `400`
  générique. Ils ne décident pas — le consensus refait tout et reste l'autorité.

### Changed

- `CURRENT_VER` 15 → 16 (`mig_15_to_16`, additive : ouvre `sponsor_allowlist`).
- `DAG_VERSION` 3.20.0 → 3.21.0 (nouveau payload = additif ⇒ MINOR).
- `API_VERSION` 50 → 51.

### Documentation

- **docs(api/error-codes)** : la grille était en retard de plusieurs phases —
  `5010 GasPoolEmpty` y figurait encore alors qu'il a été retiré en P2e avec le
  gas pool per-ledger, et `5011`/`5012`/`5013` n'y avaient jamais été inscrits.
  Corrigé, avec pour chacun l'action attendue côté client (ce qui distingue
  « réessaie demain » de « rien à réessayer »).

### Fixed (classification — les mouvements de réserve sortent de l'ombre)

- **fix(activity/wallet) — les payloads de sponsorisation étaient invisibles** :
  `SponsorDeposit`, `SponsorSettle` et `SponsorWithdraw` tombaient dans le
  `_ => false` / `_ => None` de **cinq** gardes indépendants de la chaîne de
  classification, si bien qu'un dépôt de 30 PMS dans une réserve n'apparaissait
  ni dans `GET /v1/wallet/{addr}/activity`, ni dans l'historique wallet — le
  créateur n'avait aucune trace de son propre approvisionnement. Les cinq sites
  patchés : `extract_involved_addresses` et `classify_for_storage`
  (`pms-storage/helpers/classify.rs`), `involves_address` et
  `involves_any_address` (`pms-wallet/history.rs`), `classify_activity`
  (`pms-server/api_fn/activity/classify.rs`). Nouvelle
  `ActivityCategory::Sponsor = 11` et types d'activité `sponsor_deposit`,
  `sponsor_settle`, `sponsor_withdraw`, `sponsor_withdraw_received`, avec le
  montant et l'`asset_id` rendus. Couvert par
  `test_sponsor_movements_appear_in_activity` (sandbox).
- **fix(activity) — le cache d'activité n'était JAMAIS invalidé** : la clé de
  cache (`api_fn/activity/cache.rs`, TTL 30 s) est
  `(adresse, filtres, pagination)` et ne porte aucune information de contenu, et
  `ActivityCache::invalidate_address` n'avait **zéro appelant** dans tout le
  workspace. La première réponse calculée pour une adresse gelait donc son
  activité pendant 30 s : **tout** bloc ultérieur la touchant restait invisible,
  bien que correctement persisté et correctement indexé. Ce n'est pas un bug de
  sponsorisation — il frappait le second appel sur n'importe quelle adresse,
  pour n'importe quel payload ; il a simplement été découvert via un
  `SponsorWithdraw`. Prouvé en rejouant la même requête avec un `limit`
  différent (donc une clé de cache différente), qui renvoyait immédiatement le
  bloc « manquant ». Corrigé par `run_cache_invalidation_loop`, branchée sur
  `BlockPersisted` (qui porte déjà `involved_addresses`), avec flush complet sur
  `RecvError::Lagged` — un cache froid coûte des lectures, un cache périmé ment.
- **fix(activity) — un retrait qui VIDE la réserve était invisible pour elle** :
  `extract_involved_addresses` et ses trois miroirs de `pms-wallet` dérivaient
  l'adresse de réserve des `outputs` du payload. Or `sponsor_withdraw` n'émet le
  change vers la réserve que si `change > 0` — un retrait total n'en produit
  aucun, donc l'opération qui compte le plus pour un émetteur n'aurait pas été
  indexée pour son propre pool. La réserve est désormais dérivée de
  l'`asset_id`. Couvert par un test de bord dédié.
- **fix(activity) — `addrs.dedup()` sans tri préalable** : `Vec::dedup` ne
  retire que les doublons **consécutifs**, alors que les arms de sponsorisation
  en produisent de non consécutifs (`[réserve, to, to, réserve]`) — chacun
  donnait une écriture d'index redondante.
- **fix(test) — `spawn_sponsor_settlement_task` était spawnée DEUX FOIS** dans
  `boot_sandbox_cluster` (résidu d'une édition automatisée) : deux tâches de
  règlement concurrentes sur les mêmes réserves.

### Fixed (P0 — assiette du frais de protocole)

- **fix(fees) — le frais d'un transfert de token custom n'est plus calculé sur
  des unités de token** : `wallet_send_tx`, `prepare_tx`, `send-simple`,
  `market_settle` et `estimate-fee` sommaient l'assiette taxable **sans filtrer
  l'`asset_id`**, puis exigeaient le résultat en PMS brûlé. Avec les valeurs par
  défaut (`fee_rate_bps = 300`, `base_fee = "0.0000001"`), un transfert de
  1 000 000 EDN exigeait un burn de **30 000,0000001 PMS**. Personne ne détenant
  cette somme, le chemin custodial retombait sur le waiver (`fee = 0`) et le
  chemin non-custodial échouait en `422` — donc en pratique **aucun transfert de
  token custom n'était facturé correctement**. L'assiette est désormais
  restreinte aux outputs natifs (`asset_id == None`) hors change, via les
  helpers partagés `native_taxable_for_transfer` (chemins de construction) et
  `native_taxable_amount` (chemin de validation), qui sont testés comme devant
  rester d'accord. Un transfert purement custom ne paie plus que la `base_fee`,
  qui joue le rôle de plancher anti-spam jusqu'à la livraison de la
  sponsorisation (P1-P2).
- **fix(fees) — `dynamic_fee_multiplier` était du code mort** : calculé depuis
  v0.3.0 mais appliqué dans **aucun** chemin de transfert (zéro call site). Il
  est désormais appliqué sur les chemins de **cotation et de construction**
  (`prepare_tx`, `estimate-fee`, `send-simple`, `market_settle`) via
  `apply_fee_multiplier`, avec ré-arrondi à 8 décimales. Délibérément **non**
  appliqué sur le chemin de validation (`wallet_send_tx`), qui est un plancher :
  l'y appliquer rejetterait une transaction honnêtement cotée quelques secondes
  plus tôt si le TPS grimpe entre le `prepare` et le `send`. Limite assumée et
  documentée (`pms-spec-gas-sponsorship.md` §13).

- **fix(fees/token) — le fee de mint d'un token custom était calculé sur le
  montant minté** : `admin_mint_token` faisait `mint_fee_policy.compute_fee(amount_dec)`
  où `amount_dec` est en unités de `req.asset_id`, puis poussait l'output de fee
  en PMS natif. Minter 1 000 000 EDN coûtait `mint_fee_ratio × 1 000 000` PMS.
  Même correction : assiette native, donc seul le `mint_fee_base` s'applique.
- **fix(fees/bridge) — même bug sur le transfert cross-ledger** :
  `admin_bridge_transfer` taxait `req.amount` sans regarder `req.asset_id`, puis
  multipliait par `cross_ledger_fee_multiplier`. Le socle passe par la même
  cotation que les transferts ; le multiplicateur cross-ledger s'empile ensuite.
- **fix(fees) — le change n'était pas reconnu entre formes d'adresse** :
  l'assiette excluait le change par `eq_ignore_ascii_case` sur la string brute.
  Or `sender_address` est dérivé du premier input (possiblement détenu en
  pubkey-hex, forme SDK) alors que les chemins de construction émettent le
  change en bech32m canonique — le change n'était donc pas exclu et le sender
  payait un frais sur de l'argent qui lui revenait. La comparaison passe
  désormais par `ownership::address_identity`, comme `validate_settlement` et
  `validate_token_burn_async` depuis v0.32.0.

### Added (P3b — retrait : le créateur récupère ses dépôts)

- **feat(consensus)** : `PlainPayload::SponsorWithdraw`. Rien dans le protocole
  ne permettait à la signature d'un tiers d'autoriser une **dépense** d'UTXOs —
  `RoyaltyUpdate` et `SponsorPolicyUpdate` mutent le registre, `CustodialMint`
  crée des outputs, aucun ne dépense. Ce payload compose deux mécanismes
  existants : la dépense **sans `unlocks`** de `BridgeLock` (obligée, puisque nul
  ne détient la clé d'une adresse `spool1…`) et la **signature détachée à
  compteur monotone** de `RoyaltyUpdate` (qui porte l'autorité — le Coordinator
  ne peut pas retirer l'argent d'un émetteur sans elle).
- **L'invariant anti-vol (I3)** : le montant est borné par
  `SponsorPool::withdrawable()`, qui se calcule sur `consumed` et **jamais** sur
  `settled`. Sinon le créateur reprendrait, dans la fenêtre entre deux
  règlements, du PMS que ses utilisateurs ont déjà dépensé — le réseau aurait
  rendu le service sans être payé. La franchise n'y entre jamais non plus.
- Le message signé commit au **destinataire ET au montant** : sans le
  destinataire, un intermédiaire rejouerait l'autorisation vers sa propre
  adresse ; sans le montant, il la rejouerait pour vider la réserve. Le compteur
  `version` avance à chaque retrait appliqué.
- Conservation stricte : un retrait ne brûle rien, tout ce qui sort de la réserve
  va au destinataire déclaré ou y revient en change. `validate_output_conditions`
  appelé explicitement.
- **feat(api)** : `POST /v1/sponsor/withdraw` et `/withdraw/prepare` (API-key,
  jamais admin). `DAG_VERSION` `3.19.0 → 3.20.0`, `API_VERSION` `47 → 48`.

### Added (P4a — plafond journalier : la perte est bornée)

- **feat(economics)** : `SponsorPool::try_charge` applique le `daily_cap_pms` de
  l'émetteur sur une **fenêtre glissante de 24 h**. C'est **le** garde qui rend
  la sponsorisation déployable sur un réseau ouvert : sans lui, un attaquant
  détenant une seule unité d'un token sponsorisé enchaîne les transferts jusqu'à
  vider la réserve — le problème classique des paymasters ERC-4337. Le plafond ne
  l'empêche pas de nuire, il **borne la perte à une journée de budget**.
- Fenêtre **durable** (`window_start_ms`, `window_spent` sur `SponsorPool`),
  contrairement au futur quota par adresse qui vivra en RAM : le plafond borne
  une somme d'ARGENT et ne doit pas se réinitialiser à chaque redémarrage, sinon
  un attaquant relance le budget en provoquant un restart. Une horloge qui recule
  repart proprement plutôt que de geler le pool 24 h. **Un refus ne mute rien.**
- **feat(consensus)** : le plafond est vérifié au commit-point ET pré-contrôlé
  côté serveur. Le pré-contrôle n'est pas de la défense en double pour rien : il
  évite de forger un bloc voué au rejet et rend un **code stable** au client, là
  où un rejet consensus remonterait en `400` générique.
- **feat(api)** : `5012` `SponsorQuotaExceeded` (429) distingue « réessaie
  demain » de « réserve vide » (`5011`, 503). `GET /v1/sponsor/pool/{asset_id}`
  expose `window_spent` et `window_start_ms`.
- **changed(storage)** : `CURRENT_VER` `14 → 15` (champs additifs, relecture
  transparente). `API_VERSION` `46 → 47`.

### Added (P3a — règlement des réserves : l'invariant I1 se referme)

- **feat(consensus)** : `PlainPayload::SponsorSettle` — brûle depuis la réserve
  d'un asset la dette de gaz que ses utilisateurs ont consommée. Coordinator-only
  et **sans `unlocks`** : personne ne détient la clé d'une adresse `spool1…`,
  donc aucune signature ne pourrait exister — même modèle que `BridgeLock`. Le
  montant brûlé est **re-dérivé** de `SponsorPool::settleable()`, jamais lu d'un
  champ déclaré, et le consensus exige `Σ inputs − Σ outputs == dette` exactement :
  ni plus (on détruirait des dépôts non consommés), ni moins (la dette ne se
  refermerait jamais). Gardes : tous les inputs viennent de la réserve de CET
  asset, tout le change y retourne, et `validate_output_conditions` est appelé
  **explicitement** — les payloads coordinator-only ne passent pas par ce contrôle
  dans le pipeline, et un `MultiSig` malformé rendrait le change indépensable.
- **feat(tasks)** : `spawn_sponsor_settlement_task` — un bloc par asset endetté,
  à intervalle `[fees].sponsor_settle_interval_sec` (défaut 600 s, `0` = désactivé).
  Porte le garde `read_only.is_armed()` obligatoire. Si la réserve on-chain ne
  couvre pas la dette comptable, la tâche **alerte en `error!` et passe** : c'est
  une violation de l'invariant I1, pas un cas nominal.
- **changed(protocol)** : `DAG_VERSION` `3.18.0 → 3.19.0`. `API_VERSION` `45 → 46`.

### Removed (P2e — le gas pool per-ledger disparaît)

- **BREAKING(api)** : `POST /admin/gas-pool/deposit`, `POST /admin/gas-pool/withdraw`
  et `GET /v1/gas-pool/{ledger_id}` sont **supprimés** (404). Code d'erreur
  `5010` `GasPoolEmpty` retiré de la grille.
- **removed** : `try_consume_gas` et ses 8 gardes de handler, le trait
  `GasPoolStorage` et son implémentation RocksDB, le type `GasPool`, le module
  `pms-economics::gas_pool`, et l'auto-création d'un pool à la création d'un
  ledger.
- **Pourquoi** : ce pool était keyé par *ledger*, admin-only, et surtout **adossé
  à aucun PMS réel** — son endpoint de dépôt écrivait le crédit directement en
  base, sans qu'un seul PMS soit débité ni qu'un bloc DAG soit forgé. Il
  consommait « à la tentative et pas au succès » (aucun refund sur échec
  ultérieur) et son read-modify-write n'était protégé par aucun lock. Le laisser
  vivre à côté de la réserve 2.9 aurait fait deux pots à remplir pour un seul
  service, dont un fictif.
- La CF `gas_pools` reste **déclarée** (vide) : une base existante la contient et
  RocksDB refuse d'ouvrir une DB dont un column family n'est pas listé.
- **changed(api)** : `API_VERSION` `44 → 45`.

### Added (P2d — franchise d'amorçage)

- **feat(governance)** : `RuntimeConfig.gas_franchise_pms` +
  `ConfigUpdate::SetGasFranchise` (palier **Policy** — la franchise engage la
  trésorerie commune, ce n'est pas un simple calibrage de frais). Créditée à la
  réserve d'un asset à sa création, elle résout l'œuf et la poule : sans elle,
  un token sponsorisé neuf est bloqué en écriture dès la première seconde.
- **feat(sponsor)** : `effective_franchise` — l'invariant anti-farming.
  `franchise < token_creation_fee`, **strictement** : à égalité, créer un token
  coûte N et rapporte N en capacité DAG, le farming est déjà rentable. Vérifié
  sur les frais RÉSOLUS (`RuntimeConfig` > `EffectiveFees`), pas sur la config
  globale — les deux valeurs sont surchargeables par ledger, et un opérateur
  pourrait autrement ouvrir la faille sur un seul ledger. **Fail-safe** : en cas
  de violation on n'octroie rien et on logge une erreur, plutôt que de bloquer
  la création du token.
- La franchise n'entre jamais dans `withdrawable` et sa consommation n'entre
  jamais dans `settleable` : c'est du crédit offert, sans contrepartie UTXO —
  il n'y a rien à brûler pour elle, et la retirer serait un faucet.

> ⚠️ **Activer la franchise passe par la gouvernance.** `POST /admin/config`
> forge une `GovernanceProposal` depuis v0.16.0, et poser une franchise est un
> *desserrage* → timelock plein du palier Policy. Ce n'est pas un réglage
> qu'on pousse à chaud.

### Changed (P2c-2 — LE WAIVER DISPARAÎT : la réserve paie, ou la tx est refusée)

- **BREAKING(fees) — le waiver silencieux est supprimé.** Jusqu'ici, un
  expéditeur sans PMS voyait son frais de protocole annulé sans un mot : vider
  son solde PMS suffisait à transiger gratuitement à l'infini. Désormais, sur un
  transfert d'actif custom, soit l'utilisateur paie, soit la **réserve de
  l'émetteur** paie si sa politique le prévoit et qu'elle a de quoi — sinon la
  transaction est **refusée** (`5011`). ⚠️ Tout transfert d'actif custom **non
  sponsorisé** exige désormais que l'expéditeur détienne du PMS.
- **feat(consensus)** : `resolve_sponsored_charge` — le consensus re-dérive
  l'asset, l'assiette et le frais attendu depuis le registre, vérifie que la
  réserve couvre, et la débite au commit-point (après la boucle de claim des
  inputs, sous le lock par asset). Deux règles volontairement simples : **un seul
  actif custom** par transaction sponsorisée (arbitrer entre plusieurs pools
  serait inauditable), et **ou l'utilisateur paie tout, ou la réserve paie tout**
  (un frais partagé rendrait la comptabilité du pool irréconciliable avec les
  burns on-chain).
- **feat(fees)** : `quote_transfer_gas` — la cotation serveur devient
  sponsor-aware. **Indispensable à la cohérence** : si le serveur facturait le
  simple plancher pendant que le consensus attend le tarif `gas_rate`,
  l'utilisateur brûlerait moins qu'attendu et le consensus conclurait que la
  réserve doit couvrir la différence — l'émetteur paierait pour un utilisateur
  solvable.
- **feat(persist)** : `persist_block_with_delta` porte une charge sponsorisée
  fournie par le handler. Nécessaire aux payloads **chiffrés** (`send-simple`),
  dont le hot-path ne voit que le ciphertext et ne peut donc pas re-dériver la
  charge. Le handler y est déjà l'autorité de validation (audit « cause A ») ;
  il l'est donc aussi pour la facturation. Le débit reste appliqué au
  commit-point et écrit dans le `WriteBatch` du bloc.
- **feat(api)** : codes `5011` `SponsorPoolEmpty` (503), `5012`
  `SponsorQuotaExceeded` (429), `5013` `SponsorNotEligible` (422). Messages
  publics volontairement vagues : révéler « le pool de tel token est vide »
  permettrait de sonder la trésorerie d'un émetteur sans jamais transiger.

### Added (P2c-1 — facturation sponsorisée : résolution et calcul)

- **feat(types)** : `ResolvedAssetPolicy` + `TokenMetadata::resolve_sponsor_policy()`
  — vue **pré-parsée** de la politique. Le registre stocke les montants en
  `String` (bon choix pour la persistance) mais le chemin de facturation les lit
  à chaque transaction sponsorisée : les re-parser à chaque fois, c'est un
  `from_slice` du `TokenMetadata` entier plus quatre `from_str_exact`, sur un
  moteur à 10k TPS. Un montant corrompu est traité comme **absent**, jamais comme
  zéro — le repli sûr est « pas de limite connue », pas « limite à zéro ».
- **feat(storage)** : cache `asset_policy_cache` sur `RocksStore`, **sans TTL** —
  invalidé explicitement par les trois écrivains du registre (`register_token`,
  `put_token`, `put_sft_class`), donc l'invalidation est close par construction.
  Un asset inconnu n'est pas mis en cache négativement : créé après coup, il
  devient visible immédiatement.
- **feat(economics)** : `quote_sponsored_gas` —
  `fee = clamp(plancher, montant × gas_rate × ratio × congestion, max_fee_émetteur)`
  et le verdict de payeur (`User` / `Pool`). Le `gas_rate` déclaré par l'émetteur
  est le seul pont entre un montant en unités de token et un frais libellé en
  PMS. **Le plancher gagne toujours** : une borne `max_fee_per_tx_pms` inférieure
  ne fait pas descendre le frais en dessous — un émetteur ne peut pas sous-coter
  le coût anti-spam du réseau, seulement refuser de couvrir au-delà de sa borne
  (et alors la transaction n'est pas sponsorisée). Le mode `Preferred` dépense le
  PMS de l'utilisateur avant celui de l'émetteur.

### Added (P2b-2 — dépôt : la réserve devient réellement adossée)

- **feat(consensus)** : `PlainPayload::SponsorDeposit { asset_id, tx }` —
  verrouille du PMS sur `sponsor_pool_address(asset_id)`. **Owner-signé, pas
  coordinator-only** : les inputs de `tx` sont déverrouillés par le déposant via
  la même validation que `TxUtxo`, donc personne ne dépose l'argent d'un tiers,
  et l'admin n'est plus nécessaire pour approvisionner un pool — le défaut exact
  de l'ancien gas pool per-ledger. Le montant crédité est **re-dérivé des
  outputs** au consensus, jamais lu d'un champ déclaré.
- **feat(consensus)** : garde anti-dissimulation — hors réserve, un output natif
  ne peut revenir qu'au déposant (son change, reconnu par identité d'adresse).
  Sans lui, un `SponsorDeposit` pourrait emballer un transfert ordinaire et lui
  faire éviter la facturation du gaz : le payload serait un tunnel.
- **feat(api)** : `POST /v1/sponsor/deposit` (API-key) et
  `GET /v1/sponsor/pool/{asset_id}` (public — l'invariant « Σ UTXOs(réserve) ==
  déposé − réglé » doit être vérifiable par n'importe qui). Le dépôt paie son
  propre frais natif, coté par la même fonction que les transferts.
- **feat(core)** : `sponsor_pool_locks` — lock async par asset sérialisant la
  fenêtre lecture-du-solde → apply. Sans lui, deux dépôts concurrents du même
  asset liraient le même `deposited` et un crédit serait perdu.

### Changed (P2b-2)

- **changed(protocol)** : `DAG_VERSION` `3.17.0 → 3.18.0` (payload additif).
  ⚠️ Mixed-version P2P : un nœud 3.17.x ne sait pas désérialiser un
  `SponsorDeposit` — upgrade coordonné requis AVANT tout dépôt.
- **changed(api)** : `API_VERSION` `43 → 44`.

### Changed (P2b-1 — plomberie d'écriture atomique du pool)

- **changed(storage)** : `DagStorage::append_blocks_batch` prend désormais un
  `&[BlockWrite]` au lieu d'un `&[(&StoredBlock, Option<&UtxoDelta>, &[(String, u64)])]`.
  Struct nommée plutôt qu'un uplet qui allait passer à quatre éléments, et
  surtout : elle porte la règle explicitement — tout état dérivé écrit dans le
  `WriteBatch` d'un bloc est **calculé par le producteur sous l'autorité RAM et
  écrit en valeur ABSOLUE**. Un `WriteBatch` ne retient que le dernier `put_cf`
  d'une clé, donc deux blocs du même lot qui muteraient la même clé par delta en
  perdraient un silencieusement.
- **changed(core)** : `PersistJob.sponsor_pool_updates` — l'état post-mutation
  des pools touchés, sur le modèle exact de `parent_count_updates`. Le pool est
  ainsi écrit dans le MÊME `WriteBatch` que le bloc qui le mute : un crash entre
  les deux laisserait la réserve UTXO et sa comptabilité désaccordées
  (invariant I1 de la spec). Lock par asset (`sponsor_pool_guard`) déclaré au
  commit-point sur le modèle de `custodial_mint_cap_guard`, pour sérialiser la
  fenêtre lecture-du-solde → apply — le bug exact que porte l'ancien
  `consume_gas`, dont le read-modify-write n'est protégé par rien.

### Added (P2a — fondation du pool à réserve réelle)

- **feat(types)** : `SponsorPool` — comptabilité du pool d'un asset (`deposited`,
  `franchise`, `consumed`, `settled`, `version`). Quatre cumuls monotones plutôt
  qu'un solde, parce que la consommation ne dépense **pas** d'UTXO : si chaque
  transaction sponsorisée en dépensait un, l'adresse de réserve deviendrait un
  point chaud et deux transactions concurrentes du même token se disputeraient le
  même UTXO. Même forme que le `FeePool` existant — accumuler, régler
  périodiquement en un bloc.
- **feat(types)** : `sponsor_pool_address(asset_id)` = `spool1` + 20 premiers
  octets de `SHA-256("pms-sponsor-pool-v1" ‖ len ‖ asset_id)`. **Aucune clé
  privée n'existe pour cette adresse** : `unlock_matches_address` ne peut jamais
  l'autoriser, donc un `TxUtxo` normal ne peut structurellement pas dépenser la
  réserve. Publiquement dérivable, donc la preuve de réserve est une somme
  d'UTXOs que tout auditeur peut refaire.
- **feat(storage)** : CF `sponsor_pools` (`asset_id` → `SponsorPool`) +
  `SponsorPoolStorage`. `ensure_sponsor_pool` est idempotent — la franchise
  d'amorçage n'est offerte qu'une fois par asset.

### Changed (P2a)

- **changed(storage)** : `CURRENT_VER` `13 → 14`. `mig_13_to_14` **purge les
  soldes `gas_pools`** au lieu de les migrer. Ces soldes n'étaient adossés à
  rien : `POST /admin/gas-pool/deposit` écrivait le crédit directement en base,
  sans qu'un seul PMS soit débité ni qu'un bloc DAG soit forgé. Les convertir en
  pool à réserve réelle aurait transformé du crédit fictif en créance sur le
  réseau. La migration serait de toute façon indécidable : `GasPool` est keyé par
  `ledger_id`, n'a pas d'`asset_id`, et aucune table de correspondance
  ledger→token n'existe. Migration transformante et idempotente.
  ⚠️ **Les pools existants (testnet uniquement) repartent de zéro** et doivent
  être approvisionnés en vrai PMS.

### Added (P1 — politique de sponsorisation par asset)

- **feat(types)** : quatre champs additifs sur `TokenMetadata` **et** `SftClass`
  (propagés par `to_token_metadata()`) — `gas_sponsor_mode` (`Disabled` /
  `Preferred` / `Required`, défaut `Disabled`), `gas_rate` (prix déclaré d'une
  unité en PMS, seul pont entre un montant en unités de token et un frais
  libellé en PMS), `sponsor_limits` (garde-fous anti-vidange) et
  `sponsor_version` (compteur monotone anti-rejeu, **distinct** de
  `royalty_version` : les deux politiques ont des autorisateurs différents et ne
  doivent pas s'invalider mutuellement). Tous `#[serde(default)]` — un registre
  pré-2.9 se relit à l'identique et vaut `Disabled`.
- **feat(consensus)** : nouveau `PlainPayload::SponsorPolicyUpdate`, **autorisé
  par la signature du `creator`** et non par le token admin — la politique
  engage l'argent du pool, qui appartient à celui qui l'approvisionne, pas à
  celui qui a le droit d'émettre des unités. Modèle cloné de `RoyaltyUpdate` :
  message canonique domaine-taggé lié au `network_id` et à la version courante,
  `verify_detached_signature` + `unlock_matches_address` contre le `creator`
  résolu du registre, écriture dans le MÊME ordre de résolution que la lecture
  (token puis classe SFT). Vecteurs golden pinnés côté Rust pour la parité SDK.
- **feat(api)** : `GET /v1/sponsor/policy/{asset_id}` (public — un utilisateur
  doit pouvoir savoir avant de transiger s'il devra détenir du PMS, un auditeur
  doit pouvoir lire les garde-fous), `POST /v1/sponsor/policy/prepare` et
  `POST /v1/sponsor/policy` (API-key, jamais admin). Les 4 endpoints de création
  de token / classe SFT acceptent la politique via un `SponsorPolicyInput`
  aplati — mutualisé pour qu'aucun des quatre ne puisse dériver.
- **feat(governance)** : `ConfigUpdate::SetGasRateCorridor` — couloir gouverné
  `[gas_rate_min, gas_rate_max]`, palier `Operator`. Un émetteur a intérêt à
  **sous**-déclarer son `gas_rate` (son pool se vide moins vite) et le plancher
  de frais réseau couvre ce cas ; mais en mode `Disabled`/`Preferred` c'est
  l'**utilisateur** qui paie, donc sur-déclarer ferait brûler le PMS de ses
  propres utilisateurs. Le couloir ferme les deux côtés. Poser ou resserrer des
  bornes est classé **`Tighten`** (timelock instantané) : ça réduit la latitude
  des émetteurs. Élargir ou retirer une borne est un `Loosen` (timelock plein).
- **feat(validation)** : `validate_sponsor_fields` — source unique partagée par
  le registre token et l'arm consensus (montants > 0, ≤ 8 décimales, quota
  `per_address_daily_tx` jamais à 0, qui interdirait toute sponsorisation en
  affichant un mode actif). Le **couloir** est vérifié séparément là où la
  `RuntimeConfig` est disponible (handler ET consensus, qui ne fait jamais
  confiance à la couche HTTP) : c'est un paramètre de gouvernance, pas un
  invariant de registre — le resserrer n'invalide donc pas rétroactivement des
  tokens déjà enregistrés et légitimes.

### Changed (P1)

- **changed(protocol)** : `DAG_VERSION` `3.16.0 → 3.17.0` (payload additif,
  MINOR, migration auto, pas de wipe ; `CURRENT_VER` reste 13 — aucun nouveau
  CF). ⚠️ Mixed-version P2P : un nœud 3.16.x ne sait pas désérialiser un
  `SponsorPolicyUpdate` — upgrade coordonné requis AVANT d'émettre une politique.
- **changed(api)** : `API_VERSION` `42 → 43`.

### Changed (P0)

- **changed(api)** : `API_VERSION` `41 → 42`. `POST /v1/estimate-fee` renvoie un
  `fee` différent pour toute requête portant un `asset_id`, et intègre le
  multiplicateur de congestion.
- **changed(fees)** : point d'entrée unique `tx_helpers::quote_transfer_fee`
  pour tous les chemins de cotation et de construction (`prepare_tx`,
  `send-simple`, `market_settle`, `estimate-fee`, `bridge`). Il charge la
  `RuntimeConfig` **une seule fois** et en dérive policy + multiplicateur — la
  composition manuelle chargeait la config deux fois par transfert, soit deux
  prises du mutex process-global du cache et deux clones complets de la
  `RuntimeConfig` sur le chemin chaud. `load_fee_policy` ne renvoie plus le
  ratio, qu'aucun de ses 7 appelants n'utilisait.

---

## [0.32.0] - Unreleased — Adresse canonique & récupération des fonds « piégés » (hex ↔ bech32m)

> `Cargo.toml` workspace `0.31.0 → 0.32.0` (feature MINOR). `DAG_VERSION`
> `3.15.0 → 3.16.0` (P1, consensus loosening — aucun bloc existant invalidé,
> auto-migrating, pas de wipe). `API_VERSION` `39 → 40`. Feature en 3 phases côté
> nœud : **P1** coin-selection + validation multi-forme (fix « fonds piégés »),
> **P2** garde-fou de rejet des adresses `to` non canoniques au mint, **P3**
> endpoint `POST /v1/wallet/canonical-address`. Le SDK (`pms-sdk`) suit dans sa
> propre version.
> ⚠️ Mixed-version P2P : un nœud < 3.16.0 REJETTE un `market/settle` dont un
> input est détenu sous la forme pubkey-hex, qu'un nœud ≥ 3.16.0 accepte →
> divergence consensus ; upgrade coordonné requis.

### Fixed (P1 — fonds « piégés » : formes d'adresse hex ↔ bech32m)
- **fix(wallet/market) — fonds mintés vers la pubkey hex redeviennent dépensables** :
  un `to` = pubkey secp hex (forme `address` historique du SDK) indexe l'UTXO sous
  ce string, mais `send-simple` / `market/settle` / `wallet/token/burn` dérivent
  l'adresse **bech32m** canonique du dépensier → l'ancienne coin-selection ne
  regardait que le bucket bech32m → `3001 InsufficientBalance`, fonds
  indépensables/invendables. Nouveau `select_utxos_multi` (+ helper
  `pms_wallet::spend_address_forms`) : la sélection unit les formes-propriétaire
  équivalentes (bech32m canonique d'abord — fast-path inchangé — puis pubkey hex
  ±`0x`). Câblé dans `wallet_send_simple`, `market_settle` (seller/buyer), et
  `wallet_burn_token`.
- **fix(consensus) — `validate_settlement` ET `validate_token_burn_async` attribuent
  par identité d'adresse** : les validateurs de settlement et de burn comptaient
  les flux/la propriété par string brute → un item/paiement/token détenu sous la
  forme hex n'était pas attribué à la partie déclarée en bech32m (rejets
  `settlement: seller must net-relinquish` / `TokenBurn input not owned by burner`).
  Nouvelle `ownership::address_identity` (pubkey hex → `sha256(pubkey)[..20]`,
  bech32m → hash20, autre → `nonkey:`+self) **partagée** par settlement + burn
  (parité Dual-Layer). **Loosening pur** — l'enforcement exact du split
  royalty/prix est intact (test tampered-royalty toujours rejeté). Le préfixe
  `nonkey:` empêche qu'un hash20 nu (40 hex) collapse sur l'identité d'une partie
  réelle (durcissement revue sécu : anti « black-hole » de royalty). `DAG_VERSION
  3.15.0 → 3.16.0`.
- **fix(coin-selection) — filtre time-lock cohérent** : le slow-fallback de
  `select_utxos` excluait l'asset mais pas les UTXOs time-lockés (pré-existant) →
  parité avec le fast-path et `select_utxos_multi` (évite de sélectionner un UTXO
  verrouillé rejeté ensuite au consensus).
- **test** : 3 tests sandbox e2e (`test_send_simple_recovers_hex_minted_funds`,
  `test_market_settle_recovers_hex_minted_item`, `test_token_burn_recovers_hex_minted_funds`)
  prouvant la précondition du piège (solde sous hex = minté, sous bech32m = 0) puis
  la récupération réelle sur les 3 chemins (send / settle / burn) ; 4 tests
  unitaires `validate_settlement` (collapse des formes, item/paiement hex acceptés,
  input d'un tiers rejeté). Non-régression : les 4 tests `market_settle` bech32m
  existants + les 2 tests `token_burn` existants restent verts.

### Added (P2 — garde-fou de rejet des adresses `to` non canoniques)
- **feat(api) — fail-fast sur un destinataire invalide** : nouveau
  `crate::api_fn::recipient::validate_recipient_address` (+ helper pur
  `pms_wallet::is_valid_secp_pubkey_hex`) refusant un `to`/`owner_address` qui
  n'est aucune forme dépensable connue — accepte **bech32m single-key**,
  **multisig** (`msig1` + 40 hex), **pubkey secp256k1 hex minuscule** (33/65
  octets, point valide) ; rejette garbage, pubkey tronquée/hors-courbe, typo de
  checksum bech32m, et casse non canonique (`ApiError::InvalidAddress`, code
  `2010`). Câblé dans `admin_mint_sft`, `admin_mint_token`, `custodial_mint`,
  `custodial_mint_prepare`, `mint_nft`, `faucet_mint`, `wallet_send_simple`,
  `prepare_tx`, `onramp`. Empêche de créer un UTXO « piégé » au mint plutôt que
  de le récupérer après coup. `API_VERSION 40`.
- **test** : 6 tests unitaires `recipient` (formes acceptées/rejetées) + 1 test
  sandbox e2e `test_mint_rejects_garbage_recipient` (chemin HTTP réel : garbage /
  pubkey tronquée / vide / bech32m corrompu → `400` code `2010` ; contrôle positif
  bech32m → `201`). Non-régression : NFT mint, on-ramp, custodial e2e, SFT
  lifecycle restent verts.

### Added (P3 — endpoint adresse canonique)
- **feat(api) — `POST /v1/wallet/canonical-address`** (API-key-gated,
  `wallet_read`) : dérive l'adresse **bech32m canonique** (+ `public_key_hex` +
  `x25519_pub_hex` dérivée nœud) depuis une clé privée (`private_key_b64` **ou**
  `private_key_hex`). La réponse ne contient **aucun secret** (contrairement à
  `/v1/wallet/create` et `/admin/wallet/restore/*`). Résout l'impossibilité pour
  un client de calculer localement la forme canonique (sa dérivation x25519
  diffère de celle du nœud) : minter vers cette adresse garantit des fonds
  dépensables. Body porteur d'une clé → jamais loggé.
- **test** : `test_canonical_address_endpoint` (chemin HTTP réel) — `b64` et
  `hex` renvoient exactement `wallet.get_address(hrp)` + pubkeys, **zéro secret**
  dans la réponse, absence de clé → `400`, et faucet vers l'adresse renvoyée →
  fonds visibles (500).

### Changed (qualité — /simplify + revue sécu)
- **refactor(pms-wallet)** : dérivation `pubkey → hash20` centralisée dans
  `pubkey_hash20` — `make_address`, `get_address`, `unlock_matches_address` et
  `address_identity` l'appellent tous (source unique, anti-divergence silencieuse).
- **refactor(api)** : helper `recipient::reject_bad_recipient` — les 4 handlers
  legacy renvoyant `impl IntoResponse` dérivent status/message/code de
  `ApiError::InvalidAddress` (plus de `2010` en dur ni de message divergent).
- **perf(consensus)** : `validate_token_burn_async` court-circuite `address_identity`
  quand l'adresse est déjà la forme canonique (cas commun) — hex-decode/SHA256
  évités sur un type de bloc fréquemment validé. `select_utxos` réutilise l'horloge
  protocole `current_time_ms` (au lieu d'un `SystemTime` local dupliqué).

### Added (P5 — solde unifié par forme d'adresse)
- **feat(api) — `POST /v1/balance` accepte un `public_key_hex` optionnel** : lève
  l'asymétrie « dépensable mais invisible ». La coin-selection unissait déjà les
  formes à la dépense, mais le solde reflétait le seul string interrogé (la pubkey
  n'est pas dérivable d'un bech32m — SHA256 à sens unique). Avec `public_key_hex`,
  le solde somme l'adresse interrogée + la forme hex (`balance_union_forms`, dédup
  par bucket), la pubkey devant correspondre à l'adresse (même hash20, sinon
  `400`). Rétro-compatible (champ absent = comportement historique). `API_VERSION
  40 → 41`. `test_balance_unifies_address_forms` (chemin HTTP réel) : sans pubkey
  300/700 par forme, avec pubkey sur le bech32m → **1000**, pubkey d'un autre
  wallet → `400`.
- **note** : la même sémantique par-forme s'applique à `GET /v1/wallet/{address}/utxos`
  et aux soldes par path-adresse (pas de body pour porter `public_key_hex`) — les
  clients passent par `/v1/balance` pour le solde unifié.

### Infrastructure
- **build(docker)** : l'étape `apt-get install` du `Dockerfile` (clang/llvm pour
  RocksDB) est câblée en **boucle de retry** (`Acquire::Retries` +
  `Acquire::http::Pipeline-Depth=0` + re-run jusqu'à 8×) — la CDN Debian (Fastly)
  coupait par intermittence les téléchargements des gros `.deb` LLVM (« Remote end
  closed connection »), faisant échouer le build de l'image (donc l'upgrade testnet)
  sans toucher au VPS. apt cache les paquets déjà récupérés + reprend les gros
  fichiers, donc chaque tentative progresse jusqu'à complétion. **Binaire
  0.32.0 inchangé** — durcissement de la recette de build uniquement.

## [0.31.0] - Unreleased — Provisionnement custodial d'assets (token + SFT sans token admin, protocole 2.8)

> `Cargo.toml` workspace `0.30.3 → 0.31.0` (feature MINOR). `DAG_VERSION`
> `3.14.0 → 3.15.0`, `CURRENT_VER` `12 → 13` (deux nouveaux CFs, auto-migrating),
> `API_VERSION` `38 → 39` (routes `/v1` custodiales). Feature en 3 phases : **P1**
> protocole+storage (consensus), **P2** routes API `/v1`, **P3** SDK+docs.
> ⚠️ Mixed-version P2P : un nœud < 3.15.0 ne sait pas désérialiser un `CustodialMint`
> → upgrade coordonné AVANT tout mint custodial.

### Added (P3 — SDK + docs)
- **docs** : fiche Obsidian `documentation/features/custodial-provisioning.md`
  (modèle, Q1–Q5, sécurité, séquence e2e) + entrée `[[MOC]]`. rustdoc sur tous les
  items publics neufs.
- **SDK TypeScript** (`pms-sdk` `0.10.0 → 0.11.0`) : fonction pure
  `custodialMintSigningMessage` (parité golden **byte-identique** avec l'engine Rust,
  2 vecteurs pinnés) + wrappers `createSftClassCustodial`, `createTokenCustodial`,
  `mintSftCustodial`/`mintTokenCustodial` (custodial), `prepareSftMint`/`prepareTokenMint`
  + `mintSftSigned`/`mintTokenSigned` (voie pré-signée : prepare → contrôle de parité
  local → soumission signée). 14 tests SDK dédiés (188 au total), build vert.

### Added (P2 — API `/v1`, API-key, PAS admin)
- **feat(api) — provisionnement custodial sans token admin** : `POST /v1/sft/classes`
  + `POST /v1/tokens/create` (create ; `creator = mint_authority =` adresse dérivée
  de `creator_private_key_b64`, jamais fournie en clair → anti-usurpation), `POST
  /v1/sft/mint` + `POST /v1/tokens/mint` (mint, autorisé par `mint_authority_private_key_b64`
  custodiale OU `(auth_pubkey_hex + auth_signature_b64 + mint_nonce)` pré-signés),
  `POST /v1/{sft,tokens}/mint/prepare` (renvoie message + nonce à signer, voie
  non-custodiale). Nouveau module `crates/pms-server/src/api_fn/custodial.rs`.
  Nouveau scope API-key `"sft"` (les routes `/v1/tokens/*` réutilisent `"tokens"`).
  `API_VERSION` `38 → 39`. Test sandbox e2e `test_custodial_provisioning_end_to_end`
  (chemin HTTP réel : create → mint → mauvaise-clé 403 → transfert → marketSettle
  royalty ; le créateur encaisse exactement la royalty, ZÉRO token admin).

### Added (P1 — protocole + storage)
- **feat(protocol) — `PlainPayload::CustodialMint`** : mint d'un token fongible OU
  d'une classe SFT autorisé par la **signature du `mint_authority`** embarquée dans
  le payload (`auth_pubkey_hex` + `auth_signature_b64` + `mint_nonce`), PAS par le
  token admin du DAG. Permet à N opérateurs custodiaux indépendants (chacun
  détenant les clés de SES créateurs) de provisionner leurs éditions capées +
  royalty SANS partager l'admin. Le Coordinator forge/signe le bloc (single-writer
  intact) mais NE PEUT PAS minter la classe/le token d'un créateur sans sa clé.
  Modèle calqué sur `RoyaltyUpdate` (signature détachée vérifiée au consensus).
  `crates/pms-types-payload/src/payload.rs`, `crates/pms-core/src/net_adapter/persist.rs`.
- **feat(protocol) — `custodial_mint_signing_message`** (domaine `pms-custodial-mint-v1`,
  lié `network_id`) : message canonique signé par le `mint_authority`, liant TOUS
  les champs d'output (`address`/`amount`/`asset_id`/`locked_until`/spend-condition)
  sauf `created_at` (assigné par le système). Vecteurs golden pour parité SDK.
- **feat(storage) — anti-squat de collection SFT** : nouveau CF `sft_collections`
  (`collection_id → owner`). La 1ʳᵉ classe d'une collection en fixe le propriétaire
  (`creator`) ; toute classe suivante doit porter le même `creator` (claim atomique
  RAM + durable). Empêche un opérateur de squatter le namespace collection d'un autre.

### Security
- **sec(consensus) — anti-replay du mint custodial** : chaque `(asset_id, mint_nonce)`
  n'est consommable QU'UNE FOIS. CF durable `custodial_mint_consumed` écrite dans le
  MÊME batch atomique que le bloc + claim RAM atomique (`DashSet`) au commit-point
  (modèle `BridgeMint`). Un payload signé rejoué dans un nouveau bloc (block_id
  distinct) est rejeté.
- **sec(consensus) — anti-TOCTOU d'inflation** : le cap `circulating + mint ≤ max_supply`
  est ré-vérifié sous un **lock async per-asset** tenu de la lecture de la supply
  jusqu'à l'`apply_diff`. Deux mints custodiaux concurrents du même asset (nonces
  distincts) ne peuvent plus lire la même supply obsolète et dépasser le cap
  (prouvé par test concurrent : 60 + 60 sous cap 100 → un seul passe, supply finale 60).
- **sec(consensus) — autorité fail-closed** : `CustodialMint` résout l'asset en
  fail-closed (`resolve_asset_metadata_strict`) ; asset non enregistré ou natif
  (`asset_id = None`) → rejet. La signature `mint_authority` (vérifiée via
  `unlock_matches_address`, gère pubkey-hex ET bech32m) remplace le gate coordinateur
  global du `Mint` classique. Rejet aussi si une adresse d'output est gelée (compliance,
  plus strict que le `Mint` admin car l'autorité est déléguée).

### Performance
- **perf(storage)** : les marqueurs anti-replay (`bridge_consumed` + `custodial_mint_consumed`)
  sont extraits en UN SEUL parse `PayloadEnvelope` par bloc au lieu de deux, avec un
  pré-filtre substring qui saute le parse pour les >99% de blocs qui ne sont ni
  bridge ni custodial (`TxUtxo`/`Mint`…). Supprime la double-désérialisation sur le
  chemin de persistance (10K+ TPS) et accélère aussi le chemin bridge pré-existant.

### Changed
- **refactor(consensus)** : `validate_custom_asset_mints` scindé — l'autorité
  (`signer == mint_authority`) reste dans cette fonction (chemin `Mint` classique),
  les **money-rules** (granularité `decimals` + cap + collatéral) extraites en
  `validate_custom_asset_mint_amounts` (sans autorité), partagée à l'identique par
  le `Mint` classique ET l'arm `CustodialMint`. Source unique → aucune divergence.

### Infrastructure
- **fix(deploy) — `upgrade-{testnet,mainnet}.sh` régénèrent+scp le Caddyfile.** Avant,
  seuls les `deploy-*.sh` généraient le Caddyfile avec l'écrasement XFF v0.30.2
  (`header_up X-Forwarded-For {remote_host}`) ; un `upgrade-*.sh` livrait le gateway
  forward-XFF SANS cet écrasement → rate limiting per-client spoofable (gap réel
  rencontré au déploiement de cette feature). Les upgrades régénèrent maintenant le
  Caddyfile (bloc identique aux deploy) + rechargent Caddy en gracieux. La garde
  `deploy_scripts_overwrite_xff` (pms-config) couvre désormais les **5** scripts
  deploy+upgrade (ne peut plus dériver). ⚠️ Note : le `{remote_host}` (IP seule) est
  load-bearing — `{remote}` (IP:port) casse `SmartIpKeyExtractor`.
- Migration `mig_12_to_13` (init CFs `sft_collections` + `custodial_mint_consumed`).
  Trait `DagStorage::is_custodial_mint_consumed` + `SftClassStorage::{put,get}_collection_owner`.
- **fix(tests)** : `mint_policy_and_fees.rs` hand-buildait `Limits {..}` sans les
  champs `api_key_rate_rps`/`api_key_burst` ajoutés en 0.30.3 → le test target
  `pms-core` ne compilait plus (donc invisible en CI). Corrigé (footgun config
  hand-buildé documenté dans CLAUDE.md).
- Tests : `crates/pms-core/tests/custodial_mint_test.rs` (11 cas persist-level : mint
  SFT/token valides, mauvaise autorité, signature forgée, replay, duplicata concurrent,
  cap dépassé simple + joint concurrent, output natif, asset non enregistré, gelé) +
  golden signing-message (`pms-types-payload`).

---

## [0.30.3] - Unreleased — Résiduels anti-DoS (fail-closed API keys, anti-slowloris, quota par API-key)

> `Cargo.toml` workspace bumpé `0.30.2 → 0.30.3`. Traite les 3 résiduels
> documentés en 0.30.2. `API_VERSION` inchangé (durcissement infra).

### Fixed / Security
- **sec(auth) — key store vide fail-CLOSED aussi en testnet.** Auparavant
  `empty_key_store_allows = !is_prod()` : seul mainnet fail-closed, testnet
  restait permissif → un `api_keys.json` vide ou non provisionné laissait TOUTES
  les routes write API-key-gated (send-simple, nft/mint, submit/block,
  market/settle) ouvertes en testnet (amplificateur du gap DoS, cf. revue sécu
  v0.30.2). Désormais seul le mode **Dev** (sandbox local) reste permissif ;
  testnet + mainnet fail-closed. Le store testnet est provisionné en pratique
  (prouvé par les 401 no_auth), donc zéro impact nominal. Diagnostic de boot :
  `tracing::error!` fort si le store est vide en mode networké (l'opérateur voit
  la cause si les writes 401). `crates/pms-server/src/api/middleware.rs`,
  `serve.rs`. Test `empty_api_key_store_fails_open_only_in_dev` mis à jour.
- **sec(net) — anti-slowloris : `header_read_timeout` sur les serveurs TLS.**
  Le `TimeoutLayer` (v0.30.2) ne borne que le handler APRÈS lecture des
  headers ; un client qui distille ses headers octet par octet (slowloris)
  tenait un socket/task avant. Ajout d'un `header_read_timeout` hyper (via
  `TokioTimer` — obligatoire, sinon hyper panique) sur les chemins TLS de
  l'engine (`serve.rs`, const 15 s) et du gateway (`main.rs`, env
  `HEADER_READ_TIMEOUT_MS` défaut 15 s). Défense en profondeur : Caddy borne
  déjà la lecture au bord public ; ce garde couvre l'engine/gateway en
  exposition plus directe. Chemins plain-HTTP (dev) non couverts (hyper-util ne
  l'expose pas via `axum::serve`). Nouvelle dép directe `hyper-util`
  (feature `tokio`, déjà tirée transitivement). Tests
  `slowloris_partial_headers_connection_dropped` (connexion fermée ~timeout,
  vérifié à 403 ms pour un timeout de 400 ms) + `complete_request_served_normally`
  (contrôle : requête complète → 200). `pms-gateway 0.1.3 → 0.1.4`.
- **sec(auth) — quota de rate limit PAR API-key sur les routes write.** Le rate
  limit per-IP ne stoppe pas une clé valide abusée depuis plusieurs IPs
  (botnet). Ajout d'un second `GovernorLayer` (`ApiKeyKeyExtractor` — clé =
  hash `u64` SipHash du header `X-API-Key`, pas la valeur en clair ; sentinelle
  partagée si header absent) sur les routes write API-key-gated
  (`auth_ledger_write_routes`). Un flood d'écriture d'une même clé prend 429,
  indépendamment de l'IP ; les autres clés gardent un bucket frais (isolation).
  - **Ordre (revue sécu)** : le layer per-key s'exécute **APRÈS** `require_api_key`
    (le plus interne), pas avant. Sinon une clé invalide/tournante créerait une
    entrée de store AVANT son 401 → store non borné (vecteur OOM) + contournement
    du quota. Après le gate, le store est borné aux clés valides (+ sentinelle,
    atteinte seulement par l'admin-bypass déjà authentifié).
  - **GC des stores (revue sécu)** : tower_governor ne s'auto-évince JAMAIS
    (README). Ajout d'une tâche `retain_recent()` toutes les 120 s pour les DEUX
    governors (per-IP : une entrée par IP au fil du temps ; per-key : borné mais
    GC par sécurité) — ferme une fuite mémoire pré-existante côté per-IP.
  Plafond **`api_key_rate_rps`/`api_key_burst` optionnels, défaut = la limite
  per-IP** (`Limits::effective_api_key_limits`) : prod/testnet/mainnet héritent
  1000/2000 (protecteur), bench/e2e héritent 100000/200000 (pas de bottleneck
  des benchs 10K TPS — le simulateur mono-clé reste ≤500 rps au bord). Nouvelle
  dép directe `governor` (nommer `NoOpMiddleware` dans le type de retour).
  `crates/pms-server/src/api/routes.rs`. Config governor factorisée dans un
  helper générique `governor_config<K>` partagé par le per-IP et le per-key (le
  footgun `per_nanosecond` vit une seule fois). Tests :
  `extractor_keys_per_api_key_value` (keying + isolation + sentinelle),
  `per_key_quota_throttles_one_key_and_isolates_others` (via le VRAI wiring :
  keyA 3 OK + 3×429 sur burst 3, keyB frais → 200),
  `governor_with_gc_preserves_throttling`, `test_api_key_limits_override_else_fallback_to_ip`.

> Revues : 4 agents `/simplify` + 1 revue de sécurité adversariale. La revue a
> attrapé le placement du layer per-key (avant vs après l'auth) et l'absence de
> GC des stores governor — corrigés ci-dessus. `/simplify` : factorisation
> `governor_config<K>`, cross-réfs dual-layer, warning de couplage per-key/per-IP.

> `Cargo.toml` workspace bumpé `0.30.1 → 0.30.2`, `pms-gateway` `0.1.0 → 0.1.3`.
> Suite au diagnostic DoS du 2026-07-10 : le rate limiter de l'engine
> s'effondrait en un bucket global keyé sur l'IP du gateway (per-client
> inopérant), le gateway public n'avait ni timeout ni plafond de concurrence,
> et les limites testnet de l'engine étaient quasi illimitées. Quatre fixes
> (dont un must-fix issu de la revue de sécurité adversariale), chacun testé au
> vrai boundary HTTP.

### Fixed / Security
- **sec(gateway) — rate limiting per-client rétabli à l'engine.** Le proxy
  gateway ne transmettait que `Authorization` + `X-API-Key` à l'engine, jamais
  `X-Forwarded-For` : le `SmartIpKeyExtractor` de l'engine voyait donc l'IP du
  gateway pour TOUT le trafic proxifié → un unique token bucket global, qu'un
  seul client pouvait épuiser pour tout le monde. Le gateway forwarde désormais
  `X-Forwarded-For` (whitelist stricte `FORWARDED_HEADERS` = `Authorization`,
  `X-API-Key`, `X-Forwarded-For` ; aucun autre header — Cookie, **X-Real-IP** —
  n'est proxifié). `X-Real-IP` est délibérément exclu : `SmartIpKeyExtractor`
  lit XFF en premier et Caddy le pose toujours, donc le forwarder n'élargirait
  que la surface d'un header contrôlable par le client. L'engine key à nouveau
  par client réel ; le trafic simulateur interne (sans XFF) reste keyé sous
  l'IP du gateway, isolé des clients externes. `crates/pms-gateway/src/client.rs`.
  - Test bout-en-bout (`client::tests`, engine mock enregistrant les headers
    reçus au vrai boundary reqwest→hyper) : XFF/API-Key/Authorization forwardés,
    Cookie ET X-Real-IP droppés.
- **sec(deploy) — Caddy écrase X-Forwarded-For (MUST-FIX revue sécu).** Le
  forward XFF ci-dessus n'est sûr que si Caddy **écrase** le XFF avec l'IP
  réelle du peer ; par défaut Caddy **append** à un XFF client falsifiable, et
  `SmartIpKeyExtractor` lisant la valeur la plus à gauche, un client pouvait
  alors (a) faire tourner sa clé de rate limit → **évasion** totale des limites
  gateway ET engine, ou (b) poser l'IP d'une victime → **empoisonnement** (429
  ciblé). La revue de sécurité a montré que le prérequis n'existait qu'en doc :
  les scripts qui GÉNÈRENT le Caddyfile (`scripts/deploy-testnet.sh`,
  `deploy-mainnet.sh`, `deploy.sh`) ne l'écrasaient pas. Ajout de
  `header_up X-Forwarded-For {remote_host}` dans le `reverse_proxy` généré par
  les trois. Test-garde `deploy_scripts_overwrite_xff` (échoue si un script
  génère le reverse_proxy gateway sans l'écrasement).
  - ⚠️ **Séquencement déploiement** : l'image gateway (forward XFF) et le
    Caddyfile (écrasement) doivent être déployés ENSEMBLE via `deploy-*.sh`.
    Tant que le Caddy en cours d'exécution n'a pas le `header_up`, ne pas
    considérer le rate limiting per-client comme actif (état spoofable).
- **sec(gateway) — timeout + plafond de concurrence au bord public.** Le
  gateway (bord public devant l'engine) n'installait que Governor + BodyLimit +
  CORS : ni timeout de requête ni plafond de concurrence, alors que les features
  tower étaient déjà compilées. Une requête lente (slow-body, upstream lent)
  pouvait tenir un slot indéfiniment, et le nombre de requêtes in-flight était
  non borné. Ajout de `TimeoutLayer` (`REQUEST_TIMEOUT_MS`, défaut 30 s → 408)
  et `ConcurrencyLimitLayer` (`MAX_CONCURRENT`, défaut 512 = 2× l'engine), en
  miroir exact de la pile de l'engine. Les routes SSE (`/blocks/stream`,
  `/wallet/.../activity/stream`) restent saines vis-à-vis de ces deux couches :
  leur handler retourne dès l'arrivée des headers amont, donc ni le
  `TimeoutLayer` ni le `ConcurrencyLimitLayer` ne bornent/tiennent un slot sur
  le flux vivant (le timeout total reqwest amont de 30 s le borne déjà, indep.
  de ce changement). Construction du router extraite dans `build_app()`
  (testable via `oneshot`). `crates/pms-gateway/src/main.rs`.
  - Tests : `slow_upstream_hits_gateway_timeout_408` (upstream 5 s + timeout
    250 ms → 408 sans attendre les 30 s reqwest), `fast_upstream_passes_through`
    (200 + corps proxifié), `health_route_bypasses_stack` (`/livez` hors pile).
- **sec(config) — rate limits engine resserrés (testnet + mainnet).** Les
  limites per-client de l'engine étaient à `10000/20000` (quasi illimité) en
  testnet ET mainnet. Devenues effectives avec le forward XFF ci-dessus, elles
  sont resserrées à **`1000/2000`** (aligné prod) dans `config.testnet.toml` et
  `config.mainnet.toml`. Le simulateur (keyé sous l'IP du gateway côté engine,
  déjà plafonné à 500 rps au bord) garde 2× de marge ; les clients externes ont
  chacun leur clé per-IP. Défaut code du gateway aussi abaissé `10000/20000 →
  1000/2000` (secure-by-default ; testnet surcharge à 500/1000 via env).
  Nouvelles env gateway `REQUEST_TIMEOUT_MS`/`MAX_CONCURRENT` explicitées dans
  `docker-compose.testnet.yml`. Test-garde `deployed_configs_keep_tightened_
  rate_limits` : **glob** `etc/config/*.toml` moins une skip-list des configs
  non-déployées (dev/local/bench/…), échoue si un `rate_limit_rps > 2000`
  réapparaît — secure-by-default, couvre aussi tout futur `config.<net>.toml`.
- `API_VERSION` inchangé (**38**) : ces fixes sont du durcissement infra (edge
  gateway + config), ils ne modifient aucun contrat/format d'endpoint engine.

### Résiduel / à traiter
- **Pas de quota par API-key** : tout le rate limiting reste keyé sur l'IP. Une
  clé valide (ou, testnet avec key store vide → fail-open, mais store provisionné
  actuellement) n'a pas de limite par identité. Amélioration future.
- **Anti-slowloris** : `TimeoutLayer` borne le handler après lecture des headers ;
  un `http1_header_read_timeout` au niveau serveur (Caddy le fait déjà au bord)
  reste à câbler côté gateway/engine pour les déploiements sans Caddy.

## [0.30.1] - Unreleased — Durcissement sécurité API (audit « autres hijacks »)

> `Cargo.toml` bumpé `0.30.0 → 0.30.1`. `API_VERSION` **36 → 37** (nouveaux
> comportements d'endpoint). `DAG_VERSION` inchangé (format des blocs stable).
> Audit multi-agent de la surface API, en suivant la classe du hijack
> `/v1/register` (endpoint touchant l'état/les fonds, sous-authentifié). Chaque
> finding réel a été vérifié en lecture de code puis corrigé + testé.

### Fixed
- **fix(simulator)**: backoff d'état + throttle global de logs contre le spam
  de refuel (simulator `0.2.0 → 0.2.1`). Incident testnet 2026-07-09 : wallet
  coordinator à sec → chaque agent retentait son refuel À CHAQUE tick
  (~24 000 WARN « Refuel failed » 422/heure), réduisant la fenêtre de rétention
  des logs Docker à ~4 h et chargeant le gateway pour rien. Application de la
  règle « state-divergence vs transient » : nouveau module `backoff.rs`
  (`StateBackoff` : suspension exponentielle 30s → 15min jitter ±20 % par agent,
  reset sur succès ou solde revenu par canal externe ; `log_throttle` : 1 warn/min
  max flotte entière par clé, avec compte d'occurrences étouffées),
  `SimError::is_state_error()` (statut 404 = signal canonique ; code ApiError
  3xxx si wire format `{"code":NNNN}` présent — forward-compat avec la
  migration ApiError planifiée ; sinon wording legacy en 4xx : insufficient
  balance / not found / already spent-burned ; réseau/5xx/429 = transitoire,
  retry inchangé — consolide aussi le classifieur state-divergence inline du
  burn handler v0.7.22, une seule source de vérité), intégré au refuel de
  `RandomAgent` (skip du tick complet pendant le backoff — pas de 422
  secondaires du send loop) et aux deux warns du `CoordinatorAgent`.
  Volume de logs : ~24 000/h → ≤60/h ; charge API refuel :
  1 req/tick → ~4 req/h/agent au cap. Tests : unitaires déterministes (horloge
  explicite, volume flotte 360k occurrences → 57 lignes) + intégration e2e au
  boundary HTTP (mock gateway rejouant le 422 de prod verbatim : 20 ticks à sec
  = 1 requête, récupération après refinancement).

### Fixed / Security
- **sec(nft) — CRITIQUE : vol de NFT par re-mint + farming de burn-refund.**
  `POST /v1/nft/mint` (API-key) permettait à n'importe quel détenteur de clé de
  (a) **re-minter le `token_id` d'un tiers** avec `owner=lui` et **voler le
  NFT** — le payload chiffré contournait le garde create-only du consensus
  (`validate_nft_action` ne tourne que pour les payloads `Plain(Nft)`) et
  `apply_mint`/`set_owner` écrasait l'owner ; et (b) minter de faux NFT (ex.
  « cube » aux attributs choisis) pour **farmer un contrat `AccumulateRefund`
  non gaté**. Corrigé :
  - **create-only** dual-layer : `mint_nft` rejette (409) si le token existe
    déjà (pré-check avant persist), et `NftStorage::apply_mint` refuse d'écraser
    un token existant (garde stockage).
  - **autorité d'émission** : sur le chemin API-key, le mint exige une signature
    (`creator_pubkey_hex` + `creator_signature_b64` sur `nft_mint_signing_message`)
    d'un **émetteur autorisé** (coordinateur, admin-signer, ou owner du ledger
    courant). Le chemin admin (`/admin/nft/mint`) reste de confiance. `nft.rs`,
    `pms-storage/nft_store.rs`, `pms-core/validations/signature.rs` (réutilisé).
- **sec(node-routes) — SSRF + empoisonnement du mesh.** `/v1/register`,
  `/v1/heartbeat`, `/v1/peers/connect` étaient **anonymes** (mêmes que
  `/v1/register` : groupe de routes mergé sans `route_layer`). `peers/connect`
  laissait un attaquant forcer une connexion sortante vers un `host:port`
  arbitraire (SSRF), et `register`/`heartbeat` d'empoisonner l'`api_url` annoncé
  par `/v1/nodes`. Passés derrière `require_local_or_admin` (les READ
  `/v1/nodes`,`/v1/peers` restent publics). Le coordinateur s'auto-enregistre
  in-process, donc inchangé. `routes.rs`.
- **sec(internal) — divulgation UTXO/config.** `/internal/*` était mergé dans le
  routeur **public** sans auth (énumération UTXO de n'importe quelle adresse via
  `/internal/utxos/{addr}`, fuite de config via `/internal/config`). Retiré du
  routeur public ; toujours servi sur le port dédié `internal_api_addr` (gateway).
  `routes.rs`.
- **sec(api-key) — fail-closed en prod.** `require_api_key` laissait tout passer
  quand le store de clés est vide (footgun : un mainnet sans `api_keys.json`
  ouvrait toutes les routes API-key). Désormais fail-**closed** en `Mainnet`
  (permissif en Dev/Testnet). `middleware.rs`.
- **feat(node-registry) — auth crypto de `/v1/register` + `/v1/heartbeat`
  (multi-nœuds).** Ces endpoints authentifient désormais DANS le handler : SOIT
  le token admin (opérateur), SOIT une **preuve de possession de `node_pk`** — une
  signature détachée de `node_pk` sur `node_register_signing_message(network_id,
  node_pk, api_url, wallet_address, ts_ms)`. Un vrai pair peut donc s'auto-inscrire
  **sans** le token opérateur, tout en empêchant un tiers de réécrire l'entrée
  d'un autre nœud (il faudrait sa clé privée). Anti-rejeu : fenêtre de **fraîcheur
  ±5 min** + **monotonie** (`ts_ms` strictement croissant, `last_auth_ts` stocké
  par nœud) — une signature capturée n'est ni rejouable à l'identique ni
  utilisable pour un rollback. Anti-DoS : cap `MAX_REGISTERED_NODES = 10 000` sur
  les nouvelles clés (mises à jour d'un nœud existant toujours permises) + bornes
  de taille (`node_pk ≤ 200`, `api_url ≤ 512` et http(s), `wallet_address ≤ 128`)
  pour que la RAM du registre reste ~10 Mo (sans ça, un body ~1 Mio × 10 000
  entrées ≈ plusieurs Go — revue sécurité). `peers/connect` reste
  **opérateur-only** (primitive SSRF). `api_fn/nodes.rs`, `node_registry.rs`,
  `routes.rs`. `API_VERSION` 37 → 38.
  - **Résiduel documenté (avant d'activer le routage client distribué)** : la
    liste publique `/v1/nodes` (discovery) peut être « polluée » par des
    `api_url` d'attaquant auto-signés (jusqu'au cap). Sans impact de fonds
    (signatures coordinateur infalsifiables), latent en mono-coordinateur (les
    clients passent par la gateway). Durcissement recommandé au moment du
    multi-nœuds : n'inclure un nœud dans la discovery qu'après une **vraie
    session P2P** établie avec lui.
- **sec(bridge) — preuve de contrôle de `from_address` (durcissement pré-exposition
  hors-admin).** Un `BridgeLock` DÉTRUIT les UTXOs de `from_address` **sans
  `unlocks`** (le bloc n'est signé que par le coordinateur), donc l'engine ne peut
  pas vérifier lui-même la propriété des fonds. Risque LATENT (bridge admin-only
  aujourd'hui) : `BridgeAuth::can_transfer` autorisait un **owner de ledger** à
  transférer depuis un `from_address` **arbitraire** → un owner aurait pu **drainer
  n'importe quel utilisateur de son ledger** si la fonction était câblée à une
  route. Corrections :
  - `BridgeEngine::execute_transfer(req, authorized)` : nouveau paramètre
    **obligatoire** ; l'engine **fail-closed** (`bail!`) si `authorized == false` —
    il ne verrouille JAMAIS les fonds de `from_address` sans autorisation explicite
    de l'appelant. Le handler admin passe `true` (token admin déjà vérifié).
  - `BridgeAuth::can_transfer` **neutralisé** : n'autorise plus QUE l'admin (la
    propriété du ledger n'est PAS une preuve de contrôle des fonds).
  - **Mécanisme de preuve prêt** pour une future route bridge non-custodiale :
    `bridge_transfer_signing_message` + `from_address_control_proven` (la clé doit
    dériver vers `from_address` ET signer le message canonique liant
    réseau/ledgers/from/to/montant/asset/ts + fraîcheur ±5 min). `pms-bridge`
    (`engine.rs`, `auth.rs`), `pms-server` (`api_fn/bridge.rs`). API inchangée
    (`admin/bridge/transfer` toujours admin-only) → `API_VERSION` inchangé (38).

### Added (tests sécurité)
- `dag_sandbox::test_nft_mint_authorization_and_create_only` : re-mint → 409,
  owner inchangé ; mint API-key sans signature → 403 ; signature coordinateur →
  OK ; signature non-autorité → 403.
- `admin_auth_enforcement::{peers_connect_requires_admin_from_non_loopback,
  node_read_routes_stay_public, internal_routes_absent_from_public_router}`
  (via `ConnectInfo` non-loopback synthétique).
- `middleware::tests::empty_api_key_store_fails_closed_only_in_prod`.
- `dag_sandbox::test_node_register_crypto_auth` : signature valide → 200 ;
  anonyme / mauvaise signature / ts périmé / rejeu → 401 ; chemin admin → 200.
- `node_registry::tests::{authenticated_register_is_monotonic_anti_replay,
  authenticated_register_caps_new_nodes_but_allows_updates}`.
- `api_fn::bridge::tests::bridge_from_address_control_proof` (preuve valide→true ;
  clé non-propriétaire / montant modifié / ts périmé → false) ;
  `bridge_e2e_test::execute_transfer_rejects_unauthorized` (engine fail-closed) ;
  `bridge_test` : `can_transfer` owner→false, admin→true.
- `version_endpoint` / le pin littéral d'`API_VERSION` alignés sur 38.

### Fixed (tests pré-existants rouges — sans rapport avec la sécurité)
- **test(nft_e2e, submit_block_auth)** — 8 tests rouges réparés. Cause racine
  commune : ils appariaient `ConcurrentDag::forge_block` (qui **insère** le bloc
  dans le DAG RAM) avec `adapter.persist_block` — ce dernier renvoyait alors
  `AlreadyExists` et **court-circuitait** la validation + l'application du payload
  (owner NFT jamais posé ; gate d'autorité de mint jamais atteint). Fix : parents
  pris via `adapter.top_tips(1)` (non-mutant) ; `persist_block` est le seul writer
  qui insère + valide + applique. `nft_e2e` (7/7), `submit_block_auth::non_authorized_mint` (1).
- **test(activity_e2e)** — `activity_bridge_mint_appears` réparé : forgeait un
  `BridgeMint` sans wirer de `BridgeLockResolver` (rejet « no resolver wired »
  depuis la réconciliation cross-ledger). Ajout d'un resolver de test
  (`FixedBridgeResolver`) renvoyant un `BridgeLockInfo` matchant les outputs.

### Notes
- Les gardes `/v1/register` etc. reposent sur `require_local_or_admin`, qui
  **autorise le loopback sans token** (modèle de confiance : l'engine doit
  siéger derrière un proxy de confiance, jamais bindé en clair). Voir
  [[documentation/trust-model]].
- **Auth crypto `/v1/register`** : le résiduel « non authentifié au sens crypto »
  noté précédemment est désormais **fermé** (cf. `feat(node-registry)` ci-dessus).
  Surfaces déjà saines vérifiées par l'audit : custody (signature liée à l'owner
  d'UTXO), bridge (anti-replay), compliance (admin+coord), royalty (signature
  bénéficiaire + version), market settle (comptes exacts), token mint authority
  (`signer == mint_authority`).

---

## [0.30.0] - Unreleased — Démo transfert distant single-writer (fix forge 1-parent) + part producteur coordinateur

> `Cargo.toml` (workspace) bumpé `0.29.0 → 0.30.0`. `DAG_VERSION` inchangé (le
> format des blocs ne change pas). `API_VERSION` **35 → 36** : le *comportement*
> de routage des fonds de `POST /admin/distribute_fees` (et de la tâche de
> distribution périodique) change — le coordinateur encaisse désormais sa part
> producteur au lieu de la voir retomber sur la treasury. Format requête/réponse
> inchangé. Le fix forge 1-parent, lui, ne touche que la sélection de parents du
> forge CLI (pas le consensus de production).

### Fixed
- **fix(forge)** — en mode Single-Writer, le nœud rejette tout bloc à ≠1 parent
  (`net_adapter::persist` single_writer_gate). Or `ConcurrentDag::forge_block`
  sélectionnait toujours 2 parents (`select_parents(2,2)`) : tout bloc forgé par
  le **forge headless / CLI** (`tools-cli`, qui reconstruit son DAG depuis le
  store secondaire où le genesis peut subsister comme tip fantôme) était donc
  **systématiquement rejeté**. Passé à `select_parents(1,1)` (tip de plus fort
  poids) → bloc à parent unique, accepté. Débloque le transfert wallet-à-wallet
  via le CLI. **Portée** : `ConcurrentDag::forge_block` (tools-cli + tests
  d'intégration) uniquement ; le coordinateur de production forge via
  `forge_and_sign_block`/`forge_persist_plain` (chemin distinct, inchangé).
- **fix(fees/distribution)** — **résolution autoritaire des adresses de paiement**
  dans `perform_fee_distribution`. La part nœud était résolue via le `node_registry`
  (table de peer-discovery **non authentifiée**, écrasable par `POST /v1/register`,
  et à **TTL 24 h sans heartbeat**). Deux identités que le moteur peut dériver
  lui-même sont désormais résolues **avant** tout lookup registry :
  - **Coordinateur** (`node_pk == node_wallet.pk`) → son propre wallet. Il n'est
    **jamais enregistré** (pas de self-heartbeat), donc sa part retombait sur le
    fallback treasury → **100 % des frais `main` (et des ledgers custom sans owner)
    partaient à la treasury** au lieu du split 35/65.
  - **Owner d'un ledger custom** → adresse **dérivée de la définition durable du
    ledger** (`owner_pubkey` + `owner_x25519_pubkey`), pas du registry. Sinon un
    attaquant pouvait `POST /v1/register {node_pk: owner_pk, wallet_address: sien}`
    et **capter la part de l'owner**, ou celle-ci divergeait vers la treasury à
    l'expiration TTL (24 h).

  Seules les clés réellement inconnues (futurs nœuds pairs distants) passent encore
  par le registry. **Effet production** : la treasury passe de 100 % à 35 % des
  frais tx ; le coordinateur / l'owner encaissent leurs 65 %. `derive_address_from_keys`
  passe `pub(crate)`. `fee_distribution/distribute.rs`, `api/serve.rs`.
- **fix(ledgers/validation)** — `POST /admin/ledgers/create` et
  `.../transfer-ownership` **rejettent** (400) un owner à moitié configuré
  (`owner_pubkey` sans `owner_x25519_pubkey`, ou l'inverse). Sans les deux clés,
  l'adresse de paiement autoritaire de l'owner n'est pas dérivable et sa part
  retomberait sur le registry hijackable — la validation garantit l'invariant
  « owner configuré ⇒ paiement autoritaire ». `api_fn/ledger.rs`.
- **fix(test/sandbox)** — réparation des 3 tests sandbox rouges pré-existants
  (indépendants du travail royalty 0.29.0), réalignés sur le modèle de frais actuel
  (frais brûlés à la source → pool → distribution périodique) :
  - `test_coordinator_receives_eden_fees` : attend la distribution périodique (au
    lieu de l'ancien Reward-block immédiat) et vérifie que le coordinateur reçoit
    ses **65 %** sur eden (golden `1.95000065` PMS pour `3.0000010` de frais).
  - `test_coord_shard_routing_distributes_fees` : re-ciblé sur le seul consommateur
    vivant du sharding coordinateur — la **fee de mint** (`admin_mint_token` route
    vers `fee_recipient_address()`), les frais tx étant désormais brûlés à la source
    (v0.24.0). 80 mints × 1 PMS → **exactement 10 PMS sur chacun des 8 shards**, 0
    sur le master. Nouvel outil : `boot_sandbox` injecte `[fees].mint_fee_base` via
    `PMS_TEST_MINT_FEE_BASE` (gaté par env, off par défaut).
  - `test_token_lifecycle_and_token_burn_warning` : `OnTokenBurn` est implémenté
    (voie B / `MintNative`) et l'ancien warning « not yet implemented » retiré ; le
    test vérifie désormais le mint natif via `/admin/contracts/simulate` (100 USDX →
    **150 PMS** à R=3/2), en miroir du unit test `test_simulate_token_burn_mint_native`.
- **test(sécurité)** — deux nouvelles gardes de régression sur le hijack via
  `/v1/register` (non authentifié) :
  - `test_coordinator_fee_share_not_hijackable_via_register` : un attaquant
    enregistre la clé du coordinateur → le coordinateur garde ses 65 %, attaquant = 0.
  - `test_custom_ledger_owner_fee_share_not_hijackable_via_register` : idem pour
    l'owner d'un ledger custom (part résolue depuis la def du ledger) → owner garde
    ses 65 %, attaquant = 0.
- **fix(test)** — `version_endpoint.rs` assertait `api_version == 31` (rot silencieux
  accumulé sur plusieurs bumps 31→…→35) → aligné sur **36**.

### Added
- **feat(tools-cli)** — exemple `remote_tx` : transfert wallet-à-wallet
  **distant non-custodial** (`/v1/tx/prepare` → signature locale via `pms-wallet`
  → `/wallet/tx/send`). Le serveur sélectionne les UTXOs et renvoie une tx non
  signée + `tx_hash` ; le client signe localement (la clé privée de l'émetteur
  ne quitte jamais le process) ; le coordinateur emballe la tx dans un bloc
  qu'il signe. Auth par en-tête `X-API-Key`. Réplique le chemin prouvé par
  `wallet_send_tx_e2e.rs`.

### Changed
- **chore(testnet)** — `etc/config/config.docker-test.toml` aligné sur la démo
  single-writer : coordinateur = clé publique du wallet de démo (+
  `coordinator_x25519_public_key` correspondante), `signer_pubkeys` autorisés au
  mint (Testnet l'exige), adresse treasury de démo. **`daily_inflation_enabled =
  false`** : le service d'inflation injectait des tips concurrents → le CLI
  forgeait des blocs à 2 parents (rejetés en single-writer).
- **chore(docker)** — `docker-compose.test.yml` monte `etc/pms/api-keys.json`
  (rw) dans le conteneur engine (auth API-key du flux `remote_tx`).
- **chore(monitoring)** — `etc/prometheus/prometheus.yml` réduit aux jobs
  `pms-engine` + `pms-gateway` (scrape `/metrics` simple) : retrait des jobs
  alerting/alertmanager/cadvisor/simulator et de l'auth Bearer, absents du
  compose de test local.
- **chore(gitignore)** — `etc/pms/api-keys.json` ignoré (fichier runtime rw,
  non versionné — comme les autres secrets de `etc/pms/`).

## [0.29.0] - Unreleased — Marketplace : changement de royalty CO-SIGNÉ par le bénéficiaire (protocole 2.7)

### Changed / Security
- **feat(marketplace)** — le changement de royalty est désormais **autorisé par la
  SIGNATURE du bénéficiaire ACTUEL**, PAS par le coordinateur/admin. `RoyaltyUpdate`
  porte `auth_pubkey_hex` + `auth_signature_b64` (signature détachée du bénéficiaire
  courant sur `royalty_update_signing_message` = SHA-256 de `{domain, network_id,
  asset_id, royalty_bps, royalty_beneficiary}`). **Le consensus REJETTE** tout
  `RoyaltyUpdate` dont la signature n'est pas celle du bénéficiaire courant (ou du
  `creator` à défaut) — **même forgé par le coordinateur**.
- **sec(marketplace/anti-replay)** — un compteur monotone `royalty_version`
  (`TokenMetadata`/`SftClass`, incrémenté à chaque changement) est **commité dans le
  message signé** : chaque autorisation est **à usage unique**, liée à l'état exact
  qu'elle remplace. Sans ça (revue sécurité, CRITIQUE), une signature capturée
  sur-DAG — les blocs `RoyaltyUpdate` sont publics — pouvait être **rejouée** dès que
  l'ancien signataire redevenait bénéficiaire courant (hijack permanent du flux de
  royalties). Le `network_id` + l'`asset_id` sont aussi commités (anti cross-chain /
  cross-asset).
- **note(sécurité)** — pour un **token admin-créé SANS bénéficiaire explicite**,
  `creator = coordinateur` → le coordinateur EST l'autorisateur et peut donc changer
  la royalty. Pour exclure le coordinateur, poser un `royalty_beneficiary` externe à
  la création (cas nominal des classes SFT et des ventes creator-studio).
- **feat(api)** — `/admin/royalty` **retiré**, remplacé par `POST /v1/royalty/prepare`
  (renvoie le message canonique à signer) + `POST /v1/royalty/update` (**API-key,
  PAS admin**). `update` accepte soit la clé privée custodiée du bénéficiaire (le
  serveur vérifie qu'elle est le bénéficiaire courant puis signe), soit une
  signature pré-calculée (`auth_pubkey_hex` + `auth_signature_b64` — le coordinateur
  ne voit jamais la clé). **Motivation** : les instances squelette custodiales
  vendues à des tiers n'ont pas le token admin ; elles changent la royalty avec la
  clé du bénéficiaire qu'elles détiennent.
- **feat(consensus)** — `verify_detached_signature` (réutilise le vérificateur ECDSA
  des transactions) ; `RoyaltyUpdate` passe du groupe coordinator-only au groupe
  owner-signé (authority.rs), l'autorité étant la co-signature vérifiée au persist.

### Fixed / Security (revue de code avant merge)
- **fix(consensus/settlement) [B1/B3]** — `bootstrap_utxos` (reconstruction au
  démarrage) et `apply_block_mem` (garde double-spend RAM) ignoraient
  `MarketSettle` : au restart, l'item déjà vendu ressuscitait comme non-dépensé
  (double-spend) et les outputs item/royalty/net disparaissaient ; en RAM, les
  inputs d'un settlement n'étaient jamais marqués dépensés. Ajout des arms
  `MarketSettle` (miroir de `TxUtxo`) dans les deux couches.
- **fix(marketplace/royalty) [B2]** — `royalty_bps > 0` sans bénéficiaire explicite
  défaultait sur `creator` = **pubkey hex, pas une adresse payable** → output
  royalty non-dépensable. `validate_royalty_fields` REJETTE désormais `bps > 0`
  sans bénéficiaire (registre + prepare/update).
- **fix(consensus/settlement) [A2/A3]** — `validate_settlement` : rejet explicite si
  le bénéficiaire de royalty est l'acheteur (message clair au lieu de « must
  net-receive ») ; arithmétique `checked_add`/`checked_sub` sur les nets par
  (adresse, asset) — un validateur de consensus ne doit JAMAIS paniquer sur un
  montant attaquant (overflow `Decimal`).
- **fix(consensus/registry) [A1]** — les écritures de registre des arms `1.*`
  (royalty, compliance freeze/seize, enregistrement SFT, rotation de clé, NFT,
  gouvernance) étaient appliquées **avant** la vérification d'existence des parents
  et la persistance du bloc. Un bloc rejeté ensuite laissait une mutation d'état
  SANS bloc DAG correspondant (viole « toute mutation = un bloc »). Hissé un gate
  `1.pre` (idempotence + parents uniques/min/single-writer + existence des parents)
  AVANT tout arm mutateur. Comportement inchangé pour les blocs valides (35/38
  tests sandbox verts ; les 3 rouges pré-existent sur la baseline, hors scope).
- **fix(consensus/royalty) [A4]** — la résolution de métadonnées lisait `token`
  d'abord puis `sft_class`, mais l'écriture de `RoyaltyUpdate` écrivait dans l'ordre
  inverse. Aligné l'écriture sur l'ordre de lecture (token d'abord) pour que
  l'entrée autorisée soit exactement l'entrée écrite.
- **fix(api) [D1]** — `POST /v1/market/settle` et `POST /v1/royalty/{prepare,update}`
  renvoient désormais des erreurs `ApiError` à **code numérique stable**
  (`{"code":NNNN,"message":...}`) au lieu de `{"error":"..."}` ad hoc. Nouveau code
  `1050` (`Forbidden`, 403 — clé fournie ≠ bénéficiaire courant) ; un rejet
  consensus mappe sur `3070` (`Conflict`, 409).

### Infrastructure
- **chore(version)** — `Cargo` 0.28.0 → **0.29.0** ; `DAG_VERSION` 3.13.0 →
  **3.14.0** (le payload `RoyaltyUpdate` gagne les champs d'autorisation ; additif
  car 3.13.0 Unreleased) ; `API_VERSION` 33 → 34 → **35** (revue D1 : formats
  d'erreur ApiError à code stable + code 1050). Toujours dans le cycle non-publié
  0.29.0 (l'API 34 n'a jamais été released).

---

## [0.28.0] - Unreleased — Marketplace : royalty de revente MUTABLE post-mint (protocole 2.7)

### Added
- **feat(marketplace)** — nouveau payload `PlainPayload::RoyaltyUpdate { asset_id,
  royalty_bps?, royalty_beneficiary? }` : **redirige/modifie la royalty de revente
  d'un asset DÉJÀ créé** (token OU classe SFT). Coordinator-only, bloc DAG.
  Comme la royalty est résolue au settlement depuis le registre (pas figée dans
  l'item au mint), l'update s'applique à **toutes les ventes futures** — aucune
  vente passée affectée.
- **feat(api)** — endpoint `POST /admin/royalty` : deltas sur la politique courante
  (`royalty_beneficiary` = nouveau bénéficiaire ; `royalty_bps` = nouveau taux ;
  `clear_beneficiary`/`clear_royalty` pour effacer). Fetch la politique courante,
  applique le delta, forge un bloc `RoyaltyUpdate` signé Coordinator.
- **feat(storage)** — `TokenRegistryStorage::put_token` (écrase les métadonnées d'un
  token existant, validées, sans contrôle d'unicité) — pour les mutations de politique.

### Fixed
- **fix(activity)** — `RoyaltyUpdate` câblé dans les 8 surfaces d'activité/historique
  (comme `TokenCreate`) : le NOUVEAU bénéficiaire voit `royalty_updated` dans son feed.

### Infrastructure
- **chore(version)** — `Cargo` 0.27.0 → **0.28.0** ; `DAG_VERSION` 3.12.0 →
  **3.13.0** (nouveau payload, additif, migration auto ; upgrade P2P coordonné) ;
  `API_VERSION` 32 → **33**. `CURRENT_VER` inchangé (réutilise le CF `token_registry`).

---

## [0.27.0] - Unreleased — Marketplace : règlement atomique + royalty de revente enforced consensus (protocole 2.7)

### Added
- **feat(marketplace)** — nouveau payload `PlainPayload::MarketSettle` : règlement
  **atomique** d'une vente/revente (item ↔ paiement en UN bloc) avec **royalty de
  revente prélevée et versée au consensus**. Fonctionne pour **tout token, toute
  classe SFT, tout ledger**, la royalty étant reversée dans **l'asset de paiement**
  (pas forcément PMS natif). Résout Q2 (royalty) ET Q3 (atomicité).
- **feat(registry)** — politique royalty **par-asset** dans le registre :
  `royalty_bps` + `royalty_beneficiary` sur `TokenMetadata` ET `SftClass`
  (bénéficiaire par défaut = `creator`), validés à l'enregistrement (`≤ 10000` bps).
  Exposés sur `POST /admin/tokens/create` et `POST /admin/sft/classes`.
- **feat(api)** — endpoint `POST /v1/market/settle` (custodial one-shot) : co-signe
  le leg vendeur (item) + acheteur (paiement), calcule la royalty du registre,
  forge un bloc `MarketSettle` signé Coordinator. Réponse : `royalty`,
  `royalty_beneficiary`, `net_to_seller`, `fee`, `block_id`.
- **feat(consensus)** — `do_persist_block_internal` **rejette** tout settlement dont
  les outputs ne respectent pas la forme royalty (`validations::market`) : réutilise
  la validation UTXO complète (`validate_plain_txutxo` : signatures, ownership,
  conservation par-asset, compliance) PUIS impose le split exact.

### Security
- **sec(marketplace/F1)** — **accounting EXACT** (pas des planchers) dans
  `validate_settlement` : le vendeur et le bénéficiaire reçoivent *exactement* leurs
  parts déclarées, dans le *seul* asset de paiement ; tout crédit inattendu
  (prix sous-déclaré, paiement en asset-side, tiers, sur-paiement) est rejeté.
  Ferme le contournement « déclarer un prix minuscule et router la vraie valeur au
  vendeur → royalty ~0 ».
- **sec(marketplace/F3)** — `compute_royalty` en arithmétique **checked** (overflow
  → `None` → rejet, plus de panic validateur) + borne `MAX_SETTLEMENT_AMOUNT` sur
  `price`/`quantity`.
- **sec(marketplace/F5)** — résolution royalty **fail-CLOSED** au persist
  (`resolve_asset_metadata_strict`) : une erreur de lecture registre **rejette** le
  settlement au lieu de retomber sur royalty 0 (évite bypass + fork consensus
  non-déterministe).

### Fixed
- **fix(activity)** — `MarketSettle` câblé dans les 10 surfaces d'activité/audit qui
  filtraient par variant (classify storage ×3, activity classify ×2, wallet history
  ×3, `extract_tx_fee`, `transaction_lookup`) : la vente apparaît désormais dans le
  feed d'activité (`market_buy`/`market_sell`/`royalty_received`), le SSE, les
  webhooks et l'historique ; le gas fee est correctement accumulé sur le chemin
  `submit_block`. Sans ça, une vente réelle était **invisible** de toutes les vues
  wallet (RAM + RocksDB).

### Infrastructure
- **chore(version)** — `Cargo` 0.26.2 → **0.27.0** ; `DAG_VERSION` 3.11.0 →
  **3.12.0** (nouveau payload, additif, migration auto, pas de wipe ; upgrade P2P
  coordonné requis avant d'émettre des ventes) ; `API_VERSION` 31 → **32**.
  `CURRENT_VER` (schéma RocksDB) inchangé — champs royalty optionnels rétro-compat.

### Notes / décision ouverte
- **F4 (royalty « inévitable »)** : aujourd'hui la royalty est enforced **sur les
  settlements** ; un transfert `TxUtxo` nu du même actif ne prélève rien (deux
  parties peuvent contourner en OTC). Rendre la royalty *totalement* inévitable
  exigerait de **restreindre les transferts des actifs royalty-bearing au seul
  `MarketSettle`** (coût : un lookup registre par transfert d'asset custom sur le
  hot-path + actifs non-librement-transférables). Non activé par défaut — décision
  produit à trancher.

---

## [0.26.2] - Unreleased — Cleanup : marqueur bridge_consumed de l'engine = index de statut (audit rang 3 / B3)

### Removed / Changed
- **refactor(bridge/engine)** — suppression du **pré-check anti-replay mort** dans
  `BridgeEngine::execute_transfer` (`is_bridge_lock_consumed` sur le store `main`) :
  il était redondant (l'anti-replay autoritaire + la réconciliation sont au niveau
  persist du `BridgeMint` depuis v0.25.0/0.26.0) ET inopérant (un `lock_block_id`
  frais est forgé à chaque transfert, donc jamais "déjà consommé"). Un mint
  rejoué/mal formé est désormais rejeté par `persist_block`.
- **docs(bridge/store)** — le marqueur `bridge_consumed` du `BridgeStore` (store
  `main`) est re-documenté comme **index de statut lock→mint** (pour
  `transfer_status`), PAS le mécanisme anti-replay (qui vit sur la CF
  `bridge_consumed` du store DESTINATION + claim RAM au persist). Lève la confusion
  signalée par la revue sécurité (MEDIUM). Comportement inchangé.
- **chore(version)** — `Cargo` 0.26.1 → **0.26.2** (cleanup/docs ; `DAG_VERSION`/
  `API_VERSION` inchangés). Suite pms-bridge (7+14) verte.

---

## [0.26.1] - Unreleased — Simplify post-revue (réconciliation bridge)

### Changed
- **refactor(ledger/bridge)** — `/simplify` après revue sécurité (sémantique
  inchangée) : `LedgerManager` tient désormais **un seul** `bridge_resolver`
  (construit une fois sur `bridge_sources` partagé) au lieu d'en réallouer un par
  `add_ledger` ; extraction du helper `register_bridge_source(id, instance)`
  (dédup de l'enregistrement `(dag, store)` entre bootstrap et add_ledger). Suite
  pms-bridge (7+14) verte.
- **chore(version)** — `Cargo` 0.26.0 → **0.26.1** (refactor uniquement ;
  `DAG_VERSION`/`API_VERSION` inchangés).

---

## [0.26.0] - Unreleased — Bridge : réconciliation cross-ledger des BridgeMint (audit rang 3 / B3)

### Security / Economics
- **fix(bridge/reconciliation)** — un `BridgeMint` est désormais **réconcilié avec
  son `BridgeLock` source** à la persistance (`do_persist_block_internal`). Avant :
  seul l'anti-replay existait ; un mint coordinateur-signé pouvait sur-émettre
  (montant > verrouillé = inflation), payer un autre destinataire (vol), ou
  référencer un lock inexistant. Désormais (fail-closed) le mint est rejeté sauf
  si : montant total des outputs **== montant verrouillé**, asset == asset du lock,
  **tous** les outputs vont au `dest_address` du lock, le lock existe, ET le lock
  est destiné à CE ledger (`dest_ledger_id`).
  - L'adapter destination (store prefix-scoped) ne peut pas lire le ledger source,
    donc il délègue à un **`BridgeLockResolver`** injecté (le `LedgerManager`,
    qui voit tous les ledgers). Lecture **RAM DAG d'abord** (le lock y est dès le
    retour de `persist_block`, avant son écriture durable async) puis fallback
    store (post-restart). Pas de cycle `Arc` (le resolver ne tient que dag+store,
    jamais l'adapter).
  - Ferme aussi le **double-mint cross-ledger** (finding #6 de la revue) : le
    marqueur anti-replay `bridge_consumed` étant par-ledger-destination, sans la
    vérification `dest_ledger_id` un même lock aurait pu être minté une fois PAR
    ledger. Le `ledger_id` de l'adapter est câblé avec le resolver.
  - **Fail-closed** : un `BridgeMint` sur un adapter sans resolver câblé est rejeté
    (jamais de mint non-réconcilié silencieux). Tous les chemins de prod utilisent
    un adapter câblé par `LedgerManager` (bootstrap + add_ledger).
  Revue sécurité dédiée : aucun bypass d'inflation/vol (multi-output split-theft +
  inflation testés), fail-closed correct, pas de TOCTOU, pas de cycle Arc.

### Added
- **pms-interface** : trait `BridgeLockResolver` + struct `BridgeLockInfo` ;
  `NetDagAdapter::set_bridge_resolver(resolver, ledger_id)`.
- **pms-ledger** : `LedgerStoreResolver` (résout un `BridgeLock` via map partagée
  `ledger_id → (dag, store)`), câblé sur chaque adapter au bootstrap + add_ledger.
- **test(bridge)** — `bridge_mint_reconciliation_rejects_mismatches` (wrong amount /
  wrong recipient / unknown lock / wrong dest ledger rejetés ; mint correct accepté ;
  replay-après-consommation rejeté) + `bridge_mint_multi_output_split_and_inflation_rejected`
  (split-theft + inflation multi-output + outputs vides). Suites pms-bridge (7+14),
  pms-core, pms-ledger, pms-server vertes.

### Changed
- **chore(version)** — `Cargo` 0.25.1 → **0.26.0** ; `DAG_VERSION` 3.10.0 →
  **3.11.0** (règle consensus additive — upgrade P2P coordonné requis) ;
  `API_VERSION` 30 → **31** (`/submit/block` réconcilie les BridgeMint).

### À suivre (rang 3 — restant)
- **Cleanup** : le marqueur `bridge_consumed` de l'engine (`BridgeStore` sur le
  store `main`) reste redondant avec celui du persist (autoritaire) — à retirer.
- **Faucet** : mint natif non gaté mais testnet-only (décision produit).

---

## [0.25.1] - Unreleased — Simplify post-revue (anti-replay bridge)

### Changed
- **refactor(bridge/anti-replay)** — `/simplify` après revue sécurité (sémantique
  inchangée) : extraction du helper `bridge_replay_rejected(lock_block_id)` (la
  raison de rejet du replay ne peut plus diverger entre les 3 sites) ; fusion du
  early-check durable/RAM en une condition + commentaire clarifiant qu'il s'agit
  d'une **optimisation** (le garde autoritaire est le claim atomique au commit
  point) ; doc-comment de `unconsume_bridge_lock` corrigé (décrivait un chemin de
  rollback inexistant — réservé pour symétrie, sans appelant actuel).
- **chore(version)** — `Cargo` 0.25.0 → **0.25.1** (refactor/docs uniquement, pas
  de changement de comportement → `DAG_VERSION`/`API_VERSION` inchangés).

---

## [0.25.0] - Unreleased — Bridge : anti-replay durable des BridgeMint (audit rang 3 / B3)

### Security / Economics
- **fix(bridge/anti-replay)** — un `BridgeMint` rejouant un `lock_block_id` déjà
  minté est désormais **rejeté à la persistance** (`do_persist_block_internal`).
  Avant : un BridgeMint re-signé/rejoué réutilisant le même lock re-créait des
  fonds **sans contrepartie** (inflation, audit B3). Modèle calqué sur le garde
  anti-double-dépense (rang 1-bis) :
  - **claim RAM atomique** (`ConcurrentDag::try_consume_bridge_lock`, `DashSet`
    test-and-set) au commit point, avant `apply_diff` — deux replays concurrents
    du même lock : un seul gagne, l'autre est rejeté ;
  - **marqueur durable** dans la CF `bridge_consumed` (`lock_block_id →
    mint_block_id`), écrit dans le **même batch atomique** que le bloc mint (les
    deux chemins : single `append_block_atomic_with_utxo` + batch
    `append_blocks_batch`) → survit au restart, indépendant de l'éviction RAM ;
  - **reject anticipé** en validation via `DagStorage::is_bridge_lock_consumed`
    (durable) puis RAM.
  Crash-consistant : bloc + UTXO + marqueur partagent un seul `WriteBatch` (jamais
  de divergence mint/marqueur). Revue sécurité dédiée : aucun contournement, pas
  de TOCTOU, pas de leak de claim (les BridgeMint n'ont pas d'inputs).

### Fixed
- **fix(storage/cf)** — `bridge_consumed` + `bridge_links` ajoutés à la liste
  d'ouverture single-prefix `required` (ils n'étaient que dans `CF_NAMES`
  multi-prefix) : un store ouvert via `RocksStore::new` paniquait sur
  `cf("bridge_*")`. CF auto-créées sur les DB existantes (`create_missing_column_families`).

### Added
- **test(bridge)** — `bridge_mint_replay_is_rejected` (pms-bridge e2e) : transfert
  légit → marqueur durable on-disk vérifié → replay du `lock_block_id` (block id
  distinct) **rejeté** "already consumed" → solde destinataire inchangé (pas
  d'inflation). Remplace le faux "Step 7 anti-replay" (qui ne testait qu'un solde
  insuffisant). Suites pms-bridge (5+14), pms-storage, pms-core vertes.

### Changed
- **chore(version)** — `Cargo` 0.24.2 → **0.25.0** ; `DAG_VERSION` 3.9.0 →
  **3.10.0** (nouvelle règle consensus additive — upgrade P2P coordonné requis) ;
  `API_VERSION` 29 → **30** (`/submit/block` rejette les BridgeMint rejoués). Pas
  de `CURRENT_VER` (CF additives auto-créées, aucune migration).

### À suivre (rang 3 — restant)
- **B3 — réconciliation cross-ledger** (`mint.amount == lock.amount`, asset, lock
  existe) : non faisable au persist du ledger destination (pas d'accès au lock
  source). Aujourd'hui garantie par le producteur (`engine.execute_transfer` mint
  = lock, coordinateur-signé). L'anti-replay est sound indépendamment.
- **Cleanup** : le marqueur `bridge_consumed` de l'engine (`BridgeStore` sur le
  store `main`) est désormais redondant avec celui du persist (store destination,
  autoritaire) — pointer `BridgeStore` sur le store par-ledger ou retirer le check
  engine (revue sécurité, MEDIUM non-bloquant).
- **Faucet** : mint natif non gaté mais testnet-only (décision produit).

---

## [0.24.2] - Unreleased — Émission : interdit le mint natif via contrat de refund (audit rang 3 / B2)

### Security / Economics
- **fix(emission/contract-refund)** — `ContractAction::AccumulateRefund` en **PMS
  natif** (`asset_id = None`) est désormais **rejeté à l'enregistrement** du
  contrat ([lib.rs](crates/pms-types-contract/src/lib.rs), `validate()` appelée
  par `/admin/contracts`). Avant : un contrat `OnNftBurn → AccumulateRefund{None}`
  mintait du PMS natif via le distributeur **sans `EmissionGate`** = primitive de
  mint natif **illimité** (audit B2, CRITIQUE latent). L'émission native ne passe
  que par les voies budgétées (faucet/on-ramp/inflation/token-burn) ; un refund de
  contrat ne peut rembourser qu'en **asset custom** (le jeu Edenite utilise
  `Some("edenite")`, inchangé).

### Added
- **test** — `pms-types-contract` : `AccumulateRefund{None}` rejeté, `Some(asset)`
  accepté. Suites pms-types-contract / pms-core / pms-contracts vertes.

### Changed
- **chore(version)** — `Cargo` 0.24.1 → **0.24.2** ; `API_VERSION` 28 → **29**
  (`/admin/contracts` durci). Pas de `DAG_VERSION` (les contrats sont des écritures
  CF, pas des blocs DAG).

### À suivre (rang 3 — restant)
- **B3 (bridge)** : `BridgeMint` natif non gaté + non réconcilié au `BridgeLock`
  (montant/asset/anti-replay). Admin-gated + off par défaut. Fix plus large
  (réconciliation lock↔mint) — à traiter à part.
- **Faucet** : mint natif non gaté mais **testnet-only** (désactivé mainnet) ; le
  gater par le corridor risquerait d'affamer le testnet — décision produit séparée.

---

## [0.24.1] - Unreleased — Frais : le pool est crédité du burn réel (audit rang 2c)

### Security / Economics
- **fix(fees/recycle-accounting)** — `wallet_send_tx` crédite le pool de
  récompenses du frais **réellement brûlé** (`in − out`) au lieu du `tx.fee`
  **déclaré** par le client ([transaction.rs](crates/pms-server/src/api_fn/transaction.rs)).
  Sans ça, un client sur-déclarant `tx.fee` au-dessus du burn réel ferait
  reminter au distributeur plus que ce qui a été détruit → inflation. Garantit
  `Σ minted == Σ burned` (net-zéro). `wallet_send_simple` construit la tx
  côté serveur (déclaré == burn), déjà correct.

### Added
- **test** — `pool_is_credited_actual_burn_not_overdeclared_fee` : une tx avec
  `tx.fee="5"` sur-déclaré (burn réel ~1.2) → la supply baisse du burn réel et
  `GET /v1/fee_pool` montre `total_fees == burn réel` (pas 5). Prouve l'absence
  d'inflation via sur-déclaration. Suite pms-server verte.

### Changed
- **chore(version)** — `Cargo` 0.24.0 → **0.24.1** (durcissement ; pas de
  changement `DAG_VERSION`/`API_VERSION` : accounting interne, contrat d'endpoint
  inchangé).

### À suivre (rang 2)
- Test d'invariant de supply **end-to-end** (transfert + distribution → net-zéro,
  nécessite node/treasury configuré) ; retrait du fee-sharding inutilisé.
- **2d (= rang 3)** : gating `EmissionGate` des mints natifs (faucet, refund NFT
  natif, bridge).

---

## [0.24.0] - Unreleased — Économie : frais brûlés à la source (audit rang 2, cœur)

### Security / Economics
- **fix(fees/double-mint)** — fin de la **double-matérialisation des frais**
  (sur-émission en fonctionnement normal). Avant : chaque tx payait un output de
  frais on-chain au coordinateur (jamais dépensé) ET le distributeur re-mintait
  le même montant aux nodes → inflation. Désormais le frais de gas est **brûlé à
  la source** (`Σ inputs − Σ outputs`, détruit) puis reminté par le distributeur
  → **net-zéro** sur un cycle, et plus d'accumulation d'UTXO de frais (scalable).
  - **2a — consensus** : conservation PMS natif `in == out` → **`out ≤ in`**
    ([transactions.rs](crates/pms-core/src/validations/transactions.rs)) ; `out > in`
    (création de monnaie) reste rejeté ; tokens custom restent stricts.
  - **2b — production** : `prepare_tx` / `wallet_send_simple` n'émettent plus
    d'output de frais ; `wallet_send_tx` valide le frais implicite (`in − out ≥
    minimum`). ([transaction.rs](crates/pms-server/src/api_fn/transaction.rs),
    [wallet_factory.rs](crates/pms-server/src/api_fn/wallet_factory.rs)).

### Added
- **test** — `fee_burn_conservation` (règle `out ≤ in`) ; `wallet_send_fees`
  réécrit : la supply native **baisse exactement du frais brûlé**, sous-paiement
  rejeté. Tests `wallet_send_tx_e2e` / `encrypted_utxo_delta` / `activity_e2e`
  adaptés au modèle burn. Suites pms-core + pms-server vertes.

### Changed
- **chore(version)** — `Cargo` 0.23.0 → **0.24.0** ; `DAG_VERSION` 3.8.0 →
  **3.9.0** (règle consensus, auto-migrant, pas de wipe ; nœud 3.8.0 rejette un
  bloc 3.9.0 qui brûle un frais → MAJ coordonnée) ; `API_VERSION` 27 → **28**.

### À suivre (rang 2 — durcissement, non bloquant pour le net-zéro)
- **2c** : gating/accounting du Mint du distributeur (mint ≤ frais brûlés) + test
  d'invariant de supply end-to-end (transfert+distribution) + retrait du
  fee-sharding désormais inutilisé.
- **2d (= rang 3)** : gating `EmissionGate` des autres mints natifs (faucet,
  refund NFT natif, bridge mint).

---

## [0.23.0] - Unreleased — Sécurité : guard atomique anti double-dépense concurrente (audit cause A-bis)

### Security
- **fix(security/double-spend-toctou)** — fermeture d'un **TOCTOU validate→apply**
  pré-existant : `persist_block_with_delta` appelle `do_persist_block_internal`
  **directement** (une tâche par requête, concurrentes) ; sur le chemin chiffré
  la validation (dont la lecture du UTXO set) tournait dans le handler, puis le
  delta était appliqué plus tard par `apply_diff` — qui **ne rejette pas** un
  input déjà dépensé. Deux sends concurrents dépensant le même UTXO pouvaient
  donc tous deux passer puis tous deux appliquer → **double-dépense / inflation**.
  **Correctif (bonne altitude, plain + chiffré)** : nouveau `ConcurrentDag::try_mark_spent`
  (test-and-set atomique via `DashSet::insert`) — `do_persist_block_internal`
  **claim** chaque input dans le spent-set **avant** `apply_diff` ; si un input
  est déjà claimé (concurrent ou antérieur) le bloc est rejeté (avec rollback des
  claims partiels via `unmark_spent`). La validation reste un early-reject ; le
  claim est le point de commit autoritaire. Découvert par le `/code-review` du
  rang 1. ([spent.rs](crates/pms-core/src/concurrent_dag/spent.rs),
  [persist.rs](crates/pms-core/src/net_adapter/persist.rs)).

### Added
- **test(security)** — `concurrent_double_spend_is_rejected` : deux transferts
  signés par A sur le MÊME UTXO, soumis en parallèle (`tokio::join!`) → exactement
  un accepté (201), l'autre rejeté (400), supply conservée (B+C == montant,
  émetteur dépensé une seule fois). Régression : spent_fallback, concurrent_dag,
  encrypted_utxo_delta, submit_block_auth, wallet_send_fees, tx_validation,
  multi_token — tous verts.

### Changed
- **chore(version)** — `Cargo` 0.22.0 → **0.23.0** ; `API_VERSION` 26 → **27**
  (comportement de `/submit/block`, `/wallet/tx/send`, `/v1/wallet/send-simple`
  durci : rejet fiable des double-dépenses concurrentes). Aucun changement
  `DAG_VERSION`/DB/P2P : la règle de validité (un input ne se dépense qu'une fois)
  est inchangée — seule son **application sous concurrence** est corrigée ; format
  `Transaction`/`Block` inchangé, pas de migration.

---

## [0.22.0] - Unreleased — Sécurité : le chemin chiffré valide comme le hot-path (audit cause A)

### Security
- **fix(security/encrypted-path)** — `POST /wallet/tx/send` et
  `POST /v1/wallet/send-simple` (payloads **chiffrés**) sautaient TOUTE la
  validation du hot-path : celle-ci est gardée derrière
  `Plain(PlainPayload::TxUtxo)` dans `persist_block`, jamais atteinte pour un
  payload chiffré ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)).
  Conséquences (joignables par tout détenteur d'API-key postant une tx forgée,
  en contournant `prepare_tx`) :
  - **Inflation par input dupliqué** (`[A,A] → 2×valeur` : conservation comptait
    2×A, le delta ne dépensait A qu'une fois → création de monnaie) ;
  - bypass **compliance/gel** (émetteur ou destinataire gelé) ;
  - bypass **time-lock** (UTXO vesting/escrow/collatéral dépensable avant terme) ;
  - bypass **MultiSig/HashLock** (quorum / préimage jamais vérifiés).
  **Correctif (bonne altitude, source unique)** : nouvelle fonction partagée
  `CoreAdapter::validate_plain_txutxo` (= `validate_transaction_full` + gel
  compliance inputs/outputs), appelée par le hot-path ET exposée via
  `NetDagAdapter::validate_txutxo_full` (défaut **fail-closed**) que les deux
  handlers appellent sur le plaintext **avant chiffrement**. Les deux chemins
  exécutant la MÊME fonction ne peuvent plus diverger.
  ([transaction.rs](crates/pms-server/src/api_fn/transaction.rs),
  [wallet_factory.rs](crates/pms-server/src/api_fn/wallet_factory.rs),
  [net_adapter](crates/pms-core/src/net_adapter/),
  [net_adapter.rs](crates/pms-interface/src/net_adapter.rs)).

### Added
- **test(security)** — `wallet_send_tx_e2e` gagne 4 tests de régression prouvant
  que les bypasses sont fermés sur le chemin chiffré : input dupliqué (inflation),
  émetteur gelé, destinataire gelé, input time-locké — tous rejetés (400) sans
  effet de solde. Le hot-path plain et le happy-path A→B restent verts (refactor
  behavior-preserving).
- **docs(security)** — [documentation/security/security-audit-2026-06-15.md](documentation/security/security-audit-2026-06-15.md) :
  rapport d'audit complet (6 domaines) + plan de remédiation priorisé. Ce
  changement traite le **rang 1** (cause A). Addendum post-`/code-review` (TOCTOU
  concurrent sur le chemin chiffré) consigné dans le même doc.
- **fix(review)** — suite au `/code-review` du rang 1 : `wallet_send_simple`
  ajoute la clé X25519 de TOUT destinataire de frais (shards inclus) via le
  prédicat partagé `fee_recipient_addresses` (UTXO de frais de shard désormais
  déchiffrable, cohérent avec `wallet_send_tx`) ; `wallet_send_tx` réutilise
  l'émetteur déjà résolu par la validation (supprime un `get_utxo` redondant qui
  ratait l'indexation activity après consommation des inputs) ; l'override
  `validate_txutxo_full` applique la runtime-config (parité policy stricte avec
  le hot-path).

### Changed
- **chore(version)** — `Cargo` 0.21.0 → **0.22.0** ; `API_VERSION` 25 → **26**
  (comportement de `/wallet/tx/send` & `/v1/wallet/send-simple` durci). Aucun
  changement `DAG_VERSION`/DB/P2P : format `Transaction`/`Block` inchangé, la
  validation plain on-DAG est refactorée à l'identique.

---

## [0.21.0] - Unreleased — CLI : transfert non-custodial via le coordinateur

### Fixed
- **fix(fees/coord-sharding)** — incohérence `prepare_tx` ↔ `wallet_send_tx` sur le
  destinataire des frais quand le **sharding coordinateur** est actif
  (`[fees].coord_shard_count > 0`, cas testnet/mainnet). `prepare_tx` envoie
  l'output de frais vers une **adresse de shard** (round-robin), mais
  `wallet_send_tx` ne créditait `provided_fee` que pour `admin.wallet_addresses`
  / `fees.treasury_addresses` → le frais payé à un shard était compté comme
  transfert taxable → faux **« insufficient fees »** (tout transfert utilisateur
  initié rejeté). Nouveau prédicat partagé `AppState::fee_recipient_addresses()`
  (shards ∪ admin ∪ treasury, [state.rs](crates/pms-server/src/api/state.rs)),
  miroir de `fee_recipient_address()`, utilisé par `wallet_send_tx` pour la
  validation **et** l'auto-ajout des clés X25519. Le sharding reste actif.
  ([transaction.rs](crates/pms-server/src/api_fn/transaction.rs)).
  *Note : la 2ᵉ couche `validate_fee_recipient_output` (core, gated par
  `enforce_fee_recipient`, basée sur la liste statique `allowed_fee_addresses`)
  n'est invoquée que pour les payloads PLAIN dans `check_block_semantics`
  (chemin legacy/sync) — ni le hot-path prod (`validate_transaction_full`) ni le
  chemin encrypted de `wallet_send_tx` — et ne connaît pas les shards dérivés à
  l'exécution ; elle n'affecte donc pas les transferts utilisateur.*
- **fix(tools-cli/tx)** — `tools-cli tx` (headless) et l'action REPL « send » routent
  désormais la transaction **signée par l'utilisateur** vers le COORDINATEUR via
  `POST /wallet/tx/send`, au lieu d'auto-signer un bloc et de le POSTer sur
  `/submit/block`. Un bloc signé par la clé d'un utilisateur normal A était rejeté
  par le `single_writer_gate` (« signer is not in the active coordinator key set »)
  dès que `enforce_single_writer` est actif (testnet/mainnet) — le transfert initié
  par A échouait. Le coordinateur vérifie maintenant les signatures d'inputs de A
  (autorisation de dépense C-1/C-2), chiffre le payload, puis emballe la tx dans un
  bloc qu'**IL** signe (voie non-custodiale : la clé de A ne quitte jamais le client,
  identique au flux du SDK `client.send`). Le payload passe de Plain à **chiffré**,
  cohérent avec le reste de la chaîne.

### Added
- **feat(pms-utils)** — helpers HTTP réutilisables `send_tx_http` / `send_tx_http_to`
  ([http.rs](crates/pms-utils/src/http.rs)) : POST d'une transaction signée sur
  `/wallet/tx/send`. Partagés par le CLI (`tools-cli`) et le test e2e — pas de
  duplication du chemin de soumission.
- **test(pms-server)** — `wallet_send_tx_e2e` ([tests/wallet_send_tx_e2e.rs](crates/pms-server/tests/wallet_send_tx_e2e.rs)) :
  prouve A→B end-to-end **à travers le coordinateur** — engine réel servi sur port
  éphémère, vrai `send_tx_http_to` (le chemin exact du CLI), assertions de
  conservation de la valeur (A = financé − montant − frais, B = montant,
  admin = frais, somme = financé).

### Changed
- **chore(version)** — `Cargo` 0.20.0 → **0.21.0** (feature CLI). Aucun changement
  `DAG_VERSION` / `API_VERSION` / schéma DB / P2P : les formats `Transaction` et
  `Block` sont inchangés et les endpoints `/wallet/tx/send` & `/v1/tx/prepare`
  préexistaient — seul l'outillage CLI change de chemin de soumission.

---

## [0.20.0] - Unreleased — SFT : demurrage opt-in par classe

### Added
- **feat(sft/demurrage)** — `SftClass` gagne `demurrage_bps_per_day: Option<u32>`
  ([payload.rs](crates/pms-types-payload/src/payload.rs)) — une classe SFT peut
  désormais décoter ses UTXO (protocole 2.5) par le **même mécanisme** que les
  tokens (les soldes SFT étant des UTXO). `to_token_metadata()` reporte le champ ;
  la validation `SftClassCreate` rejette `> 10000`. `POST /admin/sft/classes`
  accepte `demurrage_bps_per_day`.
- **refactor(core)** — la résolution « token OU classe SFT » est centralisée dans
  `CoreAdapter::resolve_asset_metadata` ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)),
  utilisée par **la validation de mint contraint ET la résolution du taux de
  demurrage** (DRY ; le mint utilisait déjà ce lookup inline). Le demurrage d'une
  classe SFT est donc pris en compte dans la conservation `out <= effective_in`.
- **test** — `sft_class_test` : demurrage>10000 rejeté + `to_token_metadata` reporte
  le demurrage (la décote elle-même est prouvée par `demurrage_validation.rs`, même
  mécanisme).
- **chore(version)** — `Cargo` 0.19.0 → **0.20.0** ; `DAG_VERSION` 3.7.0 → **3.8.0**
  (champ additif, pas de wipe) ; `API_VERSION` 24 → **25**.

---

## [0.19.0] - Unreleased — Semi-fongibles (SFT façon ERC-1155) — P1 protocole

Nouveau modèle d'asset (`pms-spec-semi-fungibles.md`), entre le token fongible et
le NFT : une **classe semi-fongible** a des métadonnées riches PUBLIQUES (nom, URI,
attributs) et est **fongible à l'intérieur de la classe** (quantité par détenteur,
divisible). Modèle retenu : **posé sur le moteur UTXO existant** (`asset_id =
"collection:class"`) — la classe hérite GRATUITEMENT du time-lock, demurrage et
spend-conditions. P1 = couche protocole (pas encore branchée sur l'admin).

### Added — P1 (protocole)
- **feat(protocol)** — `PlainPayload::SftClassCreate(SftClass)` (coordinator-only) +
  type `SftClass` ([payload.rs](crates/pms-types-payload/src/payload.rs)) :
  `asset_id` = `"{collection_id}:{class_id}"`, name/uri/attributs, decimals,
  max_supply, creator, mint_authority. Métadonnées **publiques** (≠ NFT chiffrés) :
  une classe est un catalogue partagé par N détenteurs.
- **feat(storage)** — trait `SftClassStorage` (CF `sft_classes`, ajouté à
  `EngineStorage`) : put / get / list / list_by_collection (scan par préfixe
  `"{collection}:"`). `mig_11_to_12`, `CURRENT_VER` 11→12.
- **feat(core/validation)** — arm `SftClassCreate` dans `persist_block`
  ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)) : segments
  `[a-z0-9-]{1,32}`, `asset_id == "collection:class"`, name 1..=128, decimals ≤18,
  max_supply décimal **strictement positif**, creator/mint_authority non vides, et
  **unicité** (anti-overwrite). Enregistrement APRÈS persist du bloc (traçabilité DAG).
- **feat(namespace)** — `asset_id` SFT avec `:` → collision-free avec les tokens
  (`[A-Za-z0-9_-]`, sans `:`) et le PMS natif (`None`) ; le préfixe avant `:` = la
  collection (regroupement gratuit).
- **test(storage)** — `sft_class_roundtrip_and_listing` (S1 : round-trip + listing
  global + par collection).
- **test(protocole)** — `sft_class_test.rs` (S2 : classe valide enregistrée ;
  asset_id incohérent / decimals>18 / segment invalide / max_supply≤0 / doublon →
  rejetés avec la bonne raison ; record d'origine intact).
- **chore(version)** — `Cargo.toml` 0.18.1 → **0.19.0** ; `DAG_VERSION` 3.6.0 →
  **3.7.0** (payload additif, pas de wipe) ; `CURRENT_VER` 11 → **12** (CF).

### Added — P2 (endpoints + mint)
- **feat(api)** — endpoints SFT ([sft.rs](crates/pms-server/src/api_fn/sft.rs)) :
  - `POST /admin/sft/classes` (admin, gated) — crée une classe (forge `SftClassCreate` ;
    `mint_authority`/`creator` = coordinateur).
  - `POST /admin/sft/mint` (admin, gated) — mint une quantité (réutilise `Mint` ;
    pré-check du `max_supply` avec message clair + **cap enforcé au protocole** via
    la validation de mint contraint partagée).
  - `GET /v1/sft/classes` + `/v1/sft/classes/{asset_id}` + `/v1/sft/collections/{collection}`
    (**publics** — catalogue).
- **feat(core)** — la validation de mint contraint de `persist_block` est désormais
  **SFT-aware** : pour un `asset_id` non-token, elle consulte `sft_classes` et
  réutilise `SftClass::to_token_metadata()` → `mint_authority` + `max_supply` enforcés
  par le MÊME chemin éprouvé que les tokens (pas de validation dupliquée).
- **feat(reuse)** — transfert & burn d'une classe SFT passent par les endpoints
  existants (`/v1/wallet/send-simple`, `/v1/wallet/token/burn`) avec
  `asset_id = "collection:class"` — **zéro code neuf** (héritage du moteur UTXO).
- **test(e2e)** — `test_sft_lifecycle` (dag_sandbox) : création + catalogue public
  (list/get/collection) + mint contraint (S3 : over-cap → 400 avec la raison) +
  **fongibilité** (S5 : transfert partiel 100→70/30 via le chemin UTXO générique).
- **chore(version)** — `API_VERSION` 23 → **24** (routes SFT).

---

## [0.18.1] - Unreleased — API : tolérance de casse du `tier` de gouvernance

### Fixed
- **fix(api/governance)** — asymétrie de casse découverte en alignant le SDK :
  `POST /admin/governance/propose` exigeait le `tier` en **PascalCase**
  (`"Operator"`) alors que les réponses publiques (`/v1/governance/*`) renvoient le
  palier en **lowercase** (`"operator"`). Un client ne pouvait donc pas relire un
  `tier` de réponse et le renvoyer tel quel. `GovernanceTier` accepte désormais les
  DEUX casses en entrée (`#[serde(alias)]`) tout en gardant la sérialisation
  PascalCase (payload DAG + record inchangés). Rétro-compatible.
- **chore(version)** — `Cargo.toml` 0.18.0 → **0.18.1** ; `API_VERSION` 22 → **23**.

---

## [0.18.0] - Unreleased — API : journal d'audit des blocs de gouvernance

### Added
- **feat(api)** — nouvel endpoint **public** `GET /v1/governance/blocks`
  ([governance.rs](crates/pms-server/src/api_fn/governance.rs)) : renvoie TOUS les
  blocs DAG de gouvernance (proposal / enact / cancel), chacun avec son `block_id`,
  `kind`, `proposal_id`, `tier`, `status`, `update`, `reason` — un journal d'audit
  chronologique complet en un appel. Construit depuis l'index `governance_proposals`
  (pas de scan du DAG). `block_id` → récupérable via `/v1/block/{id}` pour le bloc brut.
- **feat(storage)** — `GovernanceProposalRecord` mémorise désormais les block ids du
  cycle : `proposal_block_id` (toujours), `enact_block_id` / `cancel_block_id`
  (`Option`, selon le statut). `set_governance_status(.., action_block_id)` enregistre
  le bloc qui a provoqué la transition. Champs `#[serde(default)]` → rétro-compatible,
  pas de migration.
- **feat(api)** — `GET /v1/governance/{pending,history}` incluent maintenant les
  `proposal_block_id` / `enact_block_id` / `cancel_block_id` (remonter au bloc DAG).
- **test(e2e)** — `test_governance_blocks_audit_trail` (dag_sandbox) : un cycle
  resserrage (proposal + enact) et un cycle annulé (proposal + cancel) → l'endpoint
  liste les 4 blocs avec les bons `kind` et des `block_id` cohérents avec les réponses
  des actions.
- **chore(version)** — `Cargo.toml` 0.17.1 → **0.18.0** ; `API_VERSION` 21 → **22**.

---

## [0.17.1] - Unreleased — Fix test rot : bridge e2e protocol_version

### Fixed
- **fix(test/bridge)** — `bridge_e2e_test.rs` forgeait ses blocs Mint avec
  `protocol_version: 2` (hardcodé), alors que `config.dev.toml` est passé à `3`
  → `CoreAdapter::persist_block` rejetait avec « wrong network_id or
  protocol_version » et les 4 tests (`bridge_full_lifecycle`,
  `bridge_directional_atob`, `bridge_multiple_transfers`,
  `bridge_insufficient_balance`) étaient ROUGES. **Rot pré-existant** (confirmé
  identique sur v0.14.0, antérieur à toute la gouvernance §4) découvert par le
  run complet `scripts/run-tests.sh`. Aligné le `protocol_version` des `LedgerDef`
  du test sur la config (2 → 3). Suite désormais 100 % verte (29/29 crates).

---

## [0.17.0] - Unreleased — Gouvernance P3 : couloir d'émission sous gouvernance

Dernière phase de la gouvernance (`pms-spec-governance-timelock.md` §5) : le
**couloir d'émission** (`supply × clamp(target, floor, ceiling) × frac_année`),
jusqu'ici **boot-only** dans `FeesSettings`, devient **gouverné**. Il est mirroré
dans `RuntimeConfig` et modifiable par un `GovernanceProposal` de palier
**Constitution** (45 j). Cela rend enfin vraie la promesse `plan.md` §2.1 : le
plafond de 10 %/an n'est plus modifiable « par surprise » — seulement par un
processus annoncé + timelocké de 45 j, tracé dans le DAG.

### Added
- **feat(config)** — `ConfigUpdate::SetEmissionCorridor { ceiling_bps, floor_bps,
  target_bps, epoch_duration_sec }` ([runtime.rs](crates/pms-config/src/runtime.rs)) +
  4 champs `Option` mirroir dans `RuntimeConfig` (`emission_{ceiling,floor,target}_bps`,
  `emission_epoch_duration_sec`). `None` = pas encore gouverné → fallback boot
  (`FeesSettings`). bps pour garder `ConfigUpdate: Eq`. `apply_update` valide
  `floor <= target <= ceiling` et `epoch > 0`.
- **feat(governance)** — `SetEmissionCorridor` = palier **Constitution** dans
  `governance_policy::min_tier` ; direction asymétrique : baisser ceiling+target =
  resserrage (instantané), toute hausse = desserrage (45 j) ; premier passage sous
  gouvernance (couloir `None`) = desserrage (timelock plein, conservateur).
- **feat(emission)** — `params_from_runtime(settings, runtime)`
  ([emission_mint.rs](crates/pms-server/src/emission_mint.rs)) remplace
  `params_from_settings` : `EmissionGate` lit le couloir depuis `RuntimeConfig`
  (gouverné) avec fallback boot. Câblé dans `emit_native_gated` + `token_burn`
  (réservation + jauges).
- **test(unit)** — `governance_policy::emission_corridor_is_constitution_and_directional`
  (Constitution + lower=Tighten / raise=Loosen / first-set=Loosen, golden).
- **test(G9)** — `emission_budget_test::t12_emission_corridor_governs_budget` :
  `SetEmissionCorridor` 20 % → budget période 0.54794521 ; baisse à 5 % → 0.13698630
  (le couloir gouverne réellement le budget de `EmissionGate::reserve`).
- **chore(version)** — `Cargo.toml` 0.16.0 → **0.17.0** ; `DAG_VERSION` 3.5.0 →
  **3.6.0** (variante additive, pas de wipe) ; `API_VERSION` 20 → **21**.

---

## [0.16.0] - Unreleased — Gouvernance P2 : palier-min + asymétrie tighten/loosen

Deuxième phase de la gouvernance (`pms-spec-governance-timelock.md` §2-§3) : on
encode QUEL timelock s'applique à QUEL changement. Deux règles, validées au
protocole (donc inviolables au-delà du handler) :
- **Palier minimum par paramètre** — chaque `ConfigUpdate` exige un palier
  d'impact minimum (fees = Operator ; burn / distribution / pouvoir de mint =
  Policy ; le couloir d'émission = Constitution en P3). On ne peut pas déclasser
  un changement Policy en « Operator 7 j ».
- **Asymétrie tighten-now / loosen-later** — resserrer (couper / réduire le mint)
  est instantané (`enact_after == announced_at`) ; desserrer (reprendre / hausser)
  garde le délai plein du palier. On n'attend pas 45 j pour stopper une fuite.

**P2a** : table param→palier-min + direction + validation. **P2b** : câbler le
kill-switch `mint_enabled` (dormant jusqu'ici). **P2c (cette version)** : tâche
auto-enact + rewire `admin_update_config`→propose (fin du contournement du timelock).

### Added — P2c (auto-enact + fin du bypass `admin_update_config`)
- **feat(server/task)** — `spawn_governance_enact_task`
  ([crates/pms-server/src/api/tasks.rs](crates/pms-server/src/api/tasks.rs)) : scanne
  toutes les 60 s le CF `governance_proposals`, enacte les `Pending` dont le timelock
  est écoulé (`enact_after <= now`). Check `read_only.is_armed()` (règle tâche de
  fond produisant des blocs). Enact idempotent (statut ≠ Pending rejeté). Enregistrée
  dans `serve.rs`.
- **feat(api)** — **`POST /admin/config` ne s'applique PLUS instantanément** : il
  forge un `GovernanceProposal` ([admin.rs](crates/pms-server/src/admin.rs)) avec le
  palier auto-assigné (`min_tier`). Asymétrie : un **resserrage** est enacté
  immédiatement (200 `applied`, ancré DAG), un **desserrage** devient une proposition
  timelockée (202 `proposed`). C'est la **fermeture du contournement** qui rendait le
  timelock sans effet (un opérateur pouvait changer la config en direct).
- **refactor(governance)** — `do_propose`/`do_enact`/`ProposeOutcome`
  ([governance.rs](crates/pms-server/src/api_fn/governance.rs)) extraits + `pub`,
  partagés par les endpoints, le rewire admin, et la tâche auto-enact (un seul point
  de vérité pour le forge + l'asymétrie).
- **change(read-only)** — `POST /admin/config` passe de `admin_recovery` à
  `admin_writable` (il produit un bloc) ; **GET** reste recovery. CLAUDE.md mis à jour.
- **test(task)** — `governance_autoenact_test.rs` : le tick enacte une proposition
  éligible (tighten, `max_mint`→1, Enacted) et IGNORE une proposition future (loosen,
  reste Pending, config inchangée).
- **test(e2e)** — `test_admin_config_governance_rewire` (dag_sandbox) : via HTTP,
  tighten `/admin/config` → appliqué instantanément ; loosen → proposition timelockée,
  **config inchangée (bypass fermé)**, visible dans `/v1/governance/pending`.

### Added — P2b (kill-switch `mint_enabled`)
- **feat(emission)** — `EmissionGate::reserve`
  ([crates/pms-server/src/emission.rs](crates/pms-server/src/emission.rs)) refuse
  TOUTE réservation avec `EmissionError::MintDisabled` quand `mint_enabled = false`
  (chokepoint unique des voies budgétées : baseline, on-ramp, conversion token→PMS).
  Le champ `mint_enabled` était **dormant** (jamais lu) depuis sa création.
- **feat(emission)** — la **faucet** ([wallet_factory.rs](crates/pms-server/src/api_fn/wallet_factory.rs))
  et le **bridge** de PMS natif (`asset_id = None`, [bridge.rs](crates/pms-server/src/api_fn/bridge.rs))
  vérifient aussi `mint_enabled` (defense-in-depth : ces voies natives ne passent
  pas par `EmissionGate`).
- **feat(api/errors)** — nouveau code **`5031 MintDisabled`** (503)
  ([api_error.rs](crates/pms-server/src/api_error.rs)) : distinct du `5030`
  (budget épuisé, récupère à l'epoch suivant) — halt délibéré jusqu'à réactivation
  par la gouvernance. Mappé dans on-ramp + conversion.
- **test(G6)** — `t11_mint_disabled_killswitch_rejects_all_voies`
  ([emission_budget_test.rs](crates/pms-server/tests/emission_budget_test.rs)) :
  `SetMintEnabled{false}` (chemin gouverné) → `reserve` refuse les 4 voies
  (onramp/baseline/conversion/faucet) avec `MintDisabled`, rien réservé,
  réactivation rouvre le mint.
- **chore(version)** — `API_VERSION` reste 20 (gouvernance P2), doc étendue au 5031.

### Notes — couverture du kill-switch (audit complétude)
- **Couvert** : baseline, on-ramp, conversion token→PMS (via `EmissionGate::reserve`),
  faucet + bridge natif (checks dédiés).
- **Résiduels DORMANTS non gatés** (documentés, à fermer si activés) : (1) un contrat
  `AccumulateRefund` configuré pour rembourser du **PMS natif** (`asset_id=None`) —
  aujourd'hui aucun contrat ne le fait (edenite rembourse le token EDN custom) ;
  (2) le fee de mint de `admin_mint_token` en PMS natif — dormant (`mint_fee` = 0
  dans toutes les configs). La réconciliation lock↔mint du bridge (anti over-mint)
  est un durcissement séparé, hors P2.

### Added — P2a (politique de gouvernance)
- **feat(config)** — module `governance_policy`
  ([crates/pms-config/src/governance_policy.rs](crates/pms-config/src/governance_policy.rs)) :
  `min_tier(update)` (table §2), `direction(update, current)` (Tighten/Loosen),
  `required_timelock_ms(update, current, tier)` (0 si tighten, durée pleine sinon),
  `validate_tier(update, tier)` (rejet si palier déclaré < minimum). `GovernanceTier`
  dérive `Ord` (l'ordre des variants = impact croissant).
- **feat(core/validation)** — la validation persist d'un `GovernanceProposal`
  ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)) impose désormais :
  (1) `tier >= min_tier(update)` (G4) ; (2) `enact_after == announced_at +
  required_timelock_ms(...)` re-dérivé depuis la config COURANTE (le proposant ne
  peut pas réclamer un timelock court pour un desserrage). Déterministe au
  replay/sync (la config des ancêtres est appliquée avant la proposition).
- **feat(api)** — `POST /admin/governance/propose` rejette en amont (`3071`) un
  palier trop bas et dérive `enact_after` via l'asymétrie (instantané pour un
  resserrage) — même fonction de vérité que la validation persist.
- **test(unit)** — `governance_policy` : `min_tier_table_golden`, `direction_*`,
  `required_timelock_asymmetry_golden`, `validate_tier_rejects_below_minimum`,
  `batch_tighten_only_if_all_tighten`, `tier_ordering`.
- **test(protocole)** — `governance_timelock_test.rs` : **G4** (palier trop bas
  rejeté), **G3/G5** (tighten enacté instantanément applique `max_mint_per_block`
  1_000_000→1 + Enacted), **G2** (loosen avant délai rejeté), **DUP**.
- **test(e2e)** — `test_governance_tighten_instant_endpoints` (dag_sandbox) :
  asymétrie tighten-now via HTTP — `enact_after == announced_at`, enact immédiat
  appliqué (Enacted).
- **chore(version)** — `Cargo.toml` 0.15.0 → **0.16.0** ; `DAG_VERSION` 3.4.0 →
  **3.5.0** (validation renforcée, MINOR, pas de wipe) ; `API_VERSION` 19 → **20**.

### Notes
- **Anti-backdating volontairement NON câblé au protocole** : un check
  `announced_at ≈ horloge` casserait le sync P2P / replay (la validation est
  ré-exécutée plus tard, horloge avancée → rejet des blocs historiques). Dans le
  modèle single-writer, seul le Coordinator (de confiance) forge les propositions
  et son handler estampille `announced_at = now` ; la garantie « pas de surprise »
  repose sur la TRANSPARENCE (le bloc proposal est observable dans le DAG en temps
  réel). La relation `enact_after == announced_at + durée` reste validée
  (déterministe).

---

## [0.15.0] - Unreleased — Gouvernance timelock (plan §4, cœur protocole)

Première phase de la gouvernance timelock (`pms-spec-governance-timelock.md`) :
tout changement de config gouverné passe par `GovernanceProposal → timelock →
GovernanceEnact`, **ancré dans le DAG** (annoncé, horodaté, signé Coordinator).
Le délai est **inviolable au protocole** (un enact avant expiration est rejeté).
**P1a (cette version)** : cœur protocole + storage + validation. P1b (à venir) :
endpoints HTTP + rewire `admin_update_config` → propose + tâche auto-enact + e2e.

### Added — P1a (cœur protocole)
- **feat(protocol)** — variantes `PlainPayload::Governance{Proposal,Enact,Cancel}`
  ([crates/pms-types-payload/src/payload.rs](crates/pms-types-payload/src/payload.rs)),
  coordinator-only. Proposal porte `{update: ConfigUpdate, tier, reason,
  announced_at, enact_after}` ; enact applique le `ConfigUpdate` après le délai ;
  cancel annule une proposition `Pending`.
- **feat(config)** — `GovernanceTier` (Operator 7 j / Policy 15 j / Constitution
  45 j) + `GovernanceStatus` + `GovernanceProposalRecord`
  ([crates/pms-config/src/governance.rs](crates/pms-config/src/governance.rs)).
- **feat(storage)** — trait `GovernanceStorage` (CF `governance_proposals`,
  ajouté à `EngineStorage`) : put/get/set_status/list. Migration `mig_10_to_11`,
  `CURRENT_VER` 10→11.
- **feat(core/validation)** — hot path persist
  ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)) : proposal → stocke
  `Pending` ; **enact → REJETÉ si `now < enact_after`** (timelock inviolable) ou
  statut ≠ Pending, sinon applique via `apply_config_update` + marque `Enacted` ;
  cancel → `Cancelled`. Le check statut rend l'enact idempotent.
- **test(storage)** — `governance_proposal_roundtrip_and_status` + `tier_durations_golden`
  (durées 7/15/45 j golden ; round-trip + transitions de statut).
- **chore(version)** — `DAG_VERSION` 3.3.0 → **3.4.0** (payloads additifs, pas de
  wipe), `CURRENT_VER` 10 → **11** (CF), `Cargo.toml` 0.14.0 → **0.15.0**.

### Added — P1b (endpoints HTTP + e2e timelock)
- **feat(api)** — endpoints de gouvernance
  ([crates/pms-server/src/api_fn/governance.rs](crates/pms-server/src/api_fn/governance.rs)) :
  - `POST /admin/governance/propose` (admin, gated read-only) — annonce un
    `GovernanceProposal` (bloc DAG signé Coordinator), `enact_after = now +
    tier.duration` (7/15/45 j). N'applique RIEN. Renvoie `{proposal_id, block_id,
    enact_after_ms}`. `proposal_id = SHA-256(update + tier + announced_at)`.
  - `POST /admin/governance/enact/{id}` (admin, gated) — applique après expiration.
  - `POST /admin/governance/cancel/{id}` (admin, gated) — annule une `Pending`.
  - `GET /v1/governance/pending` + `GET /v1/governance/history` (**public**) —
    l'annonce et l'audit (droit de sortie : tout le monde voit ce qui se prépare).
- **feat(api/errors)** — nouveau code **`3071 GovernanceRejected`**
  ([api_error.rs](crates/pms-server/src/api_error.rs)) : raison **surfacée verbatim**
  (timelock non écoulé / statut non-pending / id inconnu / doublon) — surface
  opérateur authentifiée, raisons non-sensibles. Distingue le « pourquoi » d'un
  `Conflict` opaque.
- **feat(core/validation)** — garde d'unicité du `proposal_id` au niveau DAG
  ([persist.rs](crates/pms-core/src/net_adapter/persist.rs)) : un id déjà connu
  est rejeté (`already exists`), pas d'overwrite aveugle du record existant.
- **test(e2e)** — `test_governance_timelock_endpoints`
  ([dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs)) : propose → annonce
  publique (G8) → enact précoce **REJETÉ avec code 3071 + raison timelock** (G2) →
  cancel → /history (G7).
- **test(protocole)** — `governance_timelock_test.rs`
  ([crates/pms-core/tests/governance_timelock_test.rs](crates/pms-core/tests/governance_timelock_test.rs)),
  `enact_after` contrôlé (impossible via endpoint, durées hardcodées) :
  **G3** enact après expiration applique le `ConfigUpdate` (fee_rate 300→4242,
  statut Enacted) ; **G2** enact avant expiration rejeté, config inchangée ;
  **DUP** doublon de `proposal_id` rejeté, record d'origine intact.
- **chore(version)** — `API_VERSION` 18 → **19** (routes gouvernance).

### Notes
- **Pas encore branché côté admin** : `admin_update_config` reste instantané ;
  son rewire en `propose` (timelocké) dépend de la table palier-min par paramètre
  (P2). Idem la tâche d'auto-enact (P2). Les durées de timelock sont hardcodées
  (`GovernanceTier::default_duration_ms`) ; surcharge config (testnet raccourci)
  en phase ultérieure.
- Spec : `pms-spec-governance-timelock.md` (§9 plan d'implémentation).

---

## [0.14.0] - Unreleased — Voie B : burn de token + évaluation contrat OnTokenBurn

**Voie B livrée et prouvée e2e** (conversion token custom→PMS, « scrip » = ex.
edenite) en **smart contract**. Conforme à l'invariant d'architecture (seul le PMS
natif est codé en dur ; tout le custom passe par contrat) — le moteur ne connaît
jamais « edenite ». **P1** : primitive de burn protocole. **P2** : évaluation
contrat `OnTokenBurn` + action `MintNative` + event. **P3** : câblage synchrone
burn→contrat→mint PMS sous budget (réserve-avant-burn, sûreté des fonds).

### Added — P3 (conversion synchrone burn→contrat→mint PMS)
- **feat(emission/conversion)** — `wallet_burn_token`
  ([crates/pms-server/src/api_fn/token_burn.rs](crates/pms-server/src/api_fn/token_burn.rs))
  exécute la voie B **synchronement** : évalue `OnTokenBurn{asset}` → **réserve le
  PMS sur le budget AVANT de brûler** (atomicité : budget épuisé ⇒ rejet complet,
  aucun burn, zéro perte de fonds) → brûle → minte le PMS au burner via
  `EmissionGate`. Gating read-only par la route. Réponse `{burned, converted_pms, mint_block_id}`.
- **feat(emission)** — `Voie::BridgeScrip` → **`Voie::TokenConversion`** (label
  métrique `token_conversion`) — la voie B est une conversion contract-driven, pas
  un bridge.
- **feat(metrics)** — `pms_emission_conversion_orphaned_total` : canari du cas rare
  burn-réussi / mint-échoué (réconciliation opérateur ; doit rester à 0).
- **test(sandbox)** — `test_voie_b_token_conversion` : token gold + contrat
  `OnTokenBurn{gold}`→`MintNative 3/2` → burn 10 gold ⇒ **15 PMS mintés** au burner
  sous budget ; gold supply −10. End-to-end HTTP, contract-driven.
- **docs** — `plan.md` §3.3-3.4 reframé (voie B = smart contract, plus un bridge
  hardcodé) ; conversion synchrone documentée (event `TokenBurnProcessed` =
  observabilité, aucun listener ne re-déclenche → pas de double-mint).

### Added — P2 (évaluation contrat OnTokenBurn → mint natif)
- **feat(contracts)** — action `ContractAction::MintNative { rate_numerator, rate_denominator }`
  ([crates/pms-types-contract/src/lib.rs](crates/pms-types-contract/src/lib.rs)) +
  validation (den≠0, num>0). Le contrat porte la POLITIQUE (le taux R) ; le mint
  natif est exécuté par le moteur sous budget.
- **feat(contracts)** — `evaluate_token_burn` + `MintNativeResult`
  ([crates/pms-contracts/src/engine.rs](crates/pms-contracts/src/engine.rs)) :
  miroir de `evaluate_nft_burn` pour les triggers `OnTokenBurn{asset_id}` →
  instructions de mint PMS natif (`burn × R`). Évaluation `OnTokenBurn`
  désormais implémentée (avant : « not yet implemented »). Endpoint
  `/admin/contracts/simulate` dry-run la voie B.
- **feat(storage)** — `ContractStorage::find_token_burn_contracts(asset_id, ledger_id)`
  (trait + impls InMemory & RocksStore) — match exact sur `OnTokenBurn{asset_id}`.
- **feat(event)** — `PmsEvent::TokenBurnProcessed { block_id, ledger_id, burner_address, asset_id, amount }`
  ([crates/pms-event/src/events.rs](crates/pms-event/src/events.rs)), émis par le
  handler de burn après persist (sur le bus contrat main, comme les burns NFT).
- **test(contracts)** — `test_simulate_token_burn_mint_native` : `OnTokenBurn{edenite}`
  + `MintNative 3/2` → 100 edenite ⇒ 150 PMS (golden). 27/27 pms-contracts verts.

### Added — P1 (primitive de burn protocole)
- **feat(protocol)** — nouvelle variante `PlainPayload::TokenBurn { tx, asset_id, amount, owner }`
  ([crates/pms-types-payload/src/payload.rs](crates/pms-types-payload/src/payload.rs)) :
  destruction permanente de token (la supply baisse). Owner-signé (le burner
  dépense ses propres UTXOs), bloc forgé par le Coordinator. Payload **PLAIN**
  (proof-of-burn transparent). `amount = Σ inputs − Σ change` détruit ; le change
  revient au burner.
- **feat(core/validation)** — `validate_token_burn_async`
  ([crates/pms-core/src/validations/transactions.rs](crates/pms-core/src/validations/transactions.rs)) :
  validation hot-path complète (signatures C-2, ownership C-1, time-lock 2.1,
  anti-double-spend) avec **conservation-burn** (`inputs = change + amount`,
  même asset, tout au `owner`, fee=0) au lieu de la conservation stricte M-7.
  Réutilise les helpers partagés (`fetch_input_outputs`, `verify_tx_signatures`,
  `check_spend_authorization`, `check_input_time_locks`).
- **feat(server)** — route `POST /v1/wallet/token/burn`
  ([crates/pms-server/src/api_fn/token_burn.rs](crates/pms-server/src/api_fn/token_burn.rs)) :
  handler de burn (coin selection + signature + forge), `ApiError` typé. Gated
  `auth_write` (read-only).
- **feat(activity)** — `ActivityCategory::Burn` + type `token_burn` (direction
  `out`) dans les index d'activité (storage + serveur).
- **test(sandbox)** — `test_token_burn_reduces_supply`
  ([crates/pms-server/tests/dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs)) :
  burn 100 PMS → balance 1000→900 (change rendu), supply −100 (vraiment détruit),
  over-burn → 422 (`3001`), balance inchangée. End-to-end HTTP.

### Changed
- **chore(version)** — `DAG_VERSION` 3.2.0 → **3.3.0** (variante de payload
  additive, backward-compatible → migration auto, **pas de wipe**). `API_VERSION`
  17 → **18** (route burn). `Cargo.toml` 0.13.0 → **0.14.0** (MINOR).
- **docs(spec)** — `pms-spec-emission-budget.md` : voie B reframée en **smart
  contract** (`OnTokenBurn{asset_id}` → action mint-natif-sous-budget), plus un
  bridge hardcodé.

### Notes
- **Inerte côté contrats pour l'instant** : `OnTokenBurn` n'est pas encore évalué
  par le moteur ([engine.rs:563](crates/pms-contracts/src/engine.rs#L563)) ; le
  burn détruit le token mais ne déclenche aucun mint. Phase 2 : `TokenBurnProcessed`
  event + `evaluate_token_burn` + action `MintNative`. Phase 3 : sink + mint PMS
  via `EmissionGate`.

---

## [0.13.0] - Unreleased — Voie A on-ramp fiat→PMS (plan §3.2, sous budget partagé)

Deuxième voie de mint, branchée sur le **même** budget d'émission que la baseline
(v0.12.0) — la preuve que le budget est bien *partagé* (« N voies sans N planches
à billets »). Au passage, extraction de l'orchestrateur partagé `emit_native_gated`
(réclamé par l'audit altitude) que la baseline ET l'on-ramp utilisent.

### Added
- **feat(emission/onramp)** — `POST /admin/onramp` ([crates/pms-server/src/api_fn/onramp.rs](crates/pms-server/src/api_fn/onramp.rs)) :
  mint de PMS natif fiat→PMS (voie A) à travers le budget partagé. Montant
  **explicite**, refusé si > budget restant (P1). `payment_ref` = preuve de
  paiement attestée par l'opérateur (fiat encaissé hors-DAG, plan §6/§9),
  inscrite dans les métadonnées du bloc pour l'audit. Route `admin_writable`
  (gated read-only).
- **feat(emission)** — orchestrateur partagé `emit_native_gated`
  ([crates/pms-server/src/emission_mint.rs](crates/pms-server/src/emission_mint.rs)) :
  réserve (P1) → publie les jauges → forge → persiste → **release** sur tout
  échec. Réutilise `tx_helpers::{get_block_parents, forge_and_sign_block,
  persist_and_broadcast}`. Baseline et on-ramp y passent tous deux — un seul
  endroit pour le « dance » reserve/release (plus de copier-coller par voie).
- **feat(api-error)** — code stable `5030` `EmissionBudgetExhausted` (503,
  tranche resource/quota, message public vague, montants jamais exposés). Grille
  mise à jour dans [documentation/api/error-codes.md](documentation/api/error-codes.md).
- **test(sandbox)** — `test_onramp_voie_a_emission_budget` ([crates/pms-server/tests/dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs)) :
  bootstrap faucet → on-ramp 10 PMS (balance créditée) → on-ramp > budget → 503
  code `5030`, balance inchangée (pas de sur-émission). End-to-end HTTP.

### Changed
- **refactor(server/inflation)** — `perform_daily_inflation_mint`
  ([crates/pms-server/src/fee_distribution/inflation.rs](crates/pms-server/src/fee_distribution/inflation.rs))
  passe par `emit_native_gated` (−200 lignes de forge hand-rollé). Comportement
  inchangé (résidu du budget, split creator:treasury), mais gagne au passage
  `pms_blocks_total` + `tps_tracker.record_block()` que l'ancien chemin oubliait.
- **chore(version)** — `API_VERSION` 16 → **17** (nouvelle route `/admin/onramp`
  + code `5030`). `Cargo.toml` 0.12.0 → **0.13.0** (MINOR). Pas de bump
  `DAG_VERSION`/`CURRENT_VER` (bloc `Mint` inchangé, CF inchangé).

### Notes
- **Faucet non gaté** : le faucet (dev/testnet) reste hors budget — utile pour
  amorcer la supply (le budget % est nul à supply 0). Sur mainnet le faucet est
  refusé, donc pas un trou.
- **Hors phase** (note-for-later des revues) : closure `build_outputs` faillible
  (`Result`), seam bas-niveau reserve/release pour la voie B (pont scrip, qui ne
  passe pas par `emit_native_gated`), couloir timelocké.

---

## [0.12.0] - Unreleased — Budget d'émission partagé (plan §3.1, phase 1)

Première brique de la politique monétaire gouvernée : un **budget d'émission par
période** que toutes les voies de mint de PMS natif sur le ledger main devront
partager (« N voies de mint sans N planches à billets »). Cette phase 1 met en
place le mécanisme et le câble sur le **baseline inflation mint** (taux cible),
désormais borné par un **couloir dur**. Voir [pms-spec-emission-budget.md](pms-spec-emission-budget.md)
et la fiche [[budget-emission]].

### Added
- **feat(emission)** — module [crates/pms-server/src/emission.rs](crates/pms-server/src/emission.rs) :
  `EmissionGate` (gate partagé sous `tokio::Mutex`), `compute_epoch_budget`
  (fonction pure `supply × clamp(taux, plancher, plafond) × frac_année`),
  `effective_rate_pct` (clamp du couloir), `Voie` (baseline/onramp/bridge/faucet),
  `EmissionEpochState` (compteur de période persisté). **P1 (plafond)** :
  `reserve()` fait un check-and-decrement atomique sous le mutex — ferme le
  TOCTOU que le chemin de forge concurrent (sans lock global) ne pouvait pas
  garantir. **P2 (exactement-une-fois)** : le compteur est persisté *avant* le
  forge (« counter-first »), un crash ne peut causer qu'une sous-émission
  conservatrice auto-réparée au rollover.
- **feat(storage)** — [crates/pms-storage/src/rocks_store/emission_storage.rs](crates/pms-storage/src/rocks_store/emission_storage.rs) :
  persistance du singleton `emission_epoch_state` (clé dédiée dans le CF
  `node_fee_pool`, pattern `reserve_snapshot` — **pas de nouveau CF ni de
  migration `CURRENT_VER`**).
- **feat(config)** — `FeesSettings` : `annual_ceiling_percent` (plafond dur,
  défaut 10 %/an), `annual_floor_percent` (plancher, défaut 0), et
  `emission_epoch_duration_sec` (durée d'epoch, défaut 86400 = 1 j). Tous
  `#[serde(default)]` — rétro-compatibles. `annual_inflation_percent` existant
  sert de taux cible.
- **feat(metrics)** — `pms_emission_budget_total/consumed/remaining`,
  `pms_emission_effective_rate` (canari du couloir : alerte si > plafond),
  `pms_emission_minted_total{voie}`, `pms_emission_rejections_total{voie}`.
- **test(emission)** — 5 tests purs (golden hardcodés : budget 2 % → `0.05479452`,
  **couloir 50 %→clamp 10 % = `0.27397260`**, round-trip JSON) +
  6 tests gate ([crates/pms-server/tests/emission_budget_test.rs](crates/pms-server/tests/emission_budget_test.rs) :
  exhaustion→rejet, TOCTOU concurrent, crash-reload, rollover forward-only,
  résidu, rollback). Prouvent P1 et P2 sur le vrai code.

### Changed
- **feat(server/inflation)** — `perform_daily_inflation_mint`
  ([crates/pms-server/src/fee_distribution/inflation.rs](crates/pms-server/src/fee_distribution/inflation.rs))
  passe désormais par le gate : il minte le **résidu** du budget
  (`budget − déjà-émis-par-les-voies`) au lieu de `supply × taux / 365`
  inconditionnel. **Conséquences** : (a) l'émission est plafonnée par le couloir
  même si la config pousse le taux au-delà ; (b) l'émission devient
  **proportionnelle au temps réel** (corrige le `/365` hardcodé découplé de
  l'intervalle) ; (c) le `burn_percent` n'est **plus appliqué** à l'inflation —
  le taux cible EST le taux de croissance net (le burn déflationniste reste dans
  le chemin des fees via `burn_rate_bps`) ; la répartition creator:treasury est
  renormalisée sur 100 % du montant minté.
- **chore(config/testnet)** — `config.testnet.toml` pose `emission_epoch_duration_sec = 120`
  pour conserver une émission fréquente (chaque tick de 120 s = un epoch),
  sinon l'epoch par défaut (1 j) ne minterait qu'une fois par jour.

### Notes
- **AppState** : nouveau champ `emission_gate: Arc<EmissionGate>` (8 sites de
  construction patchés : prod, internal API, testkit ×3, tests ×3).
- **Versions** : `Cargo.toml` 0.11.3 → **0.12.0** (MINOR). **Pas** de bump
  `DAG_VERSION` (bloc inchangé : `PlainPayload::Mint`), `CURRENT_VER` (CF réutilisé),
  ni `API_VERSION` (aucune route — l'on-ramp viendra en phase suivante).
- **Hors phase 1** (voir spec §9) : voies on-ramp/scrip gatées, orchestrateur
  `emit_gated` partagé, couloir timelocké (option gouvernance).

---

## [0.11.3] - Unreleased — Pruning DAG : protéger tous les tips actifs (audit S9, contrat durci)

### Changed
- **fix(core/prune/tips)** — `ConcurrentDag::prune_oldest`
  ([crates/pms-core/src/concurrent_dag/pruning.rs](crates/pms-core/src/concurrent_dag/pruning.rs))
  protège désormais **tous les tips actifs**, pas seulement le dernier. Avant :
  l'élagage retirait les blocs les plus anciens par ordre d'insertion, tips
  inclus (seul le tout dernier tip était épargné) — un tip de branche dont
  l'agent concurrent avait fini sa chaîne tôt se retrouvait « ancien » et était
  amputé du DAG RAM. Désormais les tips sont sautés (poussés en queue) tant que
  les blocs **non-tip** suffisent à atteindre la borne `max_blocks` — le cas
  nominal, la frontière étant une petite fraction du DAG et l'historique
  (non-tips) vivant de toute façon sur disque. **La RAM reste bornée** : le
  nombre de blocs retirés est inchangé (`current_len - max_blocks`), seule leur
  identité bascule vers l'historique non-tip ancien. Soupape anti-croissance :
  si les non-tips sont insuffisants (flood de tips orphelins d'agents morts —
  la source historique de croissance illimitée), les **tips les plus anciens**
  sont élagués pour combler le déficit, en gardant toujours **≥ 1** tip
  (continuité fee-distribution / parent-selection).
- **Dual-layer** : vérifié côté RocksDB — `trim_tips`
  ([crates/pms-storage/src/rocks_store/maintenance.rs](crates/pms-storage/src/rocks_store/maintenance.rs))
  garde déjà les `tip_limit` (256) tips réels les plus récents (+ nettoyage des
  zombies, plancher ≥ 1), et `remove_tip` protège le dernier tip. Les deux
  couches préservent donc les frontières actives avec un plancher ≥ 1 ; aucun
  changement de code RocksDB requis (couverture existante :
  `tips_respect_limit_with_trim_rocks`, `remove_tip_protects_last_tip_rocks`,
  `trim_tips_always_keeps_at_least_one_rocks`).

### Fixed
- **test(core)** — `test_concurrent_inserts_with_pruning`
  ([crates/pms-core/src/concurrent_dag/tests.rs](crates/pms-core/src/concurrent_dag/tests.rs))
  était **flaky** (échouait ~2-5/10 runs, même isolé) : il assertait que les 4
  tips de branche survivaient à l'élagage alors que l'ancien `prune_oldest` ne
  protégeait que le dernier. Sous entrelacement concurrent, un thread finissant
  tôt voyait son tip élagué → `thread N tip must survive` échouait par
  intermittence. Découvert par l'audit (test à faux signal). Désormais
  déterministe (12/12, 6/6 en parallèle) — `len=200`, `tips=[0,1,2,3]`. Ajout
  d'`println!` de diagnostic (règle « show test output ») et de la borne exacte.

### Added
- **test(core)** — `prune_under_tip_flood_evicts_oldest_tips_keeps_recent_and_bounds_ram`
  (nouveau, `concurrent_dag/tests.rs`) verrouille la soupape anti-croissance :
  51 blocs (1 non-tip + 50 tips), `max_blocks=10` → les 40 tips les plus
  anciens + le genesis sont élagués, les 10 plus récents survivent, RAM bornée
  à 10, ≥ 1 tip préservé.

## [0.11.2] - Unreleased — Tests failover/replay/déterminisme (audit S9, proof-of-reserves)

### Added
- **test(core)** — nouveau `crates/pms-core/tests/replay_determinism.rs` (audit
  Section 9). Verrouille l'invariant maître de preuve de réserves : **rejouer le
  DAG depuis le store reconstruit EXACTEMENT les mêmes soldes**.
  - `replay_from_store_reconstructs_identical_balances` : un adapter persiste
    3 mints + 1 transfert (A dépense ses 1000 → D, fee 0), puis un second
    adapter est reconstruit via LE VRAI chemin de redémarrage prod
    (`ConcurrentDag::bootstrap_from_store` + `RocksStore::iter_all_utxos` →
    `ShardedUtxoSet::add` → `rebuild_indexes`, identique à
    `pms-ledger/src/instance.rs`). Les soldes relus du disque égalent les
    soldes live ET des valeurs golden hardcodées — A=0 (l'UTXO dépensé ne
    ré-apparaît PAS : no ghost), B=2500, C=777, D=1000 (transfert non perdu),
    supply native=4277 (transfert fee 0 ⇒ supply inchangée). Attente de
    persistance par polling (pas de `sleep` fixe) + `flush_wal` → robuste au
    timing du background-persist sur FS externe.
  - `same_block_sequence_is_application_deterministic` : deux adapters
    indépendants appliquant la même séquence donnent des soldes identiques
    (déterminisme d'application isolé, sans disque ni timing).
- Reste de la Section 9 (crash-recovery mid-write par injection de panne ;
  failover Coordinator multi-writer) non couvert ici — relève du niveau
  serveur/P2P, à traiter séparément.

## [0.11.1] - Unreleased — Fix idempotence: double-apply du delta UTXO sur re-soumission (audit S4)

### Fixed
- **fix(core/persist/idempotence)** — `CoreAdapter::persist_block`
  ([crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs))
  appliquait le `UtxoDelta` (`apply_diff`) **AVANT** la déduplication
  `contains_block → AlreadyExists`. Conséquence : re-soumettre un bloc déjà
  présent (re-gossip réseau, retry client, replay malveillant) **ré-appliquait
  son delta UTXO** — la supply doublait / les UTXOs étaient re-crédités à chaque
  re-soumission, tout en renvoyant `AlreadyExists` qui MASQUAIT la mutation et
  faisait diverger l'état RAM du disque (le persist disque, gated par le même
  early-return, n'était lui jamais ré-écrit). Même classe que le double-apply
  v0.7.20 (`admin_mint_token`), mais au niveau du hot path pour TOUT payload
  plain à delta. **Fix** : le check `contains_block → AlreadyExists` est déplacé
  AVANT `apply_diff`, en préservant l'ordre délibéré « UTXO-update-first »
  (anti-double-spend) pour les blocs réellement nouveaux. Reproduit puis
  verrouillé par `duplicate_block_is_idempotent_no_double_apply`
  (`persist #1 → Inserted bal=1000 | persist #2 → AlreadyExists bal=1000`).
  Résiduel connu : une fenêtre concurrente étroite (deux threads persistant le
  MÊME id de bloc neuf, passant tous deux `contains_block` avant insertion)
  reste — bornée par le gap check→insert préexistant ; sa fermeture complète
  exige un verrou par-id ou un réordonnancement insert-avant-apply (qui
  casserait l'ordre anti-double-spend), à traiter en hardening séparé.

### Added
- **test(core)** — nouveau `crates/pms-core/tests/dag_integrity.rs` (audit
  Section 4, méthode red-first) : 3 invariants d'intégrité du DAG soumis au
  VRAI chemin de persistance (`CoreAdapter::persist_block`) —
  `block_id_not_matching_canonical_hash_rejected` (M-6 : id ≠ hash canonique
  rejeté), `duplicate_block_is_idempotent_no_double_apply` (le test qui a
  démasqué le double-apply ci-dessus) et
  `block_with_unknown_parent_not_silently_applied` (parent inexistant rejeté
  par `enforce_parent_existence`, motif de rejet asserté spécifiquement —
  anti-faux-test rule #6).

## [0.11.0] - Unreleased — Mint adossé à une réserve collatérale (plan 2.3 v2)

### Added
- **feat(protocol)**: mint collatéralisé — `TokenMetadata` gagne
  `collateral_address` (adresse de réserve, même ledger),
  `collateral_asset_id` (None = natif) et `collateral_ratio_bps` (requis avec
  l'adresse, validé > 0 au registry). Quand défini, le hot path enforce à
  CHAQUE mint l'invariant CONTINU : `(circulating + minted) ×
  ratio_bps / 10000 <= somme des UTXOs de réserve ENCORE time-lockés`
  (`locked_until > now`, s'appuie sur le time-lock 2.1). Les UTXOs au lock
  expiré ou sans lock ne comptent PAS (l'émetteur pourrait les retirer) ;
  l'invariant porte sur l'émission TOTALE — pas de référence d'UTXO dans le
  payload, donc pas de double-comptage d'une même réserve entre mints, et
  une réserve qui expire bloque les mints suivants jusqu'au re-lock.
  Nouvelle erreur `ValidationError::InsufficientCollateral`. Helper pur
  `sum_locked_collateral` dans `validations/mint.rs`.
- **feat(api)**: `POST /admin/faucet` accepte `locked_until` (timestamp UNIX
  ms) — mint un UTXO time-locké (vesting, constitution de réserve de
  collatéral). `POST /admin/tokens/create` accepte `collateral_address` /
  `collateral_asset_id` / `collateral_ratio_bps`.
- **test(core)**: 6 tests unit dans `mint_constraints.rs` (couverture
  exacte/dépassement/ratio 150 %/réserve vide/filtrage expiré+sans-lock+
  mauvais-asset) + sandbox e2e `test_collateralized_mint_lifecycle`
  (réserve 1000 lockée 24h + 500 non lockés ignorés → exactement 1000
  mintables à 1:1, over-mint et dust rejetés 422).

### Changed
- **Versions** : workspace `0.10.0` → `0.11.0` ; `DAG_VERSION` `3.1.0` →
  `3.2.0` (règle de validation additive, auto-migrating) ; `API_VERSION`
  `15` → `16`. P2P `protocol_version` inchangé (`3`) — champs serde
  additifs tolérés au wire. `CURRENT_VER` schéma inchangé.

---

## [0.10.0] - Unreleased — Primitives protocole DAG : time-lock, spend conditions, mint contraint, demurrage, preuve de réserves (plan §2)

Implémentation complète de la section 2 du plan protocole (`plan.md`). Les
prérequis bloquants C-1/C-2 étaient déjà couverts par l'audit v0.9.0
(`validate_transaction_full` canonique) — vérifié avant toute feature.

### Added
- **feat(protocol) 2.1 — Time-lock natif sur UTXO** : `TxOutput.locked_until`
  (timestamp UNIX ms, optionnel). Un input encore verrouillé est rejeté
  (`ValidationError::OutputTimeLocked{input_index, until, now}`) dans les DEUX
  chemins de validation (hot path `validate_transaction_full` + legacy
  `utxo_sufficient_funds`). La sélection de coins exclut les UTXOs verrouillés.
  Constructeurs `TxOutput::new` / `new_locked` stabilisent ~155 sites.
- **feat(protocol) 2.2 — Spend conditions** : `SpendCondition` portée par
  l'output (pattern scriptPubKey) — `PubKey` (binding C-1 historique),
  `MultiSig{m, pubkeys}` (quorum M-of-N, adresse canonique `msig1…` qui engage
  la policy : SHA-256 domain-séparé `pms-multisig-v1`, set trié), `HashLock
  {hash_hex}` (révélation de préimage SHA-256). `Unlock` gagne `cosigners`
  (signatures vérifiées crypto dans `verify_tx_signatures`, dédupliquées anti
  quorum-stuffing) et `preimage_hex`. Erreurs `InvalidSpendCondition` (création,
  message spécifique) / `SpendConditionNotMet` (dépense, vague anti-enumeration).
  Module `pms-core/src/validations/conditions.rs`.
- **feat(protocol) 2.3/2.4 — Mint contraint per-asset** : le hot path enforce
  désormais `TokenMetadata` pour chaque asset custom minté ENREGISTRÉ —
  `signer == mint_authority` (`UnauthorizedTokenMint`, en PLUS du gate
  Coordinator), granularité `decimals` (`InvalidAmount`), `circulating +
  minted <= max_supply` (`MaxSupplyExceeded`, supply cache, sommé
  multi-outputs). Avant : enforcement API-only, contournable par tout
  producteur de bloc. L'enregistrement via `TokenCreate` est l'OPT-IN des
  contraintes : un asset sans metadata garde le comportement historique
  (gate Coordinator seul) — indispensable pour les refunds de contrats
  (edenite-cube-burn) qui mintent des assets non enregistrés. Nouveau trait
  `pms_storage::TokenRegistryStorage`.
- **feat(protocol) 2.5 — Demurrage opt-in par asset** :
  `TokenMetadata.demurrage_bps_per_day` (exposé sur `POST /admin/tokens/create`,
  validé ≤ 10000). Chaque UTXO créé est estampillé `created_at` par le SYSTÈME
  au persist (anti-antidatage). Valeur effective calculée à la lecture :
  `amount − amount×bps×jours_pleins/10000` (plancher 0). Conservation
  `out ≤ effective_in` pour les assets à demurrage (décote brûlée implicitement,
  la supply circulante décroît) ; conservation STRICTE M-7 inchangée sinon.
  UTXOs pré-upgrade (`created_at=None`) ne décotent pas. Module
  `pms-core/src/validations/demurrage.rs`.
- **feat(protocol) 2.6 — Preuve de réserves ancrée** :
  `PlainPayload::ReserveSnapshot{state_root, total_supply, utxo_count,
  computed_at_ms}` coordinator-only. `state_root` = SHA-256 domain-séparé
  (`pms-reserves-v1`) de l'itération ordonnée clé+valeur du CF `utxo` (un seul
  itérateur RocksDB = vue point-in-time consistante). Tâche périodique
  `spawn_reserve_snapshot_task` (config `[reserves] enabled/interval_secs`,
  désactivée par défaut, check read-only). Endpoints : `GET /v1/reserves/latest`
  (public), `POST /admin/reserves/snapshot` (admin_writable), `POST
  /admin/reserves/verify` (admin_recovery). Pointeur de commodité dans le CF
  `last_ms` (pas de nouveau CF, pas de migration).
- **test(core)**: nouvelles suites `timelock.rs` (6), `spend_conditions.rs` (13),
  `mint_constraints.rs` (10), `demurrage_validation.rs` (7) + unit tests
  conditions/demurrage + round-trip RocksDB (`rocks_utxo.rs`) + sandbox e2e
  `test_reserve_snapshot_anchor_and_verify`.

### Changed
- **refactor(storage+core)**: `UtxoDelta.create` et `NetDagAdapter::add_utxo`
  transportent désormais le `TxOutput` COMPLET (au lieu de tuples
  addr/amount/asset) — élimine structurellement le piège « champ d'output perdu
  entre validation et stockage ». Point d'écriture unique du CF `utxo` :
  `UtxoValue::encode_output` (champs `lkd`/`cond`/`cat` optionnels,
  rétro-compatibles sans migration).
- **`validate_transaction_full`** prend `now_ms` (horloge explicite, testable)
  et `demurrage_rates` (résolus du token registry par le hot path).
- **Versions** : workspace `0.9.8` → `0.10.0` ; `DAG_VERSION` `3.0.0` → `3.1.0`
  (additif, auto-migrating — les UTXOs/blocs existants restent valides) ;
  `API_VERSION` `14` → `15` (endpoints reserves + champ demurrage) ;
  `protocol_version` P2P `2` → `3` (nouveaux champs wire `TxOutput` + variante
  `ReserveSnapshot`). `CURRENT_VER` schéma DB inchangé (`10`) — aucun nouveau CF.

### Limitations connues (documentées)
- Les handlers custodiaux (`send-simple`, `send_asset`) ne calculent pas encore
  la décote demurrage côté serveur : les assets à demurrage se dépensent via
  des transactions client-signées (`/wallet/tx/send`) dont le client calcule la
  valeur effective (formule en jours pleins, reproductible).
- Le chemin encrypted (`wallet_send_tx` pré-chiffrement) applique la
  conservation stricte — assets à demurrage supportés sur le chemin plain.

---

## [0.9.8] - Unreleased — `encrypted_utxo_delta_test` réhabilité (trouvé par le runner) + `sign_tx_inputs` promu au testkit

Le runner v0.9.7 (`scripts/run-tests.sh`) a immédiatement fait son travail : il a
trouvé des tests rouges manqués (même classe de rot tx v0.9.0 que les transferts
activity).

### Fixed
- **test(server)**: `encrypted_utxo_delta_test.rs` (2) et `wallet_send_fees.rs` (3 :
  `wallet_send_tx_injects_fee_and_admin_can_decrypt_fee_utxo`,
  `wallet_send_tx_fee_is_materialized_and_zeroed_and_visible_to_admin`,
  `wallet_send_tx_does_not_duplicate_fee_output_if_already_present`) postaient des
  tx via `/wallet/tx/send` avec `"unlocks": []` → rejetées par la validation
  canonique v0.9.0 ("transaction authorization invalid"). Tx désormais signées
  (par le wallet propriétaire de l'UTXO ; dans la chaîne encrypted, TX2 signée par
  Bob, propriétaire de l'output de TX1 dépensé).
- **test(server)**: `healthz_enriched::healthz_returns_structured_json_with_four_checks`
  attendait 4 checks `/healthz` alors que `read_only_mode` (safety-valve v0.7.23) en
  a ajouté un 5e — assertion stale, silencieusement rouge. Mis à jour à 5 checks +
  assert de `read_only_mode`.

### Changed
- **testkit**: `sign_tx_inputs(wallet, tx, network_id)` promu de helper local
  (activity_e2e) à helper PARTAGÉ `pms_testkit::sign_tx_inputs` (dans `block.rs`).
  `activity_e2e` l'importe désormais au lieu de le dupliquer. Tout test forgeant
  une `TxUtxo` doit l'utiliser (cf. CLAUDE.md § Anti-faux-tests).
- **Workspace** `0.9.7` → `0.9.8`. API_VERSION inchangé (`14`).

---

## [0.9.7] - Unreleased — Garde-fous anti-régression (règles tests + runner)

Pour empêcher la ré-apparition des problèmes corrigés en v0.9.3→v0.9.6 (faux
tests, tests morts non-compilants, rot après durcissement de validation, footgun
`Default` dérivé vs serde).

### Added
- **docs(CLAUDE.md)**: section `### Anti-faux-tests` (taxonomie des 7 anti-patterns
  bannis + vérification obligatoire « lancer isolé et montrer la sortie » + garder
  les tests verts quand on durcit validation/auth/protocole + ne pas hand-builder
  `Settings` + lancer par-crate).
- **docs(CLAUDE.md)**: Critical Pattern `### Config Default — derived vs serde` :
  toute struct config avec `#[serde(default = "fn")]` doit impl `Default`
  MANUELLEMENT (sinon `Struct::default()` diverge → cf. footgun P2pConfig v0.9.6).
- **tooling**: `scripts/run-tests.sh` — lance la suite crate-par-crate (PMS_CONFIG
  posé, simulateur hors-workspace inclus), résumé PASS/FAIL, exit non-nul si échec.
  Évite le flake I/O du `cargo test --workspace` sur FS externe. La réponse en une
  commande à « est-ce que la suite est verte ? ».

### Changed
- **Workspace** `0.9.6` → `0.9.7`. API_VERSION inchangé (`14`).

---

## [0.9.6] - Unreleased — Fix footgun `P2pConfig::default()` (réhabilitation P2P)

### Fixed
- **fix(config/P2pConfig)**: `P2pConfig::default()` utilisait le `Default` DÉRIVÉ
  qui mettait `max_connections = 0` et `per_peer_queue_cap = 0`. Conséquences :
  le listener P2P rejetait TOUTE connexion (`conn_semaphore` à 0 permis →
  connexion fermée avant le handshake → « eof before hello » côté client), et
  `mpsc::channel(0)` paniquait à la connexion d'un peer. En production les valeurs
  venaient du défaut serde (256 / 2000), mais tout code construisant
  `P2pConfig::default()` en mémoire (tests P2P, `Server` API-only) tombait dans le
  piège. `impl Default` manuel délégant désormais aux mêmes fonctions que les
  `#[serde(default = ...)]` → cohérent avec une config chargée sans bloc `[p2p]`.
- **test(network)**: les 4 tests de `pms-network/tests/anti_abuse.rs`
  (`ping_pong_still_works`, `oversize_message_is_dropped_connection`,
  `too_many_parse_errors_kicks_peer`, `rate_limit_drops_or_closes_under_burst`)
  passent désormais (ils échouaient sur « eof before hello » à cause du footgun).
  Toute la suite `pms-network` est verte.

### Changed
- **test(server)**: `network_batching.rs` n'a plus besoin de son contournement
  explicite de `per_peer_queue_cap`/`max_connections` — utilise
  `P2pConfig::default()` (maintenant correct).
- **Workspace** `0.9.5` → `0.9.6`. API_VERSION inchangé (`14`).

---

## [0.9.5] - Unreleased — Réhabilitation des tests d'activité (validation tx canonique v0.9.0)

Dernière couche de la réhabilitation : les tests d'activité basés sur des
transferts forgeaient des `TxUtxo` sans unlocks et étaient rejetés par la
validation canonique v0.9.0. Tests-only (aucun changement de prod).

### Fixed
- **test(activity)**: les 6 tests transfert d'`activity_e2e.rs` passent désormais.
  - Helper `sign_tx_inputs(wallet, tx, network_id)` : un `Unlock` par input signé
    sur `tx.signing_message(network_id)` (exigé par `validate_transaction_full` :
    `unlocks.len()==inputs.len()`, pubkey↔owner, signature valide).
  - `activity_transfer_with_change` / `activity_transfer_self` /
    `activity_reverse_received_appears` (forge directe) : tx signée par le wallet
    propriétaire de l'UTXO avant forge. `reverse_received` dépendait du bloc
    "original" — qui ne persistait plus faute d'unlocks.
  - `activity_transfer_in_encrypted` / `activity_fee_received_appears` (handler
    `/wallet/tx/send`, qui ne signe PAS côté serveur) : la tx est signée
    côté test et les unlocks embarqués dans le body.
  - `activity_bridge_lock_in_appears` : passe par `setup_admin_ctx` +
    `make_test_ctx_with_admin` pour que `node_wallet` soit l'admin/coordinateur
    (mint autorisé + BridgeLock coordinator-only autorisé).
- **test(core)**: `utxo_lru_test::lru_utxos_by_address_with_fallback` réécrit en
  `lru_utxos_by_address_and_get_fallback`. L'ancien supposait que
  `utxos_by_address` retrouve les UTXO ÉVINCÉS via fallback, alors que `add()`
  retire intentionnellement les entrées évincées de l'`address_index` (design
  v0.6.3, mémoire bornée). Le vrai fallback est sur `get()` (cache miss → store).
  De plus `new(256)` donne 1 UTXO/shard (les 2 OID partageaient le préfixe txid).
  Réécrit pour tester le comportement RÉEL : (A) sans éviction → 2 UTXO ; (B) le
  fallback `get()` retrouve un UTXO évincé, mais `utxos_by_address` ne voit plus
  que les entrées indexées.

### Changed
- **Workspace** `0.9.4` → `0.9.5`. API_VERSION inchangé (`14`).

### Known issues (couches pré-existantes restantes — hors scope)
- Sous `cargo test --workspace` (parallélisme maximal sur FS externe), des tests
  P2P timing-sensibles de `pms-network` (`anti_abuse.rs` : "eof before hello") et
  des lectures de config peuvent échouer par contention I/O. Ils passent isolés
  et sur un FS local. Mitigations : `PMS_CONFIG=$(pwd)/etc/config/config.dev.toml`
  et/ou parallélisme réduit. `anti_abuse` (handshake P2P) échoue aussi sur `main`
  isolé — réhabilitation P2P séparée à venir.

---

## [0.9.4] - Unreleased — Réhabilitation de tests pré-existants cassés + fix robustesse config

Suite de l'audit v0.9.3 : correction des tests RED découverts à l'exécution
(les agents read-only les avaient ratés faute de compiler/exécuter). Inclut un
vrai fix de robustesse prod sur le chargement de config.

### Fixed
- **fix(config)**: `load_config` canonicalise désormais le `repo_root` au lieu
  d'utiliser un chemin absolu contenant `../..`. Certains backends (config-rs
  sur FS externe / chemins avec espaces, ex.
  `/Volumes/Crutial X9 .../crates/pms-config/../../etc/config`) ne résolvaient
  pas ce chemin de façon fiable, et comme la source est `required(false)` le
  fichier était silencieusement ignoré → `missing field rocks` →
  **toute la suite de tests devenait flaky/rouge** par intermittence. Fallback
  sur le chemin brut si la canonicalisation échoue. Fichier :
  `crates/pms-config/src/settings.rs`.
- **test(core)**: `bootstrap_from_store` forgeait des blocs à 2 parents
  (`top_tips(2)`) → rejetés par l'enforcement single-writer durci en v0.9.0
  ("must have exactly 1 parent"). Passé en chaîne single-parent (`top_tips(1)`),
  qui teste tout aussi bien la recovery + children_count au bootstrap.
- **test(compliance)**: les 6 tests HTTP admin (`/admin/compliance/{log,frozen,
  shadow_balance}` + freeze/unfreeze) renvoyaient `401` — ils POSTaient sans
  token alors que les handlers re-vérifient `is_admin_authorized` en interne.
  Configurent maintenant `PMS_ADMIN_TOKEN_DEV` avant `make_test_ctx` + envoient
  le Bearer. 14/14 verts.
- **test(activity)**: `activity_freeze_appears` / `activity_unfreeze_appears` /
  `activity_seize_and_seize_received` (admin-gated) idem — passent désormais.

### Changed
- **Workspace** `0.9.3` → `0.9.4`. API_VERSION inchangé (`14`).

### Known issues (rot pré-existant v0.9.0, remédiation séparée à venir)
- Les tests d'activité **basés sur des transferts** (`activity_transfer_self`,
  `activity_transfer_with_change`, `activity_transfer_in_encrypted`,
  `activity_fee_received_appears`, `activity_bridge_lock_in_appears`,
  `activity_reverse_received_appears`) échouent sur la validation tx canonique
  v0.9.0 ("transaction authorization invalid" / "inputs/unlocks count
  mismatch") : ils forgent des tx sans unlocks valides. Réhabilitation = passe
  dédiée (re-signer les tx de test). De même `lru_utxos_by_address_with_fallback`
  et une non-déterminisme d'ordre/env entre tests parallèles restent à traiter.

---

## [0.9.3] - Unreleased — Test-suite audit : faux tests éliminés, gaps critiques comblés

Audit complet de la suite de tests (793 fonctions) : détection des tests qui
passent quoi qu'il arrive, qui testent une copie du code de prod, ou dont
l'assertion est trop molle pour attraper une régression. Aucun changement de
comportement de prod sauf l'ajout additif d'`Amount::checked_sub`.

### Added
- **test(api)**: `crates/pms-server/tests/version_endpoint.rs` — frappe le vrai
  `GET /v1/version` via le router et assert `api_version=14`, semver
  `software_version`, et les champs `dag_version`/`schema_version`/
  `protocol_version` (l'unit test ne comparait que `API_VERSION` à elle-même).
- **test(storage)**: test de préservation de données à travers les migrations
  (`migration.rs`) — écrit des blocs à la version N, vide les CF d'index, rejoue
  `ensure_schema`, et prouve que les blocs survivent + que `mig_2→3`/`mig_3→4`
  reconstruisent `by_time`/`id2ts`/`addr_activity`.
- **test(fees)**: no-loss-on-failure de `FeePool::merge_from` (swap atomique →
  échec persist → restauration, incl. fenêtre concurrente 160+7=167) ; split
  treasury 65/35 + fallback treasury-vide→coordinateur + skip dust via
  `compute_fee_outputs`.
- **test(consensus)**: signature présente-mais-invalide (bien formée mais sur un
  autre message) et usurpation de pubkey rejetées par `verify_block_signature` ;
  mint non-autorisé rejeté par le gate persist (`submit_block_auth.rs`).
- **test(crypto)**: isolation X25519 — une clé étrangère ne déchiffre pas le bloc
  d'un autre (`history_test.rs`), avec contrôle positif du destinataire prévu.
- **test(wallet)**: pagination via le vrai handler `get_plain_history`
  (`history_separation_test.rs`).
- **token**: `Amount::checked_sub` — soustraction vérifiée renvoyant `None` si le
  résultat serait négatif (l'opérateur `Sub` brut produit un solde négatif
  silencieux). Tests d'edge-cases ajoutés : underflow, arrondi banker's,
  div-par-zéro (panic), overflow mul (panic), round-trip parse/format.
- **testkit**: `make_test_app_with_ip_allowlist(admin_token, cidrs)` pour piloter
  le vrai middleware `require_local_or_admin`.

### Changed
- **test(security)**: `ip_allowlist.rs` réécrit pour tester le VRAI middleware
  (avant : une COPIE locale `is_ip_allowed`/`test_admin_middleware`) — assert le
  code d'erreur (1030 IP vs 1001 token), l'ordre IP-avant-token, et le bypass
  loopback. `network_batching.rs` réécrit avec un peer inbound réel (duplex) qui
  collecte les `Inv` (avant : 0 assertion, `last_inv_size` jamais lu).
  `single_writer_enforcement.rs` : test de comparaison de clé tautologique (et
  qui affirmait l'INVERSE de la prod, case-sensitive) remplacé par un appel réel
  à `validate_payload_authority`.
- **test**: assertions renforcées — `wallet_balance_fast` assert la valeur 25
  (pas `json1==json2`, qui passerait avec deux "0") ; `fee_consistency` golden
  `0.1500001`/`0.00106489` (pas `f(x)==f(x)`) ; simulator pin
  `DEFAULT_DIVISOR==13700` + reward golden + clés obfusquées documentées ;
  `node_rewards_test` recentré sur les primitives de stockage (ne ré-implémente
  plus la formule de distribution).
- **Workspace** `0.9.2` → `0.9.3`. API_VERSION inchangé (`14` — aucune route REST
  modifiée).

### Removed
- **test**: `block_rewards_test.rs`, `fee_treasury_test.rs` (docker `#[ignore]`,
  0 assertion, supersédés par les tests de fee distribution du `dag_sandbox`) ;
  `history_core.rs` (testait un `FakeStore` + une copie locale du handler, pas le
  code de prod — remplacé par un vrai test de pagination).

### Fixed
- **test**: 3 fichiers de tests ne compilaient plus (donc jamais exécutés en CI) —
  `bridge_test.rs`, `bridge_e2e_test.rs`, `addr_activity_test.rs` : champs de
  config manquants (`health`, `auto_reindex_activity_items`, `AAD.binding`,
  `SecretSettings.*`) + `protocol_version` obsolète (1 vs config 2). Réparés,
  compilent et passent.

### Known issues (pré-existant, hors scope de cette passe)
- Plusieurs tests HTTP admin-gated (`compliance_test.rs`,
  `activity_e2e.rs::activity_seize_*`) échouent en `401` : ils font POST vers
  `/admin/*` sans token et le harnais configure `admin_token=None`. Le helper
  `post_json_admin` existe (v0.9.2) mais ces fichiers utilisent leur propre
  `post_json` sans token. À migrer dans une passe dédiée.

---

## [0.9.2] - Unreleased — H-5 : wallet restore endpoints admin-gated

### Changed
- **fix(security/H-5)**: les endpoints de restauration de wallet — qui
  acceptent un secret long-terme de l'utilisateur (mnémonique BIP39 / clé
  privée hex) dans le body et le renvoient — passent de
  `POST /v1/wallet/restore/{mnemonic,private-key}` (gated API key) à
  `POST /admin/wallet/restore/{mnemonic,private-key}` (gated
  `require_local_or_admin`, catégorie `admin_recovery` — aucun bloc DAG
  produit). Restreindre ces helpers custodial au credential opérateur réduit
  la surface où un secret utilisateur traverse la frontière de confiance
  (gateway qui termine le TLS, logs serveur). L'ancien chemin `/v1/...`
  renvoie désormais 404. Doc-comments ajoutées : « NE JAMAIS logger le body ».
- **API_VERSION** `13` → `14` (changement de route + auth).
- **Workspace** `0.9.1` → `0.9.2`.

### Tests
- `crates/pms-server/tests/wallet_x25519_sk.rs` : nouveau
  `wallet_restore_mnemonic_requires_admin` (appel remote sans token → 401,
  ancien chemin → 404) ; les deux tests de dérivation X25519 migrés sur le
  nouveau chemin + token admin. Nouveaux helpers testkit `post_json_admin`
  et `post_json_remote` (IP source non-loopback, TEST-NET-3) pour exercer le
  gate admin sans court-circuit loopback.

### Note (non corrigé)
- Le fond de H-5 (la dérivation custodiale sans transmettre le secret au
  serveur) reste un choix produit : le SDK sait déjà tout dériver côté client.
  Ces endpoints sont conservés pour les flux custodial assumés, désormais
  réservés à l'opérateur. ⚠️ Le **dashboard Heshima**, s'il appelle restore,
  doit envoyer le token admin sur le nouveau chemin (sinon 401/404).

---

## [0.9.1] - Unreleased — Simulator testnet DB-longevity slowdown

### Changed
- **chore(simulator/testnet)**: tous les `interval_ms` de
  `tools/simulator/agents_testnet.toml` ont été multipliés par 6 (click/active/obs
  10s→60s, trader 5s→30s, spammer 200ms→1.2s, adversarial 1s→6s, coordinator
  60s→6min). À la charge d'origine (~30-40 blk/s soutenus, dominée par le minting
  de cubes), le DAG immuable (pas de pruning sur disque) remplissait les 480 Go du
  VPS testnet en ~1 semaine. `interval_ms` est le seul levier wall-clock ; tous les
  autres knobs (`mint_per_tick`, `sends_per_tick`, `edn_sends_per_tick`,
  `target_cubes`, `burn_cooldown_ticks`) sont tick-relatifs, donc ×6 conserve la
  *forme* exacte de la charge en l'étalant sur 6× le temps réel. Résultat : ~5-7
  blk/s soutenus → disque plein en ~6 semaines au lieu de 1 (au-delà du plancher
  « ≥ 1 mois »). L'invariant `cooldown_ticks × interval_ms > distribution_interval`
  ne fait que se renforcer.

### Added
- **test(simulator)**: `testnet_slowdown_tests` dans `tools/simulator/src/config.rs`
  — charge et parse réellement `agents_testnet.toml`, assert que chaque intervalle
  vaut exactement 6× son baseline v0.9.0 (garde-fou anti-revert), et projette la
  longévité disque (×6.00 → ~42 jours ≥ 1 mois). Affiche le débit calculé via
  `println!` (run : `cargo test --release testnet_slowdown -- --nocapture`).

### Infrastructure
- **docs(simulator)**: section « Ralentissement longévité-DB » ajoutée à
  `documentation/features/simulator.md` (frontmatter `updated`/`version` bumpés).

> ⚠️ **Déploiement** : ce changement n'est actif sur le testnet qu'après
> `scripts/upgrade-testnet.sh` (rebuild de l'image `pms-simulator:testnet` qui
> embarque le config). L'engine/gateway ne changent pas — image identique à v0.9.0.

---

## [0.9.0] - Unreleased — Security audit remediation (C-1/C-2/H-3/H-4/M-6/M-7/M-8/M-9)

Remédiation de l'audit de sécurité statique du 2026-06-11. Constat central de
l'audit : la couche de signature de **transaction** (les `unlocks`) était
inopérante — jamais vérifiée dans le hot path (C-2) et, même vérifiée, sans
lien cryptographique avec le propriétaire de l'UTXO dépensé (C-1). La sécurité
des fonds reposait à 100 % sur la signature de bloc du Coordinator.

### Fixed
- **fix(security/C-1+C-2)**: les transactions UTXO sont désormais pleinement
  autorisées dans le hot path (`do_persist_block_internal`) via la nouvelle
  `validate_transaction_full()` : appariement strict `input[i] ↔ unlock[i]`,
  vérification ECDSA de chaque unlock sur le message canonique
  `{network_id, inputs, outputs, fee}`, et **binding ownership** — la pubkey
  de l'unlock doit dériver l'adresse propriétaire de l'UTXO dépensé
  (`unlock_matches_address`, nouveau module `validations/ownership.rs`,
  supporte les deux formes d'adresse : pubkey hex brute du SDK et bech32m
  `SHA256(pubkey)[..20] || x25519`). Dépenser l'UTXO d'autrui avec sa propre
  clé est maintenant rejeté (`ValidationError::OwnershipMismatch`).
- **fix(security/C-1+C-2, encrypted path)**: `wallet_send_tx`
  (`POST /v1/wallet/tx/send`) vérifiait l'équilibre des montants mais **ni les
  signatures ni l'ownership** de la tx pré-signée avant de la chiffrer et
  d'appliquer son delta UTXO — un chemin de vol parallèle contournant le hot
  path (le ciphertext n'y est pas validable). Le handler exécute désormais
  appariement + `verify_tx_signatures` + binding ownership + conservation
  par asset sur le plaintext, avant chiffrement.
- **fix(security/H-3)**: la validation UTXO du hot path est **inconditionnelle**
  — elle ne dépend plus de `policy.skip_utxo_checks`. Ce flag ne pilote plus
  que le chemin sync legacy de `validate_block` (dag.rs/tests) ; une policy
  par défaut ne peut plus désactiver silencieusement les checks de production.
- **fix(security/M-7)**: règle de conservation canonique unique — conservation
  stricte PAR ASSET (`check_asset_conservation`, partagée hot path + handler) ;
  le champ `tx.fee` est déclaratif (la valeur des frais doit être un output
  explicite) mais subit un sanity check : décimal non-négatif et
  `<= max_fee_per_tx`. Avant ce fix, `fee` n'était validé nulle part en
  production (une tx avec `fee: "999999999"` passait), et `wallet_send_tx`
  acceptait une conversion cross-asset (10 PMS in → 10 EDN out) car il ne
  sommait que les totaux globaux.

### Fixed (suite — phases 2 à 5)
- **fix(security/C-2 extension)**: les checks d'autorité coordinator-only
  (`ConfigUpdate`, `Freeze`/`Unfreeze`/`Seize`/`Reverse`, `Reward`,
  `EncryptedReward`, `TokenCreate`, `Milestone`, `Bridge*`, `Contract*`,
  `LedgerOwnershipTransfer`, `CoordinatorKeyRotate`) étaient appliqués par le
  hot path **sans aucune vérification du signataire** (ils ne vivaient que
  dans le `validate_block` legacy, retiré du hot path) — seule l'enforcement
  single-writer les masquait. Nouveau module partagé
  `validations/authority.rs::validate_payload_authority()`, exécuté par les
  deux chemins AVANT tout apply d'état, avec la clé courante rotation-aware.
  Le bloc Mint réutilise la même policy (suppression d'une re-dérivation par
  bloc).
- **fix(security/H-4)**: single-writer **fail-closed** — un active set de
  clés vide (clé bootstrap absente, état de rotation corrompu) SAUTAIT le
  contrôle et acceptait tout bloc auto-signé. Nouvelle fonction pure
  `single_writer_gate()` : active set vide ⇒ rejet de TOUS les blocs en
  Testnet/Mainnet ; seul le mode Dev pur reste permissif (warn). 5 tests.
- **fix(security/M-6)**: l'id de bloc est recalculé à l'ingestion depuis le
  contenu canonique (parents + nonce + en-tête d'enveloppe avec commitment
  SHA-256 du payload) — tout mismatch est rejeté. Avant, l'id fourni par le
  client était accepté tel quel alors qu'il sert de clé d'idempotence
  (`AlreadyExists`) et de référence parent.
- **fix(security/M-8)**: `constant_time_compare` (auth admin) compare
  désormais les digests SHA-256 des deux côtés (32 octets fixes, aucune
  branche dépendante du secret) — l'ancien `ct_eq` factice sur mismatch de
  longueur fuyait la longueur du token admin par timing. 4 tests.
- **fix(security/M-9)**: le rate limiting du gateway passe de
  `PeerIpKeyExtractor` à `SmartIpKeyExtractor` (X-Forwarded-For/X-Real-IP) —
  derrière Caddy, tous les clients partageaient l'IP du proxy (limite
  globale contournable / DoS involontaire). Aligné sur l'engine.
- **fix(tests)**: réparation de `multi_ledger_test` (cassé sur main —
  Settings literal obsolète : champs `auto_reindex_activity_items`,
  `strict_key_permissions`, section `health` manquants).

### Changed
- **perf(validation)**: `verify_tx_signatures` déduplique les unlocks
  identiques avant la vérification ECDSA (les wallets mono-clé, SDK inclus,
  répètent le même unlock N fois — une seule vérification suffit).
- **consolidation + wallet_send_simple**: produisent un unlock PAR input
  (appariement positionnel requis par `validate_transaction_full`) au lieu
  d'un unlock unique pour N inputs.
- Le freeze check compliance du hot path réutilise les outputs fetchés par la
  validation (suppression d'un second lookup ShardedUtxoSet par input).

### Tests
- Nouveau `crates/pms-core/tests/spend_authorization.rs` (9 tests d'attaque) :
  vol d'UTXO d'autrui rejeté, vol en input mixte rejeté (index exact), tx sans
  unlocks rejetée, replay cross-network rejeté, fee fantôme/malformé rejeté,
  conversion cross-asset rejetée, dépenses légitimes acceptées (adresses
  bech32m ET pubkey brute SDK).
- Tests unitaires `validations/ownership.rs` (5 cas, dont adresse poubelle).

### Infrastructure / Versions
- **Workspace** `0.8.3` → `0.9.0`.
- **DAG_VERSION** `2.0.0` → `3.0.0` (MAJOR — règles de validation breaking :
  des blocs acceptés sous 2.x sont rejetés sous 3.x ; **wipe testnet requis**
  au deploy, cf. procédure DAG_VERSION major dans CLAUDE.md).
- **API_VERSION** `12` → `13` (`tx/send` exige des unlocks valides, 401
  sinon ; `submit/block` rejette les dépenses non autorisées et les ids non
  canoniques).
- Schéma DB (`CURRENT_VER=10`) et protocole P2P inchangés.

### Vérification
- `cargo test --release -p pms-server --test dag_sandbox -- --ignored` :
  **22/22 verts** (send-simple, contracts, compliance, tokens, gas pool,
  webhooks, SSE, cluster multi-engine, stress TPS) — aucun faux positif des
  nouveaux checks sur les chemins légitimes.
- `cargo test -p pms-core` : 49 tests lib (dont authority + ownership +
  single_writer_gate) + 9 tests d'attaque spend_authorization + 19
  multi_token + 4 tx_validation.

### ⚠️ Breaking / coordination requise
- **Le SDK TypeScript signe un message canonique différent**
  (`JSON({inputs,outputs,fee})` sans `network_id`, sans le pré-hash hex Rust) :
  ses transactions `submit/block` n'ont JAMAIS été compatibles avec
  `Transaction::signing_message` — personne ne les vérifiait. Avec ce fix,
  elles sont rejetées. **Le SDK doit être aligné avant tout deploy testnet.**
- Le simulateur n'est PAS impacté (il n'utilise que `send-simple`, signé côté
  serveur). `tools-cli` et les benchs signent déjà au format Rust.

---

## [0.8.3] - Unreleased — jemalloc / THP fragmentation control

### Fixed
- **Slow memory bloat over multi-day uptime** (testnet 4-day diagnostic 2026-05-13, v0.8.2): engine anon RSS climbed from ~5.5 GiB at boot to ~8.5 GiB over 4 days while producer == consumer (no leak in the persist pipeline) and the in-RAM DAG was bounded by `max_dag_blocks = 10000`. Memory profile breakdown via `GET /admin/memory-profile` revealed **4.58 GiB of anon_thp** — Transparent Huge Pages that jemalloc had requested in 2 MB chunks during burst allocations and never returned to the kernel under the default decay timers. As cgroup RSS approached the 14 GiB limit, kernel direct-reclaim contention slowed the tokio scheduler enough that the persist consumer task ran intermittently slow → producers experienced ≥ 1 s `send().await` waits → Phase 5.2 armed read-only every ~2 min (cumulative 3.7 M `pms_read_only_rejections_total{reason="memory"}` + 15.8 M `{reason="persist_queue"}` over 4 d). A manual restart freed **2.9 GiB instantly** (8.48 → 5.58 GiB), confirming the root cause was THP fragmentation, not a leak.
- **`MALLOC_CONF` environment variable** added to both `docker-compose.testnet.yml` and `docker-compose.mainnet.yml`:
  ```
  background_thread:true,dirty_decay_ms:30000,muzzy_decay_ms:30000,metadata_thp:auto
  ```
  - `background_thread:true` enables jemalloc's purge worker — pages get released to the OS without waiting for a synchronous allocation call to trigger the decay path.
  - `dirty_decay_ms:30000` / `muzzy_decay_ms:30000` force jemalloc to return dirty/muzzy pages within 30 s instead of the default 10 s muzzy + indefinite hold under sustained allocation pressure.
  - `metadata_thp:auto` keeps THP for jemalloc's internal metadata (small, hot) but pushes user allocations onto 4 KB pages, eliminating the half-empty-2 MB-page bloat pattern observed on testnet.
- Expected effect: stable anon RSS at ~5–6 GiB indefinitely under steady-state load, with sawtooth drops every 30 s instead of monotonic climb until OOM-adjacent. Eliminates the "memory-pressure-induces-Phase-5-flap" cascade entirely.

### Files
- `docker-compose.testnet.yml` — `MALLOC_CONF` env var on the engine service.
- `docker-compose.mainnet.yml` — same.
- `Cargo.toml` — workspace version `0.8.2` → `0.8.3`. No Rust code changes; only the deployment env var (jemalloc reads `MALLOC_CONF` at startup).

### Verification plan
1. Deploy v0.8.3 to testnet via `upgrade-testnet.sh`.
2. Sample `GET /admin/memory-profile` at +1 h, +6 h, +24 h, +4 d and verify `anon_thp` stays flat (no monotonic climb).
3. Compare ARM count over 96 h vs v0.8.2 baseline. Expected: 0 ARMs (vs 27 on day 4 of v0.8.2).
4. Compare `pms_read_only_rejections_total{reason="memory"}` rate. Expected: 0 (vs 3.76 M / 4 d on v0.8.2).

### Limit
- THP fragmentation is a runtime allocator behavior — the fix is env-only (no Rust code change). If the workload changes substantially (e.g. very different burst pattern, much larger working set), the 30 s decay timer may need re-tuning. Watch `anon_thp` from the memory profile endpoint as the canary.
- If memory continues to grow despite this fix, the leak is in the application (not the allocator) — next step would be a heap profile via `tikv-jemalloc-ctl` or `jeprof`.

---

## [0.8.2] - Unreleased — Phase 5.2 stall-only producer-signal

### Fixed
- **Phase 5 producer-signal still too noisy** (testnet 25h diagnostic 2026-05-08, v0.8.1 deployed): engine was read-only ~50 % of the time despite the consumer keeping up perfectly with the producer. Hard data over 25h: 5,713,926 blocks produced, 5,713,926 blocks consumed (exactly equal — zero backlog ever accumulated), 0 entries in `pms_persist_stall_seconds_total` (the ≥1 s stall counter never incremented), consumer batch p99 duration 1.87 ms, consumer total CPU 0.035 %. The system was nominal. But `pms_persist_back_pressure_events_total` showed 240,013 events / 25h = 5.5 events/tick avg — *exactly* at the v0.8.1 threshold (`bp_count >= 5`). Any 2 consecutive ticks slightly above the noise floor armed read-only, so 87 ARMs / 24h with 8.3M `pms_read_only_rejections_total{reason="persist_queue"}` accumulated while the engine was healthy.
- **Phase 5.2 fix**: drop the count-based path. Tick signal is now `bp_max_ms >= 1000` only — i.e. at least one producer in the last 5 s window had a `send().await` wait ≥ 1 s. The 2-tick gate is preserved (10 s sustained). Brief 500-999 ms waits under concurrent producers are normal load-shedding by the bounded channel and don't warrant 503ing every write; a ≥1 s wait means the channel was genuinely full long enough that subsequent producers would queue behind it. This aligns the producer-signal trigger with `pms_persist_stall_seconds_total`'s definition (the warn-interval that fires on ≥1 s waits), giving a single coherent saturation threshold across the metrics surface.

### Files
- `crates/pms-server/src/api/tasks.rs` — `tick_signal` simplified to `bp_max_ms >= 1000`; comments updated with the testnet diagnostic + rationale chain (v0.8.0 → v0.8.1 → v0.8.2).
- `Cargo.toml` — workspace version `0.8.1` → `0.8.2`.

### Limit
- The 2-tick gate (10 s of sustained ≥1 s waits) remains conservative vs the queue-depth sampler's 1-tick fast-arm (5 s) — the depth path catches sample-time saturation immediately. Producer-signal is now an additive, lower-frequency confirmation rather than a primary trigger. If a sustained ≥1 s stall pattern *should* fast-arm in some future workload, drop the gate to 1 tick — but observing testnet first will quantify if it's needed.

---

## [0.8.1] - Unreleased — Phase 5.1 producer-signal anti-flap

### Fixed
- **Read-only flap loop** (testnet 2026-05-06, v0.8.0 deployed): engine cycled in/out of read-only every 60–65 s with `reason: "persist_queue"` despite a sustained load of only ~1 blk/s and queue depth = 0 between flaps. 6.1 M `pms_read_only_rejections_total{reason="persist_queue"}` accumulated in hours. Cause: Phase 5 producer-signal threshold was too sensitive — `bp_count >= 3 || bp_max_ms >= 1000` per single 5 s tick, fast-armed (1 tick). At each disarm window, the simulator's pent-up requests rushed the channel, briefly saturated it (channel cleared by the next tick → depth 0), accumulated 3+ events in 5 s, and re-armed immediately. Phase 5 was correctly catching real saturation but couldn't distinguish a 5 s microburst from sustained pressure.
- **Phase 5.1 fix**: producer signal is now multi-tick. Per-tick threshold raised to `bp_count >= 5 || bp_max_ms >= 2000`, and the signal must persist across 2 consecutive ticks (10 s of sustained back-pressure) before it folds into `persist_pressure`. `producer_signal_consecutive` counter tracks consecutive-tick state; resets to 0 on any below-threshold tick. The depth-based sampler (`adapter.persist_queue_depth() ≥ threshold_pct`) keeps its existing 1-tick fast-arm — sample-time saturation IS sustained by definition. This filters microbursts while still catching the sub-5 s saturation Phase 5 was originally designed to detect.

### Files
- `crates/pms-server/src/api/tasks.rs` — `spawn_resource_guard_task`: new `producer_signal_consecutive` state, raised per-tick threshold, multi-tick gating before `producer_signal_pressure` flips true.
- `Cargo.toml` — workspace version `0.8.0` → `0.8.1`.

### Limit
- Threshold values (`bp_count >= 5 || bp_max_ms >= 2000`, 2 ticks) tuned conservatively for current testnet load profile. Observe `pms_persist_back_pressure_events_total` and read-only arm count post-deploy to confirm flap is fixed without losing legitimate burst detection. If sustained 4 events/tick load produces no arm but later causes 503-on-send().await, drop threshold to `bp_count >= 3` while keeping the 2-tick gate.

---

## [0.8.0] - Unreleased — Cross-chain replay protection (BREAKING) + HD wallet (BIP32) + Payment-rail RPC + Watcher API + producer-signaled read-only

### Phase 5 — Producer-signaled read-only mode (close the sub-5s saturation gap)

#### Why
Diagnostic 2026-05-04 (24 h check, v0.7.30 in prod) :
- 6728 producer-side `persist_tx.send().await` waits ≥ 500 ms over 24 h (p50 642 ms, p95 1.4 s, p99 3.6 s, max 6.3 s).
- **0 read-only auto-arms** despite the 4-watermark resource guard being wired in v0.7.27.
- Cause: the 5 s sampling cadence of `spawn_resource_guard_task` polls `adapter.persist_queue_depth()` as a point-in-time observation. Bursts that saturate the channel for less than the sampling interval (which is most of them — p99 wait was 3.6 s, well under 5 s) clear before the next sample reads them. The channel went `0 → full → 0` between two ticks ⇒ invisible to the watcher, but every saturation made one or more producers wait.

#### Fixed
- **Producer-side accumulator** (`pms_core::back_pressure`): the persist pipeline calls `record_event(elapsed_ms)` whenever a `send().await` waited ≥ 500 ms. A process-global atomic counter + `max_elapsed_ms` accumulator survives until the next `drain()` call. Zero allocations, zero locks, zero contention — just two `AtomicU64`s touched per back-pressure event.
- **Resource guard folds the producer signal into `persist_pressure`**: every 5 s tick now drains the accumulator and treats `count ≥ 3 OR max_elapsed_ms ≥ 1000` as an additional `PersistQueue` pressure source. Either threshold alone or together arms read-only via the existing 1-tick fast-arm (5 s) → 60 s min-arm-duration → 30 s disarm-after-clear pipeline. Same wire format (`code: 1020`, `reason: "persist_queue"`), same backward compat.
- **New Prometheus metric**: `pms_persist_back_pressure_events_total` counter increments inline with `record_event`. Pair with `pms_persist_queue_depth` to spot the divergence between point-in-time observation and producer-observed wait time. Expected post-fix behavior: counter still increments (signal SOURCE), but each event triggers a fast-arm of `pms_engine_read_only` so downstream clients see clean 503s instead of waiting up to 6 s on `send().await`.

#### Files
- `crates/pms-core/src/back_pressure.rs` — new module (~80 lines), atomic counter + drain + unit test for round-trip semantics.
- `crates/pms-core/src/lib.rs` — register `pub mod back_pressure;` (alphabetical order, before `background_activity`).
- `crates/pms-core/src/metrics.rs` — new `PERSIST_BACK_PRESSURE_EVENTS` `IntCounter`.
- `crates/pms-core/src/net_adapter/persist.rs` — call `record_event(elapsed_ms)` immediately after the existing back-pressure log line in the producer's `Ok(())` branch.
- `crates/pms-server/src/api/tasks.rs` — `spawn_resource_guard_task` drains the accumulator each tick, folds into `persist_pressure` alongside the queue-depth check.

#### Limit
- Threshold tuning is conservative (`≥ 3 events OR ≥ 1000 ms`). Real burst patterns may show more or fewer events at the saturation boundary — observe `pms_persist_back_pressure_events_total` rate post-deploy to refine. If sustained 0-event-per-tick load somehow produces a 800 ms isolated wait every few minutes (e.g. one-off OS scheduler hiccup), it won't trigger arming. That's the right trade-off for testnet; mainnet may want stricter.
- Auto-disarm path unchanged (60 s min-arm + 30 s under-threshold). Producer signal only contributes to the arm decision; the watcher's hysteresis state machine remains the single source of truth for transitions.



### Why
Intégration PMS comme rail de paiement dans un SaaS streaming white-label.
- **Phase 1 (sécurité)** : `Transaction::signing_message()` ne hashait que `(inputs, outputs, fee)`, sans aucun lien avec le réseau. Une TX signée sur testnet était valide bit-pour-bit sur mainnet → cross-chain replay trivial. Blocker pour des dépôts à garanties bancaires.
- **Phase 2 (HD wallet)** : la plateforme doit pouvoir émettre une adresse de dépôt par utilisateur (potentiellement millions) sans stocker N clés privées. Standard BIP32/BIP39/BIP44 attendu par la plupart des SDK et hardware wallets.
- **Phase 3 (RPC)** : la SaaS a besoin de 4 endpoints qui n'existaient pas — un snapshot DAG monotone (équivalent `get_block_height` linéaire), une estimation de fee découplée du `prepare_tx`, un lookup de TX unifié (`{from, to, amount, fee, depth, is_finalized}` au lieu du raw block JSON), et un scan de range pour rattraper après un crash watcher.
- **Phase 4 (watcher API)** : les SaaS qui surveillent des millions d'adresses ne peuvent pas tenir N connexions SSE (une par user). Multi-address SSE = un seul stream qui filtre N adresses. Webhook subscription = pour les SaaS serverless (Lambda, Cloud Functions) qui ne peuvent pas garder un stream ouvert.

Faire les quatre maintenant, avant lancement mainnet, évite une migration chaotique plus tard.

### Phase 4 — Watcher API (multi-address SSE + webhooks)

#### Added
- **`GET /v1/activity/stream?addresses=a,b,c`** ([crates/pms-server/src/api_fn/activity/stream.rs](crates/pms-server/src/api_fn/activity/stream.rs)) : single SSE stream qui filtre N adresses (capé à `MAX_ADDRESSES_PER_STREAM = 1000`). Chaque event matchant émet un `ActivityItem` avec un champ `address` injecté dans le payload pour permettre au SaaS de router vers le user record sans re-parser. Encrypted payloads → événement `encrypted` générique avec l'adresse matchée (pas de décryptage côté serveur). >1000 adresses → 400.
- **Webhook subscription** ([crates/pms-server/src/api_fn/webhooks.rs](crates/pms-server/src/api_fn/webhooks.rs)) — module complet :
  - `POST /admin/webhooks` : crée une subscription `{addresses, callback_url, secret?}`. Si `secret` omis, le serveur génère 32 bytes aléatoires. Retour : `{subscription_id, secret, addresses_count}` — le secret n'est exposé qu'**une fois**, le SaaS doit le persister.
  - `GET /admin/webhooks` : liste les subscriptions. Le secret est `#[serde(skip_serializing)]` — jamais re-exposé après création.
  - `DELETE /admin/webhooks/{id}` : unsubscribe.
  - **Storage in-memory** (`DashMap`) — perdu au restart. Le SaaS ré-enregistre via heartbeat. Persistance en Phase 4.5 si demande réelle (évite un CF + migration RocksDB pour cette release).
  - Limites : `MAX_ADDRESSES_PER_SUBSCRIPTION = 1000`, `MAX_SUBSCRIPTIONS = 10_000`.
- **Background delivery worker** ([crates/pms-server/src/api_fn/webhooks.rs::run_delivery_loop](crates/pms-server/src/api_fn/webhooks.rs)) : subscribe au `pms_event::PmsEvent::BlockPersisted` du bus, intersecte les `involved_addresses` avec chaque subscription, POST signé HMAC-SHA256 vers chaque `callback_url`. Headers `X-PMS-Signature`, `X-PMS-Subscription-Id`, `X-PMS-Delivery-Id`, `X-PMS-Delivery-Attempt`. Body : `{subscription_id, block_id, address, ts_ms, encrypted, ledger_id}`. Retry exponentiel max 5 tentatives (1, 2, 4, 8, 16 s — total worst-case ~31s avant abandon avec `tracing::error!` + counter `failed_count`). Spawn-per-delivery pour qu'un callback lent ne bloque pas la pump.
- **`AppState.webhook_store`** ([crates/pms-server/src/api/state.rs](crates/pms-server/src/api/state.rs)) : nouveau champ partagé. Initialisé en `serve.rs` + delivery loop spawnée si `event_bus` disponible.

#### Changed
- **Bumped** `API_VERSION` : `11` → `12` (multi-SSE route + 3 webhook routes).

#### Tests
- **Unit tests** dans `crates/pms-server/src/api_fn/webhooks.rs` (run via `cargo test -p pms-server --lib api_fn::webhooks`) :
  - `hmac_signature_is_deterministic_and_distinguishes_inputs` — same secret + body → same sig (64 hex chars), différent secret/body → différente. Vital pour que le SaaS reproduise la signature dans n'importe quelle lib crypto.
  - `store_matching_returns_intersection_per_subscription` — l'intersection adresses-event × adresses-subscription est correcte (bug = revenue lost OU privacy leak).
- **Sandbox tests** ([crates/pms-server/tests/dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs)) — run avec `cargo test --release -p pms-server --test dag_sandbox -- --ignored --nocapture --test-threads=1 <test_name>` :
  - `test_multi_address_sse_filters_correctly` — connect SSE pour 2 adresses, mint à A/C/B, reçoit exactement 2 events (pas l'unwatched). 1001 adresses → 400.
  - `test_webhook_subscribe_list_unsubscribe_roundtrip` — CRUD complet : subscribe (CREATED + secret returned), list (sans secret), bad request → 400 code=2030, delete (200), re-delete → 404 code=3040.

#### Dépendances ajoutées (pms-server)
- `hmac = "0.12"` (RustCrypto, compatible avec sha2 0.10 déjà présent)
- `reqwest = "0.12"` (était dans dev-dependencies, déplacée en runtime pour le delivery worker)

---

### Phase 3 — Payment-rail RPC endpoints

#### Added
- **`GET /v1/dag/status`** ([crates/pms-server/src/api_fn/dag.rs](crates/pms-server/src/api_fn/dag.rs)) : snapshot SaaS-friendly du DAG — `{tip_count, last_milestone, total_blocks, latest_block_ts_ms, network_id, api_version, dag_version}`. Curseur monotone via `total_blocks` + `latest_block_ts_ms` pour détecter de l'activité sans poller un endpoint plus lourd.
- **`POST /v1/estimate-fee`** ([crates/pms-server/src/api_fn/estimate_fee.rs](crates/pms-server/src/api_fn/estimate_fee.rs)) : pure compute (pas de UTXO selection), retourne `{fee, transfer_fee, total, fee_breakdown}` pour `{amount, asset_id?}`. Réutilise `FeePolicy::compute_fee` + `evaluate_transfer` (smart contract OnTransfer fees). Permet à la UI d'afficher le total exact AVANT que l'utilisateur signe.
- **`GET /v1/transaction/{block_id}`** ([crates/pms-server/src/api_fn/transaction_lookup.rs](crates/pms-server/src/api_fn/transaction_lookup.rs)) : lookup unifié — décode le payload, résout le `from` via les UTXOs parents, calcule `is_finalized + depth`, retourne `{tx_hash, block_id, from, to, amount, asset_id, fee, timestamp_ms, is_finalized, depth, status, inputs, outputs}`. Supporte `TxUtxo` (plain), `Mint`, `Reward` ; renvoie 403 code=1010 pour les payloads chiffrés en pointant vers `GET /v1/wallet/{address}/activity` (qui decrypt avec la clé du destinataire). 404 code=3040 pour block_id inconnu.
- **`GET /v1/blocks/range?after_ts=&after_id=&limit=`** ([crates/pms-server/src/api_fn/blocks.rs](crates/pms-server/src/api_fn/blocks.rs)) : scan paginé par timestamp via le CF `by_time` existant, le plus récent en premier. Curseur exclusif `(ts_ms, id, has_more)` — relance le call avec `after_ts` / `after_id` du curseur jusqu'à ce que `next_cursor` soit `None`. `limit` borné à 1000 (défaut 100). Idempotent : la même requête deux fois retourne les mêmes blocks (pour reprise après crash watcher).

#### Changed
- **`NetDagAdapter` trait étendu** ([crates/pms-interface/src/net_adapter.rs](crates/pms-interface/src/net_adapter.rs)) avec 3 méthodes par défaut (no-op fallback) :
  - `async fn count_descendants(&self, block_id: &str, max_count: usize) -> usize`
  - `async fn is_finalized(&self, block_id: &str) -> bool`
  - `async fn last_milestone(&self) -> Option<String>`
  Implémentées dans `CoreAdapter` ([crates/pms-core/src/net_adapter/mod.rs](crates/pms-core/src/net_adapter/mod.rs)) en délégant à `self.dag.*` (sync sous le capot).

#### Bumped
- **`API_VERSION`** : `10` → `11` (4 nouveaux endpoints).
- *Workspace, DAG_VERSION, protocol_version inchangés en Phase 3.*

#### Tests sandbox (4 ajoutés, tous passants)
Run avec `cargo test --release -p pms-server --test dag_sandbox -- --ignored --nocapture --test-threads=1 <test_name>`.
- `test_dag_status_endpoint` — snapshot vide (genesis seul) → `total_blocks=1` ; après 3 mints → `total_blocks=4`, `latest_block_ts_ms` set, `api_version=11`, `dag_version="2.0.0"`, `network_id="pms-e2e-test"`.
- `test_estimate_fee_endpoint` — 100 PMS → `fee="3.0000001"`, `total=amount+fee+transfer_fee`. Amount négatif → 400 code=2020. Amount malformé → 400 code=2020.
- `test_transaction_lookup_endpoint` — Mint block lookup retourne tous les champs (`from=null`, `to=recipient`, `amount=42`, `inputs=[]`, `outputs=[1]`). TxUtxo chiffré → 403 code=1010 avec redirect vers `/v1/wallet/{addr}/activity`. block_id inconnu → 404 code=3040.
- `test_blocks_range_endpoint` — page 1 (limit=3) retourne 3 blocks + curseur, idempotent à travers 2 calls. Page 2 via curseur retourne des blocks **disjoints** de page 1 (curseur exclusif).

---

### Phase 2 — HD wallet (BIP32 / BIP39 / BIP44)

#### Added
- **`pms_wallet::hd` module** ([crates/pms-wallet/src/hd.rs](crates/pms-wallet/src/hd.rs)) : dérivation BIP32 secp256k1 + BIP39 mnemonic + BIP44 path. API : `master_xprv_from_mnemonic`, `master_xprv_from_seed`, `derive_child_wallet`, `derive_child_wallet_at_index`, `pms_bip44_path`. Chaque wallet enfant est un `Wallet` complet (secp256k1 + X25519 dérivés cohérents).
- **`PMS_COIN_TYPE = 0x7FFF_FFFF`** : SLIP-44 coin type temporaire (range "private use") en attendant l'enregistrement officiel. Path BIP44 par défaut : `m/44'/2147483647'/{account}'/0/{index}`.
- **Tests** ([crates/pms-wallet/tests/hd_derivation_test.rs](crates/pms-wallet/tests/hd_derivation_test.rs), 7 tests) : déterminisme (re-dérivation reproduit l'octet pour octet), 1000 adresses uniques, multi-tenant (`account` différent → adresses disjointes), BIP39 passphrase protection, signing avec network_id Phase 1, chemins arbitraires, gestion d'erreurs.
- **Fiche Obsidian** [[hd-wallet-bip32]] : pattern d'usage SaaS, limitations watch-only, migration future SLIP-44.

#### Limitations actuelles (documentées)
- **Pas de mode "vrai watch-only"** (xpub-only sans master en RAM). Raison : l'adresse PMS bind deux pubkeys (secp + X25519), et le X25519 est dérivé de la *privée* secp via HKDF — un xpub seul ne peut pas le reconstruire. Phase 2.5 envisagée : (a) dérivation parallèle SLIP-0010 pour X25519, ou (b) adresses "deposit-only" sans X25519. Le pattern actuel "master chiffré at-rest, déchiffré à la demande" couvre 95% du bénéfice cold/hot.
- **SLIP-44 non enregistré** : migration nécessaire au moment de l'enregistrement officiel (ré-dérivation des adresses utilisateurs).
- **Pas de plugin hardware wallet** Ledger/Trezor (Phase ultérieure, dédiée).

#### Dépendance
- `bip32 = "0.5"` (RustCrypto) ajoutée à `crates/pms-wallet/Cargo.toml`. Features : `secp256k1`, `alloc`. Pas de `default-features` pour rester no_std-friendly côté bip32.

---

### Phase 1 — Cross-chain replay protection (BREAKING)

#### Why
`Transaction::signing_message()` ne hashait que `(inputs, outputs, fee)`, sans aucun lien avec le réseau. Une TX signée sur testnet était valide bit-pour-bit sur mainnet (mêmes UTXOs côté attaquant, même clé coordinateur) → cross-chain replay trivial. Le SaaS ayant besoin de garanties bancaires sur les dépôts, ce trou est un blocker. Faire le fix maintenant, avant lancement mainnet, évite une migration chaotique plus tard.

#### Changed (BREAKING)
- **`Transaction::signing_message(network_id: &str)`** — l'API prend désormais un `network_id` qui est inclus dans le message canonique signé. Le verifier hashe avec le `network_id` de la chaîne courante ; toute TX signée pour un autre réseau est rejetée comme `InvalidSignature("signature mismatch …")`. Aucune addition au wire format (la protection est intrinsèque au signing) — l'attaquant ne peut même pas prétendre signer pour un réseau X.
- **`ValidatePolicy.network_id: String`** ajouté. Plumb depuis `Settings.network.network_id` via `from_settings(&ValidationSettings, network_id: &str)` et `try_from_global_config()`.
- **`verify_tx_signatures(tx, network_id)`** prend désormais le `network_id` courant.
- **SDK TS local** (`sdk/src/client.ts`) : `txCanonical` inclut maintenant `network_id: this.config.networkId` en première position du JSON canonique — synchro stricte avec le struct Rust `Canon`.

#### Bumped
- **Workspace** : `0.7.30` → `0.8.0` (breaking change protocole)
- **`DAG_VERSION`** : `1.2.0` → `2.0.0` (major bump — refus de démarrer sur DB pré-existant, **wipe testnet obligatoire**)
- **`API_VERSION`** : `9` → `10` (handlers de signing exigent network_id matching)
- **`protocol_version`** P2P : `1` → `2` dans configs dev/testnet/mainnet
- *`CURRENT_VER` schema RocksDB inchangé (10) — pas de nouveau CF en Phases 1-2*

#### Tests
- `crates/pms-core/tests/tx_validation.rs::reject_tx_signed_for_different_network` — TX signée `pms-testnet-v1` rejetée par verifier `pms-mainnet-v1` (sortie : `signature mismatch input 0`). Sanity check : la même TX re-signée pour mainnet est acceptée.
- `accept_tx_signed_for_matching_network` — TX signée `pms-testnet-v1` acceptée par verifier `pms-testnet-v1` (preuve que le binding ne casse pas le happy path).

#### Décisions actées (non implémentées)
- **DER hex unification SDK ↔ Rust** : skipped. Le SDK convertit déjà hex → base64 avant l'envoi (`sdk/src/client.ts:540-542`), le wire format reste base64. Switcher en hex ferait grossir la signature sur le fil (140 chars vs 96 base64) — régression nette pour zéro bénéfice opérationnel.
- **`InvalidNetworkId` ApiError variant** : skipped. La protection est intrinsèque au hash signé — un network_id différent ne peut PAS être signalé comme tel par le verifier (ce serait précisément ce qu'on veut empêcher : que l'attaquant déclare son network_id côté wire). Le retour `SignatureMismatch` (4001) existant est sémantiquement correct.

---

### Migration / déploiement (Phase 1+2)
- **Wipe testnet obligatoire** : `DAG_VERSION` major bump → l'engine refusera de démarrer sur la DB existante. Procédure : arrêter la stack, `docker volume rm rocksdb_testnet_data`, redéployer avec `IMAGE_VERSION=v0.8.0 scripts/deploy-testnet.sh --yes`.
- **SDKs externes** doivent être mis à jour pour inclure `network_id` dans le canonical signing — sans ça, toutes leurs TX sortantes seront rejetées en `4001 SignatureMismatch`.
- **HD wallet** rétrocompatible : les wallets existants (créés via `Wallet::from_seed` / `Wallet::from_mnemonic`) continuent à fonctionner. La nouvelle API `pms_wallet::hd::*` est purement additive.

### Hors scope (Phases suivantes)
- Phase 2.5 : mode watch-only complet (xpub-only, master jamais en RAM) — exige redesign d'adresse pour soit dérivation parallèle SLIP-0010 X25519, soit format "deposit-only" sans X25519
- Phase 3 : `GET /v1/transaction/{tx_hash}`, `POST /v1/estimate-fee`, `GET /v1/dag/status`, `GET /v1/blocks/range`
- Phase 4 : multi-address SSE, webhook subscription
- SLIP-44 registration officiel
- Plugin hardware wallet (Ledger / Trezor)
- Voir `/Users/erwan.ngma/.claude/plans/je-veux-pouvoir-faire-jazzy-crayon.md` pour le plan complet.

---

## [0.7.30] - 2026-05-02 — RocksDB drain rate visibility (histograms) + 4× batch amortization

### Why
Diagnostic 2026-05-02 found the persist consumer capped at ~94 blk/s peak drain rate, while the producer rate hit 200 blk/s during simulator bursts — the 106 blk/s gap saturated the channel and caused 21 s `send().await` blocks. The cumulative counters `pms_persist_consumer_blocks_total` / `pms_persist_consumer_us_total` give us only the **average** batch metrics; we couldn't see whether the consumer was processing 64-block batches at high rate (fsync-bound — try larger batches) or 1-block batches in a tight loop (drip-fed — fsync rate × tiny amortization). Without distribution data, any tuning is blind.

### Added
- **metrics(consumer-batch-size)**: new `pms_persist_consumer_batch_size` Prometheus histogram. Buckets `1, 2, 4, 8, 16, 32, 64, 128, 256` cover the typical batch range. Lets operators see p50 vs p99 batch fill — bimodal distribution (idle = 1, saturated = MAX) reveals whether amortization is actually happening.
- **metrics(consumer-batch-duration)**: new `pms_persist_consumer_batch_duration_ms` Prometheus histogram with buckets from `0.1 ms` (sub-ms typical) to `30 000 ms` (worst observed stall). A long-tail at >1 s under load means RocksDB is holding a lock during compaction / memtable flush — different fix than fsync amortization.

### Changed
- **`MAX_BATCH_SIZE` 64 → 256** in `pms_core::background_persist`. Each `append_blocks_batch` commits one `WriteBatch` with one WAL fsync — the cost is paid per **batch**, not per **block**. Bumping to 256 gives 4× more amortization headroom under burst. Memory cost: ~25 MB transient at worst case (256 × 100 KB), acceptable on the 14 GB cgroup. Idle scenarios still process size-1 batches via `try_recv` — the cap only matters under burst, where the channel has many blocks queued.

### How to read the new metrics
```promql
# Average batch size over 5min — close to 256 = fsync amortization working
histogram_quantile(0.5, rate(pms_persist_consumer_batch_size_bucket[5m]))

# Worst-case batch duration — >1s sustained = compaction stall
histogram_quantile(0.99, rate(pms_persist_consumer_batch_duration_ms_bucket[5m]))

# Drain rate (blocks/sec)
rate(pms_persist_consumer_blocks_total[5m])
```

### Limit
- This is **measurement + 1 low-risk tuning knob**, not a structural fix for the underlying drain rate cap. If after deploy the histograms show batches consistently at 256 with durations of seconds, the real bottleneck is RocksDB internals (probably WAL fsync serialization × 67 CFs or compaction lock contention) — that needs a deeper investigation with `tokio-console` / flame graphs / RocksDB `OPTIONS` tuning. Tracked as the next iteration.

### Files
- `crates/pms-core/src/metrics.rs` — `Histogram` import + 2 new `register_histogram!` declarations.
- `crates/pms-core/src/background_persist.rs` — `MAX_BATCH_SIZE 64 → 256` + 2 `.observe()` calls in the consumer loop after every successful `append_blocks_batch`.

---

## [0.7.29] - 2026-05-02 — Forensic shutdown + persist drain (close banking-grade data-loss bug) + memory profile endpoint

### Fixed
- **bin(shutdown/data-loss)**: on `SIGTERM` (Docker stop, k8s pod cycle, `upgrade-testnet.sh`), the previous shutdown handler flushed RocksDB WALs but **dropped the persist channel mid-batch**. Up to 5 K blocks (v0.7.28 buffer) had been acknowledged to clients with `PutResult::Inserted` but never written to RocksDB. On restart they were silently lost — banking-grade data loss event. **Fixed**: shutdown now drains the persist queues with a 25 s deadline, polling depth every 100 ms across all ledgers (main + customs). Drains in well under 1 s under normal conditions (5 K / 64 batch × ~50 ms ≈ 4 s worst case). If the deadline hits with blocks still queued, logs an `ERROR` line at `target = "shutdown_data_loss"` with per-ledger counts so the operator KNOWS this restart corresponds to lost blocks.
- **bin(shutdown/forensic-logging)**: `shutdown_signal()` now logs at `WARN` level with the signal name (SIGINT / SIGTERM / SIGHUP) so operators can correlate clean exits with their cause via grep. Pre-shutdown logs the persist queue depths per ledger; post-drain logs total ms spent. Combined with the data-loss check above, the diagnostic of "37 historical clean exits, what caused them?" becomes a one-line grep instead of inspect-ex-post.
- **bin**: registered SIGHUP handler in addition to SIGINT/SIGTERM so a controlling-terminal close on dev boxes is also logged loudly.

### Added
- **api(memory-profile)**: new `GET /admin/memory-profile` endpoint exposes the full cgroup v2 memory breakdown (`memory.current`, `memory.max`, every key in `memory.stat` — `anon`, `file`, `kernel`, `kernel_stack`, `pagetables`, `slab`, `slab_reclaimable`, `slab_unreclaimable`, etc.) plus `/proc/self/status` totals (`VmRSS`, `VmPeak`, `VmSize`, `RssAnon`, `RssFile`, `VmSwap`, etc.). Returns `current_pct` (matches `docker stats`) and `irreclaimable_pct` (the value the read-only resource guard uses for the memory watermark check since v0.7.26). Drops in `admin_recovery` so it stays queryable while the engine is in read-only mode for memory pressure (the time you most need it). Linux + cgroup v2 only; on non-Linux platforms returns 503 `{"error":"unsupported"}` with a clear reason.
- **Why now**: the testnet engine showed `anon = 9.6 GiB` (out of 14 GiB cgroup cap) under load, with documented memtable cap = 2.1 GiB and block cache = 256 MiB, leaving ~7 GiB unaccounted for. The read-only safety valve (v0.7.23) arms before OOM kill but doesn't help diagnose. This endpoint lets us correlate allocation patterns with workload changes without `docker exec` + manual `cat`. **Future**: integrate `tikv-jemalloc-ctl` (`stats.allocated/active/resident/mapped`) to quantify allocator fragmentation specifically.

### Files
- `bin/src/main.rs` — shutdown branch rewritten with drain loop + forensic logs; `shutdown_signal()` upgraded with WARN-level signal-source logging.
- `crates/pms-server/src/api_fn/memory_profile.rs` — new module with `admin_memory_profile` handler and `read_cgroup_v2_snapshot` helper.
- `crates/pms-server/src/api_fn/mod.rs` — register the new module.
- `crates/pms-server/src/api/routes.rs` — wire `/admin/memory-profile` into `admin_recovery`.

### Limit
- The persist drain is best-effort: we don't gate new writes during the drain window (would need to wire `AppState.read_only` into the main shutdown path, which is a bigger refactor). In practice SIGTERM means clients are also being torn down so new writes are minimal during the drain. A future iteration can `state.read_only.arm(Manual)` for a hard stop.
- Memory profile shows cgroup categories but not allocator internals. The 9.6 GiB anon mystery may need jemalloc-ctl integration to fully resolve.

---

## [0.7.28] - 2026-05-02 — Persist back-pressure final close: fast-arm + bigger buffer + healthcheck slack

Three-part fix to close the residual back-pressure observed after v0.7.27 deployed:

### Diagnostic (testnet 2026-05-02)
- v0.7.27 read-only auto-arm fired correctly (44/76 samples armed in 2 h, no flap, 60 s min-arm respected) — but the disarm→re-arm window let bursts saturate the channel and produce **20 s `send().await` blocks** at 22:06:12 UTC (`elapsed_ms=19987` on 7 simultaneous blocks). Cause: 10 s arm latency (2 ticks × 5 s) is too slow for producer-side back-pressure that hits the wall in 5-10 s.
- Engine showed `Up X (unhealthy)` despite `/healthz` returning 200 OK on direct curl — the Docker healthcheck timeout (5 s) was being exceeded by the `/healthz` handler under burst load (multiple RocksDB property reads). 10 consecutive timeouts within 100 s flipped Docker's healthy bit to unhealthy. Cosmetic but misleading.

### Fixed
- **A) Fast-arm on `PersistQueue`**: arm threshold drops from 2 ticks (10 s) to **1 tick (5 s)** when the dominant pressure reason is the persist channel. Closes the disarm→re-arm window. Memory / disk / RocksDB still arm at 2 ticks (10 s) — those signals legitimately oscillate during normal operation (memtable flush) and need the second-sample confirmation to avoid flap. Persist queue is purely producer-driven and any sustained 5 s saturation is a real problem we want to gate immediately.
- **B) Channel buffer 2 K → 5 K blocks** in `pms_core::core_adapter`. RAM cost: ~30-100 MB at 10-100 KB per block, easily absorbed on the 14 GB cgroup. Combined with the 5 s fast-arm, the watcher now has 2.5× more burst headroom to detect saturation and arm before producers hit the wall. Buffer growth alone wouldn't fix the issue (RocksDB consumer caps at ~94 blk/s peak; bigger buffer just delays saturation), but pairing it with proactive arming gives the right "fail-fast at 80 % depth" semantics with margin.
- **C) Docker healthcheck slack**: timeout `5 s → 15 s`, interval `10 s → 30 s`, retries `10 → 5`. The `/healthz` handler does multiple RocksDB property reads (block count, last block age, persist queue depth, disk free) that can sometimes take >5 s under burst — adding `--max-time 15` to the curl probe and giving the handler 15 s to respond avoids the cosmetic "unhealthy" flag without weakening the underlying signal. Net: Docker still marks unhealthy after 5 × 30 s = 150 s of consecutive failures (down from 10 × 10 s = 100 s but timeout is 3× more permissive per check).

### Files
- `crates/pms-server/src/api/tasks.rs` — `ARM_TICKS` split into `ARM_TICKS_DEFAULT (2)` and `ARM_TICKS_PERSIST (1)`; new `arm_threshold` selection inside the watcher loop based on the dominant `new_reason`.
- `crates/pms-core/src/core_adapter.rs` — both call sites of `spawn_background_persist_with_activity` bumped from 2 000 to 5 000 buffer.
- `docker-compose.{testnet,mainnet}.yml` — engine healthcheck `interval=30s`, `timeout=15s`, `retries=5`, `--max-time 15` on the curl probe.

### Limit of this fix
- Does NOT address the underlying root cause that consumer drain caps at ~94 blk/s peak. That's a RocksDB write throughput question — needs profiling of WAL fsync contention across the 67 CFs, possible parallelization of the write path, or batching tuning. Tracked as a follow-up. The current fix prevents producer pile-up by shedding load proactively; the engine continues to serve reads normally during armed periods.
- Memory pressure (anon ~9.6 GiB / 14 GiB cap = 70 %) keeps triggering the Memory-based read-only too. That's a separate investigation — possibly memtable accounting + jemalloc fragmentation + multi-CF overhead. Tracked as a follow-up.

---

## [0.7.27] - 2026-05-01 — Read-only mode 4th trigger: persist queue saturation (banking-grade fast-fail)

### Fixed
- **engine(persist/back-pressure)**: testnet 2026-05-01 logged `persist_tx.send was back-pressured` events with `elapsed_ms` up to **21,147 ms** — producers blocked for 21 s on a single `persist_tx.send().await` waiting for the bounded mpsc channel (2 000 capacity) to free up. Diagnosis: simulator producer rate peaks ~200 blk/s during burst while the RocksDB consumer drain caps at ~94 blk/s peak (observed via `rate(pms_persist_consumer_blocks_total[1m])`); the gap (~106 blk/s net fill) saturates the 2 000-block buffer in ~19 s, which matches the 21 s blocking observed. A 21-second blocking send is unacceptable for a banking-grade engine — clients hit unrelated request timeouts, and the engine surface up to the SDK looks like a hang rather than a structured back-pressure signal.

### Added
- **engine(read-only/persist-queue)**: new `ReadOnlyReason::PersistQueue` (string `"persist_queue"`, code `1020` HTTP 503) and 4th check in the resource-guard task. When ANY ledger's persist channel depth crosses `[health].persist_queue_critical_pct` (default `0.8` = 80 %) for `ARM_TICKS` consecutive samples (10 s), the engine flips into read-only mode globally. Writes return a fast `503 read_only` with `Retry-After: 30` — machine-readable, SDK-handleable, and gives the consumer breathing room without forcing client timeouts. Subject to the v0.7.26 60 s min-arm-duration floor so a single burst doesn't flap.
- **walks all ledgers**: main + custom (eden, etc.) — if any saturates, arm globally. Producers hitting the wall on one ledger's `send().await` block their HTTP handlers; shedding load across the engine keeps the SDK happy for unrelated reads on other ledgers (which still serve since reads are never gated).
- **stable wire**: same code `1020`, only the `reason` field changes. Existing SDK clients that switch on `code` continue to work; they get an additional `reason: "persist_queue"` value to surface to users (useful for "we're catching up, retry in 30 s" UX).
- **Unit test added** to `read_only.rs` lock-down list (`reason_str_is_stable` now asserts `"persist_queue"` is the stable wire string).

### Why not just bump the channel buffer?
Considered. 2 000 → 5 000 would cost ~30-100 MB extra RAM (10-100 KB per block × 5 K) and would absorb 2.5× longer bursts — but it just delays the saturation, doesn't prevent it. With the engine-side persist consumer capped at ~94 blk/s peak (RocksDB WAL fsync × 67 CFs serialised), any sustained producer rate above that fills the buffer eventually. The 503 fast-fail is the structurally correct answer: it propagates back-pressure to the SDK, which already implements exponential backoff via the existing `Retry-After` semantics.

### Configuration
- `[health].persist_queue_critical_pct` — fraction of capacity at which to arm. Default `0.8`. Set per-network in `etc/config/config.{testnet,mainnet}.toml` with explanatory comments. Mainnet could tighten to `0.7` if real load demands earlier shedding; the default is intentionally permissive.

### Files
- `crates/pms-server/src/read_only.rs` — new variant `ReadOnlyReason::PersistQueue` + `as_str` + `from_u8` + unit-test assertion. The numeric discriminant `5` is part of the wire — adding new variants is additive, renumbering would be a breaking change.
- `crates/pms-config/src/config.rs` — new `HealthSettings::persist_queue_critical_pct` field, default 0.8.
- `crates/pms-server/src/api/tasks.rs` — new `check_persist_saturated` helper that walks main + custom ledgers via `LedgerManager`; new 4th check in the watcher loop wired into the existing reason-priority cascade.
- `etc/config/config.{testnet,mainnet}.toml` — explicit setting + comment.

---

## [0.7.26] - 2026-05-01 — Read-only mode anti-flap (memtable-flush cycle fix)

### Fixed
- **engine(read-only/flap)**: testnet was looping in/out of read-only mode every 1-2 minutes — observed 2026-05-01 with arm/disarm pairs at 15:46:03→15:46:32, 15:47:12→15:47:42, 15:50:52→15:51:22 (engine logs). Each cycle: memtable burst pushes anonymous memory > 90 % for 10 s → ARM, RocksDB flushes ~2 GiB of memtables → memory drops < 75 % over the next 30 s → DISARM, memtable refills → repeat. Two changes:
  1. **Effective memory excludes reclaimable** (`pms-server::api::tasks::read_cgroup_memory_pct`): subtracts `file` (page cache) + `slab_reclaimable` from `memory.current` before computing the percentage. The OOM killer triggers on irreclaimable memory only — page cache and reclaimable slabs are released by the kernel under pressure, so counting them toward our 90 % watermark would arm read-only on a perfectly healthy process. On testnet today the file cache is only ~100 MiB so the immediate impact is small; this is correct semantics + future-proofing. Matches what `docker stats` displays in its memory column for the same reason.
  2. **Min-arm-duration floor** (`[health].read_only_min_arm_duration_secs`, default `60`): once auto-armed, refuse to auto-disarm before this many seconds have elapsed — even when pressure has cleared for the full `DISARM_TICKS` window. Breaks the memtable-flush cycle: the burst-then-flush sequence is now treated as one sustained pressure event rather than a flap-able toggle. **Manual arms** via `POST /admin/read-only/arm` are NOT subject to this floor — they release immediately on operator `disarm`.
- **Why the cycle was bad** (beyond the cosmetic flap): each ARM rejected legitimate writes for ~30 s with `503 read_only`; the simulator and SDK clients backed off and retried, adding pressure to the persist channel during the recovery window. Net effect: artificial throughput dips that propagated all the way to the dashboard's TPS chart.

### Tuning notes
- Watermarks unchanged (testnet: 90 % / 75 %, mainnet: 88 % / 70 %). Hysteresis ticks unchanged (ARM=2/10 s, DISARM=6/30 s).
- The min-arm floor is independent: a sustained-pressure event still releases on the same cadence as before *plus* the 60 s floor (whichever is longer). On a real OOM-imminent leak the floor is irrelevant — pressure stays high, the watcher stays armed, the operator restarts.
- Next step: investigate the persist-channel back-pressure observed during the same window (212 `persist_tx.send back-pressured` events in 5 min, `elapsed_ms` up to 6.9 s) — separate from the flap. RocksDB stats survey TBD.

### Files
- `crates/pms-config/src/config.rs` — new `HealthSettings::read_only_min_arm_duration_secs` field, default 60.
- `crates/pms-server/src/api/tasks.rs` — `read_cgroup_memory_pct` subtracts reclaimable via new `read_cgroup_v2_reclaimable` helper; watcher loop tracks `armed_at: Option<Instant>` and gates auto-disarm on min-duration elapsed.
- `etc/config/config.{testnet,mainnet}.toml` — both pinned at 60 s (the memtable-burst pattern is universal, not load-profile specific).

---

## [0.7.25] - 2026-05-01 — Smoothed `pms_blocks_per_second_ewma` gauge (kills the fake-1500-blk/s dashboard artifact)

### Added
- **metrics(blocks_per_second)**: new `pms_blocks_per_second_ewma{ledger_id}` Prometheus gauge, computed by the metrics sampler every 5 s as an exponentially weighted moving average (`α = 0.2`) of the per-ledger block production rate. Effective smoothing window ~25 s. Exposed in both `/metrics/all` (full Prometheus format) and `/l/{id}/metrics` (dashboard-compatible label-free format).

### Why
Dashboards that polled the raw `pms_blocks_persisted_total` counter at sub-second cadence and computed their own `Δcounter / Δwall_time` were showing **fake 1500 blk/s spikes** under normal load. The cause: the `background_persist_task` drains the persist channel in `WriteBatch`-es of up to 64 blocks, and a single batch completes in ~30-50 ms (RocksDB amortizes the fsync). When that 64-block jump landed inside a 50 ms dashboard polling window, the displayed rate was `64 / 0.05s ≈ 1280 blk/s` — a visualization artifact of sub-second sampling on a counter that increments in batches, **not** real throughput.

Diagnostic on testnet 2026-05-01 (1 h window via Prometheus):
- Median rate (30 s windows): **60 blk/s** consumer.
- p95: **80 blk/s**.
- Max sustained: **146 blk/s** aggregated across ledgers.
- Persist queue depth max: 56 blocks (2.8 % of 2 K capacity → 35× headroom). Queue oscillates 0 → 56 → 0 every ~5-10 s under load — exactly the burst pattern that fooled the dashboard.

### How to consume
- **Dashboards**: read `pms_blocks_per_second_ewma` directly. No more `Δcounter / Δwall_time` logic; the smoothing is done at the source. Honest sustained throughput, no sub-second drain-burst illusions.
- **Operators**: keep using `rate(pms_blocks_persisted_total[5m])` for the long-window view; the new gauge is the short-window dashboard equivalent (~25 s effective window).
- **Multi-ledger**: per-ledger gauge — `pms_blocks_per_second_ewma{ledger_id="main"}`, `{ledger_id="eden"}`, …

### Files
- New gauge in `crates/pms-server/src/metrics.rs::BLOCKS_PER_SECOND_EWMA` + emission in `render_for_ledger` (dashboard format).
- New `update_blocks_per_second_ewma` helper in `crates/pms-server/src/api/tasks.rs` driven by the existing `spawn_metrics_sampler_task` 5 s loop. State is a per-ledger `(prev_count, prev_ewma)` map; first observation initialises the baseline, second observation onward publishes a smoothed rate.

---

## [0.7.24] - 2026-05-01 — Stable numeric API error codes (anti-enumeration framework)

### Added
- **api(error-codes)**: new `pms-server::api_error::ApiError` enum with stable 4-digit numeric codes for every API error. Each variant carries the precise internal context (address, amount, signature failure reason, RocksDB error, …) which is logged via `tracing::warn!` / `tracing::error!` with `target: "api_error"`, but exposes only a vague public message in the JSON body for state/auth/crypto categories. Wire format: `{"code": NNNN, "message": "..."}`.
- **Numbering grid** (28 codes, all enumerated in `documentation/api/error-codes.md`):
  - `1xxx` auth/authz: `1001 MissingAuth`, `1002 InvalidAuth`, `1010 AdminRequired`, `1020 ReadOnly`, `1030 IpNotAllowed`, `1040 InsufficientScope`.
  - `2xxx` validation: `2001 MalformedJson`, `2010 InvalidAddress`, `2020 InvalidAmount`, `2030 InvalidField`, `2040 TooLarge` — specific public OK, no security info.
  - `3xxx` state/business: `3001 InsufficientBalance`, `3010 AlreadySpent`, `3020 UnknownLedger`, `3030 ContractDisabled`, `3040 NotFound`, `3050 AlreadyExists`, `3060 AddressFrozen`, `3070 Conflict` — vague public, anti-enumeration.
  - `4xxx` crypto/security: `4001 SignatureMismatch`, `4002 ReplayDetected`, `4010 CryptoFailure`, `4020 AuthorizationSignatureInvalid` — always vague, status 401 instead of 400 to defeat timing attacks.
  - `5xxx` resource/quota: `5001 RateLimited`, `5010 GasPoolEmpty`, `5020 SubscriptionInactive`.
  - `9xxx` internal: `9001 StorageError`, `9002 ConsensusError`, `9999 Internal` — never leaks RocksDB error / stack trace.
- **First migration wave** (4 sites): `require_writable` middleware now returns `ApiError::ReadOnly { reason }` (preserves v0.7.23 wire fields `error/reason/retry_after_seconds` for backward compat, adds `code: 1020`). `require_local_or_admin`, `require_admin_token`, `require_api_key` migrated to `ApiError::MissingAuth`/`InvalidAuth`/`IpNotAllowed`/`InsufficientScope`.
- **Prometheus metric**: `pms_api_errors_total{code}` counter (bounded cardinality, ~30 codes). Operators can alert on `rate(pms_api_errors_total{code=~"9..."}[5m]) > 0` (handler still on legacy `anyhow` path = migration target) or `rate(pms_api_errors_total{code=~"4..."}[5m]) > 1` (sustained crypto / replay = brute force).
- **Documentation**: `documentation/api/error-codes.md` — full grid with public message + internal detail per variant, recommended alerts, migration roadmap (high-value financial paths next: `wallet_send_simple`, `wallet_send_tx`, `prepare_tx`, NFT mint/burn, token mint/create, `submit_block`, compliance handlers). Linked from `documentation/MOC.md`.
- **Sandbox tests**:
  - `test_read_only_mode_gates_writes` extended to assert `body["code"] == 1020` alongside the existing legacy fields.
  - `test_api_error_codes_on_auth_failure` — boots a custom ledger to escape the loopback bypass, exercises both `1001 MissingAuth` (no token) and `1002 InvalidAuth` (wrong token). Confirms public messages stay vague (`"Authentication required"` vs `"Authentication failed"`).
- **Unit tests** in `api_error.rs`:
  - `codes_are_unique` enumerates all 29 variants and panics on a duplicate code (catches mistakes when adding a new variant).
  - `public_message_never_leaks_internal_detail` asserts no substring of the internal detail (addresses, amounts, RocksDB errors) appears in the public message.

### Why it matters
Public error messages are an attack surface. A handler that returns `"insufficient balance: addr=8e1... requested=100 available=3"` lets an attacker probe wallets and infer balances, rate-limited but cheap. Generic strings like `"Operation failed"` paired with a stable `code: 3001` give SDK clients exactly what they need to handle errors programmatically (branch on the number, retry policy, user-facing translation) without leaking state. The same pattern Stripe / AWS / OAuth use, adapted for a banking-grade DAG.

### Migration plan
- v0.7.24 ships the framework + middleware migration. Internal handlers continue using `anyhow::Error` until migrated.
- Next waves migrate financial / crypto paths (highest leak risk). The `pms_api_errors_total{code="9999"}` rate is the migration tracking metric — every `9999` increment is a handler still on legacy path that needs an `ApiError` variant.

### Files
- New: `crates/pms-server/src/api_error.rs` (430 lines, including unit tests).
- New: `documentation/api/error-codes.md` (full grid + migration roadmap).
- Modified: `crates/pms-server/src/api/middleware.rs` (4 middlewares migrated), `crates/pms-server/src/metrics.rs` (new counter), `crates/pms-server/src/lib.rs` (export `pub mod api_error`), `crates/pms-server/tests/dag_sandbox.rs` (sandbox test additions), `documentation/MOC.md` (index entry).

---

## [0.7.23] - 2026-05-01 — Read-only mode (graceful degradation under resource pressure)

### Added
- **engine(read-only-mode)**: new resource-guard task and `require_writable` middleware. When cgroup memory usage crosses `[health].memory_high_watermark_pct` (default 90%), free disk drops below `disk_critical_free_percent` (default 5%), or RocksDB reports `is-write-stopped == 1` / L0 file count crosses `rocksdb_l0_critical_files` (default 100), the engine flips into **read-only mode**:
  - Write-producing API routes (submit/block, wallet/tx/send, send-simple, NFT mint/burn, faucet, distribute_fees, tokens create/mint, ledgers create / transfer-ownership, bridge/transfer, compliance freeze/unfreeze/seize/reverse, per-ledger admin tokens/faucet/nft/mint) return `503 Service Unavailable` with body `{"error": "read_only", "reason": "memory|disk|rocksdb|manual", "message": "...", "retry_after_seconds": 30}` and a `Retry-After: 30` header.
  - Background tasks `spawn_fee_distributor_task` and `spawn_inflation_mint_task` skip their tick (fees keep accumulating in the pool, distributed on the next clear tick).
  - **Reads keep serving normally** (balance, supply, history, blocks, NFT lookup, version, dag tips, dashboard streams, `/v1/tx/prepare`, wallet create/restore) so users see their state without disruption.
  - **Recovery endpoints stay open** (`/admin/compact`, `/admin/reindex-*`, `/admin/rebuild-tips`, `/admin/purge-*`, `/admin/consolidate-utxos`, `/admin/config` GET/POST, `/admin/api-keys` CRUD, `/admin/contracts` CRUD/toggle, `/admin/gas-pool` deposit/withdraw, `/admin/rocksdb-stats`, `/admin/read-only/*`) so the operator can bring the engine back without fighting the guard.
- **Hysteresis** prevents flapping: ARM after 2 consecutive samples (10 s) over the high watermark; DISARM after 6 consecutive samples (30 s) below the low watermark. A `Manual` arm is **never** auto-cleared — only `POST /admin/read-only/disarm` releases it (so an operator can hold the engine in a known state during maintenance windows).
- **Operator controls**:
  - `GET /admin/read-only/status` — `{"armed": bool, "reason": "..."}`.
  - `POST /admin/read-only/arm` — manually flip into read-only (reason `manual`).
  - `POST /admin/read-only/disarm` — clear the flag.
- **Prometheus metrics**:
  - `pms_engine_read_only` — gauge, 1 when armed, 0 otherwise.
  - `pms_read_only_rejections_total{reason}` — cumulative count of write requests rejected with 503, labelled by reason.
- **Alert rule**: new `EngineReadOnly` (severity `critical`, `for: 5m`) with a runbook covering the four reasons (memory restart engine, disk free space, rocksdb compact, manual disarm).
- **`/healthz`** gains a `read_only_mode` check that returns `degraded` when armed, with detail `{"armed": true, "reason": "..."}`.
- **Sandbox test**: `test_read_only_mode_gates_writes` in `crates/pms-server/tests/dag_sandbox.rs` validates the full pipeline end-to-end via HTTP — baseline write 201, manual arm, write 503 with `error: read_only` + `Retry-After: 30`, reads 200 (`/v1/version`, `/v1/balance`), disarm, write 201 again.

### Configuration
- New `[health]` fields with defaults: `read_only_guard_enabled = true`, `memory_high_watermark_pct = 90.0`, `memory_low_watermark_pct = 75.0`, `disk_critical_free_percent = 5.0`, `rocksdb_l0_critical_files = 100`.
- `etc/config/config.testnet.toml` — defaults applied (90% / 75% / 5% / 100).
- `etc/config/config.mainnet.toml` — stricter watermarks (88% / 70%) for more headroom under real traffic spikes.
- `etc/prometheus/alerting_rules.yml` — `EngineReadOnly` alert added under `pms_critical`.

### Why it matters
Without this safety valve, a memory leak or a sustained traffic spike on the testnet 14 GiB cgroup limit would result in a Docker SIGKILL on `pms-engine-testnet`. That kill loses the persist channel buffer (~2K blocks at the 0.7.1 sizing), which is a **data-loss event**. Read-only mode degrades gracefully: 503 to clients (which retry with backoff), pause block-producing background work, give RocksDB compaction time to free pages, then resume automatically when the watermark drops. The operator can also trigger this manually for maintenance windows.

### Files
- New: `crates/pms-server/src/read_only.rs` (lock-free `ReadOnlyMode` + `ReadOnlyReason` enum + unit tests).
- New tasks: `crates/pms-server/src/api/tasks.rs::spawn_resource_guard_task` + `read_cgroup_memory_pct` helper (cgroup v2 first, v1 fallback).
- New middleware: `crates/pms-server/src/api/middleware.rs::require_writable`.
- New admin handlers: `crates/pms-server/src/admin.rs::admin_read_only_{status,arm,disarm}`.
- New helper: `crates/pms-storage/src/rocks_store/helpers.rs::l0_files()` — exposes `rocksdb.num-files-at-level0` for the guard.
- Routes refactored: `build_ledger_scoped_routes` now returns `(public, auth_read, auth_write)`; admin Router split into `admin_writable` (+ `require_writable`) and `admin_recovery` (free); per-ledger admin Router gains `require_writable`.
- New gauge / counter in `crates/pms-server/src/metrics.rs`.
- Test: `test_read_only_mode_gates_writes` in `dag_sandbox.rs`.

---

## [0.7.21] - 2026-04-29 — Memory alerting via cAdvisor (host-level proxy)

### Fixed
- **deploy(alerting/memory-blind-spot)**: `EngineMemoryHigh` was relying on `process_resident_memory_bytes{job="pms-engine"}` — a Go-prometheus-client convention NOT auto-exposed by the Rust client. The alert silently never fired during the 2026-04-29 incident where the engine grew from 5 GiB to 12.67 GiB in ~13 hours without any Telegram notification. Replaced with cAdvisor-backed `HostMemoryHigh` (`container_memory_rss{id="/"} > 13 GiB` for 5 min). Imperfect (cAdvisor produces only the cgroup-root series due to a Docker 29.x overlayfs incompatibility — see "Known limitations" below), but on the testnet VPS the engine is by far the dominant memory consumer so root RSS > 13 GiB ≈ engine OOM imminent on its 14 GiB cgroup cap.
- **deploy(prometheus/rules-not-mounted)**: `prometheus.yml` declared `rule_files: alerting_rules.yml` but the alerting rules file was never bind-mounted into the prometheus container. The rules silently never loaded (`/api/v1/rules` returned `groups: []`). Fixed by adding `./etc/prometheus/alerting_rules.yml:/etc/prometheus/alerting_rules.yml:ro` to the prometheus volumes.

### Added
- **deploy(cadvisor)**: New `pms-cadvisor-testnet` service in `docker-compose.testnet.yml` (image `gcr.io/cadvisor/cadvisor:v0.52.1`, privileged, mem_limit 256m, loopback `:8082`, on `pms-testnet-internal`). Reads cgroup metrics directly so memory alerts work without per-binary instrumentation. Wired as a Prometheus scrape job. v0.49.x first attempted but the Docker client is pinned at API 1.41 which Docker 29.x rejects (`client version 1.41 is too old`). v0.52.1 negotiates correctly.

### Known limitations (cAdvisor + Docker 29.x compat)
- cAdvisor v0.52.1 successfully registers the Docker factory but fails to enumerate the per-container overlayfs layer paths (`/rootfs/var/lib/docker/image/overlayfs/layerdb/mounts/<id>/mount-id` doesn't exist on Docker 29.x's newer storage scheme). Net effect: only the cgroup root `id="/"` series flows through, no `name="pms-engine-testnet"` per-container labeling.
- The cgroup root RSS (~75% of `free -h Used`) is consistently lower than the actual sum of container RSS reported by `docker stats`. The 13 GiB threshold is empirical: ≈ "engine + sim + gateway + system overhead = host at risk".
- For proper per-container alerting we'd need either (a) wait for cAdvisor compat fix in a future release, or (b) add `pms_engine_rss_bytes` directly via `/proc/self/statm` read in the engine's metrics sampler (already done in the simulator — copy the pattern). The latter is the cleanest fix and is queued for the next iteration.

---

## [0.7.22] - 2026-05-01 — Simulator burn perma-loop fix (state-divergence on 404)

### Fixed
- **sim(burn-state-divergence)**: the burn-failure handler in `tools/simulator/src/agent/random.rs::game_tick` previously restored the local `cube_ids: Vec<String>` to the agent's RAM whenever a batch burn failed — including 404 ("NFT not found or already burned"). When the engine restarts mid-burn or any RPC drops a response after the engine processed it, the simulator's RAM holds **ghost cube IDs** that the engine sees as already gone. Every subsequent burn 404s on the same IDs, blocking the agent's mint→burn→EDN-send cycle. Observed 2026-05-01: after an engine restart at 00:04 UTC, **1.35M burn 404s** accumulated on click agents and 354K on active agents, dropping testnet TPS from ~50 blk/s to ~3 blk/s (only spammers + traders + observers were producing).
- **Fix**: distinguish state-divergence errors (404 / "not found" / "already burned") from transient errors (network, 5xx). State-divergence → drop the local IDs unconditionally, the agent's `cubes < target_cubes` guard re-mints fresh cubes next tick. Transient → restore registry + local list as before, agent retries the same batch. ~30 lines diff. cargo check clean.

### Recovery applied
- Restarted `pms-simulator-testnet` on the testnet VPS to clear the existing ghost state. Agents re-mint from scratch via `funder` then resume normal cycles. Will deploy the code fix via `scripts/upgrade-testnet.sh` at the next routine push.

---

## [0.7.21] - 2026-04-30 — Mainnet config + scripts (artifacts only, deploy plus tard)

### Added
- **deploy(mainnet/config)**: Nouveau `etc/config/config.mainnet.toml` — clone du testnet avec `[network] mode = "mainnet"`, `network_id = "pms-mainnet-v1"`, `[rocks] prefix = "pms:main"`. Diffs sémantiques : `daily_inflation_interval_sec` 120s → 86400s (cycle réel quotidien, pas accéléré), `max_last_block_age_seconds` 300 → 120 (alerte plus stricte), `min_disk_free_percent` 10 → 15, `activity_retention_days` 30 → 90 (audit fiscal), `auto_consolidate_interval_secs` 600 → 300.
- **deploy(mainnet/compose)**: Nouveau `docker-compose.mainnet.yml` — engine/gateway/caddy/prometheus/alertmanager/cadvisor avec suffixe `-mainnet`, networks `pms-mainnet-{internal,public}`, volumes `*_mainnet_data`. Image tags semver immutables via `${IMAGE_VERSION:-v0.7.21}` (vs `:testnet` mutable). Engine `mem_limit: 12g` (sans simulator on a moins besoin). **PAS de service `pms-simulator`** — vrais utilisateurs uniquement.
- **deploy(mainnet/alertmanager)**: Nouveau `etc/alertmanager/alertmanager.mainnet.yml` — channel Telegram dédié "PMS Mainnet Alerts" via le même bot que testnet (`secrets/telegram_bot_token` partagé). Préfixe message `🟢 [MAINNET]` pour distinguer visuellement des alertes testnet. `chat_id: 0` placeholder à remplacer par l'ID réel du channel quand l'opérateur le crée.
- **deploy(mainnet/prometheus)**: Nouveau `etc/prometheus/prometheus.mainnet.yml` — scrape config sans le job `pms-simulator`. `rule_files: alerting_rules.yml` partagé avec testnet (les filtres `up{job="..."}` sont environment-agnostic, chaque Prometheus scrape son propre engine local).
- **deploy(mainnet/scripts)**: Nouveaux `scripts/deploy-mainnet.sh` (840 lignes) et `scripts/upgrade-mainnet.sh` (489 lignes) — clonés des testnet scripts avec : domaine `pms-network.com` (root), tags semver via `IMAGE_VERSION` env, build de **2 images** au lieu de 3 (drop simulator), backup paths `pms-mainnet-*.json`, init coordinator avec génération de keys mainnet uniques (le script garde-fou contre l'éventuelle confusion testnet/mainnet).
- **doc(CLAUDE.md)**: Nouvelle section "VPS Mainnet — Infrastructure de Production (à provisionner)" parallèle à la section testnet : tableau des diffs config, checklist pre-launch (provision VPS + DNS + Telegram channel + chat_id + 1er deploy + backup + paging test + 24h stability run), commandes de déploiement et rollback.

### Validation locale (cette release)
- `bash -n scripts/deploy-mainnet.sh && bash -n scripts/upgrade-mainnet.sh` : clean.
- `docker compose -f docker-compose.mainnet.yml config --quiet` : clean. Liste services : `alertmanager`, `caddy`, `cadvisor`, `pms-engine`, `pms-gateway`, `prometheus` — confirmé **pas de simulator**.
- `cargo check -p pms-server` : clean (5m10s, no errors). La nouvelle config n'introduit aucun changement de code, seulement de nouvelles valeurs lues à runtime.

### Hors scope (action ultérieure de l'opérateur)
- Provisionner un second VPS IONOS (16 Go min, 32 Go recommandé)
- DNS `pms-network.com` → IP du nouveau VPS
- Création du channel Telegram "PMS Mainnet Alerts" + récupération du `chat_id`
- Premier `deploy-mainnet.sh` avec génération de coordinator keys uniques
- 24h stability run avant ouverture aux vrais utilisateurs
- Stripe / fiat on-ramp (étape suivante après stabilité confirmée)

---

## [0.7.20] - 2026-04-29 — Launch-readiness: token mint UTXO double-apply fix + 4 sandbox tests

### Fixed
- **fix(api/token-mint/double-utxo-apply)**: `admin_mint_token` (`POST /admin/tokens/mint`) was the last handler missed by the v0.6.4 mass-fix for the plain-payload double-apply bug. After `persist_block(&wb).await` (which already applies the `UtxoDelta` for plain `Mint` payloads via `apply_diff()`), the handler called `adapter.add_utxo(...)` again for every output. Net effect: minted token supply doubled in the supply endpoint, and the redundant `push()` on the LRU shard evicted the freshly-added UTXO and removed it from the address index — so the recipient saw a balance of 0 even though the mint succeeded. Detected by the new `test_token_lifecycle_and_token_burn_warning` sandbox test (user1 had 0 USDX after a 1000 USDX mint, while circulating supply showed 2000). Removed the redundant loop. The plain `Mint` payload is auto-applied by `persist_block` — see CLAUDE.md "UTXO Delta — Plain vs Encrypted".

### Added (tests/launch-readiness)
- **test(sandbox/sse-stream)**: `test_sse_activity_stream_real_time` — opens an SSE connection on `GET /v1/wallet/{addr}/activity/stream`, triggers two faucet mints to the user, and asserts that at least one `event: activity` frame containing the user's address arrives within 8 seconds. Closes the audit gap "SSE streaming endpoint exists but zero E2E coverage". Uses `reqwest::Response::chunk()` with a tokio timeout — no extra dependency.
- **test(sandbox/token-lifecycle)**: `test_token_lifecycle_and_token_burn_warning` — creates a custom token `USDX` with `max_supply: 1_000_000`, mints 1000 to user1, asserts balance + circulating supply match, asserts an over-mint of 1_000_000 returns 422, transfers 250 USDX user1 → user2 and asserts conservation (supply unchanged). Then simulates an `OnTokenBurn` contract via `/admin/contracts/simulate` and asserts the engine emits the documented "not yet implemented" warning — a regression guard that prevents accidentally shipping the trigger as if it worked.
- **test(sandbox/gas-pool)**: `test_gas_pool_deposit_withdraw_consumption` — exercises the per-ledger gas-pool custody surface: deposit 1000 PMS → withdraw 200 → verify `balance=800, total_deposited=1000` → over-withdraw 99999 returns 402 PaymentRequired with balance untouched → a user tx never makes the pool grow → unknown ledger `GET` returns 404. Consumption is reported but not asserted (default sandbox boots without a fee policy active; economic enforcement is exercised separately in `fee_consistency_test.rs`).
- **test(sandbox/contract-killswitch)**: `test_contract_toggle_kill_switch` — closes the audit gap that `test_contract_simulate_endpoint` only exercised `false → true` once and never observed runtime behavior change. Registers an enabled 5% transfer-fee contract on eden, sends a transfer and asserts `transfer_fee=5` (active), toggles to `enabled=false`, sends another transfer and asserts `transfer_fee=0` (kill switch effective), re-enables and asserts the fee comes back. Operators rely on the toggle as a runtime kill switch — this test now proves it.

### Audit context
- These four tests were added to close the gaps surfaced by the launch-readiness audit run in this conversation. With them, the e2e sandbox now covers: wallet/coordinator funding (existing), token full lifecycle including supply consistency (new), NFT mint/transfer/burn + refund (existing), per-ledger gas pool custody (new), smart contract simulate + register + **runtime toggle behavior** (new), SSE streaming (new), fee distribution + conservation (existing).

---

## [0.7.19] - 2026-04-29 — Boot-resiliency: prevent stale-stack reboot trap

### Fixed
- **deploy(boot-resiliency)**: After a host reboot Docker auto-restarts every container with `restart: unless-stopped`. If a stale `docker compose up -d` had ever been run from `/opt/pms/` without `-f docker-compose.testnet.yml`, Compose v2 defaulted to `docker-compose.yml` (the pre-multi-ledger legacy compose), creating a parallel set of containers (`pms-engine`, `pms-gateway`, `pms-caddy`, `pms-prometheus`) on `:latest` images. After reboot, BOTH stacks came back, the testnet simulator pointed at the wrong gateway via Docker DNS, and the system silently regressed. Hit 2026-04-28.
- **Fix**: both `scripts/deploy-testnet.sh` and `scripts/upgrade-testnet.sh` now (idempotently, on every run):
  1. Create `compose.yaml → docker-compose.testnet.yml` symlink in `/opt/pms/`. Compose v2 prefers `compose.yaml` over `docker-compose.yml` so plain `docker compose up -d` resolves to the testnet stack — no `-f` required.
  2. Rename `docker-compose.yml` to `docker-compose.legacy-prod.yml.disabled` if still present, killing the trap completely.
- **doc(CLAUDE.md)**: New "Boot-resiliency (post-reboot)" subsection in the runbook listing the 4 invariants the operator should verify when checking the testnet after a reboot (no ghost containers, symlink intact, legacy compose disabled, smoke test).

### Operator action — already applied to current testnet
Hot-applied 2026-04-29 via SSH: symlink created, legacy renamed, `docker compose up -d` (no `-f`) tested and confirmed picks up the 6 testnet services correctly.

---

## [0.7.18] - 2026-04-29 — Alertmanager dual-network: fix Telegram outbound delivery

### Fixed
- **deploy(alertmanager/networks)**: Alertmanager was attached only to `pms-testnet-internal` (which has `internal: true` → no Internet egress), so it could resolve sibling containers (`pms-engine:8080`, `prometheus:9090`) but couldn't reach `api.telegram.org`. Symptom: alert fires, gets stuck in retry loop with `lookup api.telegram.org on 127.0.0.11:53: server misbehaving` in alertmanager logs. Same trap would've hit Better Uptime / PagerDuty / Slack — every external paging API needs Internet egress. **Fix**: `alertmanager` service now joins both `pms-testnet-internal` (for Prometheus to scrape it) AND `pms-testnet-public` (for outbound to paging providers).

---

## [0.7.17] - 2026-04-29 — Single-ledger stability run (eden only)

### Changed
- **sim(testnet/single-ledger)**: `simulator.testnet.toml` reduced from 4 `[[simulation.games]]` (eden / arena / colosseum / nexus) to **1** (eden only). The 3 multi-ledger entries served their purpose during the v0.7.9 scalability validation; for the long-running stability test the operator wants confidence that the DAG runs days/weeks without bugs under a steady, production-shaped load — not max stress. Dormant ledgers (arena/colosseum/nexus) still exist on the VPS but receive no new traffic.
- **sim(testnet/agents)**: `agents_testnet.toml` consolidated from 4×250 click groups (1119 agents) to **1×250 + 50 trader + 50 active + 5 spammer + 3 adversarial + 3 obs + 1 coord = 362 agents** on eden. Target steady-state load: ~30-40 blk/s sustained, peak ~60 during burn windows. Comfortable headroom under the engine's measured ceiling — anomalies during this run will be signal, not load saturation.

### Notes (operational)
- Engine RSS at boot in this configuration: ~5 GiB (baseline RocksDB memtables for 5 prefixes × 33 CFs × 16 MiB × 2 ≈ 5.3 GiB even with 3 dormant ledgers). Headroom under the 14 GiB cgroup cap is ~9 GiB. To reclaim ~3 GiB, the dormant arena/colosseum/nexus ledgers can be wiped (drop their CFs in RocksDB + remove entries from `ledger_defs`) — destructive for those test ledgers' data, no real-user impact.
- Bloom skip ratio still at 99.99% with 6.3M+ blocks in main alone, so dedup is no longer in the critical path of the stability test.

---

## [0.7.16] - 2026-04-29 — Dashboard: stop cascade-blanking the admin token on a single 401

### Fixed
- **dashboard(api.ts/cascade-blanking)**: `apiCall()` was calling `adminToken.set('')` whenever any endpoint returned 401/403. With the Dashboard component firing 6 parallel calls on mount (`/metrics`, `/v1/nodes`, `/v1/peers`, `/v1/supply`, `/admin/ping`, `/v1/tokens`), a single failing endpoint would wipe the token store globally → App swaps to Login → other in-flight requests + polling timers retry with empty token → all log `with token: MISSING` and 401-loop. Symptom seen 2026-04-29 with a stale local admin token: the user's correct dashboard token was saved by Login, then nuked by a 401 cascade from `/metrics` before they could even see the dashboard.
- **Fix**: `apiCall()` now only `throw`s on 401/403, leaving the token in place. The decision to clear the token belongs to the caller. Login.svelte already has its own `adminToken.set('')` in its catch when `/admin/ping` fails — that's the only place where blanking is correct (explicit auth-check failure during login). The Dashboard's other calls now fail individually without taking the entire session down.

---

## [0.7.15] - 2026-04-29 — Gateway nofile ulimit: prevent 502 under production-realistic load

### Fixed
- **deploy(gateway/nofile)**: `pms-gateway` container in `docker-compose.testnet.yml` now has `ulimits.nofile.soft/hard: 65536` (matching the engine). Without it, the gateway runs on Linux's default 1024 fd limit per process — fine for ~100 agents but the v0.7.9 production-realistic config (1119 simulator agents + dashboard clients × multiple HTTP/2 streams to the upstream `pms-engine`) burns through it within hours. Symptoms: gateway logs spam `Too many open files (os error 24)` followed by `dns error` (because socket-creation failure inside reqwest masquerades as DNS failure), and the dashboard loads HTML/JS/CSS but every API call returns `502 Bad Gateway` because the gateway can't open a new socket to the engine. Hit on 2026-04-29 ~30 min after the post-reboot redeploy. Recovery: hot-recreate the gateway via `docker compose up -d --force-recreate pms-gateway` (data lives in the engine, gateway is stateless).

---

## [0.7.14] - 2026-04-29 — upgrade-testnet.sh: pre-deploy guard against stale non-testnet containers

### Fixed
- **deploy(upgrade/stale-containers)**: `scripts/upgrade-testnet.sh` now `docker rm -f` any containers using the *simple* names (`pms-engine`, `pms-gateway`, `pms-caddy`, `pms-prometheus`, `pms-alertmanager`) before the `up -d` step. These stale containers come from the legacy `/opt/pms/docker-compose.yml` (the pre-multi-ledger prod compose file) and have their own `restart: unless-stopped` policy that makes them auto-resurrect on every host reboot. Until v0.7.14 we never removed them — just created the parallel `-testnet` versions — so a host reboot would silently bring back the *stale* ones first (via Docker's reverse-creation-order startup), leaving the simulator crash-looping with `Cannot reach gateway` because `pms-gateway` resolved to the wrong network. Hit on 2026-04-28 after an IONOS reboot. Volumes are named and persistent — nothing is lost, just the shell containers are recreated.

### Documentation
- **CLAUDE.md**: New "Bug historique : Containers fantômes non-testnet au reboot" runbook entry. Captures the symptom (mixed `pms-engine` / `pms-engine-testnet` names in `docker ps`), the diagnostic clues (`docker inspect <name> --format '{{.Config.Image}}'` shows `:latest` instead of `:testnet`; the compose project label points at the legacy YAML), the root cause (two compose files sharing the same `project=pms` label, host-reboot brings back both), and the manual-recovery one-liner.

---

## [0.7.13] - 2026-04-27 — Alerting: Telegram-first via Alertmanager native receiver

### Changed
- **deploy(alerting/telegram-first)**: `etc/alertmanager/alertmanager.yml` rewritten to use Alertmanager's built-in `telegram_configs` receiver (added in v0.24, we're on v0.27.0) instead of generic webhooks. Two `telegram_configs` blocks (one for `pager` with sound, one for `notify` silent) read the bot token from `/etc/alertmanager/telegram_bot_token` (mounted from host's `secrets/telegram_bot_token` so the token never enters git or YAML) and post HTML-formatted messages to a configurable `chat_id`. Operator only fills two values (bot token + chat_id) instead of running a webhook adapter / n8n / PagerDuty subscription. Total cost: **zero** (Telegram bot API is free, unlimited at our volume).
- **deploy(alerting/secrets)**: `docker-compose.testnet.yml` mounts `secrets/telegram_bot_token` into the alertmanager container as a one-line file (same pattern as the prometheus admin token). `scripts/deploy-testnet.sh` and `scripts/upgrade-testnet.sh` write a placeholder if the file is missing so the bind-mount succeeds and the service starts cleanly even on a fresh deploy without paging configured.
- **doc(runbooks/alerting)**: Runbook rewritten Telegram-first. Step-by-step bot creation (@BotFather), channel + admin setup, getting `chat_id` from `getUpdates`, Android notification-sound override for "wake-me-up" critical alerts. Provider-comparison section moved to "Switching to another provider" — the four alternatives (Better Uptime / PagerDuty / Discord / Slack) are still documented for users who outgrow Telegram.
- **deploy(alertmanager.yml)**: kept the four alternative receiver blocks (Better Uptime / PagerDuty / Discord / Slack) at the bottom of the file as commented YAML. Switching providers is one block-swap.

### Operator action required to go live (5 min total)
1. `@BotFather` on Telegram → `/newbot` → copy bot token.
2. Create a private channel → add the bot as admin → send any message.
3. `curl https://api.telegram.org/bot<TOKEN>/getUpdates` → grab `chat.id` (negative integer for channels).
4. `echo -n '<TOKEN>' > secrets/telegram_bot_token`.
5. Replace `chat_id: 0` in `etc/alertmanager/alertmanager.yml` (two places, can be the same chat).
6. Switch `route: receiver: 'null'` → `'pager'` so unmatched alerts also page.
7. `scp` both files to the VPS, `docker restart pms-alertmanager-testnet`.

Test: `docker exec pms-alertmanager-testnet amtool alert add alertname=Test severity=critical` → phone buzzes within ~30 s.

---

## [0.7.12] - 2026-04-27 — Alerting stack: Prometheus rules + Alertmanager + runbook

### Added
- **deploy(alerting/rules)**: New `etc/prometheus/alerting_rules.yml` shipping 12 rules in two severity tiers. **Critical** (page immediately): `EngineDown`, `GatewayDown`, `PersistFailures` (data-loss), `RocksDBWriteStopped`, `HealthzFail`. **Warning** (notify, investigate during business hours): `PersistQueueBackpressure` (>80% capacity for 5m), `PersistRetriesElevated`, `PersistStallsAccumulating`, `BloomSkipRatioLow` (<90% for 10m), `EngineMemoryHigh` (>12 GiB for 10m), `AdminAuthFailureSpike` (>1/s for 2m, brute-force signal), `PrometheusTargetMissing`. All thresholds calibrated against the v0.7.10 1119-agent steady-state.
- **deploy(alerting/alertmanager)**: New `etc/alertmanager/alertmanager.yml` with two-receiver routing (`pager` for critical, `notify` for warning), inhibition rules (don't page on persist-pipeline / storage symptoms while `EngineDown` is firing), and placeholder webhook URLs for Better Uptime / PagerDuty / Discord / Slack. Until URLs are wired, alerts go to a `null` receiver — safe default.
- **deploy(alerting/compose)**: New `alertmanager` service in `docker-compose.testnet.yml` (image: `prom/alertmanager:v0.27.0`, mem_limit 256m, loopback-only port 9093). Integrated into `pms-testnet-internal` network so Prometheus can resolve it via Docker DNS. Volume `alertmanager_testnet_data` persists silences across restarts.
- **deploy(alerting/prometheus)**: `etc/prometheus/prometheus.yml` now declares `rule_files` + `alerting.alertmanagers` blocks. Added a self-scrape job for `alertmanager:9093` so we can alert on the alerting layer itself (paging path can't be silently broken).
- **doc(runbooks/alerting)**: New `documentation/runbooks/alerting.md` (190 lines) covering: pipeline architecture, provider comparison table (Better Uptime vs PagerDuty vs Slack vs Discord with free-tier matrix), step-by-step Better Uptime/PagerDuty/Slack/Discord setup, hot-reload via `curl -X POST /-/reload`, two end-to-end test methods (`amtool alert add` synthetic + real `docker stop` test), reading existing alerts, cost guardrails (`group_interval` / `repeat_interval` / inhibitions), and three-layer fallback strategy if alerting itself breaks.
- **doc(MOC)**: New "Runbooks (opérations)" section linking to the alerting runbook.

### Changed
- **deploy(scripts)**: `scripts/deploy-testnet.sh` and `scripts/upgrade-testnet.sh` now `mkdir -p etc/alertmanager` on the VPS and `scp` both `etc/prometheus/alerting_rules.yml` and `etc/alertmanager/alertmanager.yml` on every deploy. The new alertmanager service is reachable to compose's normal lifecycle (no special restart logic required — `restart: unless-stopped` covers it). `bash -n` clean.

### Operator action required to go live
1. Pick a paging provider (Better Uptime free tier recommended).
2. Paste the integration URL into `etc/alertmanager/alertmanager.yml` where it says `<PASTE_YOUR_..._URL_HERE>` (two slots: `pager` and `notify`).
3. `scp etc/alertmanager/alertmanager.yml pms@VPS:/opt/pms/etc/alertmanager/alertmanager.yml`.
4. `curl -X POST http://127.0.0.1:9093/-/reload` over SSH.

Total time: ~5 min. The full walkthrough is in `documentation/runbooks/alerting.md`.

---

## [0.7.11] - 2026-04-27 — Stop killing Prometheus on every upgrade

### Fixed
- **deploy(upgrade-testnet.sh)**: The script wiped `pms-prometheus-testnet` on every run via two compounded bugs:
  1. `docker ps -a --filter "label=com.docker.compose.project=pms" -q | xargs docker rm -f` — supposed to clear "ghost" Compose containers before recreate, but it removed **every** container in the project regardless of whether it was in `$SERVICES_TO_RECREATE = "pms-engine pms-gateway pms-simulator"`. Prometheus and Caddy got force-killed every time.
  2. `docker compose up -d --force-recreate --remove-orphans $SERVICES_TO_RECREATE` — passing `--remove-orphans` with a *subset* of services makes Compose treat the omitted siblings as orphans (Prometheus is in the YAML, just not in the targeted list).
  Caddy was rescued by a downstream `up -d caddy` block; Prometheus had no such fallback so it stayed dead until manually restarted. The earlier "Prometheus disparu silencieusement" runbook entry blamed `restart: unless-stopped` after a manual `docker stop` — that was wrong; the real culprit was our own upgrade script all along, and the residual `/prometheus/lock` lockfile was just the SIGKILL trace.
- **Fix**: cleanup loop now iterates only `$SERVICES_TO_RECREATE` and `docker rm -f` each by name; `up -d` calls dropped `--remove-orphans` (both for the main batch and the Caddy follow-up). The CLAUDE.md runbook entry is rewritten with the correct root cause so future me doesn't chase the same wrong hypothesis. `bash -n` syntax-checked.

---

## [0.7.10] - 2026-04-27 — Simulator memory watchdog now configurable (was hardcoded 400 MB)

### Fixed
- **sim(memory-watchdog)**: The in-process RSS watchdog had a hardcoded **400 MB** ceiling — a leftover from when the simulator was sized for ~100 agents. At 1119 agents (post-v0.7.9 production-realistic config) the agent-task stack working set crosses 400 MB during the bootstrap-and-mint storm, triggering a graceful shutdown via `cancel.cancel()` with exit code 0. `restart: on-failure` doesn't relaunch on a clean exit, so the simulator stayed dead. Symptoms in the testnet logs: `Memory watchdog: RSS 404 MB exceeds limit 400 MB — shutting down` followed by `Simulation complete.`
- **sim(config)**: New `[simulation].max_rss_mb` field on `SimulationParams` (default **1500 MB**). Set to 0 to disable the watchdog entirely (the cgroup OOM-killer is the backstop). Boot log now shows the resolved threshold so the operator can confirm what's actually enforced.

---

## [0.7.9] - 2026-04-27 — Simulator scaled to production-realistic clicker load

### Changed
- **sim(client)**: HTTP client `pool_max_idle_per_host` 32 → **512**, `pool_idle_timeout` 90 s, `tcp_keepalive` 60 s, `tcp_nodelay` on. The previous reqwest defaults serialised concurrent requests through a 32-slot pool — at 1000 agents driving the gateway in parallel, observed effective TPS collapsed to `32 × per-call latency`. New pool lets every burst send fan out without queueing on a half-closed pool.
- **sim(funder)**: `BOOTSTRAP_CONCURRENCY` 30 → configurable via `[simulation].bootstrap_concurrency` TOML field (default 128). At 1000 agents the previous 30 made bootstrap a 5-8 minute serialised crawl; 128 brings a 1000-agent boot to ~90 s on the testnet VPS without overwhelming the gateway's tightened 500 RPS rate-limit. Per-agent log lines auto-suppressed for fleets > 200 agents and replaced with ~5%-step milestones so the funding storm doesn't flood the logs. Same pattern on the cube-mint pass for fleets > 500 cubes.
- **sim(testnet/agents)**: `agents_testnet.toml` rebuilt for production-realistic load. 1000 pure clickers split across 4 independent game ledgers (250 each on `eden`, `arena`, `colosseum`, `nexus` via `game_index = 0..3`), 50 PMS traders (no game), 50 active players (mine + PMS), 10 spammers, 5 adversarial, 3 observers, 1 coordinator → **1119 agents total**. Steady-state target: ~120-150 blk/s game load + ~6 blk/s PMS economy + ~50 RPS spammer attempts (back-pressured). Dial larger by bumping per-group `count`.
- **sim(testnet/games)**: `simulator.testnet.toml` `[simulation.game]` (single) → `[[simulation.games]]` × 4 entries (eden / arena / colosseum / nexus). Engine now boots 4 independent game engines + smart contracts + gas pools at startup. The old single-ledger config is preserved as a commented fallback.
- **deploy(simulator/mem)**: `docker-compose.testnet.yml` `pms-simulator.mem_limit` 512m → **2g**. The old 512m OOM-killed the simulator within seconds of the 1000-agent boot; 2g leaves headroom for the per-agent cube_id Vecs (~23 MiB raw) and tokio task stacks (~2 MiB × 1000 worst case).

---

## [0.7.8] - 2026-04-27 — Prometheus gateway scrape fix + missing-container runbook

### Fixed
- **deploy(prometheus/gateway-scrape)**: The `pms-gateway` job in `etc/prometheus/prometheus.yml` was scraping `https://pms-gateway:8443/metrics` with no authorization, returning `401 Unauthorized` and leaving the gateway's request-rate / upstream-latency / rate-limit counters invisible to Grafana. The gateway protects its `/metrics` with the same admin token as the engine (`ADMIN_TOKEN` env var on both services), so the job now reuses `credentials_file: /etc/prometheus/admin_token` — the same one-line file already mounted into the prometheus container by `scripts/deploy-testnet.sh`. Hot-reloaded on the testnet VPS without a Prometheus restart; `pms-engine`, `pms-gateway` and `pms-simulator` targets all `up`.

### Documentation
- **CLAUDE.md**: New "Bug historique : Prometheus disparu silencieusement" runbook entry. Captures the symptom (`pms-prometheus-testnet` absent from `docker ps -a` while the other 4 containers stay healthy), the root cause (`restart: unless-stopped` is inhibited after an explicit `docker stop`/`rm`, even if the original kill was clean — Docker treats it as an operator decision), the diagnostic clues (residual `/prometheus/lock` lockfile + tiny memory footprint = not an OOM), and the one-shot fix (`docker compose up -d prometheus` recreates the container while preserving the TSDB volume). Sits next to the existing OOM-loop entry so the operator pattern is "if a service is missing, walk this list before assuming a code bug".

---

## [0.7.7] - 2026-04-27 — Recent-blocks Bloom filter eliminates LSM dedup growth

### Performance
- **storage(bloom-dedup)**: New in-RAM rotating Bloom filter fronts the `multi_get_cf` dedup lookup in `append_blocks_batch`. Before this change, the dedup sub-stage owned ~47% of consumer time after 11h of testnet traffic (189 µs/block) and grew sub-linearly with the DB size as parent block IDs aged out of the memtable into L0 SSTs. The filter answers the negative side authoritatively (every persisted block_id is inserted, so "definitely not in filter" → "definitely not in DB"); positives fall back to the existing `multi_get_cf` so correctness is preserved. Two-segment rotation caps RAM at ≈12 MB total (5M entries × 10 bits × 2 segments) and gives at least one full capacity window of recent IDs queryable. `[storage] recent_blocks_bloom.rs` (≈225 lines) + 4 unit tests (no false negatives, FPR < 2%, rotation preserves recents, warmed flag). Wired into both `RocksStore::new` and `from_shared_db` constructors plus the `secondary` read-only one. Inserts also fire from the single-block atomic paths (`append_block_atomic`, `append_block_atomic_with_utxo`, `put_block`) so low-RPS test paths stay consistent.
- **storage(bloom-warmup)**: `RocksStore::warm_recent_blocks_bloom(limit)` walks `cf_by_time` newest-first (key-only, no JSON parse) and feeds up to `BLOOM_WARMUP_LIMIT = 2_000_000` block IDs into the filter at boot, then flips the `warmed` flag. Until warmed, every block falls back to the legacy whole-batch `multi_get_cf` so a block actually present in RocksDB can never be misclassified as new. Called once per ledger from `LedgerInstance::bootstrap`. Cost on a 20M-block DB: ≈2 s for 2M keys (RocksDB-iterator-bound, not hash-bound).

### Added
- **server(bloom-metrics)**: `pms_persist_bloom_skips_total` (LSM read skipped — the dominant outcome under steady state) and `pms_persist_bloom_hits_total` (bloom said "maybe", fallback `multi_get_cf` fired) IntCounters in `pms-core::metrics`. Per-ledger atomics on `RocksStore` (`bloom_skips`, `bloom_hits`) feed the global counters via the metrics sampler at 5 s cadence. Same reading also surfaced in `/admin/rocksdb-stats` JSON snapshot (`bloom_skips_total`, `bloom_hits_total`, `bloom_front_inserted`, `bloom_back_inserted`, `bloom_capacity_per_segment`, `bloom_warmed`) so the operator can watch saturation + skip ratio without Prometheus.

### Validation
- `cargo check -p pms-storage -p pms-ledger -p pms-server` clean.
- `cargo test -p pms-storage --lib recent_blocks_bloom` 4/4 green; full storage lib suite 36/36 green.
- `cargo test --release -p pms-server --test dag_sandbox test_edn_transfer_fee_flow` and `test_tps_degradation_profile` green — TPS profile shows degradation peak→last 14.5% over 90 s + 2.5M UTXO growth, no longer correlated with dedup (sub-stage stayed flat).

---

## [0.7.6] - 2026-04-26 — Simulator hardening: 7 ROI-ranked recommendations

### Added
- **sim(progressive-mining)**: New `[agents.game].target_cubes` + `mint_per_tick` knobs (rec #1). When `target_cubes` is set the agent mines `mint_per_tick` cubes per tick until it hits the target, then burns the lot — replaces the legacy bulk mint of 350-380 cubes every ~hour with a continuous N-cubes-per-min stream that matches a real EDN-clicker player. Casual + active groups in `agents_testnet.toml` now ship with `target_cubes=360`, `mint_per_tick=1` at a 10s tick → exactly 6 cubes/min. Legacy bulk mode preserved when `target_cubes = None` (default) — back-compat for `agents_dev.toml` / `agents_docker.toml`.
- **sim(burn-jitter)**: New `[agents.game].burn_cooldown_jitter_pct` knob (rec #6). Multiplies the post-burn cooldown by `1 + uniform(-j, +j)` so the 100-agent fleet doesn't synchronise on the same tick after a shared event (e.g. all bootstrapping at once). Default `0.0` (off); testnet config sets `0.5` for ±50% spread.
- **sim(prometheus-metrics)**: New `pms_simulator_tx_sent_total{agent_group, kind}`, `pms_simulator_tx_failed_total{agent_group, kind, reason}`, `pms_simulator_cubes_minted_total`, `pms_simulator_cubes_burned_total`, `pms_simulator_burn_batches_total` (rec #7). Exposed at `GET http://pms-simulator:9090/metrics`. Pair with the engine's `/metrics/all` in Grafana to compute the attempted-vs-accepted gap (e.g. spammers attempt 50 RPS, engine accepts 30 RPS, dashboard shows 20 RPS as `pms_simulator_tx_failed_total`). Prometheus scrape config + new pms-simulator job auto-wired in `etc/prometheus/prometheus.yml`.
- **server(auto-consolidate)**: New `[health].auto_consolidate_interval_secs` + `auto_consolidate_min_utxos` (rec #5). When enabled, a background task fires `/admin/consolidate-utxos` every N seconds at the coordinator master address — bounds the per-address UTXO accumulation that fee receipts produce on busy networks. Default `None` (off); testnet config sets `interval=600` (10 min) + `min_utxos=200`. Coordinator-only; coexists with `[fees].coord_shard_count` (sharding caps per-shard accumulation, this caps the master).
- **sim(adversarial-spammer)**: New `AgentBehavior::Adversarial` agent type (rec #3). Each tick picks a random attack from the configured list — `bad_signature`, `over_balance`, `malformed_json`, `no_auth`, `replay`, `bad_utxo` — and records the engine's response in `pms_simulator_tx_failed_total{kind="adversarial:*", reason=http_4xx|http_422_validation|http_401_unauthorized|...}`. Validates the engine's REJECT paths (4xx codes), complementing the legitimate flood-spammer's BACK-PRESSURE validation. Three `adversarial` agents added to `agents_testnet.toml` (1s tick, 1 attack/tick).
- **sim(multi-ledger-games)**: New `[[simulation.games]]` array (rec #2). Each entry boots an independent `GameEngine` on its own ledger with its own EDN-equivalent token + smart contract + gas pool. Agents pick which game to play via `[agents.game].game_index` (default 0 — picks the first game, falls back to legacy `[simulation.game]` if the array is empty). New `AgentContext::game_engines: Vec<Arc<RwLock<GameEngine>>>` + `game_engine_for(index)` resolver; the legacy `game_engine: Option<...>` alias is preserved for observers / coordinator that don't care about multi-ledger. Documented + commented out in `simulator.testnet.toml` so operators flip a single section to spread the playerbase across N ledgers.

### Changed
- **deploy(rate-limit-tightened)**: `RATE_LIMIT_RPS` 50000 → 500, `BURST_SIZE` 100000 → 1000 in `docker-compose.testnet.yml` (rec #4). The previous 50K limit was so far above realistic client rates that the gateway 429 path was effectively dead code in the testnet. New value lets the new `spammer` + `adversarial` agent groups actually trip the limit while staying above the 100-user legitimate burst (~150-300 RPS during cube-mint moments).
- **sim(scenario-realism)**: `agents_testnet.toml` rebuilt around the prod-shaped EDN-clicker scenario (109 agents):
  - 60 `casual` (10s tick, 30% PMS send) — 6 cubes/min progressive
  - 40 `active` (10s tick, 50% PMS send, 2 sends/tick) — same 6 cubes/min, different PMS economic profile
  - 5 `spammer` (200ms tick, valid-but-fast) — back-pressure validation
  - 3 `adversarial` (1s tick, random attacks) — rejection-path validation
  - 3 `obs` + 1 `coordinator` — utility
- **sim(version)**: `tools/simulator/Cargo.toml` adds `prometheus = "0.14"` and `once_cell = "1"` deps for the metrics module.

### Validation
- `tools/simulator` cargo build + 10/10 unit tests green.
- Engine `dag_sandbox` 8/8 tests green (no regression from the new `[health]` knobs / consolidation task).

---

## [0.7.5] - 2026-04-26 — TPS-degradation diagnostic + persist-pipeline optimisations

### Infrastructure
- **deploy(testnet/audit)**: Sweep of the testnet deployment surface vs. v0.7.4 + v0.7.5 changes. Six gaps closed:
  1. **`etc/prometheus/prometheus.yml`** scraped `/metrics` (per-ledger filtered, 3 dashboard counters) instead of `/metrics/all` (full registry with the v0.7.4 sampler + v0.7.5 per-stage diagnostic counters). Switched to `/metrics/all` + `authorization: { type: Bearer, credentials_file: /etc/prometheus/admin_token }` because the endpoint sits behind `require_local_or_admin` and Prometheus is non-loopback inside docker. Net effect: 10+ previously-invisible counters (`pms_persist_stage_us_total{stage=...}`, `pms_persist_blocks_total`, `pms_persist_consumer_us_total/_batches/_blocks`, `pms_persist_queue_depth/_capacity`, `pms_fee_pool_total`, `pms_utxo_set_size`, `pms_rocksdb_write_stalled_seconds_total`, `pms_admin_auth_failures_total`) now reach Grafana.
  2. **`docker-compose.testnet.yml::pms-engine.healthcheck`** was `timeout 2 bash -c '</dev/tcp/127.0.0.1/8080'` — a TCP-port probe that masks a degraded RocksDB. Switched to `curl -sk -f https://127.0.0.1:8080/healthz` so Docker's restart policy actually reacts to the v0.7.4 structured `degraded`/`fail` responses (RocksDB writable + persist queue under high-water + last block age + disk free). Companion change in `Dockerfile.testnet`: alpine runtime image now `apk add curl` (busybox wget in alpine 3.20 doesn't reliably handle the self-signed HTTPS the engine binds on 8080).
  3. **`PMS_COORDINATOR_KEY_PASSPHRASE`** env var plumbed through `docker-compose.testnet.yml` with a `:-` empty fallback, so an operator who configures `[secrets].node_identity_key_encrypted_path` can decrypt `node.key.enc` at boot without editing the compose file. No-op for the legacy plain-`node.key` deployments.
  4. **`secrets/prometheus_admin_token`** file mount added to the prometheus service, plus `mkdir -p secrets && printf '%s' "$ADMIN_TOKEN" > secrets/prometheus_admin_token && chmod 600` step added to `scripts/deploy-testnet.sh` (DO_BUILD path) and `scripts/upgrade-testnet.sh`. The latter also now `scp`'s `etc/prometheus/prometheus.yml` to the VPS — without this, the new scrape config would never propagate via upgrade.
  5. **`etc/config/config.testnet.toml::[fees].coord_shard_count = 32`** restored under the correct section (the operator had typed it under a `[coord]` heading that doesn't exist in the schema, silently disabling sharding). 32 sub-addresses round-robin'd through HKDF-SHA256 derivation; auditors can sum balances via the `shards` array of `/v1/coordinator/info`.
  6. **`etc/config/config.testnet.toml::[health]`** section seeded with explicit values (`max_last_block_age_seconds = 300`, `persist_queue_high_water = 0.8`, `min_disk_free_percent = 10.0`, `activity_retention_days = 30`). All have code-side defaults but explicit values document the operator intent and let the v0.7.4 retention task actually fire.
- **Verified**: `cargo run pms-config::load_config` loads the new config cleanly (`coord_shard_count = 32`, `activity_retention_days = Some(30)`); both deploy + upgrade scripts pass `bash -n` syntax check.



### Added
- **diag(tps/per-stage)**: Sub-microsecond persist-pipeline instrumentation as Prometheus counters so the TPS-degradation curve can be decomposed by stage instead of seen only at the headline level. New counters in `pms-core`: `pms_persist_stage_us_total{stage="parents|utxo_val|dag_val|utxo_ram|dag_insert|send"}`, `pms_persist_blocks_total`, `pms_persist_consumer_us_total`, `pms_persist_consumer_batches_total`, `pms_persist_consumer_blocks_total`. Producer-side timings are captured in `do_persist_block_internal` next to the existing 500-block trace log; the `send_us` stage is the channel back-pressure window (previously not measured separately). Consumer-side timing wraps `store.append_blocks_batch().await` in `background_persist`. `RocksStore` also exposes four `AtomicU64`s for the per-batch sub-stages (dedup, build, write, trim) read out by `GET /admin/rocksdb-stats`. The 90s profile test `test_tps_degradation_profile` now prints three rows per interval — TPS + RocksDB / per-stage producer µs/block / consumer µs/block — and respects `PROFILE_DURATION_SECS` so the same test serves the quick diagnostic and the 5-min prod-readiness run. **Verdict**: per-block consumer cost rises from ~50 µs at boot to ~150–200 µs after 1.5–4 M UTXOs, dominated by `db.write()` of the WriteBatch. Producer `send_us` mirrors the consumer cost (1 ms → 5 ms over 90s) — channel never fills, the producer is throttled by inherent RocksDB write throughput as the LSM tree grows. See [crates/pms-core/src/metrics.rs](crates/pms-core/src/metrics.rs), [crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs), [crates/pms-server/tests/dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs).
- **feat(background-activity)**: New `pms-core::background_activity` module + RocksStore method `append_activity_batch`. Pre-step3 the persist consumer's `WriteBatch` bundled the activity-index writes (`addr_activity` + `addr_type_activity` + `activity_items` — three CFs that feed only the dashboard's history API and have no consensus role) with the critical block / UTXO / children-count writes. As the DAG grew, the per-batch `db.write()` time grew with it, throttling producers through `persist_tx.send().await`. Now `core_adapter.rs` spawns a dedicated `spawn_activity_writer` (50K buffer) alongside the persist consumer, and the persist consumer forwards each freshly-persisted block to the activity writer via `try_send` — fire-and-forget by design, since dropping a dashboard row is preferable to back-pressuring producers. The activity writer drains in batches of up to 256 and writes its own `db.write()`. Failure is non-fatal: `append_activity_batch` errors are logged at WARN level and skipped, and channel saturation drops events with a periodic warning. See [crates/pms-core/src/background_activity.rs](crates/pms-core/src/background_activity.rs), [crates/pms-core/src/background_persist.rs](crates/pms-core/src/background_persist.rs), [crates/pms-storage/src/rocks_store/dag_storage_impl.rs](crates/pms-storage/src/rocks_store/dag_storage_impl.rs).

### Performance
- **perf(persist/parent-counts)**: Eliminated the per-batch `multi_get_cf` walk on `children_count` that was the leading scaling cost in the consumer. Pre-fix, `apply_dag_indices` issued one `multi_get_cf` per block to read each parent's current `children_count` — as the DAG grew, parent blocks aged out of the memtable into L0 SSTs and the lookup walked the LSM tree on every batch. New approach: the producer captures the post-insert count via `ConcurrentDag::get_children_count` (lock-free atomic load) right after `dag.insert_block()` and ships it in `PersistJob::parent_count_updates`. The consumer writes the value verbatim — single-consumer FIFO order guarantees the highest count for any parent persists last, so RocksDB converges to the in-memory truth. `append_blocks_batch` was also restructured to pre-resolve every CF handle once per batch (instead of ~640 `db.cf_handle()` calls per batch). Kept the existing dedup `multi_get_cf` against `cf_blocks` (race window between RAM dedup in `insert_block` and consumer can deliver duplicates). Trait change: `DagStorage::append_blocks_batch` signature gained a third per-block tuple field `&[(String, u64)]` carrying the parent counts; default impl ignores it (mocks unaffected), RocksStore consumes it. **Bench impact**: ~5–7% on consumer cost steady-state at 1.5 M UTXOs, dominant write cost now measurably in `db.write()` itself.
- **perf(rocks-tuning)**: Tried bumping `RocksMemoryConfig::default()` from 32→64 MB write_buffer / 3→4 max_buffers / 512→1024 MB db_write_buffer to keep the working set in RAM longer. **Reverted**: on the in-process bench the 8.4 GB worst-case memtable budget pushed the test runner into swap, making the curve marginally worse. The change is correct in principle for production VPS deployments — operators on the 16 GB testnet VPS can opt in via `[rocks]` overrides without affecting the bench defaults.

### Diagnostic findings (informational)
- **TPS at sustained 16K-TPS bench**: peak ~16K, settles at ~5K after 5 min and 4.2 M UTXOs. Per-block consumer cost in `db.write()` grows ~3× as the LSM tree expands (50 µs → 150 µs). Producer `send_us` follows in lockstep. **Real-world prod context**: at the 4K TPS prod target (EDN clicker game launch), the consumer never approaches saturation (consumer cap at boot ≈ 20K blocks/s) — channel never fills, latency stays sub-millisecond. Sustained 4K TPS over hours WILL eventually pressure the consumer, but compactions running in the background will move data L0 → L1+ where bloom filters work great, stabilising the per-block cost at a bounded level. The 90s/5min benches can't reproduce this because they saturate the writer with no spare CPU for compactions and run from a fresh tempdir DB. Async activity (step 3) shaves WAL contention modestly; the genuine win for higher prod loads would be a dedicated activity DB or true multi-consumer sharding (not implemented in this sprint).
- **Why "step 3" (async activity) appeared as a wash on the bench**: RocksDB pipelined writes overlap WAL append + memtable insert across writers, but WAL append itself serializes on a single mutex. Splitting the activity work into a separate `db.write()` doubles the WAL-append count without unlocking parallelism on the bench's saturated writer. In a production node where compactions run continuously and the writer has slack, the separation lets persist drain ahead while activity catches up — same architectural value, different bench surface.

### Changed
- **trait(DagStorage::append_blocks_batch)**: Signature change — third per-block tuple field added (`&[(String, u64)]` for parent counts). Default impl ignores it; only RocksStore reads it. Mock backends in tests updated mechanically.
- **PersistJob struct**: New required field `parent_count_updates: Vec<(String, u64)>`. Three test construction sites in `crates/pms-core/tests/persist_no_silent_drops.rs` and `crates/pms-server/tests/chaos_recovery.rs` patched to pass `vec![]`.

### Fixed
- **fix(testnet-config)**: Removed an in-tree `[coord]` section accidentally added in `etc/config/config.testnet.toml`. The `coord_shard_count` knob lives under `[fees]` (see the v0.7.4 audit follow-up); the `[coord]` section name was silently ignored, so coordinator sub-address sharding was never actually enabled in testnet. No prod impact yet (testnet hasn't been re-deployed since).

---

## [0.7.4] - 2026-04-25 — Production hardening sprint

### Added (post-merge)
- **diag(tps-profile)**: New `test_tps_degradation_profile` (in `dag_sandbox.rs`, `#[ignore]`) + `GET /admin/rocksdb-stats` admin endpoint (40 admin routes covered now). Polls RocksDB internals (`num-files-at-level0`, `is-write-stopped`, `compaction-pending`, `actual-delayed-write-rate`, `mem-table-flush-pending`, `num-running-compactions`, `num-running-flushes`, `estimate-num-keys`, `size-all-mem-tables`) + `/metrics` (persist queue depth, retries, stall seconds, rocksdb-stalled seconds) + `/v1/supply` (UTXO count) every 5s during a 90s sustained-load run. Prints a wide table per interval so the operator can correlate TPS drops with the underlying signal. Run with `cargo test --release -p pms-server --test dag_sandbox test_tps_degradation_profile -- --ignored --nocapture`. **Local diagnostic result on a fresh sandbox**: TPS dropped 15574 → 6471 (-58%) over 90s while RocksDB stayed clean (L0 0–3 files, write-stop never fired, compaction-pending=0) and the persist queue was never saturated (depth=0). The UTXO count went 155934 → 1633590 (+948%), strongly correlating with the TPS curve. The smoking gun is the **coordinator address accumulating UTXOs from every worker's send** — every `wallet_send_simple` lands a new output on `admin_addr`, no auto-consolidation runs in the sandbox, and selection scans grow with the set. The operator-level fix exists already (`POST /admin/consolidate-utxos`, shipped in v0.6.7) but is not auto-triggered. Documented as a finding for a future "auto-consolidate every N minutes" task; not blocking for the launch since the production deployment can run `/admin/consolidate-utxos` on a cron. See [crates/pms-server/tests/dag_sandbox.rs](crates/pms-server/tests/dag_sandbox.rs).
- **feat(retention)**: Bounded retention for the activity index CFs and an operator-only purge for the compliance log (audit follow-up to v0.7.4). Pre-fix: `addr_activity`, `addr_type_activity`, `activity_items`, and `compliance_log` grew without any cleanup mechanism — under sustained traffic the per-address indexes can dominate disk usage even after the underlying blocks are pruned, and a long-running deployment had no way to bound either CF without a manual scripts. New `RocksStore::purge_activity_before(cutoff_ms)` walks the three activity CFs newest-first, parses the embedded timestamp from each key (key format is `[addr][0x00][ts_be:8][...]`, separator is unambiguous because addresses are bech32 / no NUL), and batch-deletes everything strictly older than `cutoff_ms`. Companion `purge_compliance_log_before(cutoff_ms)` does the same for the compliance log but parses the JSON value (the log is keyed by `block_id`, timestamp lives in the value) — and the log is regulatory data so we never run it automatically. New config knob `[health].activity_retention_days: Option<u64>` (default `None` = unlimited; preserves existing behaviour). When set, `spawn_activity_retention_task` wakes 1h after boot then every 24h to apply the retention. Two new admin endpoints: `POST /admin/purge-activity` and `POST /admin/purge-compliance-log`, both `{"before_days": <u64>}` bodied, both forwarded to `tokio::task::spawn_blocking` so the iterator scan doesn't pin the runtime. `admin_auth_enforcement.rs` now covers 39 routes (was 37, +2). Four storage unit tests (cutoff math, idempotence, both helpers, malformed-key resilience) plus three integration tests on the live router. See [crates/pms-storage/src/rocks_store/retention.rs](crates/pms-storage/src/rocks_store/retention.rs), [crates/pms-server/src/admin.rs](crates/pms-server/src/admin.rs), [crates/pms-server/src/api/tasks.rs](crates/pms-server/src/api/tasks.rs).

### Fixed (post-merge)
- **fix(p2p/broadcast-asymmetry)**: Two production-path bugs in the gossip protocol surfaced by the multi-engine cluster sandbox: `peer.rs::handle Inv` and `blocks.rs::orphan-recovery` both used `Server::broadcast()` to send `GetBlock`/`GetBlocks` *back to the peer that just announced something*. But `broadcast()` only fans out to INBOUND peers (see `broadcast.rs:81-87`) — when the local node was the initiator of the connection (e.g. a follower that dialed the coordinator), the announcer sat in the OUTBOUND table and the request silently went nowhere. Result: in any deployment where the writer doesn't dial back the readers, block propagation freezes. Both call sites now use `unicast(&sa, ...)` — the peer that announced the block is exactly the peer that has the data, so unicast is both more efficient (single send) and direction-independent. Adjacent `unicast` already exists at `blocks.rs:104` for the metadata-driven parent fetch path; this brings the orphan-recovery and Inv-response paths into line with the same pattern. Validation: the multi-engine cluster sandbox now passes with **one-way dial only** (follower → coord) for n=1,2,3,4 — coordinator sees exactly `n-1` inbound peers, every follower's block_count_estimate reaches 2 (genesis + faucet) within seconds. Full `dag_sandbox` suite stays 8/8 green including the 5-min stress test (100% success, 4.08M blocks). `dynamic_connection`, `healthz_enriched`, `metrics_exposure`, `chaos_recovery`, `persist_no_silent_drops`, `mint_security`, `mint_policy_and_fees` all green — no regression on the persist or admin paths. Removes the bidirectional-dial workaround from `boot_sandbox_cluster`. See [crates/pms-server/src/server/peer.rs](crates/pms-server/src/server/peer.rs), [crates/pms-server/src/server/blocks.rs](crates/pms-server/src/server/blocks.rs).

### Added (post-merge)
- **test(sandbox/cluster)**: New `boot_sandbox_cluster(n)` helper + `test_multi_engine_cluster_propagation` test (`crates/pms-server/tests/dag_sandbox.rs`) — boots 1 to 4 engines in-process to simulate the multi-VPS topology before the user provisions a 2nd machine. Each engine gets its own tempdir + RocksDB + HTTP/P2P ports + node_wallet (admin for the coordinator, distinct seeds for followers); they all share the same global config so `coordinator_public_key` matches everywhere. The test loops `n ∈ {1, 2, 3, 4}`, faucet-mints on the coordinator, asserts each follower's `block_count_estimate` reaches 2 (genesis + faucet) within a few seconds. Surfaced a real PMS protocol limitation along the way: `Server::broadcast()` only fans out to INBOUND peers, so a follower's `GetBlock` reply (sent via `broadcast()` in `peer.rs::handle Inv`) doesn't reach the coordinator if the coord is the follower's outbound. Workaround in the cluster helper: dial in BOTH directions so each pair sits in the other's inbound table — two TCP connections per follower, fine for an in-process test, but worth fixing properly in `peer.rs` later (use `unicast(sa, ...)` instead of `broadcast()` in the Inv handler). Run with `cargo test --release -p pms-server --test dag_sandbox test_multi_engine_cluster_propagation -- --ignored --nocapture`. 8/8 sandbox tests still green including the 5-min stress test (100% success rate, 3.88M blocks, 12925 blk/s).

### Validation
- **Post-merge validation (2026-04-26)**: After the sprint merged into `main` (commit `1b38b6d`), ran the project's reference end-to-end suites against the full v0.7.4 surface to confirm no regression. `dag_sandbox` (production-like in-process engine: fee distribution PMS+EDN, smart contracts, supply/balance with asset filtering, multi-ledger, gas pool, contracts) — **7/7 tests green**, including a 5-minute sustained-TPS stress test that pushed 4.05M blocks through 80 parallel workers with **100.0% success rate** (zero block failures across all the new validator gating in `persist.rs` 1.e and the patched mint security in 1.x). `local_bench` TPS benchmark (10 workers × 1000 tx) — **10000/10000 successful, 0 failed, 5189 TPS client-side, 1.93s total**, well within the project's historical 10K+ TPS envelope. Confirms the item-4 sampler instrumentation and the item-8 active-key-set lookup don't introduce a measurable hot-path regression. The `compliance_lock` field missing on `local_bench.rs::AppState` (pre-existing breakage from sprint-prior commit `45ecad1`) was patched as part of this validation. Sprint formally closed; `hardening/production-sprint` ready for cleanup.

### Added
- **feat(coordinator-key/rotate)**: Rotation in-band of the secp256k1 key that signs every coordinator block (audit item 8 of the production-sprint plan). Pre-0.7.4 the only way to change the key was to restart the network with a new bootstrap value — every block signed by the new key would be rejected by peers still on the old config. New `PlainPayload::CoordinatorKeyRotate { old_pk, new_pk, grace_window_seconds }` lets the operator hand authority over with a single signed block: validation in `do_persist_block_internal` accepts it only when signed by the **current** coordinator pk and `old_pk` matches that current pk (so a stolen-but-grace-window key can't keep authority by chaining a fresh rotation), then writes the rotation to a new RocksDB CF `coordinator_key_history` and refreshes the in-RAM cache. The single-writer signer check on every subsequent block consults the cache: signer is accepted if it's the new `current_pk` OR any rotation's `old_pk` whose grace window hasn't yet expired (overlap of consecutive grace windows is intentional — it widens tolerance during back-to-back rotations). Mint authority is narrower: it tracks `current_pk` only, so the rotation atomically transfers the right to mint to `new_pk` while old keys in grace can sign chain blocks but not new tokens. New trait `CoordinatorKeyStorage` (in `pms-storage`) with default empty impls so mock backends opt in transparently. New CLI `tools-cli rotate-coordinator-key --old-key <path> --new-key <path> --parent <block_id> [--grace 60] [--out file.json]` forges + signs the rotation block offline and prints the wire JSON; the operator submits it via the existing `POST /v1/submit/block` endpoint. Schema `CURRENT_VER` 9→10 (new CF). Smoke-tested end-to-end: two random keys, valid signed rotation block emitted with correct payload + signature. Unit tests cover the storage layer (round-trip, idempotence on the same block ID, grace boundary), and the in-memory `KeyRotationState` (empty fallback to bootstrap, current pk follows latest rotation, atomic-revocation grace=0). See [crates/pms-types-payload/src/payload.rs](crates/pms-types-payload/src/payload.rs), [crates/pms-storage/src/coordinator_key_store.rs](crates/pms-storage/src/coordinator_key_store.rs), [crates/pms-storage/src/rocks_store/coordinator_key_storage.rs](crates/pms-storage/src/rocks_store/coordinator_key_storage.rs), [crates/pms-core/src/core_adapter.rs](crates/pms-core/src/core_adapter.rs), [crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs), [crates/tools-cli/src/main.rs](crates/tools-cli/src/main.rs).
- **test(chaos)**: New `crates/pms-server/tests/chaos_recovery.rs` — four `#[ignore]` disaster-recovery tests proving the persist pipeline holds its durability/atomicity contracts (audit item 7 of the production-sprint plan). `s1_durability_after_unclean_drop` writes 32 blocks via the single-block `append_block_atomic` path, drops the store, reopens, asserts every block is back. `s4_batch_atomicity_across_reopen` does the same for `append_blocks_batch` (64 blocks in one `WriteBatch`) — the contract is "all or nothing" across an unclean restart, this enforces it. `s3_corrupted_sst_fails_loud_or_recovers` writes 200 blocks, compacts to materialise SSTs, overwrites 64 bytes mid-file in the latest one, reopens — RocksDB must either recover gracefully or refuse to open with a diagnostic message, never silently accept corrupted data. `s5_pipeline_failure_surfaces_to_caller` spawns the background persist task against a storage that always fails, asserts the task drains its retry budget and shuts down, and that subsequent `tx.send().await` calls observe the closed channel — that's what `do_persist_block` translates into an HTTP error instead of a fake `Inserted`. Plan scenario S2 (disk-full) is documented as already covered by the existing `pms-core/tests/persist_no_silent_drops.rs`. New helper script `scripts/run-chaos-tests.sh` runs the suite in release mode with `--ignored --test-threads=1`.
- **feat(rocksdb/tips-rebuild)**: Curative reconciliation of the RocksDB `tips` CF (audit finding H3, item 6 of the production-sprint plan). The 0.7.3 fix to `trim_tips` only DELETES — it evicts zombies (entries with `children_count > 0`) but never adds anything. So a tip that's missing because of an older crash between `append_block_atomic` and `add_tip` stayed missing forever, leaving `top_tips()` to return the wrong set and silently blocking fee distribution. New helper `RocksStore::rebuild_tips_from_children_count(scan_limit)` walks the recent window via `by_time` (newest first), and adds to `tips` any block whose `children_count == 0` is missing. Idempotent: a second call is a no-op. Bounded scan: production callers pass `tip_limit × 8` (or whatever they trust). New admin endpoint `POST /admin/rebuild-tips` exposes the helper for ops intervention; defaults `scan_limit` to `tip_limit × 8` floored at 64 so a brand-new node still scans enough recent blocks to matter, body `{"scan_limit": 0}` opts into a full scan. Wired into `admin_auth_enforcement.rs` (now 37 routes covered). Four unit tests cover happy recovery, blocks-with-children skip, idempotence, and scan-limit honoring. See [crates/pms-storage/src/rocks_store/maintenance.rs](crates/pms-storage/src/rocks_store/maintenance.rs), [crates/pms-server/src/admin.rs](crates/pms-server/src/admin.rs).
- **docs(trust-model)**: New `documentation/trust-model.md` — answers in plain language "à qui dois-tu faire confiance, et pour quoi exactement ?" before launch (audit item 5 of the production-sprint plan). Three audiences: operators (SPOF, RTO/RPO, recovery procedures for VPS loss vs. coordinator-key loss), end users (a CGV-ready paragraph that names the trust assumption explicitly), and regulators (the can/cannot list, side-by-side comparison with Bitcoin and Ethereum). Cross-links wired to existing fiches via Obsidian wikilinks: [[server-engine]], [[features/wallet-encryption]], [[features/block-payloads]], [[features/storage-rocksdb]], [[features/compliance]], [[features/multi-ledger]]. README gets a "Modèle de Confiance" section linking the doc — readers see it before the API reference. MOC.md gets a new "Gouvernance & Sécurité" group so the trust model surfaces at the top of the index instead of being lost among 30+ feature fiches.
- **feat(metrics)**: Operator-facing Prometheus surface gained ten new signals so on-call has something to alert on instead of inspecting logs after the fact (audit item 4 of the production-sprint plan). Three counters declared in `pms-core` so the persist pipeline can drive them from the consumer/producer hot paths without a circular dep on `pms-server`: `pms_persist_retries_total` (every retry attempt in `background_persist`), `pms_persist_failures_total` (terminal failures after exhausting retries — pages immediately), `pms_persist_stall_seconds_total` (cumulative seconds back-pressured on `persist_tx.send().await`, fed by the existing 1-second warn ticker). Six gauges/counters declared in `pms-server` and driven by a new `spawn_metrics_sampler_task` that ticks every 5s: `pms_persist_queue_depth` and `pms_persist_queue_capacity` (per ledger, derived from `mpsc::Sender::{capacity, max_capacity}`), `pms_fee_pool_total` (per ledger, snapshot of `FeePool::total_fees`), `pms_utxo_set_size` (per ledger, from new `NetDagAdapter::utxo_set_size` accessor that hits `ShardedUtxoSet::total_len`), `pms_rocksdb_write_stalled_seconds_total` (sums sampler interval whenever the new `DagStorage::is_write_stopped` reads the canonical `rocksdb.is-write-stopped` property as `true`). Plus the per-output counter `pms_fees_distributed_total{ledger_id, recipient_type ∈ {burn_refund,treasury,node}}` wired into `perform_fee_distribution`. Smoke test `metrics_exposure.rs` asserts every name shows up in `metrics::render()` so a future rename / drop is caught at CI time. See [crates/pms-core/src/metrics.rs](crates/pms-core/src/metrics.rs), [crates/pms-server/src/metrics.rs](crates/pms-server/src/metrics.rs), [crates/pms-server/src/api/tasks.rs](crates/pms-server/src/api/tasks.rs).
- **feat(healthz)**: `/healthz` is no longer the boot-time `_ready` flag (audit finding H-healthz). It now runs four real probes and returns a structured JSON body — `rocksdb_writable` (cheap O(1) DB property), `persist_queue_depth` (current depth vs max capacity, configurable high-water threshold), `last_block_age` (timestamp of the newest persisted block via the new `DagStorage::block_ts_ms` accessor), `disk_free_percent` (libc `statvfs` on the RocksDB volume). HTTP code is `200` when every check passes, `503` with a per-check breakdown when one trips. `/livez` stays trivial (the Kubernetes liveness contract — "is the process answering at all"), so a transient persist-queue spike never restarts the pod. New `[health]` config block exposes `max_last_block_age_seconds`, `persist_queue_high_water`, `min_disk_free_percent` (sane defaults shipped). New trait method `NetDagAdapter::persist_queue_depth` returns `Some((used, capacity))` from the live tokio mpsc; mock adapters keep the default `None`. Three integration tests (`healthz_enriched.rs`) cover JSON shape, HTTP code ↔ aggregate consistency, and `/livez` triviality. See [crates/pms-server/src/api_fn/healthz.rs](crates/pms-server/src/api_fn/healthz.rs).

### Security
- **sec(coordinator-key/at-rest)**: The coordinator's ECDSA private key used to sit on disk as plain 64-hex (`/opt/pms/etc/pms/node.key`). A stolen offsite backup, an inadvertent log of `cat node.key`, or any process that read the file gave the attacker the key directly. v0.7.4 introduces an optional encrypted envelope `node.key.enc`: AES-256-GCM ciphertext keyed by an Argon2id-derived AES-256 key, salt and nonce per file, JSON wire shape so the format can be inspected and versioned. Plaintext is the raw 32 key bytes; AAD is `pms/coordinator-key/v1` to bind the ciphertext to its purpose. New module [`pms-wallet::key_encryption`](crates/pms-wallet/src/key_encryption.rs) implements `encrypt_key` / `decrypt_key` with passphrase zeroized at the boundary. New CLI `tools-cli encrypt-coordinator-key <plain.key> <out.enc>` produces the envelope (passphrase from env var `PMS_COORDINATOR_KEY_PASSPHRASE` or interactive prompt with double-confirm). The server (`bin/main.rs`) now prefers `[secrets].node_identity_key_encrypted_path` when configured AND the file exists, and reads the passphrase from `PMS_COORDINATOR_KEY_PASSPHRASE`; falls back transparently to the legacy plain-hex path so existing dev/testnet deployments boot unchanged. New helper `Wallet::check_key_file_permissions` warns at boot when the key file is group/world-readable, and aborts boot when `[secrets].strict_key_permissions = true`. 9 tests cover envelope round-trip, wrong passphrase, tampered ciphertext, unsupported version, JSON shape, end-to-end disk → `Wallet`, and mismatched-passphrase rejection. Audit finding H-key.

### Security
- **sec(admin-auth)**: Audit finding H-auth closed on five fronts. (A) The two admin middlewares (`require_local_or_admin`, `require_admin_token`) used to compare the admin token with `auth_str == format!("Bearer {token}")` — a direct string compare that can leak via timing. Both now delegate to `helper::is_admin_authorized`, which already runs `subtle::ConstantTimeEq` on the payload. (D) `api_fn::compliance::is_admin_authorized` was a divergent copy (wrong default "allow all on missing token", only checked `Authorization` not `X-Admin-Token`); removed and `use crate::helper::is_admin_authorized` wired in. (E) The global `CorsLayer` shifted from `allow_methods(Any)` / `allow_headers(Any)` to an explicit small set (`GET/POST/PUT/DELETE/OPTIONS`, `Authorization`/`Content-Type`/`Accept`/`X-Api-Key`/`X-Admin-Token`), and the `/admin/*` sub-router intentionally carries no CORS layer of its own — a browser refusing the preflight is an extra defense-in-depth barrier against CSRF targeting an operator with a stored admin token. (F) New `pms_admin_auth_failures_total{reason}` counter lets operators alert on brute-force / token-leak bursts (reasons: `ip_not_allowed`, `missing_token`, `wrong_token`). (C) New integration test `admin_auth_enforcement.rs` fires every known `/admin/*` route (36 at time of writing) from a non-loopback IP with no Authorization header, asserts 401/403 across the board — a regression trap if a future router refactor ever accidentally unplugs the middleware.
- **bump(version)**: Workspace version 0.7.3 → 0.7.4.

---

## [0.7.3] - Unreleased — Persist hot-path clone reduction + atomic encrypted UTXO delta + tips reconcile

### Fixed
- **fix(rocksdb/tips-consistency)**: `trim_tips` used to sort every entry in the `tips` CF by timestamp and evict the oldest over `tip_limit` — which let "zombie" tips (entries that had already gained a child, but whose `remove_tip` call was lost to a crash or a bug) survive because of their recent timestamp, while an actually-active older tip got evicted instead (audit finding H3). The CF would then drift out of sync with `ConcurrentDag::tips`, the real source of truth. Now `trim_tips` cross-checks every candidate against the `children_count` CF: any entry with `children_count > 0` is a zombie and is reclaimed first, then `tip_limit` enforcement runs over the *real* tips only. The fast-path (`estimate <= tip_limit`) is kept for steady-state performance — zombies simply clear on the next trim that actually runs. Three new unit tests lock the semantics. See [crates/pms-storage/src/rocks_store/maintenance.rs](crates/pms-storage/src/rocks_store/maintenance.rs).

### Security
- **sec(encrypted-tx/race)**: The pre-0.7.3 encrypted-TxUtxo flow was a two-step dance on the caller side (`persist_and_broadcast(wb)` then `apply_utxo_delta(inputs, outputs)`), leaving a window where the block was already visible in the RAM DAG and the persist pipeline while the `ShardedUtxoSet` still listed the inputs as spendable — a concurrent handler could re-select the same UTXOs and build a double-spending transaction (audit finding H1). Introduced `NetDagAdapter::persist_block_with_delta(wb, delta)` with a default non-atomic fallback; `CoreAdapter` overrides it so the externally-provided `UtxoDelta` is applied in the same critical section as the block insert (same step as plain payloads). New `tx_helpers::persist_and_broadcast_with_delta` wraps the common bookkeeping. Migrated both encrypted callers (`transaction::prepare_tx` and `wallet_factory::send_simple`). Sender lookup (`get_utxo(first_input)`) is now done BEFORE the persist call since inputs are consumed atomically on the return path. See [crates/pms-interface/src/net_adapter.rs](crates/pms-interface/src/net_adapter.rs), [crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs), [crates/pms-server/src/api_fn/tx_helpers/block_ops.rs](crates/pms-server/src/api_fn/tx_helpers/block_ops.rs).

### Performance
- **perf(persist)**: Extracted `block_id` once in `do_persist_block` and moved both the `Block` (into `ConcurrentDag::insert_block`) and the `StoredBlock` (into `PersistJob`) by value instead of cloning them (audit finding H6). The `StoredBlock` clone was the most expensive — it carries `payload_json`, which can be 10-100 KB on encrypted blocks (`LedgerOwnershipTransfer`, wrapped DEK payloads). The reused `block_id` also folds 3 separate `block.id.clone()` calls in the finality path into a single pre-extracted `String`. Net effect at 10 K TPS: ~20 K avoided clones/s of the full `StoredBlock` and `Block` structs, several MB/s less memory pressure on the persist pipeline, no behavioural change. All 150+ branch tests still green. See [crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs).

### Changed
- **bump(version)**: Workspace version 0.7.2 → 0.7.3.

---

## [0.7.2] - 2026-04-22 — Security audit sprint (C2, C3, M1, H5, M2, M3+M4, M5+H7, H4+M6)

### Fixed
- **fix(persist/critical)**: `do_persist_block` previously wrapped `persist_tx.send()` in a 5-second `tokio::time::timeout` and returned `PutResult::Inserted` to the caller even when the send timed out or the channel was closed — a silent data-loss bug. In a saturated persist pipeline (RocksDB stall, compaction pressure), the block was in RAM but never queued for disk, and the HTTP client saw a false "Inserted" acknowledgement. Replaced with an unbounded `send().await` that blocks until the queue has room (natural end-to-end back-pressure), emits periodic `tracing::error!` warnings every second while blocked, and returns `Err(anyhow!)` on a closed channel instead of fake success. See [crates/pms-core/src/net_adapter/persist.rs](crates/pms-core/src/net_adapter/persist.rs).
- **fix(persist/critical)**: `background_persist_task` used to drop an entire batch on a single `append_blocks_batch` failure with only a `tracing::error!`. The task now retries with exponential backoff (100ms → 500ms → 2s → 5s → 15s → 30s) and, if all retries fail, shuts down the background loop so the channel closes and subsequent `send().await` calls return an error to the HTTP caller — no more false acknowledgements for blocks that never reached RocksDB. See [crates/pms-core/src/background_persist.rs](crates/pms-core/src/background_persist.rs).
- **fix(spent-tracking/preventive)**: `ConcurrentDag::is_spent()` only inspects the bounded FIFO RAM tracker, so any caller that trusted it alone would miss outpoints evicted once `max_spent_outpoints` was reached (audit finding C3). The method is now documented as best-effort RAM and a new authoritative helper `ConcurrentDag::is_outpoint_spent_authoritative(&store, txid, index)` consults RAM first and then falls back to the new `DagStorage::is_outpoint_spent` trait method. `RocksStore` implements the fallback by reading the on-disk `utxo_spent` column family — the single source of truth for double-spend detection across restarts and eviction. Today's production flow (`ShardedUtxoSet::get` with RocksDB fallback) was already safe; this change keeps any future caller from re-introducing the FIFO hole. See [crates/pms-core/src/concurrent_dag/spent.rs](crates/pms-core/src/concurrent_dag/spent.rs) and [crates/pms-storage/src/traits.rs](crates/pms-storage/src/traits.rs).
- **fix(wallet/security)**: `Wallet` used to `#[derive(Debug)]`, which meant a stray `dbg!(wallet)` or `println!("{wallet:?}")` would print the ECDSA private key and the full BIP-39 mnemonic (audit finding M1). `Debug` is now implemented manually and redacts both `private_key_b64` and `mnemonic_words` with length-only hints; public material (`public_key_hex`, `x25519_pub_hex`) is kept for debugging. New integration test `debug_redaction.rs` locks the invariant in. See [crates/pms-wallet/src/wallet.rs](crates/pms-wallet/src/wallet.rs).
- **fix(bridge/security)**: `admin_bridge_transfer` parsed `cross_ledger_fee_multiplier: f64` with `Decimal::from_f64_retain(...).unwrap_or(Decimal::from(2))`, so any NaN/±Inf/huge config value silently fell back to a hardcoded `2×` — users could be charged a mystery fee instead of the operator's intended multiplier (audit finding H5). Validation is now routed through a pure helper `validate_cross_ledger_multiplier(f64)` that explicitly rejects NaN, ±Inf, negative values, and values that overflow `Decimal`; rejected configs skip the fee with a `tracing::error!` so operators see their config is wrong. Multiplication uses `checked_mul` to avoid overflow surprises. Eight unit tests cover every edge case. See [crates/pms-server/src/api_fn/bridge.rs](crates/pms-server/src/api_fn/bridge.rs).

### Changed
- **bump(version)**: Workspace version 0.7.1 → 0.7.2.
- **deps(rand)**: Unified all workspace crates on `rand = "0.9.2"` (audit finding M2). Previously `pms-wallet` used 0.8.5, `pms-config` 0.8, and `pms-ledger` was pinned to the pre-release `0.10.0-rc.5` which dragged in `chacha20 = "0.10.0-rc.5"` (an unfinished AEAD crate) as a transitive dependency. Both RC packages are now out of the dependency graph. `pms-wallet/helpers.rs` migrated to the 0.9 API (`rand::distr::weighted::WeightedIndex`, `rand::rng()`). `pms-config` tests pin `rand_core = "0.6"` explicitly for the `CryptoRngCore` trait required by `k256 0.13` (transitive `rand_core 0.6.4` via `ecdsa 0.16.9` is independent of the `rand` version we use). The only remaining non-0.9 `rand` in `Cargo.lock` is `0.8.5` pulled by `nanoid 0.4.0`, used for non-cryptographic ID generation only.

### Security
- **sec(encrypted-payload/preventive)**: `EncryptedPayload`'s AES-GCM body AAD used to bind only `len_hint`, so an attacker holding the raw envelope outside a signed block context could rewrite the `recipients` list, flip a `kid`, or swap `ephem_pub` without invalidating the body tag (audit finding M4). `KEY_VERSION_CURRENT` bumped `1 → 2`; a new `aad.binding` field hashes `scheme`, `key_version`, `ephem_pub`, and the sorted recipient kids, then feeds that hash into the body AAD. Decryption recomputes the binding from the wire envelope and rejects mismatches before even touching the ciphertext. v1 envelopes (`aad.binding = None`, byte-identical wire format via `skip_serializing_if`) still decrypt cleanly so existing testnet blocks stay readable. Audit finding M3 (nonce "reuse" across recipients) was re-analysed and deemed a false positive — a single `(DEK, nonce)` pair encrypts the body once and the shared ciphertext is standard multi-recipient design, not nonce reuse. Seven new tests cover round-trip, backward-compat, and four negative paths (binding tampering, ephem_pub swap, recipient removal, kid substitution). See [crates/pms-types-payload/src/encrypted_payload.rs](crates/pms-types-payload/src/encrypted_payload.rs).

### Performance
- **perf(locks)**: Migrated every `std::sync::Mutex` / `std::sync::RwLock` on a hot path to `parking_lot` equivalents (audit findings M5, H7). Faster acquisition (smaller atomic footprint), no poisoning semantics, smaller lock objects (1 byte vs 16+). Affects `ConcurrentDag::{finality, insertion_order, spent_order}`, `ShardedUtxoSet::{supply_cache, Interner::set}`, `RocksStore::{top_tips_cache, runtime_config_cache}`, `Server::seen_invs`, `TpsTracker::timestamps`. Eliminated every `match lock() { Err(poisoned) => poisoned.into_inner() }` workaround (≈30 lines of defensive code). All 80+ tests on the branch stay green, including `pms-economics` (33 tests on `TpsTracker`).

### Security
- **sec(compliance/race)**: `admin_freeze` / `admin_unfreeze` used to run `is_frozen(addr)` and then forge+persist the Freeze/Unfreeze block without any locking. Two admin requests for the same address could both observe `is_frozen == false`, both proceed, and both end up signed & persisted — producing two distinct audit trails for a single real state transition (audit finding M6). Added `AppState::compliance_lock: Arc<tokio::sync::Mutex<()>>`, acquired at the top of both handlers so the check-then-persist sequence is atomic across concurrent admin requests. Contention is negligible (freezes are rare). New `compliance_lock_tests::concurrent_freeze_sections_are_serialised` asserts that 16 racing "requests" never observe more than one critical section active at a time. See [crates/pms-server/src/api_fn/compliance.rs](crates/pms-server/src/api_fn/compliance.rs).

### Infrastructure
- **ops(fees/treasury)**: Misconfigured treasury fees (`treasury_fee_percent > 0` with no `treasury_addresses` configured anywhere) used to redirect the cut to the node pool with a single quiet `warn!` (audit finding H4). New `fee_distribution::validate_treasury_config` is called at boot and emits a loud `tracing::error!` surfacing exactly what to fix; the runtime fallback now also logs at `error!` instead of `warn!` so the misconfig can't hide in log noise. Funds are never lost — the cut is still safely retained in the node pool if the error slips through — but operators will see the problem immediately. Five new unit tests lock every branch of the validator. See [crates/pms-server/src/fee_distribution/mod.rs](crates/pms-server/src/fee_distribution/mod.rs) and [crates/pms-server/src/fee_distribution/distribute.rs](crates/pms-server/src/fee_distribution/distribute.rs).

---

## [0.7.1] - 2026-03-24 — Fix: OOM crash loop + software_version endpoint

### Fixed
- **fix(rocksdb/critical)**: Engine OOM crash loop on testnet VPS (12 restarts in 24h, exit code 137). Root cause: with 2 ledgers (67 column families) and 20M blocks in DB, RocksDB compaction memory spikes exceeded the 14 GiB Docker limit. Aggressive tuning: `write_buffer_size_mb` 32→16, `max_write_buffer_number` 3→2, `block_cache_size_mb` 512→256, `db_write_buffer_size_mb` 512→256, `max_dag_blocks` 50K→10K. New memtable budget: 2.1 GiB (67 × 2 × 16 MB). Memory follows saw-tooth pattern: trough ~6-7 GiB, peak ~12.4 GiB during compaction. Stable at ~20 tx/s + game activity.
- **fix(persist/critical)**: Background persist channel used `try_send()` which **silently dropped blocks** when the 10K buffer was full — a data loss bug in a financial system. Replaced with `send().await` + 5-second timeout: API callers now block (natural back-pressure) instead of losing data. Timeout prevents indefinite blocking if RocksDB stalls. Both channel-closed and timeout scenarios log errors.
- **fix(api)**: `GET /v1/version` returned `software_version: "0.1.0"` instead of the actual binary version. Root cause: `env!("CARGO_PKG_VERSION")` in `pms-server` crate read that crate's own Cargo.toml version (0.1.0), not the binary version. Fix: introduced `[workspace.package] version` in root Cargo.toml, inherited by `bin` and `pms-server` via `version.workspace = true`. Now all report the correct version.

### Performance
- **perf(persist)**: Reduced background persist channel buffer from 10K to 2K blocks. With back-pressure enabled, the large buffer only consumed RAM without benefit. 2K blocks × ~1 KB = ~2 MB vs ~10 MB, with 31 batches of headroom at MAX_BATCH_SIZE=64.

### Changed
- **refactor(versioning)**: Software version now defined once in `Cargo.toml` workspace (`[workspace.package] version = "0.7.1"`), inherited by `bin` and `pms-server`. Bumping version requires changing only the workspace root.
- **bump(version)**: Software version 0.7.0 → 0.7.1.

### Infrastructure
- **ops(testnet)**: Updated `config.testnet.toml` with aggressive memory tuning for 16 GB VPS: `max_write_buffer_number` 3→2, `block_cache_size_mb` 512→256, `db_write_buffer_size_mb` 512→256, `max_dag_blocks` 50K→10K, `max_utxos` 2M→500K. Memory sizing table updated in CLAUDE.md.
- **ops(testnet)**: Reduced simulator `agents_testnet.toml` from ~1,800 tx/s (original) to ~20 tx/s (30 agents). 16 GB VPS can sustain ~20 PMS tx/s + game activity with saw-tooth compaction pattern staying under 14 GiB limit.

---

## [0.7.0] - 2026-03-24 — Cube Obfuscation, Rarity System & Calibrated Economics

_See git log for full details (commit bf33f90)._

---

## [0.6.8] - 2026-03-23 — Smart Contract Simulation & Sandbox Mode

### Added
- **feat(contracts)**: `POST /admin/contracts/simulate` dry-run endpoint. Accepts a candidate contract + a simulated event (`NftBurn`, `Transfer`, `TokenBurn`), evaluates the contract against an ephemeral in-memory store (existing contracts + candidate), and returns `SimulationResult` with `matched`, `match_reason`, `burn_results`, `transfer_fee_results`, `warnings`, and `existing_contract_matches`. No state is persisted — pure dry-run. Protected by `require_local_or_admin`.
- **feat(contracts)**: Sandbox mode — contracts now default to `enabled: false` on registration. The `RegisterContractRequest` accepts an optional `enabled` field (`#[serde(default)]`). Pass `"enabled": true` to activate immediately, or use `POST /admin/contracts/{id}/toggle` to activate later. Backward-compatible: existing clients passing no `enabled` field get `false`.
- **feat(contracts)**: New simulation types in `pms-contracts`: `SimulationEvent` (enum: `NftBurn`, `Transfer`, `TokenBurn`), `SimulationResult`, `ExistingContractMatch`. All derive `Serialize`/`Deserialize` for JSON API.
- **feat(contracts)**: `simulate_contract()` function in `pms-contracts::engine` — builds ephemeral `InMemoryContractStore`, force-enables candidate, evaluates against event, filters results, detects existing contract matches.
- **test(contracts)**: 8 new unit tests for simulation engine: transfer fee, NFT burn, existing contracts detection, scope mismatch, trigger mismatch, token burn warning, attribute formula, disabled candidate force-evaluation.
- **test(contracts)**: Integration test `test_contract_simulate_endpoint` — full lifecycle: simulate → verify no persistence → register (enabled=false) → toggle → verify enabled.
- **test(contracts)**: Integration test `test_contract_registration_concurrent` — 10 concurrent registrations + 5 concurrent reads, verifies all 10 succeed with `enabled: false`.

### Changed
- **breaking(contracts)**: Contracts now default to `enabled: false` on registration (was `true`). Existing API consumers must pass `"enabled": true` in the registration body to activate immediately.
- **bump(api)**: `API_VERSION` 8 → 9 (new simulate endpoint + sandbox mode default change).
- **bump(version)**: Software version 0.6.7 → 0.6.8.

---

## [0.6.7] - 2026-03-23 — Performance: O(1) token balance, activity backfill, UTXO consolidation

### Performance
- **perf(utxo/critical)**: Token balance queries are now **O(1)** instead of O(k) shard scan. Added `token_balance_cache: DashMap<(Arc<str>, Arc<str>), Decimal>` to `ShardedUtxoSet`, mirroring the existing `native_balance_cache` pattern but keyed by `(address, asset_id)`. Maintained incrementally in `supply_add_compact()` / `supply_sub_compact()` with zero-balance cleanup. Eliminates shard locks + RocksDB fallback for token balance lookups (EDN, custom assets).
- **perf(config)**: Increased `max_utxos` default from 500K to 2M (~64 MB RAM). 500K was too small for production DAGs with millions of UTXOs, causing excessive LRU eviction + RocksDB fallback. 2M covers most production deployments.
- **perf(config)**: Increased `block_cache_size_mb` default from 512 to 1024. With Direct I/O (v0.5.21), RocksDB block cache is the ONLY read cache — 1 GB is the production minimum.

### Added
- **feat(activity)**: Auto activity items backfill on startup. New config flag `rocks.auto_reindex_activity_items` (default: `true`). On startup, waits 30s then calls `reindex_all_activity_items()` in a background `spawn_blocking` task. Ensures 100% of blocks have pre-computed activity items for fast-path queries (1-2ms instead of 10-50ms fallback). Idempotent, safe to run on every restart.
- **feat(admin)**: UTXO consolidation endpoint `POST /admin/consolidate-utxos`. Merges multiple coordinator UTXOs into a single UTXO via self-transfer. Accepts `asset_id` (optional) and `max_inputs` (2-256, default 64). Returns `{ block_id, consolidated_inputs, new_utxo_amount, fee }`. Protected by `require_local_or_admin`. Solves coordinator UTXO proliferation from fee distribution (7200+ UTXOs/hour at 2000 TPS).
- **fix(consolidation)**: Fee output in consolidation endpoint now uses the same `asset_id` as the consolidated inputs. Without this, consolidating custom tokens (EDN) would produce a fee output in PMS, violating UTXO conservation (sum inputs != sum outputs).

---

## [0.6.6] - 2026-03-23 — Fix: Simulator Eden ledger owner keys missing

### Fixed
- **fix(simulator/critical)**: Simulator created Eden ledger without valid `owner_pubkey`/`owner_x25519_pubkey`, preventing fee distribution to creator. Root cause: `GameEngine::setup()` passed `coordinator_address` (bech32m address string) instead of the actual public keys (hex). Solution:
  1. Added `derive_public_keys_from_privkey_hex()` to derive ECDSA k256 + X25519 public keys from the coordinator's secp256k1 private key (same logic as `pms-wallet`).
  2. Modified `GameEngine::setup()` to accept `coordinator_private_key_hex` instead of `coordinator_address`, derive both keys, and pass them as `owner_pubkey`/`owner_x25519_pubkey` when creating the Eden ledger.
  3. Added `derive_address_from_keys()` helper to compute bech32m address for the transfer fee contract.
- **dependencies(simulator)**: Added crypto deps for key derivation: `k256`, `bech32`, `sha2`, `hkdf`, `x25519-dalek` (with `static_secrets` feature).

---

## [0.6.5] - 2026-03-23 — Fix: Custom ledger fees not distributed to owner

### Fixed
- **fix(fees/critical)**: Custom ledger owners (e.g., Eden creator) were not receiving accumulated transaction fees. Root cause: `accumulate_tx_fee()` always credited fees to the coordinator's `node_pk`, but for custom ledgers, fees should be credited to the ledger owner instead. The NodeRegistry was empty, so fees fell back to Treasury. **Solutions**:
  1. Modified `accumulate_tx_fee()` to detect custom ledgers (`ledger_id != "main"`) and credit fees to `ledger.owner_pubkey` instead of `coordinator.node_pk`.
  2. Added auto-registration of custom ledger owners in the NodeRegistry at startup. The owner's wallet address is derived from their Ed25519 + X25519 public keys (same bech32m logic as `Wallet::get_address()`). This enables the periodic fee distribution task to map `owner_pubkey` → `wallet_address` and distribute accumulated fees correctly.
- **fix(fees)**: Added `bech32 = "0.8.1"` dependency to `pms-server` for deriving wallet addresses from public keys in `derive_address_from_keys()` helper.

---

## [0.6.4] - 2026-03-23 — Fix: UTXO double-count destroying supply & address index

### Fixed
- **fix(utxo/critical)**: All plain-payload handlers (`faucet_mint`, `admin_seize`, `admin_reverse`, `create_reward_block`, `perform_fee_distribution`, `perform_daily_inflation_mint`) called `apply_utxo_delta()` or `add_utxo()` AFTER `persist_block()` for plain payloads. Since `persist_block()` already constructs and applies the `UtxoDelta` via `apply_diff()` for plain payloads, the second call caused:
  1. **Supply double-counting**: `supply_add_compact()` called twice per UTXO → supply inflated 2x.
  2. **Address index destruction**: LRU `push()` on existing OutputId evicted the existing entry, then `addr_index_remove(evicted)` deleted the entry that `addr_index_add` just re-added → UTXOs invisible to address queries.
  - Affected: faucet minting, compliance (seize/reverse), fee distribution, inflation minting.
  - Symptom on VPS: simulator agents failed to refuel ("no UTXOs found for address") despite successful faucet calls.

### Infrastructure
- **infra(docker)**: Fixed `Dockerfile.testnet` for `bindgen 0.72+` which no longer uses `clang-sys/runtime` (dlopen). Build scripts now link statically against LLVM. Added `zlib-static`, `llvm18-static`, `ncurses-static` packages and `libstdc++.a` symlink.

---

## [0.6.3] - 2026-03-22 — Fix: OOM crash loop on VPS testnet

### Fixed
- **fix(memory/critical)**: Engine OOM crash loop on 16 GB VPS (RestartCount: 48+, exit code 137). Root cause: glibc ptmalloc2 per-thread arena fragmentation under high-throughput multi-threaded RocksDB workloads caused RSS to grow ~4 GiB/min at 400 TPS. Solution: **jemalloc global allocator** via `tikv-jemallocator` — returns freed pages to OS aggressively, eliminates fragmentation-induced memory bloat.
- **fix(memory)**: `address_index` (DashMap<String, DashSet<OutputId>>) in `ShardedUtxoSet` grew without bound. When LRU cache evicted UTXOs, their `address_index` entries were never cleaned up. Fixed: `add()` and `apply_diff()` now use `push()` instead of `put()` to capture evicted entries and remove them from `address_index`.
- **fix(memory)**: `native_balance_cache` (DashMap<String, Decimal>) never removed zero-balance entries. Fixed: `supply_sub_compact()` now removes entries when balance reaches zero.

### Changed
- **config(testnet)**: Reduced RocksDB memory settings for 16 GB VPS — `write_buffer_size_mb` 32→16, `block_cache_size_mb` 1024→256, `db_write_buffer_size_mb` 512→256, `max_utxos` 2M→250K.
- **config(testnet)**: Reduced simulator TPS from ~2000 to ~300 (snipers 10→3, fast traders 20→8, reduced sends_per_tick across agents).

### Infrastructure
- **infra(docker)**: Overhauled `Dockerfile.testnet` for jemalloc + RocksDB on Alpine/musl:
  - Added `clang18-dev`, `g++`, `linux-headers` build deps for RocksDB C++ compilation + bindgen.
  - Set `RUSTFLAGS="-C target-feature=-crt-static"` — dynamically links musl so build scripts can `dlopen(libclang.so)` (static musl blocks `dlopen`, breaking bindgen's runtime linking).
  - Added `libstdc++`, `libgcc` to runtime Alpine image for dynamically-linked binary.
  - Runtime container uses `user: "1000:1000"` (matching host `pms` user) instead of nonroot UID 65532.

---

## [0.6.2] - 2026-03-22 — Hardening: production-readiness quick wins

### Fixed
- **fix(storage)**: 7x `RwLock::unwrap()` in `InMemoryContractStore` replaced with poison-safe `unwrap_or_else(|p| p.into_inner())` pattern. Prevents cascading panics if a thread panics while holding the contract store lock.
- **fix(validations)**: Removed misleading `// TODO (MVP rapide: stub "Ok(())")` comment on `verify_tx_signatures()` in `check.rs`. Signature verification is fully implemented in `signature.rs` — the outdated comment was dangerous for auditors.
- **fix(tests)**: Re-enabled 2 previously `#[ignore]`'d admin wallet fee tests (`wallet_send_tx_fee_is_materialized_and_zeroed_and_visible_to_admin`, `wallet_send_tx_does_not_duplicate_fee_output_if_already_present`). Root cause: missing change output and manual UTXO persistence in test setup. All 3 wallet fee tests now pass.

### Added
- **feat(metrics)**: Added `pms_api_request_duration_seconds` Prometheus histogram with method/route labels. Buckets: 1ms to 5s. Uses Axum `MatchedPath` for route templates, preventing label cardinality explosion from dynamic URL segments.
- **feat(middleware)**: Added `track_latency` middleware in the global Axum layer stack, recording request duration for all API endpoints.

### Changed
- **config(testnet)**: Reduced `rate_limit_rps` from 50000→10000 and `burst` from 100000→20000 in `config.testnet.toml`. Still 5x the simulator's peak throughput (2000 TPS) but provides basic DoS protection on publicly exposed testnet.

---

## [0.6.1] - 2026-03-21 — Fix: fd exhaustion crash + metrics counter reset + dashboard TPS

### Performance
- **perf(dashboard)**: TPS chart was updating every ~10 seconds instead of every 1 second under high block load. Root cause: `fetchData()` bundled 6 API calls (`/metrics`, `/v1/supply`, `/v1/nodes`, `/v1/peers`, `/admin/ping`, `/v1/tokens`) in a single `Promise.all()` with 2s interval. When the engine was under load, slow endpoints (`/v1/supply`) blocked the lightweight `/metrics` call. Fix: split into two independent polling loops — fast metrics (1s, only `/metrics`) and slow data (5s, supply/nodes/peers/tokens). Added `metricsFetching` guard to prevent overlapping metrics calls. Relaxed `deltaTime < 10` guard to `< 30` so TPS data isn't discarded after brief network hiccups.

### Fixed
- **fix(server/critical)**: Engine crashed silently every ~2-2.5 hours with ExitCode 0 due to **file descriptor exhaustion**. Root cause: Docker default `ulimit -n = 1024` combined with `max_open_files = 1024` in RocksDB config, leaving zero fd headroom for TCP accept, logging, or other I/O. 113K+ "Too many open files" errors occurred before each crash. `listen_tls()` / `listen()` used `?` on `accept()`, causing a single fd error to kill the entire P2P listener and propagate through `srv.run()` to `main()`, which always returned `Ok(())` (exit code 0) regardless of error.
- **fix(server/critical)**: P2P listener `accept()` errors now use retry-with-backoff instead of `?` propagation. A transient OS error (fd exhaustion, EMFILE) no longer kills the server — the listener logs the error and retries after 1s, recovering automatically once fds are freed.
- **fix(main)**: `main()` now calls `std::process::exit(1)` when `srv.run()` returns (either Ok or Err), using `eprintln!` (unbuffered) to guarantee the error message is visible even when tracing can't write due to fd exhaustion. Previously, `main()` always returned `Ok(())` → exit code 0 → Docker reported "clean exit" → misleading diagnostics.
- **fix(metrics/critical)**: `pms_blocks_persisted_total` counter was never initialized for dynamic ledgers (e.g. eden) restored via `load_persisted_ledgers()`. After every engine restart, the dashboard showed a misleading gap (e.g. "DAG Size: 50K" vs "Blocks Persisted: 0") because the Prometheus counter started at 0 while `pms_blocks_total` loaded 50K blocks from RocksDB. Now all dynamic ledgers get their counter seeded from `block_count_estimate()` at startup.
- **fix(persist)**: `try_send()` in the background persist pipeline silently dropped blocks when the channel buffer (10K) was full. Added warning log with drop counter so operators can detect backpressure-induced data loss. Previously, blocks could be lost without any trace in logs.

### Added
- **feat(boot)**: Startup now reads `/proc/self/limits` and logs the fd limit. Warns if `ulimit -n < 8192` with instructions to set Docker ulimits.

### Infrastructure
- **infra(docker)**: `docker-compose.testnet.yml` now sets `ulimits: nofile: { soft: 65536, hard: 65536 }` for the engine container.
- **infra(config)**: `config.testnet.toml` `max_open_files` increased from 1024 to 4096, leaving ample headroom within the new 65536 fd limit.

---

## [0.6.0] - 2026-03-21 — Major structural refactoring: module splits + dead code removal

### Changed
- **refactor(storage)**: Split `rocks_store/store.rs` (2,426 lines) into 5 sub-modules: `activity_index.rs`, `dag_storage_impl.rs`, `maintenance.rs`, `secondary.rs`, and a trimmed `store.rs`. All `pub use` re-exports preserved.
- **refactor(server)**: Split `server.rs` (1,465 lines) into 6 sub-modules: `mod.rs`, `broadcast.rs`, `listener.rs`, `peer.rs`, `sync.rs`, `blocks.rs`.
- **refactor(server)**: Split `api.rs` (1,197 lines) into 7 sub-modules: `mod.rs`, `state.rs`, `middleware.rs`, `routes.rs`, `serve.rs`, `ledger_dispatch.rs`, `tasks.rs`.
- **refactor(server)**: Split `api_fn/activity.rs` (2,334 lines) into 6 sub-modules: `mod.rs`, `cache.rs`, `handler.rs`, `stream.rs`, `classify.rs`, `tests.rs`.
- **refactor(server)**: Split `fee_distribution.rs` (961 lines) into 5 sub-modules: `mod.rs`, `compute.rs`, `distribute.rs`, `inflation.rs`, `tests.rs`.
- **refactor(server)**: Split `api_fn/tx_helpers.rs` (896 lines) into 6 sub-modules: `mod.rs`, `fee_policy.rs`, `coin_selection.rs`, `block_ops.rs`, `fee_accumulation.rs`, `tests.rs`.
- **refactor(core)**: Split `concurrent_dag.rs` (1,829 lines) into 9 sub-modules: `mod.rs`, `core.rs`, `tips.rs`, `spent.rs`, `pruning.rs`, `finality.rs`, `bootstrap.rs`, `forge.rs`, `tests.rs`.
- **refactor(core)**: Split `net_adapter.rs` (1,282 lines) into 6 sub-modules: `mod.rs`, `persist.rs`, `query.rs`, `supply.rs`, `utxo.rs`, `helpers.rs`. Uses delegate-to-helper pattern (Rust constraint: single `impl Trait for Type` per file).
- **refactor(storage)**: Split `helpers.rs` (923 lines) into 5 sub-modules: `mod.rs`, `encoding.rs`, `time_index.rs`, `activity_keys.rs`, `classify.rs`, `tests.rs`.
- **refactor(config)**: Coordinator public key constants (`COORDINATOR_PUBLIC_KEY_MAINNET`, `COORDINATOR_PUBLIC_KEY_TESTNET`) moved from dead `pms-consensus` crate to `pms-config`. Added `NetworkMode::coordinator_public_key()` helper.

### Removed
- **remove(crate)**: Deleted `pms-crypto` — dead code (dummy `add()` function, empty `ed25519.rs`). Zero dependents.
- **remove(crate)**: Deleted `pms-consensus` — dead code (2 unused coordinator key constants, now in `pms-config`). Zero runtime dependents.

### Infrastructure
- **infra**: All 10 file splits preserve public API via `pub use` re-exports. Zero breaking changes.
- **infra**: 8 clippy warnings fixed (empty line after doc comment in server sub-modules).
- **infra**: Activity test imports fixed after module split (`classify::*` explicit import in tests.rs).

---

## [0.5.22] - 2026-03-21 — Memtable OOM fix: multi-ledger memory scaling

### Fixed
- **fix(storage/critical)**: RocksDB memtable OOM from multi-ledger CF explosion. With 2 ledgers (66 CFs), `write_buffer_size_mb=128 × max_write_buffer_number=6 × 66 CFs = 50 GB theoretical max` — heap reached 12 GB (confirmed via `/proc/1/smaps_rollup`) within hours, triggering OOM kills (4 restarts). Fixed by reducing `write_buffer_size_mb` default from 128 to 32 and `max_write_buffer_number` from 6 to 3. New worst-case: `66 × 3 × 32 = 6.3 GB` memtables — safe within 14 GB Docker limit.
- **fix(storage)**: Corrected `db_write_buffer_size_mb` documentation — it is a **flush trigger**, NOT a hard memory cap. Immutable memtables waiting for flush still consume RAM beyond this limit. This misunderstanding was a contributing factor to the v0.5.21 OOM.

### Changed
- **change(config/testnet)**: `write_buffer_size_mb` reduced 128 → 32, `max_write_buffer_number` reduced 6 → 3, `db_write_buffer_size_mb` reduced 1024 → 512. VPS sizing guide rewritten with multi-ledger CF count warnings.
- **change(storage)**: `RocksMemoryConfig` default `write_buffer_size_mb` reduced 128 → 32 for multi-ledger safety. Doc-comments updated with memory scaling formula.

---

## [0.5.21] - 2026-03-21 — Direct I/O: eliminate Docker OOM crashes

### Performance
- **perf(storage/critical)**: RocksDB Direct I/O enabled (`set_use_direct_reads`, `set_use_direct_io_for_flush_and_compaction`). Bypasses kernel page cache entirely, eliminating 4-10 GB of cgroup-accounted memory that caused Docker OOM kills within hours of sustained operation. All SST reads now go exclusively through RocksDB's own block cache. Root cause fix for production crashes: Linux counts page cache towards cgroup `mem_limit`, so Application RSS (2-3 GB) + page cache (4-10 GB) exceeded the 14 GB Docker limit.
- **perf(storage)**: `block_cache_size_mb` default increased 512 → 1024 MB. With Direct I/O, the block cache is the ONLY read cache (kernel page cache bypassed). Larger cache ensures index/filter blocks + hot data blocks remain in RAM.

### Changed
- **change(storage)**: `advise_random_on_open(true)` removed from both `cf_opts_with_bloom()` functions. Direct I/O makes fadvise hints irrelevant — the kernel page cache is no longer used at all.
- **change(config/testnet)**: `block_cache_size_mb` increased 512 → 1024 MB. Memory sizing guide updated for Direct I/O era (cache column doubled in VPS sizing table).

---

## [0.5.20] - 2026-03-21 — RocksDB write stall elimination: sustained high-TPS tuning

### Performance
- **perf(storage/critical)**: RocksDB write stall prevention v2. L0 thresholds doubled again (40/56 → 80/120), pipelined writes enabled (`set_enable_pipelined_write`), background jobs scaled to CPU core count (min 8), sub-compactions increased (3 → 4), memtable merge before flush (`min_write_buffer_number_to_merge = 2`). Eliminates the periodic 20-60 blk/s stalls observed in 75-minute VPS monitoring.
- **perf(storage/critical)**: Multi-block WriteBatch in background persist. New `DagStorage::append_blocks_batch()` batches up to 64 blocks into a single `WriteBatch` + `db.write()` call. Reduces WAL appends and DB mutex acquisitions by up to 64x. RocksStore implementation uses `multi_get_cf` for batch dedup check and single atomic write. Default trait impl falls back to per-block writes for non-RocksDB backends.

### Added
- **feat(storage)**: `DagStorage::append_blocks_batch()` — batch block persistence with default per-block fallback.
- **feat(storage)**: `RocksStore::append_blocks_batch()` — optimized single-WriteBatch implementation for multi-block persistence.

### Changed
- **change(config/testnet)**: `max_utxos` increased 250K → 2M. With simulator generating 2M+ UTXOs, the 250K LRU cache had 87.5% miss rate — every coin selection triggered ~900 RocksDB reads. Memory cost: ~400 MB (acceptable on 16 GB VPS).
- **change(config/testnet)**: `max_write_buffer_number` increased 3 → 6. More memtable buffering before flush stalls under sustained write pressure.

---

## [0.5.19] - 2026-03-20 — Sustained TPS degradation elimination: 4 performance fixes

### Performance
- **perf(server/critical)**: Coin selection O(N log N) → O(1) fast path. `select_utxos()` now collects at most 256 UTXOs via `utxos_for_selection()` with early-exit from the DashSet address index. For coordinator addresses with millions of fee reward UTXOs, this avoids cloning/sorting the entire set. Falls back to full scan + sort only when 256 UTXOs can't cover the target (rare). New `utxos_by_address_for_selection()` method on `ShardedUtxoSet` + `utxos_for_selection()` trait method on `NetDagAdapter`.
- **perf(server/critical)**: Eliminate coordinator UTXO proliferation. All 6 callers of `create_reward_block()` (wallet_send_simple, send_tx, token creation, NFT mint, contract deploy, bridge) now use `accumulate_tx_fee()` which pools fees for periodic consolidated distribution. At 2000 TPS with 10s distribution interval, coordinator UTXO creation drops from 7200/hour to ~360/hour (20x reduction). Root cause fix for sustained TPS degradation.
- **perf(core)**: Background persist batch draining. Consumer loop now drains up to 64 jobs per iteration via non-blocking `try_recv()`. Finality persistence is batched across all jobs in the batch, reducing individual `persist_final()` calls. Reduces channel pressure under high-TPS load.

### Fixed
- **fix(server/critical)**: FeePool race condition — atomic swap eliminates fee loss. `perform_fee_distribution()` previously used read-lock snapshot + later write-lock reset, losing fees accumulated between the two operations. Now uses `std::mem::replace` atomic swap (single write lock, ~1μs). Error recovery via `merge_from()` restores fees to pool on persist failure. Zero fee loss guaranteed.

### Added
- **feat(core)**: `FeePool::merge_from()` — merges another pool's data for error recovery after failed distribution.
- **feat(core)**: `ShardedUtxoSet::utxos_by_address_for_selection()` — early-exit UTXO collection with limit and asset filtering at compact level.
- **feat(interface)**: `NetDagAdapter::utxos_for_selection()` — trait method for limited coin selection with default fallback implementation.
- **feat(server)**: `accumulate_tx_fee()` helper in tx_helpers — unified fee accumulation for all transaction types.

### Changed
- **change(server)**: `create_reward_block()` deprecated in favor of `accumulate_tx_fee()`. Function body preserved for backward compatibility.
- **change(server)**: Fee distribution timing changed from immediate (per-TX Reward block) to periodic (consolidated via `spawn_fee_distributor_task`). Configurable via `distribution_interval_sec` (default 10s on testnet).

---

## [0.5.18] - 2026-03-20 — Fix supply endpoint EDN wallet balances + Eden TPS optimization + deploy resilience

### Added
- **feat(test)**: `test_sustained_tps_stress` — 5-minute sustained TPS stress test in DAG sandbox (80 workers, 300s). Each `send_simple` creates 2 blocks (TX + Reward). Measures TPS in 5s intervals with time-series report (TPS, block count, P50/P95/P99 latencies). Detects degradation by comparing first-minute vs last-minute avg TPS. **Proved: 13,362 avg TPS over 5 min, 4.0M TX, 8.02M blocks (26,712 blk/s), 0 failures, 4.6% degradation — EXCELLENT.** RocksDB `block_count_estimate()` severely undercounts under write pressure (reported 910K vs 8.02M actual) — test uses accurate `TX×2` calculation.

### Fixed
- **fix(infra)**: `deploy-testnet.sh` and `upgrade-testnet.sh` now survive Docker Compose ghost container errors. Root cause: Docker Compose v2 can desync with containerd, leaving phantom container references that cause `"No such container"` errors. Fix: (1) pre-cleanup via `docker compose rm -f -s` + project-label cleanup, (2) `|| true` on `docker compose up` (ghost errors don't abort the script), (3) per-service verification loop — if any service didn't start, it's retried individually. Also added `--remove-orphans` to all `docker compose up` calls.
- **fix(api/critical)**: `GET /v1/supply` wallet balances (`admin_balance`, `node_balance`, `treasury_balance`) always showed PMS native balance, even when `circulating_supply` auto-resolved to edenite on custom ledgers. Dashboard showed "2.36 EDN circulating" but "0 EDN" for all wallets. Root cause: all wallet balance calls used `balance_by_address()` (PMS native only) instead of `balance_by_address_and_asset()` with the resolved asset. Fix: when a custom token is resolved (auto-fallback or explicit `?asset_id=`), wallet balances now use `balance_by_address_and_asset(&addr, resolved_asset)`.

### Added
- **feat(simulator)**: `edn_sends_per_tick` config field for `AgentGameConfig`. Like PMS `sends_per_tick`, allows each agent to send N sequential EDN transfers per tick during Phase 2 instead of 1. Each send re-queries balance for accurate UTXO tracking. Break on error or balance below threshold. Default: 1 (backward compat).
- **feat(test)**: `test_supply_endpoint_edn_balances` — sandbox test validating the supply endpoint fix. Burns 5 cubes → distributes EDN refunds → sends EDN (triggering 5% transfer fee) → queries `/l/eden/v1/supply?asset_id=edenite` → asserts `admin_balance > 0` (was always "0" before the fix). Also validates auto-resolve behavior when PMS native exists on eden.
- **feat(test)**: `get_supply()` helper method on Sandbox struct — queries supply endpoint with optional ledger and asset_id parameters.

### Changed
- **change(simulator)**: Testnet `burn_cooldown_ticks` increased to align with `distribution_interval_sec`: users/miners 10→15, whales 10→5 (×5s=25s), savers 10→3 (×10s=30s). Ensures agents stay in cooldown long enough for `fee_distribution` (now 10s) to deliver EDN UTXOs before Phase 3 remint triggers. Previously, cooldown (10s) expired before distribution (30s) → Phase 2 (send EDN) almost never fired.
- **change(simulator)**: All game-enabled agent groups now have `edn_sends_per_tick` configured: users=5, miners=10, whales=3, savers=5. Estimated Eden TPS boost: ~3→~355 EDN sends/s.
- **change(config)**: Testnet `distribution_interval_sec` reduced 30→10s. Faster EDN UTXO delivery aligns with agent cooldown windows.

### Infrastructure
- **infra(config)**: `agents_testnet.toml` and `agents_dev.toml` updated with new `edn_sends_per_tick` and `burn_cooldown_ticks` values per agent group.

---

## [0.5.17] - 2026-03-19 — EDN lifecycle integration test + diagnostic logging

### Added
- **feat(test)**: `test_pms_throughput_benchmark` — sandbox benchmark proving PMS engine handles ~10,000 TPS (10 workers × 100 tx, 100% success rate). Demonstrates that simulator's ~200 PMS TPS is an agent config bottleneck (1 tx/tick/agent), not an engine limitation. Engine headroom: ~50x.
- **feat(simulator)**: `sends_per_tick` config field for `AgentBehavior::Random` and `Coordinator`. Allows each agent to send N sequential PMS transactions per tick instead of 1. Solves PMS TPS disparity vs Eden (200 vs 2000) by multiplying each agent's throughput. Each send is sequential within a wallet (UTXO chain dependency), but concurrent across agents.
- **feat(test)**: `test_edn_transfer_fee_flow` — comprehensive sandbox test validating the COMPLETE Edenite lifecycle: cube NFT burn → EDN refund (AccumulateRefund) → FeePool distribution → EDN UTXOs → send EDN → 5% TransferFee → coordinator receives EDN. Includes 7 assertions with conservation check (remaining + sent + fee = refund). Validates the exact flow the VPS simulator runs.
- **feat(test)**: Sandbox helpers: `get_utxos()`, `get_asset_balance()`, `register_contract()`, `mint_nft()`, `burn_nft_simple()`, `send_asset()` — reusable building blocks for future integration tests.
- **feat(simulator)**: Diagnostic logging for Phase 2 detection in `RandomAgent::game_tick()` — logs EDN balance checks (non-zero), query failures, and Phase 2 entry events. Helps diagnose why agents may never enter the EDN transfer phase on the VPS.
- **feat(simulator)**: Diagnostic logging in `GameEngine::send_edenite()` — pre-send (amount, recipient, asset) and post-send (block_id, gas_fee, transfer_fee) log lines.
- **feat(simulator)**: `transfer_fee` field added to `SendResponse` struct in `types.rs` for visibility into smart contract transfer fees.
- **feat(contracts)**: Debug logging in `evaluate_transfer()` — logs when no transfer contracts found and when evaluating contracts (count, amount, asset, ledger).

### Fixed
- **fix(test)**: `boot_sandbox()` restructured to load admin wallet FIRST, then write coordinator keys into config file BEFORE `LedgerManager::bootstrap()`. Critical fix: `CoreAdapter::new()` calls `load_config()` internally — programmatic settings modifications were ignored for coordinator key, causing NFT burn validation to reject coordinator-signed burns.

### Performance
- **perf(simulator)**: Lock-free game engine pattern — `GameEngine` write lock no longer held during HTTP calls. Previously, 65 agents competed for a single `RwLock<GameEngine>` write lock held for 1-2 seconds each during Phase 1 (burn) and Phase 3 (remint 80-120 cubes), serializing all game operations. New static methods (`execute_burn_batch()`, `generate_mint_specs()`, `execute_mints_parallel()`) run HTTP calls without any lock. Write lock held only for brief HashMap registry operations (`drain_cubes()`, `restore_cubes()`, `register_minted()`).
- **perf(simulator)**: Cached game client — `RandomAgent` caches `(DagClient, edenite_asset_id)` on first game_tick instead of acquiring a read lock every tick. Phase 2 (send EDN) and EDN balance queries now run entirely lock-free.

### Changed
- **change(simulator)**: `sends_per_tick` added to `AgentBehavior::Random` (default: 1). Agents now send N PMS transactions per tick in a sequential loop. Configured values: snipers=25 (1250 tx/s), fast=15 (480 tx/s), users=5 (60 tx/s), whales=3, savers=5. Theoretical testnet total: ~1793 PMS tx/s (was ~95 with sends_per_tick=1).
- **change(simulator)**: `burn_cooldown_ticks` added to `AgentGameConfig` (default: 10 ticks). After burning cubes, agents wait N ticks before reminting, giving `fee_distribution` time to deliver EDN UTXOs. Without this, agents cycled burn→remint faster than the 600s distribution interval, so Phase 2 (send EDN → trigger TransferFee) was almost never reached. During cooldown, agents check EDN balance each tick and enter Phase 2 immediately when EDN arrives.
- **change(simulator)**: All agent config files (`agents_dev.toml`, `agents_testnet.toml`) updated with `burn_cooldown_ticks = 10` and `sends_per_tick` tuned per agent group.

### Infrastructure
- **infra(docker)**: `docker-compose.testnet.yml` healthcheck timing adjusted: `interval=10s` (was 5s), `timeout=5s` (was 3s), `retries=10` (was 15), `start_period=300s` (was 120s). Prevents premature unhealthy status during initial bootstrap with large block counts.

---

## [0.5.16] - 2026-03-19 — Revert TPS regression + TPS logger + deploy automation + DAG sandbox

### Added
- **feat(server)**: TPS logger — periodic throughput recording for production diagnostics. Spawns a background task that writes a JSONL line every 10 minutes to `{data_dir}/tps_log.jsonl`. Each deployment gets a unique UUID so operators can distinguish restarts from sustained runs. Fields: `ts`, `epoch_ms`, `deployment_id`, `ledger`, `tps_60s`, `block_count`, `circulating_supply`, `total_burned`, `node_pk`, `uptime_min`.
- **feat(deploy)**: `deploy-testnet.sh` now supports `--yes`/`-y` non-interactive mode for CI/CD and AI-driven deploys. Auto-answers prompts with defaults, reuses admin token from backup, skips macOS file picker dialog. Backup saved to the operator backup folder in auto mode.
- **feat(test)**: DAG Sandbox (`dag_sandbox.rs`) — production-like in-process PMS engine for integration tests. Boots full LedgerManager + EventBus + ContractListener + fee distribution on a random port with tempdir RocksDB. Reusable `boot_sandbox()` returns a `Sandbox` struct with helpers: `create_ledger()`, `deposit_gas_pool()`, `faucet_mint()`, `send_simple()`, `get_balance()`, `distribute_fees()`. First test: `test_coordinator_receives_eden_fees` verifies coordinator receives fee revenue from eden transactions via immediate Reward blocks.
- **feat(test)**: Local TPS Benchmark (`local_bench.rs`) — in-process benchmark simulating 6 vCores (VPS constraint). Achieves ~9,000 TPS locally vs 2,000 TPS on VPS. Dev mode config generation (no coordinator key enforcement).
- **change(api)**: `FeePoolRefundSink` made `pub` in `api.rs` for integration test wiring.

### Fixed
- **fix(server/critical)**: UTXOs endpoint (`GET /v1/wallet/{address}/utxos`) was missing `asset_id` field in the response. `UtxoFlatItem` dropped `asset_id` from `TxOutput` during conversion — clients filtering by asset always saw 0 balance (e.g., EDN). Added `asset_id: Option<String>` to `UtxoFlatItem`.
- **fix(simulator)**: `UtxoEntry` field names (`txid`/`index`) didn't match server's camelCase format (`txId`/`outIdx`). Deserialization failed silently → balance always 0. Added `#[serde(alias)]` to accept both formats.
- **fix(server)**: Activity cache eviction was broken — cache could grow unboundedly. Fixed: two-phase eviction.
- **fix(server)**: Node registry `cleanup_stale()` was defined but never called. Fixed: piggyback cleanup on `register()`.

### Reverted
- **revert(server/critical)**: Restored `add_utxo()`/`apply_utxo_delta()` calls after `persist_block()` in 6 code paths: `fee_distribution.rs` (Mint + Reward), `wallet_factory.rs` (faucet mint), `tx_helpers.rs` (per-tx reward), `token.rs` (token mint), `compliance.rs` (Seize + Reverse). Removing these caused the 22x TPS regression (2000→90). The `add_utxo` calls make UTXOs immediately available in RAM for subsequent transactions; without them, the system stalled waiting for `persist_block`'s async delta propagation.
- **revert(storage)**: Removed `use_direct_io_for_flush_and_compaction(true)` (does not help, made newly-flushed SSTs cold). Kept `advise_random_on_open(true)` — essential to prevent OOM on 8 GB Docker cgroups. The TPS=90 was misattributed to `advise_random`; the true cause was the `add_utxo` removals above.

### Performance
- **perf(server/critical)**: `internal_health()` endpoint called `all_block_ids()`, loading ALL block IDs into a `Vec<String>`. At 15M blocks, this allocated **~1.2 GB per call**. Replaced with `block_count_estimate()` (O(1), 0 bytes).
- **perf(main)**: `block_count()` at startup replaced with `block_count_estimate()` — eliminates a full RocksDB table scan (O(N) with N=15M) during boot.
- **perf(wallet)**: `gather_wallet_utxos_dec()` and `gather_address_utxos_dec()` no longer call `all_block_ids()` for large `scan_limit` values. Now always uses bounded `recent_ids(scan_limit)`.

### Changed
- **change(api)**: `API_VERSION` bumped 6 → 7 (UTXOs endpoint now includes `asset_id` field).

---

## [0.5.14] - 2026-03-18 — Fix custom ledger path routing + balance endpoint enhancement

### Fixed
- **fix(server/critical)**: All per-ledger endpoints with path parameters (`/l/{id}/v1/wallet/{address}/utxos`, `/v1/nft/{token_id}`, `/v1/blocks/{id}`, `/v1/wallet/{address}/nfts`, `/v1/wallet/{address}/activity`, `/v1/tokens/{asset_id}`) returned **500 Internal Server Error** on custom ledgers. Root cause: Axum's outer `Path` extraction (`ledger_id`, `rest`) leaked into the inner router via request extensions, causing handlers expecting 1 path param to receive 3. Fix: reset `parts.extensions` before forwarding to inner router. **Impact**: This bug silently broke the simulator's EDN balance queries — agents could never see their EDN → never triggered Phase 2 (EDN transfers) → TransferFee contract never fired → coordinator received 0 fees.

### Added
- **feat(api)**: `POST /v1/balance` now accepts optional `ledger_id` and `asset_id` fields. Clients can query any ledger's balance from the main endpoint (e.g., `{"address":"8e1...", "ledger_id":"eden", "asset_id":"edenite"}`). Response echoes back `ledger_id` and `asset_id` for clarity.
- **feat(interface)**: Added `balance_by_address_and_asset()` to `NetDagAdapter` trait — supports asset-filtered balance queries (PMS native O(1) cache, custom tokens via shard scan).

### Changed
- **change(api)**: `API_VERSION` bumped 5 → 6 (new balance endpoint fields, path routing fix).

---

## [0.5.13] - 2026-03-18 — Fix bootstrap OOM: chronological loading + ghost cleanup

### Performance
- **perf(core/critical)**: Bootstrap now loads blocks **chronologically** via `by_time` CF reverse iterator instead of lexicographically. Block IDs are hashes, so lexicographic "newest N" selects random blocks — causing 99.8% orphan tips (49,904/50,000 on Eden with 13.2M blocks). Chronological loading preserves parent-child locality, reducing orphans to ~2-5%.
- **perf(ledger/critical)**: Eliminated ~1.16 GB allocation in `LedgerInstance::bootstrap()`. `all_block_ids()` loaded all 13.2M IDs into a Vec just to check `.is_empty()`. Replaced with `is_empty()` — a single RocksDB iterator seek (O(1), 0 bytes).
- **perf(core)**: `block_count_estimate()` uses RocksDB `estimate-num-keys` property (O(1)) instead of full table scan for diagnostic logging.
- **perf(core)**: Ghost entry cleanup after bootstrap. Parent IDs referenced by loaded blocks but outside the loaded window created phantom entries in `children_count`/`children_idx` DashMaps (~100-800 MB). `cleanup_ghost_entries()` removes them in a single pass.
- **perf(server)**: `get_block_parents()` fallback in `tx_helpers.rs` replaced `all_block_ids()` (full scan) with `recent_ids(1)` (O(1)).

### Added
- **feat(storage)**: 3 new `DagStorage` trait methods with optimized `RocksStore` overrides:
  - `is_empty()` — O(1) single iterator seek on `idx_blocks` CF
  - `newest_block_ids_by_time(n)` — reverse iterator on `by_time` CF for chronological ordering, with fallback to lexicographic when `by_time` is empty (e.g. after `import_json`)
  - `block_count_estimate()` — O(1) via RocksDB `rocksdb.estimate-num-keys` property
- **feat(core)**: `ConcurrentDag::cleanup_ghost_entries()` — post-bootstrap pass that removes DashMap entries for parent block IDs not in the loaded block set.

### Changed
- **change(core)**: Bootstrap `insertion_order` now uses the loading order directly (oldest-first from chronological iterator) instead of re-sorting lexicographically. This means `prune_oldest()` evicts truly oldest blocks first.
- **change(core)**: Bootstrap diagnostic log changed from `warn` to `info` level and reports "post-ghost-cleanup" counts.

---

## [0.5.12] - 2026-03-18 — Fix PMS fee bootstrap deadlock on custom ledgers

### Fixed
- **fix(server/critical)**: Custom asset transfers (e.g., EDN on eden) failed with "insufficient PMS for fee" because agents had no PMS on the custom ledger. This created a chicken-and-egg deadlock: PMS fees required PMS to exist, but PMS could only appear via fee distribution which required successful transfers. Now, when PMS is unavailable for the protocol fee on custom asset transfers, the fee is gracefully waived. Smart contract transfer fees (in the custom asset) still apply, providing fee revenue to the ledger creator.
- **fix(server)**: `create_reward_block()` silently swallowed errors (returned `None` without logging). Added structured logging for forge failures, persist rejections, and persist errors — makes debugging fee distribution issues on custom ledgers visible in production logs.
- **fix(server)**: `perform_fee_distribution()` used `state._cfg.network.network_id` (ServerConfig) instead of `state.settings.network.network_id` (Settings). While functionally equivalent today (both load global config), `_cfg` is an internal field not intended for fee distribution. Switched to the canonical `settings` field for consistency and future-proofing.

---

## [0.5.11] - 2026-03-17 — Fix bootstrap OOM on large ledgers

### Performance
- **perf(core/critical)**: Bootstrap no longer loads all block IDs into memory. Added `newest_block_ids(n)` to `DagStorage` trait — uses a **reverse RocksDB iterator** to read only the N newest IDs. For Eden (7.8M blocks), this reduces bootstrap memory from ~500 MB (full `Vec<String>`) to ~1.6 MB (25K IDs only). Eliminates the primary cause of OOM kills on 8 GB VPS.
- **perf(storage)**: `RocksStore::newest_block_ids()` override uses `IteratorMode::End` to read N keys in reverse order, then reverses for ascending lex order. O(N) instead of O(total_blocks).

### Changed
- **change(docker/testnet)**: Engine memory limit raised from 6g→7g to provide headroom on 8 GB VPS.
- **change(config/testnet)**: Added RAM scaling guide (8/16/32 GB) as comments in `[rocks]` section for easy tuning.

---

## [0.5.10] - 2026-03-17 — Fix transfer fees broken on custom ledgers

### Fixed
- **fix(server/critical)**: Transfer fees (smart contract `OnTransfer` trigger) never applied on custom ledgers. `evaluate_transfer()` in `prepare_tx()` and `wallet_send_simple()` queried the per-ledger store (empty `contracts` CF) instead of the main store where contracts are registered. Added `contract_store: Arc<dyn ContractStorage>` to `AppState` — always points to main RocksDB. Burn refunds were unaffected (used separate `main_store_for_contracts`).
- **fix(tests)**: Updated all test files constructing `Settings` inline to include fields added in v0.5.7–v0.5.9 (`Rocks::max_open_files`, `P2pConfig` scaling limits).

---

## [0.5.9] - 2026-03-17 — Configurable P2P scaling limits

### Added
- **feat(config)**: 6 new `[p2p]` TOML settings for P2P resource limits: `max_connections` (default 256), `per_peer_queue_cap` (default 2000), `max_orphans` (default 2000), `max_inflight_requests` (default 10000), `max_parent_deps` (default 5000), `max_peer_retries` (default 20).
- **feat(server)**: `Server` struct stores P2P limits from config instead of reading hardcoded constants. `api_only()` uses `P2pConfig::default()` values.

### Changed
- **change(server)**: All P2P resource limits (`MAX_PEER_CONNECTIONS`, `PER_PEER_Q_CAP`, `MAX_INFLIGHT_GETBLOCK`, `MAX_ORPHANS`, `MAX_PARENT_DEPS`) replaced with configurable fields read from `[p2p]` TOML section. No recompilation needed for scaling.
- **change(main)**: `MAX_PEER_RETRIES` hardcoded constant removed — now reads `max_peer_retries` from `[p2p]` config.
- **change(config/testnet)**: Added P2P limits documentation to testnet config with recommended values for 8 GB VPS.

---

## [0.5.8] - 2026-03-17 — Pre-production stability audit (crash prevention)

### Fixed
- **fix(storage/critical)**: RocksDB `max_open_files` now configurable (default 512). Previously unlimited — with 66+ CFs on VPS (ulimit=1024), FD exhaustion caused crashes.
- **fix(fee_distribution/critical)**: Replaced all `[0]` index accesses on treasury wallet lists with `.first()` / `.cloned()`. Empty treasury config no longer panics.
- **fix(storage/critical)**: Activity pagination iterator `list_wallet_activity_paginated()` no longer panics on empty/exhausted iterators. Defensive `Option` handling replaces `.unwrap()` chain.
- **fix(storage/critical)**: `from_be_i64()`, `be_to_ts()`, `le_to_u64()` now return 0 for malformed input instead of panicking on non-8-byte slices.
- **fix(ledger/critical)**: `ensure_schema()` failure is now fatal (`bail!`) instead of silently logged as `warn!`. Prevents operating on outdated/corrupted schema.
- **fix(server)**: TLS config `.unwrap()` replaced with proper error message when `api_tls_enabled=true` but `[tls]` section missing.
- **fix(bridge)**: `disable_bridge()` `.expect()` replaced with `anyhow::bail!` to handle race condition where link is deleted between disable and get.
- **fix(economics)**: `TpsTracker` mutex lock uses `unwrap_or_else(|e| e.into_inner())` to recover from poison instead of cascading panics.

### Added
- **feat(main/critical)**: Graceful SIGTERM/SIGINT shutdown handler. On Docker stop: flushes RocksDB WAL for all ledgers before exiting. Prevents WAL corruption from mid-write kills.
- **feat(server)**: P2P connection semaphore (max 256 concurrent inbound connections). Prevents OOM from connection bombs.
- **feat(config)**: `max_open_files` field in `[rocks]` config section and `RocksMemoryConfig` struct.
- **feat(validation)**: `skip_utxo_checks=true` now emits `tracing::error!` audit log. Flags accidental bypass of double-spend detection in production.

### Changed
- **change(main)**: Peer retry loop now uses exponential backoff (5s→60s) with max 20 attempts instead of retrying forever. Prevents leaked tasks for unreachable peers.
- **change(limits)**: Reduced P2P memory constants for VPS: `PER_PEER_Q_CAP` 10K→2K, `MAX_INFLIGHT_GETBLOCK` 100K→10K, `MAX_ORPHANS` 10K→2K, `MAX_PARENT_DEPS` 20K→5K. Saves ~240 MB under load.

---

## [0.5.7] - 2026-03-17 — Configurable RocksDB memory tuning (OOM prevention)

### Added
- **feat(config)**: 4 new `[rocks]` settings for RocksDB memory control: `write_buffer_size_mb` (per-CF memtable, default 128), `max_write_buffer_number` (per-CF, default 3), `block_cache_size_mb` (shared LRU, default 512), `db_write_buffer_size_mb` (global memtable cap, default 512).
- **feat(storage)**: `RocksMemoryConfig` struct — encapsulates RocksDB memory tuning parameters, passed to `new()` and `open_db_multi_prefix()`. `Default` impl preserves backward-compatible values.
- **feat(storage)**: Global memtable budget via `set_db_write_buffer_size()` — caps total memtable memory across ALL column families. Critical for multi-ledger setups where N×33 CFs can spike and OOM.
- **feat(storage)**: Startup log line showing applied memory tuning (`write_buffer_mb`, `max_write_buffers`, `block_cache_mb`, `db_write_buffer_mb`).

### Changed
- **change(storage)**: `apply_db_tuning()` now accepts `&RocksMemoryConfig` instead of using hardcoded values. All 4 memory pools are configurable.
- **change(storage)**: `RocksStore::new()` and `open_db_multi_prefix()` now require a `&RocksMemoryConfig` parameter.
- **change(config/testnet)**: Testnet config tuned for 8 GB VPS with multiple ledgers: `write_buffer_size_mb=64`, `block_cache_size_mb=256`, `db_write_buffer_size_mb=512`.

---

## [0.5.6] - 2026-03-16 — Multi-wallet TransferFee splits + Ledger ownership transfer

### Added
- **feat(contracts)**: `TransferFeeSplit` struct — each split has `address: String` and `share_bps: u32` (basis points out of 10,000). `ContractAction::TransferFee` now uses `splits: Vec<TransferFeeSplit>` instead of a single `beneficiary_address`. Dust-free rounding: last split gets `total - sum(previous)`.
- **feat(contracts)**: `ContractAction::validate()` method — validates TransferFee splits sum to 10,000, non-empty, positive shares, non-empty addresses.
- **feat(contracts)**: Contract update endpoint `PUT /admin/contracts/{contract_id}` — partial update of scope, actions, enabled. Auto-bumps contract version. Validates TransferFee splits on update.
- **feat(storage)**: `update_contract()` method on `ContractStorage` trait + RocksDB and InMemory implementations.
- **feat(storage)**: `LedgerDefStorage` trait — `get_ledger_def()`, `put_ledger_def()`, `list_ledger_defs()`, `update_owner()`. RocksDB implementation in new `ledger_defs` column family.
- **feat(storage)**: Schema migration 8→9 — adds `ledger_defs` column family for persisting ledger definitions.
- **feat(ledger)**: Ledger ownership transfer via DAG block — `POST /admin/ledgers/{ledger_id}/transfer-ownership` creates an encrypted `LedgerOwnershipTransfer` block in the DAG for full traceability, then applies state change to RocksDB + RAM.
- **feat(ledger)**: `owner_pubkey` and `owner_x25519_pubkey` fields in `CreateLedgerRequest` — specify ownership and encryption key at creation time.
- **feat(ledger)**: Ledger definition persistence — dynamically created ledgers and ownership changes survive restarts. `load_persisted_ledgers()` called at startup.
- **feat(ledger)**: `LedgerManager::update_def()` — hot-swap a ledger's definition in-memory without restart.
- **feat(payload)**: New `PlainPayload::LedgerOwnershipTransfer` variant (#18) — records ledger ownership changes in the DAG. Contains cleartext `ledger_id` for routing/validation + `EncryptedPayload` with `OwnershipTransferData` (new_owner_pubkey, reason). Encrypted for coordinator + current owner + new owner (X25519+AES-256-GCM).
- **feat(config)**: `owner_x25519_pubkey: Option<String>` on `LedgerDef` — stores the owner's X25519 public key for encrypted DAG blocks.

### Changed
- **change(contracts)**: `ContractAction::TransferFee` now uses `splits: Vec<TransferFeeSplit>` instead of single `beneficiary_address: String`. Breaking change for contract registration payloads.
- **change(config)**: Added `Serialize` derive to `LedgerDef`, `LedgerFeesOverride`, `LedgerValidationOverride` (needed for RocksDB JSON persistence).
- **change(server)**: `API_VERSION` 4 → 5 (contract update endpoint + TransferFee splits format + ownership transfer).
- **change(storage)**: `CURRENT_VER` 8 → 9 (new `ledger_defs` column family).
- **change(simulator)**: Updated `ContractActionSim::TransferFee` to use `TransferFeeSplitSim` splits format.
- **change(ledger)**: Ownership transfer refactored from direct RocksDB write to DAG-block-first pattern (encrypted `LedgerOwnershipTransfer` block → persist → apply state). Follows blockchain convention: all state mutations go through the DAG.

---

## [0.5.5] - 2026-03-16 — Smart contract transfer fees (deductive, per-ledger)

### Added
- **feat(contracts)**: New `OnTransfer` trigger in `ContractTrigger` — fires on UTXO token transfers. Supports `asset_id` filter (None = any asset, Some("edenite") = specific).
- **feat(contracts)**: New `TransferFee` action in `ContractAction` — routes a fee to a fixed `beneficiary_address`. Uses `TransferFeeFormula` (PercentageBps or FixedAmount).
- **feat(contracts)**: New `TransferFeeFormula` enum — `PercentageBps { rate_bps }` (fee = amount * bps / 10000) and `FixedAmount { amount }` (flat fee per transfer).
- **feat(contracts)**: `evaluate_transfer()` in `pms-contracts/engine.rs` — evaluates transfer fee contracts at TX preparation time. Returns `Vec<TransferFeeResult>` with beneficiary + fee amount.
- **feat(storage)**: `find_transfer_contracts()` method on `ContractStorage` trait + RocksDB and InMemory implementations. Filters by `asset_id`, `ledger_id`, scope, and enabled status.
- **feat(server)**: Transfer fee outputs added to `prepare_tx()` and `wallet_send_simple()`. The fee is an additional `TxOutput` in the transaction (deductive: sender pays amount + fee). No minting — pure UTXO output.
- **feat(server)**: `transfer_fee` field added to `PrepareTxResponse` and `SendSimpleResponse` — clients can display the total cost breakdown.
- **feat(simulator)**: `GameEngine::setup()` now registers a 5% transfer fee contract on the game ledger, routing fees to the coordinator wallet (ledger creator revenue).

### Changed
- **change(server)**: `API_VERSION` 3 → 4 (tx/prepare and send_simple responses now include `transfer_fee` field).

---

## [0.5.4] - 2026-03-16 — Fix backup path writing to container layer instead of volume

### Fixed
- **fix(storage/critical)**: RocksDB checkpoints (backups) were written to `./backups/pms` (relative CWD), which in Docker resolves to the container's writable layer instead of the mounted volume. On testnet with hourly checkpoints and 7 retained copies, this filled the entire 237 GB disk. Backup path now derived from the DB path itself (`db_path.parent()/backups/pms`), guaranteeing checkpoints land on the same volume as the data.

### Changed
- **change(storage)**: Added `db_path: PathBuf` field to `RocksStore` struct. Populated from the actual DB path in all constructors (`new()`, `from_shared_db()`, `open_read_only()`, `open_secondary()`).
- **change(storage)**: Reduced checkpoint rotation from 7 to 3 retained copies (75 GB → 75 GB max instead of 175 GB).

---

## [0.5.3] - 2026-03-16 — Fix EventBus routing: burns on custom ledgers now reach ContractListener

### Fixed
- **fix(contracts/critical)**: Burns on custom ledgers (eden, etc.) emitted `NftBurnProcessed` on the **per-ledger** EventBus, but the `ContractListener` was subscribed to the **main** EventBus only. Events never reached the listener → zero EDN distributed. Fixed by adding `contract_event_bus: Option<EventBus>` to `AppState`, always pointing to the main adapter's bus. `emit_nft_burn_processed()` now uses this shared bus regardless of which ledger the burn occurs on.

---

## [0.5.2] - 2026-03-15 — Extract contract engine into pms-contracts crate + EventBus decoupling

### Changed
- **refactor(contracts)**: Extracted contract evaluation engine into new `pms-contracts` crate. `contract_engine.rs` moved from `pms-server` to `pms-contracts/src/engine.rs`. The `ContractResult` type, `evaluate_nft_burn()`, formula evaluation, and all 9 unit tests moved intact.
- **refactor(contracts)**: Decoupled contract evaluation from NFT burn handlers via EventBus. The 3 direct calls to `evaluate_contracts_after_burn()` in `nft.rs` are replaced by `NftBurnProcessed` event emissions. A new `ContractListener` subscribes to these events and evaluates contracts asynchronously.
- **refactor(contracts)**: Introduced `RefundSink` trait in `pms-contracts` to decouple refund accumulation from `pms-server`'s `FeePoolRegistry`. `FeePoolRefundSink` in `api.rs` bridges the two.
- **refactor(server)**: Removed `contract_store` field from `AppState` — the contract listener receives its own `Arc<dyn ContractStorage>` at startup, always pointing to the main RocksDB.

### Added
- **feat(event)**: New `PmsEvent::NftBurnProcessed` variant carrying `block_id`, `ledger_id`, `burner_address`, `token_ids`, and pre-fetched `NftMetadata`. Emitted by burn handlers BEFORE `apply_action()` (which destroys metadata references).
- **feat(contracts)**: `pms-contracts` crate — dedicated crate for contract engine + EventBus listener. Contains `engine.rs` (evaluation), `listener.rs` (subscriber + `RefundSink` trait).

---

## [0.5.1] - 2026-03-15 — Fix EDN burn refunds not distributed on custom ledgers

### Fixed
- **fix(contracts/critical)**: Smart contracts registered on the main ledger were invisible to NFT burn handlers on custom ledgers (e.g. eden). `evaluate_contracts_after_burn()` used `state.store` (per-ledger RocksDB) for contract lookups, but contracts are only stored in the **main** RocksDB. Burns produced zero refunds → agents never received EDN. Fixed by adding `contract_store` field to `AppState` that always points to the main store, and using it for contract lookups regardless of which ledger the burn occurs on.

---

## [0.5.0] - 2026-03-15 — Service Status Monitoring + Deploy Fixes

### Added
- **feat(gateway)**: Background infrastructure health checker. Polls Engine, Prometheus, Simulator, and Caddy every 20s with concurrent requests and caches the results. New endpoint `GET /services/status` returns a JSON snapshot with service name, status (`up`/`down`/`degraded`), latency, and optional detail (e.g. block count for Engine). Configurable via `SERVICES_MONITOR` and `SERVICES_CHECK_INTERVAL` env vars.
- **feat(dashboard)**: Service status bar in pms-dashboard (Svelte). Displays colored dots (green/red/orange) with service names in the header top-left area. Self-contained component with 30s polling to `/services/status`. Responsive: hides names on mobile, shows only dots.
- **feat(simulator)**: Credential validation with backoff retry. `SimConfig::validate_credentials()` checks all required secrets (API key, admin token, coordinator key/address). Startup loop retries up to 10 times with increasing delays (30s, 45s, 60s, ... +15s per attempt). Exits with code 0 after exhaustion so `on-failure` restart policy stops.

### Fixed
- **fix(deploy)**: Fix TOML config corruption in `deploy-testnet.sh` and `upgrade-testnet.sh`. SSH `sed` commands with double-quoted TOML values stripped the `"` chars. Fixed by switching to heredocs.
- **fix(deploy)**: Fix deploy starting simulator before API key exists. Core services start first, then API key is created, then simulator starts only if all credentials are present.
- **fix(deploy)**: Fix SCP "No space left on device" — services are now stopped before uploading images to free disk space.

### Infrastructure
- **docker-compose**: Added `SERVICES_MONITOR` and `SERVICES_CHECK_INTERVAL` env vars to gateway service.
- **docker-compose**: Changed simulator restart policy from `unless-stopped` to `on-failure`.
- **dashboard**: Added Vite dev proxy `/services` → gateway (8443) for local development.

---

## [0.4.4] - 2026-03-15 — OOM Fix + Containerd Cleanup

### Fixed
- **infra(critical)**: Fix engine OOM-kill at 4GB container limit. With 632K accumulated blocks, 500K UTXO cache, and 512MB RocksDB block cache, the engine exceeded the 4GB memory cap — triggering 108 container restarts and generating 200GB+ of containerd snapshots.
- **deploy(critical)**: Fix TOML config corruption in `deploy-testnet.sh` and `upgrade-testnet.sh`. Config value restoration used `ssh "sed ..."` where double quotes from TOML values (e.g. `key = "02abc..."`) broke SSH shell quoting — the `"` were stripped, producing invalid TOML (`key = 02abc...`). Engine crashed on restart with a parse error. Fixed by switching all SSH `sed` commands to heredocs (`<< EOF`) where `"` is always literal.
- **simulator(critical)**: Fix crash-loop when `PMS_API_KEY`, `PMS_COORDINATOR_KEY`, or `PMS_COORDINATOR_ADDR` are missing. Simulator now validates all required credentials at startup with a backoff retry loop (30s, 45s, 60s, ... +15s per attempt, max 10 attempts ~16 min). After 10 failed attempts, exits gracefully (code 0) so Docker `on-failure` restart policy does NOT restart it. Previously, the simulator crash-looped indefinitely on missing env vars, filling the disk with containerd snapshots.
- **deploy**: Fix deploy script starting simulator before API key exists. Core services (Engine, Gateway, Caddy, Prometheus) are now started first, then the SDK API key is created, then the simulator is started with all credentials. The simulator is not started at all if any credential is missing.

### Infrastructure
- **docker-compose**: Bumped engine `mem_limit` from 4GB to 6GB (`memswap_limit` too) to prevent OOM kills with large block histories.
- **docker-compose**: Changed simulator restart policy from `unless-stopped` to `on-failure`. The simulator exits with code 0 after exhausting startup retries (missing credentials), so Docker won't restart it endlessly. Operational crashes (exit 1) still trigger restarts.
- **config**: Reduced `max_utxos` from 500,000 to 250,000 in testnet config to lower memory footprint.
- **deploy**: Added containerd snapshot prune documentation and `docker image prune` to deploy script.
- **deploy**: Deploy script now stops all services BEFORE uploading images (prevents crash-loop from filling disk during SCP transfer).
- **systemd**: Added `pms-containerd-cleanup.timer` (daily at 4 AM) to prevent containerd snapshot accumulation from container restarts.

---

## [0.4.3] - 2026-03-14 — Gateway TLS Fix + Error Logging + Deploy Cleanup

### Added
- **config**: New `api_tls_enabled` option in `[client]` section. When `false`, the HTTP API serves plain HTTP even if `[tls]` is configured. P2P TLS is unaffected. Default: `true` (backward compatible). Not used in testnet (simulates prod with full HTTPS).
- **gateway**: `EngineClient` now logs upstream URL and TLS mode on initialization.

### Fixed
- **gateway(critical)**: Fix persistent 502 Bad Gateway caused by silent client fallback. `Client::builder().build()` previously fell back to `Client::new()` on error, losing the `danger_accept_invalid_certs(true)` setting — all HTTPS requests to self-signed engine then failed with opaque "error sending request" messages. Now panics with a clear error message instead of silently degrading.
- **gateway**: Fix opaque error logging — proxy errors now use `{:?}` (Debug format) to show the full reqwest error chain (TLS failures, DNS errors, connection refused) instead of just the top-level "error sending request for url" message.
- **gateway**: `danger_accept_invalid_certs` now only applied when upstream is HTTPS (not for HTTP upstreams).

### Infrastructure
- **deploy**: Added `docker rmi` for old images before `docker load` to prevent containerd snapshot bloat (`/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/` grew to 213G+ in production).
- **deploy**: Added post-load `docker image prune -f` for dangling layers cleanup.

---

## [0.3.1] - 2026-03-14 — Documentation Obsidian Vault

### Added
- **docs**: Obsidian vault with 28 feature documentation files in `documentation/features/`.
- **docs**: Map of Content (`documentation/MOC.md`) indexing all fiches by category (Infrastructure, Données, Protocole & Consensus, Fonctionnalités).
- **docs**: API reference docs in `documentation/api/` (15 endpoint category files).
- **docs**: Added `.obsidian/` to `.gitignore` (user-specific workspace settings).
- **rules**: Documentation rules in CLAUDE.md — mandatory Obsidian fiches and rustdoc on all public items.
- **rules**: Changelog update rule in CLAUDE.md — mandatory update after every conversation with code changes.

---

## [0.3.0] - Unreleased — Economics System

### Economics Features

All economics features are **opt-in and disabled by default**. No configuration change is required — existing setups continue to work identically.

#### Feature 1: Fee Burn (Deflationary Mechanism)
- Configurable percentage of transaction fees permanently burned (removed from circulation).
- **Config (TOML):** `burn_rate_bps = 3000` in `[fees]` (3000 = 30%, default: `0` = disabled).
- **Runtime hot-swap:** `POST /admin/config` with `{ "SetBurnRate": { "bps": 3000 } }`.
- Set to `0` to disable.
- Burn stats exposed via `/v1/supply` (`total_burned` field).

#### Feature 2: Contract Deployment Fee
- Fee charged when registering a smart contract via `POST /admin/contracts`.
- **Config:** `contract_deployment_fee = "10.0"` in `[fees]` (default: not set = free).
- **Runtime hot-swap:** `{ "SetContractDeploymentFee": { "fee": "10.0" } }` (or `{ "fee": null }` to disable).

#### Feature 3: Cross-Ledger Fee Multiplier
- Bridge transfers between ledgers cost X times more than intra-ledger transfers.
- **Config:** `cross_ledger_fee_multiplier = 2.0` in `[fees]` (default: `2.0`).
- Set to `1.0` to effectively disable the surcharge.

#### Feature 4: Storage Fees (Per-KB Surcharge) — DISABLED BY DEFAULT
- Charges proportional to payload size (relevant for large NFT metadata).
- **Config:** `storage_fee_per_kb = "0.01"` in `[fees]` (default: not set = **disabled**).
- **Runtime hot-swap:** `{ "SetStorageFeePerKb": { "fee": "0.01" } }` (or `{ "fee": null }` to disable).
- Applied on: NFT mints (metadata size), transactions (payload size).

#### Feature 5: Dynamic Fees (Congestion-Based) — DISABLED BY DEFAULT
- Fee multiplier based on current TPS: `multiplier = max(1.0, current_tps / target_tps)`, capped at `max_fee_multiplier`.
- **Config fields in `[fees]`:**
  - `dynamic_fee_enabled = false` (default: `false` = **disabled**)
  - `target_tps = 100` (default: 100 — fees start increasing above this)
  - `max_fee_multiplier = 5.0` (default: 5.0 — max 5x fee increase)
- **Runtime hot-swap:** `{ "SetDynamicFee": { "enabled": true, "target_tps": 100, "max_multiplier": 5.0 } }`.
- When disabled, fee multiplier is always `1.0` (no effect).

#### Feature 6: Gas Pool (Per-Ledger Anti-Spam)
- Each custom ledger has a PMS gas pool. Every transaction consumes gas. Depleted pool = ledger rejects transactions (HTTP 402).
- Main ledger is exempt (no gas check).
- **Config:** `gas_per_tx = "0.001"` and `gas_pool_min_balance = "10.0"` in `[fees]` (default: not set = disabled).
- **API endpoints:**
  - `POST /admin/gas-pool/deposit` — Deposit PMS into a ledger's gas pool.
  - `POST /admin/gas-pool/withdraw` — Withdraw from gas pool.
  - `GET /v1/gas-pool/{ledger_id}` — View pool balance and stats.
- Gas pools are auto-created (balance=0) when a ledger is created.

#### Subscription (Removed)
- Ledger subscription (annual fee) was removed from the engine. This is a billing/business concern better handled at the dashboard/application layer, not in the protocol engine.

### New Crates
- **`pms-types-economics`**: Shared types (`GasPool`, `FeeBurnResult`, `DynamicFeeInfo`).
- **`pms-economics`**: Pure business logic (fee burn, gas pool, storage fee, dynamic fee). No I/O dependencies.

### Storage
- **New RocksDB column families:** `gas_pools`, `ledger_subscriptions` (inert, kept for migration compatibility).
- **Migration 7 → 8** (`mig_7_to_8`): Creates new CFs. Auto-applied on startup.
- **Schema version:** `CURRENT_VER` 7 → 8.

### Gateway
- **refactor(gateway)**: Replaced ~100 explicit proxy routes with catch-all fallback. New Engine endpoints are now automatically proxied without gateway code changes.
- Only 7 routes remain explicit: 5 using `/internal/*` API with typed payloads + 2 SSE stream endpoints requiring streaming proxy.

### Version Bumps
- Software: `0.2.7` → `0.3.0` (MINOR — new features)
- Schema DB: `7` → `8` (new CFs)
- API: `1` → `2` (new endpoints)
- DAG Protocol: `1.1.0` → `1.2.0` (backward-compatible)

---

## [0.2.7] - 2026-03-14

### Fixed
- **fix(rocks)**: Pin L0 index/filter blocks in cache + increase shared LRU block cache 256MB → 512MB. v0.2.6's bloom filters on 31 CFs caused catastrophic cache thrashing (index+filter blocks from 31 CFs competed for 256MB), collapsing TPS to 0-2. `set_pin_l0_filter_and_index_blocks_in_cache(true)` prevents L0 eviction.

---

## [0.2.6] - 2026-03-14

### Performance
- **perf(rocks)**: Apply bloom filters (10-bit) + shared block cache to ALL 31 column families. Only 7/31 CFs had bloom filters — the other 24 (including hot-path CFs: `children_count`, `children_set`, `addr_activity`, `node_block_counts`, `tx_applied`) used `Options::default()`. As DB grew, point lookups on unfiltered CFs required scanning multiple SSTable levels, causing progressive TPS degradation (170 → 120 over ~1h).

---

## [0.2.5] - 2026-03-13

### Performance
- **perf(storage)**: Fix RocksDB L0 write stall causing TPS cliff 120 → 20. Root cause: default L0 thresholds (slowdown=20, stop=24) hit after ~40-60 min of sustained 120 TPS.
  - Centralize DB tuning in `apply_db_tuning()` (eliminates `new()`/`open_db_multi_prefix()` drift)
  - Raise L0 thresholds: slowdown 20 → 40, stop 24 → 56
  - `max_subcompactions=3` for parallel L0 draining, `max_background_jobs` 4 → 6
  - Rate-limit `compact_all()` with 200ms inter-CF pause, move interval 1h → 6h
  - Amortize `trim_tips()` every 64 blocks via `maybe_trim_tips()` + `persist_counter`
  - Stale-while-revalidate `top_tips()` cache (5s stale window)

---

## [0.2.4] - 2026-03-13

### Fixed
- **fix(storage)**: `ensure_column_families()` at bootstrap — creates any missing CFs from `CF_NAMES` at runtime. Fixes testnet crash with `missing column family eden:contracts` on DBs created before the smart contract system.
- **fix(storage)**: `add_ledger()` now checks ALL CFs unconditionally (not just `blocks`).

---

## [0.2.3] - 2026-03-13

### Performance
12 hot-path optimizations eliminating allocations, lock contention, and redundant RocksDB I/O:

**Storage layer:**
- Cache CF name strings in HashMap (eliminates ~11 `format!()` per block)
- Cache `RuntimeConfig` with 500ms TTL + write-through invalidation
- In-memory `DashSet` for frozen addresses (skip RocksDB on `is_frozen`)
- RocksDB write buffer 32MB×2 → 128MB×3 (reduce flush stalls)
- `persist_final()` → WriteBatch (batch all finalized block writes)
- `trim_tips()` → WriteBatch (batch tip deletes)
- `make_utxo_key()` pre-allocated buffer with `itoa` (no `format!()`)
- `multi_get_cf()` for parent counts in `append_block_atomic()`

**P2P / server layer:**
- `inflight_fetch`: Tokio `Mutex<HashMap>` → `DashMap` (lock-free)
- `seen_invs`: `tokio::sync::Mutex` → `std::sync::Mutex` (no `.await` in CS)
- Broadcast: serialize once as `Arc<str>`, clone ref per peer

**DAG (RAM layer):**
- `find_tips()`: `.take(MAX_TIPS_CAP)` before collect (avoid full scan)

---

## [0.2.1] - 2026-03-13

### Added
- **Smart Contract System**: Rule-based declarative contracts (coordinator-only).
  - `ContractScope::Global` / `ContractScope::Ledger(vec)` for per-ledger targeting
  - Triggers: `OnNftBurn`, `OnTokenBurn`; Formulas: `FixedRate`, `AttributeFormula`, `FixedAmount`
  - Contract engine, RocksDB storage (`contracts` CF), admin API endpoints (`POST/GET/DELETE /admin/contracts`)
  - Integrated into all 3 NFT burn handlers via `evaluate_contracts_after_burn()`
  - DB schema v5 → v6 migration for `contracts` CF

### Performance
- **fix(perf)**: Resolve TPS degradation with 2.6M+ blocks (4 critical bottlenecks):
  - K-depth finalization: O(N×BFS) → O(k²) incremental via `ancestors_within_depth()`
  - Cache `Settings` + `WireMeta` in `CoreAdapter` — removes `load_config()` disk I/O per block
  - `GetTips` frequency 200ms/1024 → 10s/64 — reduces network amplification
  - Prune finalized `HashSet` in `prune_oldest()` — bounds RAM (~340MB saved)

---

## [0.2.0] - 2026-03-12

Cumulative release covering all work from initial deployment (2026-01-08) through pre-versioning era. Includes architecture rewrite, feature additions, performance optimizations, and production hardening.

### Architecture

- **Centralized Private DAG**: Major rewrite from decentralized multi-writer to centralized single-writer model. Coordinator is the sole block authority — no PoW, no trustless consensus.
- **Single Writer Protocol Lock** (`enforce_single_writer` in `[validation]` config): linear chain (1 parent per block except genesis), immediate finality, coordinator signature verification at protocol level.
- **Engine + Gateway separation**: 4-process VPS architecture (Engine, Gateway, Prometheus, Caddy) with internal API.
- **Multi-ledger system**: Multiple isolated ledgers on a single engine instance. Each ledger has its own DAG, UTXO set, and block history.

### Features

#### Security & Authentication
- **API key authentication**: SHA-256 hashed keys, constant-time comparison, granular per-group/per-endpoint scopes (`wallet`, `nft`, `dag`, `supply`, `tokens`, `history`, `coordinator`, `*`). Admin CRUD: `POST/GET/DELETE /admin/api-keys`.
- **Admin Config API**: `GET/POST /admin/config` for runtime configuration changes (fee_rate_bps, base_fee, coordinator_fee_bps, treasury_fee_bps, min_pow_bits, max_mint_per_block, mint_enabled).
- **RuntimeConfig**: Simplified for Single Writer mode — `coordinator_fee_bps` (67%) + `treasury_fee_bps` (33%) with `validate_fee_split()`.

#### Treasury & Fees
- **Encrypted Reward Blocks**: Each reward output encrypted individually for [recipient, coordinator]. X25519 key extracted from bech32 address.
- **Automated Fee Distribution**: Background task with configurable `distribution_interval_sec`. Coordinator auto-creates Mint blocks for accumulated fees and burn refunds.
- **Fee system reinforcement**: Basis-point precision (bps), ascending tier validation, immediate mint fee enforcement.
- **Fee precision fix**: Fees could exceed 8 decimals. Enriched `Amount` type with arithmetic operators that auto-round to 8 decimals.

#### NFTs & Tokens
- **NFT Burn-to-Mint & Refund**: "Cube" NFTs trigger refund `(weight * size * density) / 100`.
- **NFT queries**: `GET /v1/wallet/:address/nfts` with dual-write to `nfts` and `nfts_by_owner` CFs.
- **Coordinator-Only Minting**: `Mint` action restricted to Coordinator public key.
- **Multi-token**: Custom token creation and management.

#### Wallet & Activity
- **Wallet API**: Return `x25519_sk_hex` in wallet create/restore responses.
- **Per-address activity index** (`addr_activity` CF): O(wallet_blocks) instead of O(total_blocks) for activity queries. Migration 3 → 4.
- **Per-type activity index** (`addr_type_activity` CF): Filtered queries (e.g. `?type=mint`) scan only matching category. 9 categories. Migration 4 → 5.
- **Pre-computed activity items**: `activity_items` CF written at block time. LRU cache (10K entries, 30s TTL). `POST /admin/reindex-activity-items` for backfill.
- **Encrypted activity visibility**: Encrypted payloads now appear in activity feeds with minimal "encrypted" placeholder when no decryption key provided.
- **`POST /v1/tx/prepare`**: Server-side unsigned transaction preparation (UTXO selection, fee calculation).
- **`GET /v1/balance`**: Address-only balance queries without private keys.

#### Bridge & Multi-Ledger
- **Bridge module**: Cross-ledger token transfers with lock/mint mechanism.
- **Compliance module**: KYC/AML compliance framework.
- **Wallet factory**: Custodial wallet creation and management.

#### Simulator
- **Game engine**: Edenite game with cube NFT burn → EDN reward loop.
- **252-agent profiles** (7 types: user, fast, miner, whale, sniper, saver, observer).
- **Coordinator agent**: Sends 0.1-1 PMS per minute using node wallet.
- **OOM prevention**: Bounded channels, cube_registry cleanup, Docker memory limits.

### Performance

#### Lock-Free DAG (2437 → 4028 TPS)
- `ConcurrentDag` with `DashMap<BlockId, Block>` for lock-free storage.
- `DashSet` for concurrent spent outpoint tracking.
- Parents validated via `parents_exist_in_store()` (lock-free).
- IOTA-style genesis bootstrap for `min_parents = 2`.
- **Benchmark: 4028 TPS** (10 workers × 1000 tx, 2.48s, 0 failures).

#### Memory Optimizations
- **LRU UTXO cache**: Replace unbounded HashMap with bounded `LruCache` + RocksDB fallback. Configurable via `max_utxos` (default 500k).
- **UTXO streaming bootstrap**: `stream_all_utxos()` via `sync_channel` (10k buffer). O(buffer_size) instead of O(total_utxos).
- **CompactOutput** (~32 bytes vs ~148 bytes) with `Arc<str>` interning.
- **Address index**: `DashMap<String, DashSet<OutputId>>` for O(k) balance queries.
- **Shared RocksDB block cache**: Single 256MB cache across all CFs (~1.5 GB saved).
- **DAG pruning**: Insertion-order pruning with configurable `max_dag_blocks` (default 50K).

#### Storage Optimizations
- Selective DAG loading at bootstrap: only load newest `max_dag_blocks` from RocksDB (50K reads instead of 971K).
- Activity endpoint: `multi_get_cf` batch reads, bloom filter on `activity_items` CF.
- `native_balance_cache` (`DashMap`) for O(1) `balance_by_address()`.

### Fixed
- **Tipless DAG**: `prune_oldest()` could remove ALL tips, silently blocking fee distribution indefinitely (231k PMS blocked on testnet).
- **RocksDB tip protection**: `trim_tips()` and `remove_tip()` now refuse to delete the last remaining tip (dual-layer consistency with RAM fix).
- **Activity classification**: Sender resolved BEFORE UTXO spend. `transfer_self` only when ALL outputs return to sender.
- **Activity timestamps**: Fix mismatch between `id2ts` and `addr_type_activity` timestamps.
- **Fee output classification**: TxUtxo fee outputs classified as `fee_received` instead of `transfer_in`.
- **UTXO key separator**: Standardize on `#` (was inconsistent between write and parse paths).
- **Encrypted UTXO delta**: Encrypted transactions now correctly update UTXO cache.
- **Coordinator keys**: Allow custom coordinator keys in Testnet/Mainnet mode (don't override).
- **Mint policy**: Reject mint with empty `signer_pubkeys` in Testnet/Mainnet (Dev mode only allows bypass).
- **DAG pruning bugs**: Ghost entries, children_count overwrite, tip-skipping causing unbounded growth, poisoned mutex recovery.
- **Metrics**: DAG Size gauge now reflects actual in-memory count (not cumulative).
- **UTXO deadlock**: Fix lock ordering deadlock in `ShardedUtxoSet` under concurrent load.
- **Silent errors**: Replace `unwrap()` with poison recovery, bound PoW mining loop, replace `eprintln!` with tracing.

### Infrastructure
- **CI/CD**: GitHub Actions with formatting, clippy (hard failure), security audit, Docker builds (engine + gateway).
- **Testnet deployment**: `deploy-testnet.sh` with simulator (97 agents), `upgrade-testnet.sh` for code updates.
- **Production deployment**: `deploy.sh` with pre-flight checks, auto-generated API keys, secure credential backup.
- **Docker**: Memory limits, healthcheck start_period 120s, optimized `.dockerignore`.
- **Dependency security**: `time` crate updated for RUSTSEC-2026-0009.

### Version Bumps
- Software: `0.1.0` → `0.2.0`
- Schema DB: `3` → `7` (migrations 3→4, 4→5, 5→6, 6→7)
- API: `1` (introduced)

---

## [0.1.0] - 2025-12-28

### Added

#### Core DAG
- Block structure with parents, payload, nonce, signature.
- UTXO ledger with atomic updates.
- Tips selection algorithm.
- Orphan block handling with parent dependency tracking.

#### P2P Network
- TLS mutual authentication.
- Gossip protocol for block propagation.
- `GetTips`, `GetBlock`, `Inv`, `Blocks` messages.
- Rate limiting and anti-flood protection.

#### Storage
- RocksDB persistence with column families.
- Background maintenance (flush, compaction).
- Crash recovery support.

#### API
- REST endpoints: `/submit/block`, `/wallet/tx/send`, `/wallet/balance`.
- Health checks: `/live`, `/ready`, `/healthz`.
- Metrics endpoint: `/metrics`.
- Admin routes with token authentication.

#### Wallet
- Ed25519 + X25519 keypair generation.
- Bech32 address encoding.
- Transaction signing.
- UTXO scanning and balance calculation.

#### Security
- Payload encryption (X25519 + ChaCha20-Poly1305).
- Block signature verification.
- IP-based rate limiting.
- Proof-of-Work validation.

### Infrastructure
- Docker multi-node setup (3 nodes + Caddy).
- CI workflow + Grafana dashboard.
- TLS certificate generation scripts.
- Configuration management (TOML).

---

## Version History

| Version | Date | Highlights |
|---------|------|------------|
| 0.40.3 | 2026-12-23 | Mainnet upgrade now reloads monitoring: shared `scripts/remote/apply-monitoring.sh` (up -d, Prometheus + Alertmanager reload, target health) for both upgrades, local harness `scripts/test-apply-monitoring.sh`, wiring check and pre-flight on mainnet scripts |
| 0.40.2 | 2026-12-23 | Upgrade's Prometheus target report waits for discovered targets and treats an empty list as a failure (it printed nothing right after a Prometheus recreate); scripts only |
| 0.40.1 | 2026-12-23 | Testnet Prometheus: own scrape file `prometheus.testnet.yml` (admin token, rules, alerting) instead of the local test compose's reduced `prometheus.yml`, which had left both targets in 401 since July; upgrade applies and reloads monitoring config and prints target health; `scripts/check-prometheus-config.sh` (promtool + auth/alerting policy + compose/script wiring) |
| 0.40.0 | 2026-12-23 | B7 leftovers (B7h): amounts bounded at 10^18 and unspendable outputs refused at consensus (DAG 3.38.0), freeze covers MultiSig and HashLock keys, P2P Inv/Tips and per-IP connections bounded; holder rewards (B3, open profile only, forbidden under closed_loop): creator-signed policies with expiry under a governed corridor, native PMS policy governed on main, effect at the next period (DAG 3.39.0), lock index, period close at ChainDay with exact prorata dues capped by the corridor at close, `HolderRewardPayout` matched to dues, background payout task with native lots reserved in the shared emission budget, read routes (API 72); 88 guards proven red |
| 0.39.0 | 2026-12-22 | Proof of liabilities (B5): Merkle sum tree per asset anchored in ReserveSnapshot and checked at consensus (DAG 3.37.0), balances split into 2–4 random shares, public endpoint reduced to a fingerprint, owner-gated proof per wallet (API 69), offline verifier `pms-liabilities-verify`, exact sums (no silent Decimal rounding); performance (B6): reproducible open-loop benchmark (engine ≈25K tx/s, HTTP ≈15K tx/s, 4K tx/s held on every path), RocksDB WAL cap `max_total_wal_size_mb`; 41 guards proven red |
| 0.38.0 | 2026-12-21 | Security audit (B7a→B7g): stable codes on transactions (2050, 3080–3084, API 68), freezes keyed by address identity and fail-closed (DAG 3.36.0), restricted mode fail-closed, input/output and byte caps at consensus, checked Decimal in contracts, P2P slots held per connection + TLS allowlist + capped GetBlocks/GetTips, proptest conservation per asset on both paths, high-S refusal pinned, `0x0x` freeze bypass closed; 26 guards proven red |
| 0.37.0 | 2026-12-20 | Key custody (B4a→B4f): sealed Coordinator key with passphrase file (mainnet refuses plaintext), signer trait + separate node secrets (addresses unchanged), PKCS#11 signer tested against SoftHSM2, cold-authority M-of-N approvals at consensus (seize, reverse, rotation, ledger transfer, bridge mint, loosening governance, acceptor additions) with recovery rotation, approval ceremony over HTTP + `tools-cli authority-approve`, recovery drill; security review closed two bypasses |
| 0.36.1 | 2026-12-20 | Testnet simulator config: `[[simulation.games]]` header restored (the simulator was starting without its game); shipped-config test |
| 0.36.0 | 2026-12-20 | Game payouts leave the engine (B1a→B1e): governed `GamePolicy` and signed `GameSettle` batches under a daily budget, old `AccumulateRefund` path retired, per-ledger governance; game service `edenite-pms` (Axum + Postgres) owns the cube rules; simulator plays through it; `pms_tx_total` / `pms_balance_updates_total`; bounded, shard-wide auto-consolidation; testnet deploy of the game service |
| 0.35.0 | 2026-12-19 | Launch profile `closed_loop` (A0→A8): governed switches and boot guard, consensus-bounded native emission, items-only market, internal-only bridge, gated reads and authenticated P2P, governed transfer limits, public CLOSED_LOOP page, end-to-end matrix; Seize/Reverse conservation; internal bridge repaired (change, retry, burned fee) |
| 0.34.0 | 2026-12-19 | Restricted mode "boucle fermée" (protocol 2.10): governed parameter, custodial surface closed, acceptor registry at consensus, irreversible per-asset transfer policy |
| 0.33.0 | 2026-12-19 | Gas sponsorship by token issuers (protocol 2.9): backed per-asset reserves, deferred settlement, per-address quota and allowlist |
| 0.7.4 | 2026-04-25 | Production hardening sprint: admin-auth timing-safe + CSRF defense, coordinator key encrypted-at-rest (AES-256-GCM + Argon2id), enriched /healthz (4 real checks), 10 new Prometheus metrics + 5s sampler, trust model documentation, curative tips rebuild (H3), 4 chaos recovery tests, in-band coordinator key rotation |
| 0.7.3 | 2026-04-23 | trim_tips zombie eviction (H3), atomic encrypted UTXO delta (H1), persist hot-path clone reduction (H6) |
| 0.7.2 | 2026-04-22 | Security audit sprint: persist back-pressure, spent-tracking storage fallback, AAD binding, Wallet Debug redaction, bridge multiplier validation, rand unification (no RC), parking_lot migration, treasury misconfig surfacing, freeze/unfreeze race fix |
| 0.3.0 | Unreleased | Economics system (fee burn, gas pools, dynamic fees) |
| 0.2.7 | 2026-03-14 | Pin L0 index/filter + 512MB cache |
| 0.2.6 | 2026-03-14 | Bloom filters on all 31 CFs |
| 0.2.5 | 2026-03-13 | Fix RocksDB L0 write stall (120→20 TPS cliff) |
| 0.2.4 | 2026-03-13 | Fix missing CF crash at bootstrap |
| 0.2.3 | 2026-03-13 | 12 hot-path optimizations |
| 0.2.1 | 2026-03-13 | Smart contracts + TPS fix at scale |
| 0.2.0 | 2026-03-12 | Architecture rewrite, features, 4028 TPS |
| 0.1.0 | 2025-12-28 | Initial DAG implementation |
