# PMS Node (DAG Protocol)

**Planetary Monetary System (PMS)** est une infrastructure de valeur numérique basée sur un **DAG centralisé, privé et haute performance**.

> [!IMPORTANT]
> PMS **n'est pas** une blockchain publique, n'est **pas trustless** et n'est **pas** un projet idéologique.

Le système est **custodial par design** : l'autorité de validation et de gouvernance appartient à l'entreprise qui opère le réseau. Les nœuds sont privés et contrôlés en interne ou par des partenaires explicitement autorisés.

### 🎯 Cas d'Usage
- Économies fermées (gaming, plateformes internes)
- Wallets custodial
- Core banking privé
- Plateformes financières internes

### ⚡ Performance
- **4000+ TPS** (transactions par seconde)
- Architecture lock-free
- Stockage RocksDB optimisé SSD

---

## 🛡️ Priorités du Projet

| # | Priorité | Description |
|---|----------|-------------|
| 1 | **Correctness** | Règles explicites, validation serveur stricte, cohérence comptable |
| 2 | **Sécurité** | Autorité claire, rôles, permissions, journalisation complète |
| 3 | **Performance** | Faible latence, haut débit, simplicité opérationnelle |
| 4 | **Architecture** | Séparation stricte des responsabilités (Gateway, Engine, Storage) |

### 🔒 Profil de lancement `closed_loop`

Un réseau lancé en profil `closed_loop` : la monnaie se détient et se transfère
entre wallets, mais rien ne la relie à l'extérieur (pas d'émission contre de
l'argent réel, pas de rachat, pas de chaîne externe, pas de prix entre
monnaies, pas de rémunération de la détention, pas de vote contraignant). Ce que
le moteur refuse, et comment le vérifier : [docs/CLOSED_LOOP.md](docs/CLOSED_LOOP.md)
(anglais) ; fiche opérateur : [documentation/features/launch-profile.md](documentation/features/launch-profile.md).

### ⚠️ Principes Non Négociables
- Le **serveur est l'autorité finale** de validation (Single Writer).
- Le DAG n'est **jamais exposé directement au public**.
- Tout accès passe par le **Gateway**.

---

## 🌟 Architecture 4-VPS (Production)

L'architecture est strictement divisée en 4 services mandataires pour garantir la sécurité et la performance :

```mermaid
graph TD
    User[Client / SDK] -->|HTTPS 8443| Gateway[VPS 1: Gateway]
    Gateway -->|Internal HTTP| Engine[VPS 2: PMS Engine]
    Engine -->|Read/Write| RocksDB[(VPS 3: RocksDB)]
    Prometheus[VPS 4: Metrics] -->|Scrape 9091| Gateway
    Prometheus -->|Scrape 9090| Engine
```

### Services
1.  **VPS 1: Gateway (Port 8443)**
    *   **Seul point d'entrée public**.
    *   Gère le Rate Limiting (DoS protection).
    *   Terminaison TLS.
    *   Proxy vers l'Engine interne.

2.  **VPS 2: PMS Engine (Internal Only)**
    *   **Cœur du système**.
    *   Coordinateur Single Writer (valide et ordonne les blocs).
    *   Aucun accès public direct.

3.  **VPS 3: Stockage (RocksDB)**
    *   Volume persistant haute performance (NVMe recommandé).

4.  **VPS 4: Monitoring (Prometheus)**
    *   Collecte les métriques techniques et métier.

---

## 🚀 Installation & Déploiement (Docker)

Le déploiement se fait via **Docker Compose** orchestrant les 4 services.

### Prérequis
*   Docker & Docker Compose.

### Démarrage Rapide (Test Environment)

Utilisez le script unifié pour lancer la stack 4-VPS en local :

```bash
./scripts/docker_test.sh setup
```

Ce script va :
1.  Générer les certificats TLS et clés.
2.  Builder les images `pms-gateway` et `pms-node`.
3.  Lancer le cluster complet.

### Vérification

*   **Statut du Cluster** : `./scripts/docker_test.sh status`
*   **Santé Gateway** : `curl -k https://127.0.0.1:8443/livez`

---

## ⚙️ Configuration

L'architecture repose sur des variables d'environnement et des fichiers de configuration TOML.

### Gateway (Env Vars)
*   `LISTEN_ADDR`: 0.0.0.0:8443
*   `UPSTREAM_URL`: URL de l'Engine interne
*   `TLS_CERT` / `TLS_KEY`: Chemins des certificats

### Engine (config.toml)
*   Mode Single Writer activé.
*   Validation centralisée.
*   Stockage RocksDB.

### Economics (`[fees]` section)

Toutes les fonctionnalités economics sont **opt-in et desactivees par defaut**. Aucun changement de config requis pour un fonctionnement standard.

```toml
[fees]
# Fee burn (deflationary): % de fees brulees. 3000 = 30%. Default: 0 (desactive).
burn_rate_bps = 0

# Storage fee par KB de payload. Default: absent (desactive).
# storage_fee_per_kb = "0.01"

# Dynamic fees (congestion). Default: false (desactive).
dynamic_fee_enabled = false
target_tps = 100          # seuil TPS au-dela duquel les fees augmentent
max_fee_multiplier = 5.0  # multiplicateur max sous congestion

# Gas pool par ledger custom. Default: absent (desactive).
# gas_per_tx = "0.001"
# gas_pool_min_balance = "10.0"

# Fee de deploiement de contrat. Default: absent (gratuit).
# contract_deployment_fee = "10.0"

# Multiplicateur cross-ledger (bridge). Default: 2.0.
cross_ledger_fee_multiplier = 2.0
```

Tous les parametres economics sont modifiables a chaud via `POST /admin/config` (sans redemarrage).

---

## 🧪 Tests E2E

Pour vérifier le bon fonctionnement de la stack complète (via le Gateway) :

```bash
cargo test -p pms-server --test distributed_tx_e2e -- --ignored --nocapture
```

---

## 🛡️ Modèle de Confiance

PMS est centralisé sur un opérateur unique (le **Coordinator**) dont les actes sont
publiquement vérifiables dans un DAG signé. Avant toute intégration, lis
[`documentation/trust-model.md`](documentation/trust-model.md) pour comprendre
**ce que le Coordinator peut et ne peut pas faire**, le SPOF actuel, et les
RTO/RPO opérationnels. Un résumé prêt pour CGV y figure.

---

## 📖 Documentation API

Toute interaction se fait via le **Gateway (Port 8443)**.

### Endpoints Principaux

| Méthode | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/v1/tips` | Récupérer les derniers blocs (Tips) |
| `GET` | `/v1/utxos/{address}` | Récupérer les UTXOs d'une adresse |
| `POST` | `/v1/wallet/restore/mnemonic` | Restaurer un wallet depuis 24 mots BIP39 |
| `POST` | `/v1/wallet/restore/private-key` | Restaurer un wallet depuis une cle privee |
| `POST` | `/submit/block` | Soumettre un nouveau bloc (Transaction) |
| `GET` | `/v1/blocks/{id}` | Lire le contenu d'un bloc |
| `GET` | `/blocks/stream` | Stream temps réel (SSE) des nouveaux blocs |

---

## 🛠 Observabilité

*   **Endpoint Métriques** : `/metrics` (sur Gateway :9091 et Engine :9090)
*   **Logs** : JSON structuré (`RUST_LOG=info`).

---

## 📦 SDK TypeScript

Le SDK officiel est configuré pour parler au Gateway.

```bash
npm install @pms/sdk
```

```typescript
// Connecter au Gateway
const client = new PmsClient({ nodeUrl: "https://gateway.pms.network:8443" });
```
