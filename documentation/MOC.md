---
tags: [index]
updated: 2026-12-23
---

# PMS Engine — Map of Content

> Manuel d'instruction du projet DAG-PMS (Planetary Monetary System).
> Ce vault Obsidian sert de documentation fonctionnelle haut-niveau.
> Pour la documentation technique du code Rust, utiliser `cargo doc --no-deps --open`.

## Commencer ici

| Fiche | Description |
|-------|-------------|
| [[whitepaper]] | Vue d'ensemble du projet en une lecture : registre, cryptographie, consensus, modèle de confiance, monnaie, garde-fous de lancement, fonctionnalités, état d'avancement, glossaire |

## Gouvernance & Sécurité

| Fiche | Description |
|-------|-------------|
| [[trust-model]] | Modèle de confiance : **custody de la surface API (3 familles)**, ce que le Coordinator peut/ne peut pas, ce que le moteur vérifie sur chaque transaction (0.38.0), SPOF, RTO/RPO, comparaison Bitcoin/Ethereum, résumé pour CGV |
| [[liabilities-proof]] | Preuve de passif (0.39.0 B5) : arbre de Merkle à somme par actif dans chaque `ReserveSnapshot`, soldes découpés en parts aléatoires (aucune preuve ne montre le solde d'un autre), seule l'empreinte de l'engagement est publique, preuve d'inclusion au propriétaire, vérificateur `pms-liabilities-verify` sans le moteur |
| Performance B6 (0.39.0) | Note `docs/PERF_B6.md` : plafond tenu du moteur (≈ 25 000 tx/s) et du chemin HTTP (≈ 14 500 tx/s) sur la machine de dev, limite de chacun, profil de jeu B1, coût du snapshot de passif, **disque ≈ 4,1 Ko/transfert (chemin de production) jamais élagué** (le vrai plafond d'un débit soutenu), plafond du WAL. Banc : `scripts/perf-b6.sh` |
| Audit B7 (0.38.0) | Note `docs/SECURITY_B7.md` : inventaire des failles ouvertes au 2026-12-20, correctif et test rouge de chacune, gardes prouvées par `scripts/prove-guards-red.sh`, ce qui reste ouvert (§5) |
| [[gouvernance-timelock]] | Gouvernance timelock : propose→timelock→enact ancré DAG, paliers 7/15/45 j, annonce publique, délai inviolable au protocole |
| [[restricted-mode]] | Mode restreint « boucle fermée » (2.10) : surface custodiale + bridge fermés, transferts limités aux accepteurs inscrits au CONSENSUS, et politique de transfert **irréversible** par actif |
| [[launch-profile]] | Profil de lancement `closed_loop` (0.35.0) : interrupteurs gouvernés (on-ramp, marché fongible, pools, récompenses, votes), interdits non rallumables sous le profil, garde de démarrage TOML ↔ DAG. Page publique en anglais : `docs/CLOSED_LOOP.md` (gardée par un test) |
| [[transfer-limits]] | Limites de transfert gouvernées (0.35.0 A6) : plafond par transfert, nombre par jour du DAG (`ChainDay`), délai d'adresse neuve — au consensus, par adresse |

---

## Infrastructure

| Fiche | Description |
|-------|-------------|
| [[server-engine]] | Serveur Axum principal, AppState, middleware, background tasks |
| [[gateway]] | Proxy public (rate limiting, SSE streaming, catch-all fallback) |
| [[storage-rocksdb]] | Persistance RocksDB, column families, migrations, tuning |
| [[config-system]] | Configuration TOML, RuntimeConfig, hot-swap |
| [[p2p-network]] | Réseau P2P, TLS, gossip, whitelist ; admission et plafonds d'une connexion (0.38.0) |
| [[event-system]] | Bus d'événements interne (tokio::broadcast), PmsEvent enum |
| [[metrics-monitoring]] | Métriques Prometheus, /metrics endpoints, observabilité |
| [[deployment-operations]] | Docker, scripts de déploiement, architecture TLS, topologie 4 processus |

## Données

| Fiche | Description |
|-------|-------------|
| [[utxo-system]] | UTXO shardé, LRU cache, balance tracking, supply cache |
| [[address-forms-canonical]] | Formes d'adresse hex ↔ bech32m : coin-selection multi-forme + settlement par identité (récup. fonds « piégés »), garde-fou de rejet au mint, endpoint adresse canonique (v0.32.0) |
| [[wallet-encryption]] | Wallets (BIP39, Ed25519, X25519), encryption (ChaCha20-Poly1305) |
| [[hd-wallet-bip32]] | Dérivation BIP32/BIP39/BIP44 — N adresses de dépôt depuis un seul master seed (SaaS payment rail) |
| [[payment-rail-integration]] | 4 endpoints REST conçus pour intégration SaaS : dag/status, estimate-fee, transaction lookup, blocks/range |
| [[webhook-delivery]] | Watcher API : multi-address SSE (1 stream / N adresses) + webhook subscription HMAC-signée (CRUD + delivery worker) |
| [[token-system]] | Tokens custom multi-asset, Amount (8 décimales), FeePolicy |
| [[semi-fungibles]] | SFT façon ERC-1155 : classes `collection:class` sur le moteur UTXO, mint contraint, catalogue public (v0.19.0) |
| [[marketplace-royalty]] | Règlement atomique vente/revente + royalty de revente enforced consensus, tout token/SFT/ledger, royalty dans l'asset de paiement (v0.27.0) |
| [[custodial-provisioning]] | Create + mint token/SFT capé+royalty autorisé par la clé du créateur (`CustodialMint`), SANS token admin — N opérateurs indépendants ; anti-replay + anti-squat + cap enforced consensus (v0.31.0) |
| [[block-payloads]] | 17 types de payload (PlainPayload), chiffrement X25519+AES-256-GCM |

## Protocole & Consensus

| Fiche | Description |
|-------|-------------|
| [[validation-consensus]] | Pipeline de validation, Single Writer, PoW, ValidatePolicy ; conservation et refus high-S prouvés (0.38.0) |
| [[milestones-finality]] | Finalité K-depth, milestones, checkpoints RocksDB |

## Fonctionnalités

| Fiche | Description |
|-------|-------------|
| [[compliance]] | Gel d'adresses, saisie de fonds, inversion de transactions |
| [[cold-authority]] | Autorité froide : approbations M-of-N vérifiées au consensus pour les actes privilégiés, cérémonie `authority-approve`, rotation de récupération (v0.37.0) |
| [[protocol-primitives]] | Time-lock UTXO, MultiSig/HashLock, mint contraint, demurrage, preuve de réserves (v0.10.0) |
| [[smart-contracts]] | Contrats déclaratifs (triggers: NFT burn, token burn) |
| [[economics]] | Fee burn, dynamic fees, storage fees, cross-ledger fee (le gas pool per-ledger est **supprimé** — voir [[gas-sponsorship]]) |
| [[gas-sponsorship]] | Sponsorisation du gaz par l'émetteur : l'utilisateur d'un token custom ne détient jamais de PMS, l'émetteur provisionne une réserve, pool vide = refus (protocole 2.9, v0.33.0) |
| [[budget-emission]] | Budget d'émission partagé, couloir gouverné, gate anti-double-mint (v0.12.0) |
| [[game-settlement]] | Gains d'un service de jeu séparé, créés par lots signés sous un budget fixe par jour du DAG (`GameSettle`, v0.36.0) |
| [[holder-rewards]] | Récompenses aux détenteurs (0.40.0 B3) : politique par actif signée par son `creator` sous le couloir du ledger, politique du PMS natif gouvernée sur main, effet à la période suivante ; interdit sous `closed_loop` |
| [[bridge]] | Transferts cross-ledger (lock/mint) |
| [[activity-system]] | Index par adresse/type, pré-calcul, cache LRU, SSE streaming |
| [[fee-distribution]] | Distribution automatique des frais, encrypted reward blocks |
| [[nft-system]] | Mint, burn, transfer, burn-to-refund, encrypted metadata |
| [[multi-ledger]] | Ledgers isolés, routage `/l/{id}/`, RocksDB multi-prefix |
| [[wallet-factory]] | Gestion custodiale des wallets, send-simple |
| [[api-key-authentication]] | Clés API SHA-256, scopes granulaires, CRUD admin |
| [[dag-pruning]] | Pruning insertion-order RAM + trim_tips RocksDB |
| [[simulator]] | Simulateur 252 agents, game engine Edenite, stress test |
| [[node-rewards]] | Distribution des récompenses aux nœuds, fee pool, block counts |
| [[streaming-api]] | Endpoints SSE, broadcast channels, streaming temps réel |
| [[service-monitoring]] | Health checker background, status bar dashboard, polling services |

## API

Voir le dossier [[api/README|documentation/api/]] pour la référence complète des endpoints REST.

| Doc | Description |
|-----|-------------|
| [API Overview](api/README.md) | Vue d'ensemble, authentification, rate limiting |
| [Admin](api/admin.md) | Endpoints admin protégés |
| [Wallet](api/wallet.md) | Gestion des wallets |
| [Transactions](api/transactions.md) | Envoi de tokens |
| [NFT](api/nft.md) | Opérations NFT |
| [Activity](api/activity.md) | Flux d'activité |
| [Tokens](api/tokens.md) | Registre des tokens |
| [Supply](api/supply.md) | Offre en circulation |
| [Bridge](api/bridge.md) | Pont cross-ledger |
| [Game](api/game.md) | Règlement des gains de jeu par lots (`/v1/game/*`) |
| [Compliance](api/compliance.md) | Conformité réglementaire |
| [Ledgers](api/ledgers.md) | Multi-ledger |
| [Health](api/health.md) | Health checks |
| [DAG](api/dag.md) | Opérations DAG |
| [Nodes](api/nodes.md) | Registre des nœuds |
| [History](api/history.md) | Historique |
| [Error Codes](api/error-codes.md) | Grille stable des codes d'erreur numériques + catégorisation public/privé |

## Guides (intégration)

| Fiche | Description |
|-------|-------------|
| [[guides/payment-integration]] | Comment accepter des paiements PMS (ou custom token) dans ton SaaS — HD wallet, watcher, payout, sécurité, checklist production |

## Runbooks (opérations)

| Fiche | Description |
|-------|-------------|
| [[runbooks/key-custody]] | Garde de la clé Coordinator mainnet : clé scellée + passphrase en fichier, refus du clair, migration, exercice de restauration, rotation, HSM, cérémonie de l'autorité froide (0.37.0 B4b–B4e) |
| [[runbooks/edenite-deploy]] | Déployer le service de jeu `edenite-pms` sur le testnet : image, secrets, transfert du ledger `eden`, amorçage, démarrage (0.36.0 B1e) |
| [[runbooks/alerting]] | Configurer Prometheus + Alertmanager → Better Uptime / PagerDuty / Slack / Discord. Test de bout en bout, coût, fallback en cas de panne du pipeline |

## Versions

| Système | Fichier | Valeur actuelle |
|---------|---------|-----------------|
| Software | `Cargo.toml` (workspace) | `0.40.0` |
| Schema DB | `crates/pms-storage/src/migrations.rs` → `CURRENT_VER` | `18` |
| DAG Protocol | `crates/pms-storage/src/migrations.rs` → `DAG_VERSION` | `3.39.0` |
| P2P Protocol | `etc/config/config.*.toml` → `protocol_version` | `3` |
| API | `crates/pms-server/src/api_fn/version.rs` → `API_VERSION` | `71` |

> Ce tableau avait dérivé deux fois. Depuis 0.35.0, le test
> `crates/pms-server/tests/doc_versions.rs` le compare aux constantes (Software,
> `CURRENT_VER`, `DAG_VERSION`, `API_VERSION`) : un bump sans mise à jour d'ici
> fait échouer la suite. `protocol_version` reste à vérifier à la main.

Voir [[../../CHANGELOG|CHANGELOG.md]] pour l'historique complet des versions.

---

## Navigation

- **Par tag** : `#feature`, `#infrastructure`, `#reference`, `#api`
- **Par crate** : chercher le nom du crate dans les tableaux "Crates et Fichiers"
- **Par endpoint** : chercher le path dans les tableaux "Endpoints API"
- **Par fonction** : chercher le nom dans les tableaux "Fonctions Clés"
