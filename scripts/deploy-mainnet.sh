#!/bin/bash
# =============================================================================
# Script de deploiement PMS Mainnet (Engine + Gateway + Caddy + Observability)
# =============================================================================
# Usage: ./deploy-mainnet.sh <VPS_IP> [USER] [SSH_KEY]
#        IMAGE_VERSION=v0.7.21 ./deploy-mainnet.sh <VPS_IP> <USER> <SSH_KEY>
#        ./deploy-mainnet.sh --yes <VPS_IP> [USER] [SSH_KEY]
#
# Options:
#   --yes, -y              Non-interactive mode: auto Y to build, N to clean reset,
#                          N to init coordinator, Y to backup. Réutilise l'admin
#                          token existant (ou le génère). Pour CI/CD et déploiement IA.
#
# Env vars:
#   IMAGE_VERSION          Tag semver pour les images Docker (défaut: v0.7.21).
#                          Bump à chaque release. Tag immutable = rollback simple
#                          (`IMAGE_VERSION=v0.7.20 ./scripts/upgrade-mainnet.sh`).
#
# SSH key auth recommandée :
#   ssh-keygen -t ed25519 -f <SSH_KEY>
#   ssh-copy-id -i <SSH_KEY> <USER>@<VPS_IP>
#   ./deploy-mainnet.sh <VPS_IP> <USER> <SSH_KEY>
#
# Architecture:
#   Internet -> Caddy (80/443, Let's Encrypt pms-network.com)
#                -> Gateway (8443, self-signed TLS interne)
#                    -> Engine (8080, HTTPS self-signed TLS interne)
#              Prometheus + Alertmanager + cAdvisor (loopback only)
#
#   PAS DE SIMULATEUR — vrais utilisateurs uniquement.
#
# Différences vs deploy-testnet.sh:
#   - Domaine: pms-network.com (root) au lieu de testnet.pms-network.com
#   - Image tags: semver via IMAGE_VERSION env (vs `:testnet` mutable)
#   - Pas de build/transfer/start du simulateur
#   - Backup paths: backups/mainnet/ + $PMS_KEY_BACKUP_DIR/pms-mainnet-*.json
#   - Container suffix: -mainnet
#   - Compose file: docker-compose.mainnet.yml
#   - Config file: etc/config/config.mainnet.toml
#
# Build local cross-compile linux/amd64, transfert via scp + docker load.
# Pas de build sur le VPS.

set -e

# -----------------------------------------------------------------------------
# Args parsing
# -----------------------------------------------------------------------------
AUTO_YES=false
POSITIONAL_ARGS=()
for arg in "$@"; do
    case "$arg" in
        --yes|-y) AUTO_YES=true ;;
        *) POSITIONAL_ARGS+=("$arg") ;;
    esac
done

. "$(dirname "$0")/lib/operator-env.sh"
VPS_IP="${POSITIONAL_ARGS[0]:-}"
VPS_USER="${POSITIONAL_ARGS[1]:-${PMS_VPS_USER:-}}"
require_vps_user "$VPS_USER"
SSH_KEY="${POSITIONAL_ARGS[2]:-${PMS_SSH_KEY:-}}"

SSH_OPTS="-o ServerAliveInterval=30 -o ServerAliveCountMax=5 -o ConnectTimeout=10"
if [ -n "$SSH_KEY" ]; then
    SSH_OPTS="$SSH_OPTS -i $SSH_KEY"
fi

# Image tag semver. Défaut v0.7.21 ; bump avec chaque release.
IMAGE_VERSION="${IMAGE_VERSION:-v0.7.21}"

DOMAIN_NAME="pms-network.com"
COMPOSE_FILE="docker-compose.mainnet.yml"
CONFIG_FILE="etc/config/config.mainnet.toml"
REMOTE_DIR="/opt/pms"
LOCAL_IMG_DIR="/tmp/pms-images-mainnet"

GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
CYAN='\033[0;36m'
BOLD='\033[1m'
NC='\033[0m'

if [ -z "$VPS_IP" ]; then
    echo "Usage: $0 [--yes|-y] <VPS_IP> [USER] [SSH_KEY]"
    echo "       IMAGE_VERSION=v0.7.21 $0 <VPS_IP> <USER> <SSH_KEY>"
    echo ""
    echo "Env IMAGE_VERSION = tag semver Docker (défaut: v0.7.21)"
    exit 1
fi

echo -e "${CYAN}===============================================${NC}"
echo -e "${CYAN}   PMS Mainnet Deployment (Local Build)${NC}"
echo -e "${CYAN}===============================================${NC}"
echo "   Target:        $VPS_USER@$VPS_IP"
echo "   Domain:        $DOMAIN_NAME"
echo "   Image version: $IMAGE_VERSION"
echo "   Stack:         Engine + Gateway + Caddy + Prometheus + Alertmanager + cAdvisor"
echo -e "   Build:         ${BOLD}Local (cross-compile linux/amd64)${NC}"
if [ "$AUTO_YES" = "true" ]; then
    echo -e "   Mode:          ${YELLOW}NON-INTERACTIVE (--yes)${NC}"
fi
echo ""

# Pré-vol : refuse de déployer une config Prometheus sans token / règles /
# alerting, ou un compose qui ne monterait pas prometheus.mainnet.yml.
if ! _prom_check=$(scripts/check-prometheus-config.sh 2>&1); then
    echo "$_prom_check"
    echo -e "${RED}Prometheus config check failed — nothing deployed.${NC}"
    exit 1
fi
echo -e "${GREEN}Prometheus config OK.${NC}"

# -----------------------------------------------------------------------------
# Utilities
# -----------------------------------------------------------------------------
ask_yes_no() {
    local prompt="$1"
    local default="$2"
    local reply

    if [ "$AUTO_YES" = "true" ]; then
        if [ "$default" = "Y" ]; then
            echo "$prompt → auto: Y"
            return 0
        else
            echo "$prompt → auto: N"
            return 1
        fi
    fi

    if [ "$default" = "Y" ]; then
        prompt="$prompt [Y/n]"
    else
        prompt="$prompt [y/N]"
    fi

    while true; do
        read -p "$prompt " reply
        if [ -z "$reply" ]; then
            reply=$default
        fi
        case "$reply" in
            Y|y) return 0 ;;
            N|n) return 1 ;;
            *) echo "Please answer Y or N." ;;
        esac
    done
}

# 0.37.0 B4d : ce script gère la clé Coordinator en ENVELOPPE scellée. Une clé
# dans un token PKCS#11 (HSM) se met en place à la main — image construite avec
# CARGO_FEATURES, module du fournisseur et PIN montés dans le conteneur :
# documentation/runbooks/key-custody.md §5.
if grep -q '^\[secrets\.pkcs11\]' "$CONFIG_FILE"; then
    echo -e "${RED}$CONFIG_FILE configures [secrets.pkcs11]: an HSM deployment is manual (runbook key-custody §5).${NC}"
    exit 1
fi

# -----------------------------------------------------------------------------
# 1. Token Admin
# -----------------------------------------------------------------------------
echo -e "${YELLOW}[1/7] Admin Token${NC}"

if [ "$AUTO_YES" = "true" ]; then
    ADMIN_TOKEN=""
    LATEST_BACKUP=""
    if [ -n "${PMS_KEY_BACKUP_DIR:-}" ]; then
        LATEST_BACKUP=$(ls -t "$PMS_KEY_BACKUP_DIR/pms-mainnet-"*.json 2>/dev/null | head -1)
    fi
    if [ -z "$LATEST_BACKUP" ]; then
        LATEST_BACKUP=$(ls -t backups/mainnet/pms-mainnet-*.json 2>/dev/null | head -1)
    fi
    if [ -n "$LATEST_BACKUP" ]; then
        ADMIN_TOKEN=$(python3 -c "import json; print(json.load(open('$LATEST_BACKUP')).get('deployment',{}).get('admin_token',''))" 2>/dev/null || echo "")
    fi
    if [ -z "$ADMIN_TOKEN" ]; then
        ADMIN_TOKEN=$(openssl rand -hex 32)
        echo -e "   Auto-generated: ${GREEN}${ADMIN_TOKEN:0:20}...${NC}"
    else
        echo -e "   Reused from backup: ${GREEN}${ADMIN_TOKEN:0:20}...${NC}"
    fi
else
    read -p "   Enter ADMIN_TOKEN (leave empty to generate random): " ADMIN_TOKEN
    if [ -z "$ADMIN_TOKEN" ]; then
        ADMIN_TOKEN=$(openssl rand -hex 32)
        echo -e "   Generated: ${GREEN}$ADMIN_TOKEN${NC}"
    fi
fi

# -----------------------------------------------------------------------------
# 2. Action selection
# -----------------------------------------------------------------------------
echo ""
echo -e "${YELLOW}[2/7] Select Actions${NC}"

DO_BUILD=false
if ask_yes_no "   Build & deploy Docker images?" "Y"; then
    DO_BUILD=true
fi

DO_CLEAN_RESET=false
if ask_yes_no "   [DANGER] Clean Reset (delete ALL mainnet data/volumes)?" "N"; then
    DO_CLEAN_RESET=true
fi

DO_INIT_COORD=false
if ask_yes_no "   Initialize Coordinator (required on first deploy)?" "N"; then
    DO_INIT_COORD=true
fi

# Mode restreint « boucle fermée » (protocole 2.10).
#
# Ce n'est PAS un champ de config : c'est un paramètre gouverné, appliqué plus
# bas via `propose` + `enact` une fois le moteur en ligne. L'activer est un
# RESSERRAGE, donc son timelock est nul et l'enact est immédiat.
#
# Défaut N, délibérément : fermer la boucle est un engagement que l'opérateur
# PREND. Un `--yes` ne doit jamais le prendre à sa place — et le lever coûtera
# 45 jours de préavis public.
DO_RESTRICTED=false
if ask_yes_no "   Enable RESTRICTED MODE (closed loop: no custody, no P2P, no bridge)?" "N"; then
    DO_RESTRICTED=true
fi

# Profil de lancement (0.35.0) : il n'est PAS demandé ici, il est DÉCLARÉ dans
# le fichier de config déployé. Le rappeler pour que l'engagement soit visible
# avant de continuer : au premier démarrage, le moteur l'écrit au DAG.
LAUNCH_PROFILE=$(sed -n '/^\[launch\]/,/^\[/{s/^profile *= *"\(.*\)".*/\1/p;}' "$CONFIG_FILE" | head -1)
echo -e "   Launch profile declared in ${BOLD}$CONFIG_FILE${NC}: ${BOLD}${LAUNCH_PROFILE:-<missing>}${NC}"
if [ "$LAUNCH_PROFILE" = "closed_loop" ]; then
    echo -e "   ${YELLOW}closed_loop: no fiat in/out, no market price, no holder rewards, no binding votes.${NC}"
    echo -e "   ${YELLOW}The engine writes it to the DAG at first boot; leaving it takes 45 days of notice.${NC}"
    GENESIS_SUPPLY=$(sed -n '/^\[launch\]/,/^\[/{s/^genesis_supply *= *"\(.*\)".*/\1/p;}' "$CONFIG_FILE" | head -1)
    if [ -n "$GENESIS_SUPPLY" ]; then
        echo -e "   Genesis allocation: ${BOLD}$GENESIS_SUPPLY PMS${NC} minted once to the treasury at first boot."
    else
        echo -e "   ${YELLOW}No [launch] genesis_supply: a fresh closed_loop network starts and stays at 0 PMS.${NC}"
    fi
elif [ -z "$LAUNCH_PROFILE" ]; then
    echo -e "   ${RED}[launch] profile is missing: the engine will refuse to start in mainnet mode.${NC}"
fi

# -----------------------------------------------------------------------------
# 2b. Treasury keys — generated on THIS machine (0.37.0 B4b)
# -----------------------------------------------------------------------------
# The engine only needs the treasury ADDRESSES (signed by the Coordinator).
# Their private keys never go to the VPS: they are written here, 0600, in the
# operator's private backup folder, and only treasury-wallets.json is uploaded.
LOCAL_KEYS_DIR=""
if [ "$DO_INIT_COORD" = "true" ]; then
    LOCAL_KEYS_DIR="${PMS_KEY_BACKUP_DIR:-backups/mainnet}/pms-mainnet-keys-$(date +%Y%m%d-%H%M%S)"
    (umask 077; mkdir -p "$LOCAL_KEYS_DIR")
    TOOLS_CLI_LOCAL="${PMS_TOOLS_CLI:-cargo run --release -q -p tools-cli --}"
    echo -e "   Generating treasury keys locally in ${BOLD}$LOCAL_KEYS_DIR${NC}..."
    # stdout lists the mnemonics: keep it off the terminal (they are in the files).
    # shellcheck disable=SC2086
    (umask 077; $TOOLS_CLI_LOCAL treasury-generate 1 "$LOCAL_KEYS_DIR/treasury-keys" "$LOCAL_KEYS_DIR/treasury-wallets.json" > /dev/null)
    [ -s "$LOCAL_KEYS_DIR/treasury-wallets.json" ] || { echo -e "${RED}   treasury-generate failed${NC}"; exit 1; }
    echo -e "   ${GREEN}Treasury keys kept on this machine (never uploaded).${NC}"
fi

# -----------------------------------------------------------------------------
# 3. Local Build
# -----------------------------------------------------------------------------
if [ "$DO_BUILD" = "true" ]; then
    echo ""
    echo -e "${YELLOW}[3/7] Building images locally (linux/amd64)...${NC}"
    echo -e "   ${BOLD}This runs on YOUR machine, not the VPS.${NC}"
    echo -e "   Tag: ${BOLD}$IMAGE_VERSION${NC}"

    mkdir -p "$LOCAL_IMG_DIR"

    if ! docker buildx inspect pms-builder >/dev/null 2>&1; then
        echo -e "   Creating buildx builder..."
        docker buildx create --name pms-builder --use >/dev/null 2>&1
    else
        docker buildx use pms-builder >/dev/null 2>&1
    fi

    # Build Engine
    echo ""
    echo -e "   ${CYAN}[1/2] Building Engine (pms-node:$IMAGE_VERSION)...${NC}"
    docker buildx build \
        --platform linux/amd64 \
        -t "pms-node:$IMAGE_VERSION" \
        --output "type=docker,dest=$LOCAL_IMG_DIR/pms-node.tar" \
        .
    echo -e "   ${GREEN}Engine built.${NC}"

    # Build Gateway
    echo ""
    echo -e "   ${CYAN}[2/2] Building Gateway (pms-gateway:$IMAGE_VERSION)...${NC}"
    docker buildx build \
        --platform linux/amd64 \
        -t "pms-gateway:$IMAGE_VERSION" \
        -f Dockerfile.gateway \
        --output "type=docker,dest=$LOCAL_IMG_DIR/pms-gateway.tar" \
        .
    echo -e "   ${GREEN}Gateway built.${NC}"

    # PAS de simulator build en mainnet.

    # Compress
    echo ""
    echo -e "   Compressing images..."
    for f in "$LOCAL_IMG_DIR"/*.tar; do
        gzip -f "$f"
    done

    TOTAL_SIZE=$(du -sh "$LOCAL_IMG_DIR" | awk '{print $1}')
    echo -e "   ${GREEN}All images built and compressed. Total: $TOTAL_SIZE${NC}"
else
    echo ""
    echo -e "${YELLOW}[3/7] Skipping build.${NC}"
fi

# -----------------------------------------------------------------------------
# 4. Transfer files to VPS
# -----------------------------------------------------------------------------
echo ""
echo -e "${YELLOW}[4/7] Transferring files to VPS...${NC}"

if [ "$DO_BUILD" = "true" ]; then
    echo -e "   Stopping services before upload (prevents disk fill during transfer)..."
    ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "
        cd $REMOTE_DIR 2>/dev/null || true
        PMS_ADMIN_TOKEN='placeholder' docker compose -f $COMPOSE_FILE down --remove-orphans 2>/dev/null || true
        docker rm -f pms-engine-mainnet pms-gateway-mainnet pms-caddy-mainnet pms-prometheus-mainnet pms-alertmanager-mainnet pms-cadvisor-mainnet 2>/dev/null || true
        docker image prune -f 2>/dev/null || true
    "
    echo -e "   ${GREEN}Services stopped, disk cleaned.${NC}"
fi

ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "mkdir -p $REMOTE_DIR/etc/config $REMOTE_DIR/etc/pms $REMOTE_DIR/secrets/tls $REMOTE_DIR/etc/prometheus $REMOTE_DIR/etc/alertmanager"

echo -e "   Uploading config files..."
scp -q $SSH_OPTS "$COMPOSE_FILE" "$VPS_USER@$VPS_IP:$REMOTE_DIR/$COMPOSE_FILE"
ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "mkdir -p $REMOTE_DIR/scripts"
scp -q $SSH_OPTS scripts/lib/mainnet-key-init.sh "$VPS_USER@$VPS_IP:$REMOTE_DIR/scripts/mainnet-key-init.sh"
if [ "$DO_INIT_COORD" = "true" ]; then
    scp -q $SSH_OPTS "$LOCAL_KEYS_DIR/treasury-wallets.json" "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/treasury-wallets.json"
fi

# Preserve VPS-specific config values if not re-initializing coordinator
if [ "$DO_INIT_COORD" = "false" ]; then
    SAVED_COORD_KEY=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" \
        "grep '^coordinator_public_key' $REMOTE_DIR/$CONFIG_FILE 2>/dev/null" || echo "")
    SAVED_X25519_KEY=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" \
        "grep '^coordinator_x25519_public_key' $REMOTE_DIR/$CONFIG_FILE 2>/dev/null" || echo "")
    SAVED_WALLET_ADDRS=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" \
        "grep '^wallet_addresses' $REMOTE_DIR/$CONFIG_FILE 2>/dev/null" || echo "")
    SAVED_TREASURY_ADDRS=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" \
        "grep '^treasury_addresses' $REMOTE_DIR/$CONFIG_FILE 2>/dev/null" || echo "")
    SAVED_SIGNER_PUBKEYS=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" \
        "grep '^signer_pubkeys' $REMOTE_DIR/$CONFIG_FILE 2>/dev/null" || echo "")
fi

scp -q $SSH_OPTS "$CONFIG_FILE" "$VPS_USER@$VPS_IP:$REMOTE_DIR/$CONFIG_FILE"

# Restore VPS-specific config values via heredocs (TOML quotes survive)
if [ "$DO_INIT_COORD" = "false" ] && [ -n "$SAVED_COORD_KEY" ]; then
    echo -e "   Preserving VPS config values..."
    ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_KEYS_EOF
sed -i 's|^coordinator_public_key = .*|$SAVED_COORD_KEY|' $REMOTE_DIR/$CONFIG_FILE
sed -i 's|^coordinator_x25519_public_key = .*|$SAVED_X25519_KEY|' $REMOTE_DIR/$CONFIG_FILE
RESTORE_KEYS_EOF
    if [ -n "$SAVED_WALLET_ADDRS" ]; then
        ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_WALLET_EOF
sed -i 's|^wallet_addresses = .*|$SAVED_WALLET_ADDRS|' $REMOTE_DIR/$CONFIG_FILE
RESTORE_WALLET_EOF
    fi
    if [ -n "$SAVED_TREASURY_ADDRS" ]; then
        ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_TREASURY_EOF
if grep -q '^treasury_addresses' $REMOTE_DIR/$CONFIG_FILE; then
    sed -i 's|^treasury_addresses = .*|$SAVED_TREASURY_ADDRS|' $REMOTE_DIR/$CONFIG_FILE
else
    sed -i '/^\[fees\]/a $SAVED_TREASURY_ADDRS' $REMOTE_DIR/$CONFIG_FILE
fi
RESTORE_TREASURY_EOF
    fi
    if [ -n "$SAVED_SIGNER_PUBKEYS" ]; then
        ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_SIGNER_EOF
if grep -q '^signer_pubkeys' $REMOTE_DIR/$CONFIG_FILE; then
    sed -i 's|^signer_pubkeys = .*|$SAVED_SIGNER_PUBKEYS|' $REMOTE_DIR/$CONFIG_FILE
else
    sed -i '/^\[admin\]/a $SAVED_SIGNER_PUBKEYS' $REMOTE_DIR/$CONFIG_FILE
fi
RESTORE_SIGNER_EOF
    fi
    echo -e "   ${GREEN}VPS config values preserved.${NC}"
fi

# Prometheus + alertmanager configs
[ -f etc/prometheus/prometheus.mainnet.yml ] && \
    scp -q $SSH_OPTS etc/prometheus/prometheus.mainnet.yml "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/prometheus/prometheus.mainnet.yml"
[ -f etc/prometheus/alerting_rules.yml ] && \
    scp -q $SSH_OPTS etc/prometheus/alerting_rules.yml "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/prometheus/alerting_rules.yml"
[ -f etc/alertmanager/alertmanager.mainnet.yml ] && \
    scp -q $SSH_OPTS etc/alertmanager/alertmanager.mainnet.yml "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/alertmanager/alertmanager.mainnet.yml"

# Boot-resiliency (idem testnet) : compose.yaml symlink + legacy disable
ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" "cd $REMOTE_DIR && \
    ln -sf docker-compose.mainnet.yml compose.yaml && \
    if [ -f docker-compose.yml ] && [ ! -L docker-compose.yml ]; then \
        mv docker-compose.yml docker-compose.legacy-prod.yml.disabled; \
        echo '   Disabled legacy docker-compose.yml'; \
    fi"
echo -e "   ${GREEN}Config files uploaded.${NC}"

# Transfer Docker images
if [ "$DO_BUILD" = "true" ]; then
    echo -e "   Uploading Docker images to VPS (this may take a few minutes)..."
    ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "mkdir -p /tmp/pms-images-mainnet"

    for img in pms-node pms-gateway; do
        SIZE=$(du -sh "$LOCAL_IMG_DIR/$img.tar.gz" | awk '{print $1}')
        echo -e "   Uploading $img ($SIZE)..."
        scp $SSH_OPTS "$LOCAL_IMG_DIR/$img.tar.gz" "$VPS_USER@$VPS_IP:/tmp/pms-images-mainnet/"
    done

    echo -e "   ${GREEN}All images uploaded.${NC}"

    rm -rf "$LOCAL_IMG_DIR"
fi

# -----------------------------------------------------------------------------
# 5. Remote: Load images + Setup + Deploy
# -----------------------------------------------------------------------------
echo ""
echo -e "${YELLOW}[5/7] Deploying on VPS...${NC}"

ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" << EOFREMOTE
set -e

ADMIN_TOKEN="$ADMIN_TOKEN"
DOMAIN_NAME="$DOMAIN_NAME"
COMPOSE_FILE="$COMPOSE_FILE"
CONFIG_FILE="$CONFIG_FILE"
IMAGE_VERSION="$IMAGE_VERSION"
DO_BUILD="$DO_BUILD"
DO_CLEAN_RESET="$DO_CLEAN_RESET"
DO_INIT_COORD="$DO_INIT_COORD"

GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

cd $REMOTE_DIR
export IMAGE_VERSION="\$IMAGE_VERSION"

# --- Load Docker images ---
if [ "\$DO_BUILD" = "true" ]; then
    echo -e "\${YELLOW}   Removing old images before load (prevents containerd bloat)...\${NC}"
    for img_tag in "pms-node:\$IMAGE_VERSION" "pms-gateway:\$IMAGE_VERSION"; do
        docker rmi "\$img_tag" 2>/dev/null || true
    done
    docker image prune -f 2>/dev/null || true

    echo -e "\${YELLOW}   Loading Docker images...\${NC}"
    for img in /tmp/pms-images-mainnet/*.tar.gz; do
        NAME=\$(basename "\$img" .tar.gz)
        echo -n "   Loading \$NAME... "
        gunzip -c "\$img" | docker load 2>&1 | tail -1
    done
    rm -rf /tmp/pms-images-mainnet
    echo -e "\${GREEN}   All images loaded.\${NC}"

    docker image prune -f 2>/dev/null || true
fi

# --- Setup secrets ---
echo -e "\${YELLOW}   Checking secrets...\${NC}"

# Plus de node.key généré ici (0.37.0 B4b) : la clé Coordinator mainnet n'existe
# que scellée, créée par scripts/mainnet-key-init.sh à l'init.

if [ ! -f etc/pms/api-keys.json ]; then
    echo '{"keys":[]}' > etc/pms/api-keys.json
    chmod 600 etc/pms/api-keys.json
    echo -e "   \${GREEN}Created empty api-keys.json\${NC}"
fi

if [ ! -f secrets/tls/cert.pem ]; then
    echo -e "   \${YELLOW}Generating internal TLS certificates (engine↔gateway)...\${NC}"
    openssl req -x509 -newkey rsa:4096 -keyout secrets/tls/key.pem \
        -out secrets/tls/cert.pem -days 365 -nodes \
        -subj "/CN=pms-mainnet" \
        -addext "subjectAltName=IP:127.0.0.1,DNS:localhost,DNS:pms-engine,DNS:pms-gateway" \
        2>/dev/null
    chmod 644 secrets/tls/*.pem
    echo -e "   \${GREEN}TLS certificates generated\${NC}"
fi

# --- Caddyfile mainnet (Let's Encrypt sur pms-network.com) ---
cat > Caddyfile.mainnet << CADDY_EOF
{
    email admin@pms-network.com
}

\$DOMAIN_NAME {
    tls admin@pms-network.com
    reverse_proxy https://pms-gateway:8443 {
        # SECURITE (v0.30.2) : ECRASE X-Forwarded-For avec l'IP reelle du peer.
        # Sans cette ligne Caddy APPEND a un XFF potentiellement falsifie par le
        # client ; le rate limiter per-IP (gateway ET engine, SmartIpKeyExtractor
        # lit la valeur la plus a gauche) devient alors contournable par rotation
        # de XFF et empoisonnable (429 cible sur l'IP d'une victime). Le gateway
        # forwarde ce XFF a l'engine, donc l'ecrasement DOIT etre ici. Cf. revue
        # securite DoS v0.30.2.
        header_up X-Forwarded-For {remote_host}
        transport http {
            tls
            tls_insecure_skip_verify
        }
    }
}
CADDY_EOF
echo -e "   \${GREEN}Caddyfile.mainnet generated\${NC}"

# --- Pre-flight check ---
echo ""
echo -e "\${YELLOW}   Pre-flight check...\${NC}"
echo "   ==================================================="

MISSING_CRITICAL=false

check_file() {
    local file=\$1
    local is_critical=\$2
    if [ -f "\$file" ]; then
        printf "   %-45s \${GREEN}[OK]\${NC}\n" "\$file"
    else
        printf "   %-45s \${RED}[MISSING]\${NC}\n" "\$file"
        if [ "\$is_critical" = "true" ]; then
            MISSING_CRITICAL=true
        fi
    fi
}

check_file "\$COMPOSE_FILE" "true"
check_file "\$CONFIG_FILE" "true"
check_file "etc/pms/api-keys.json" "true"
check_file "secrets/tls/cert.pem" "true"
check_file "Caddyfile.mainnet" "true"
check_file "etc/prometheus/prometheus.mainnet.yml" "true"
check_file "etc/prometheus/alerting_rules.yml" "true"
check_file "etc/alertmanager/alertmanager.mainnet.yml" "true"

if [ "\$DO_INIT_COORD" = "true" ]; then
    check_file "etc/pms/coordinator.json" "false"
    check_file "etc/pms/treasury-wallets.json" "true"
else
    # 0.37.0 B4b : enveloppe chiffrée + passphrase, plus de node.key en clair.
    check_file "etc/pms/node.key.enc" "true"
    check_file "etc/pms/node-secrets.enc" "true"
    check_file "secrets/coordinator-key-passphrase" "true"
    check_file "etc/pms/coordinator.json" "true"
    check_file "etc/pms/treasury-wallets.json" "true"
    if [ -e etc/pms/node.key ] || [ -e etc/pms/coordinator.key ]; then
        echo -e "   \${RED}Plain-text Coordinator key present (etc/pms/node.key or coordinator.key):\${NC}"
        echo -e "   \${RED}the mainnet engine refuses to boot with it. Seal it (runbook key-custody) and delete it.\${NC}"
        MISSING_CRITICAL=true
    fi
fi

echo "   ==================================================="

if [ "\$MISSING_CRITICAL" = "true" ]; then
    echo -e "   \${RED}CRITICAL FILES MISSING! Stopping.\${NC}"
    exit 1
else
    echo -e "   \${GREEN}All critical files present.\${NC}"
fi

echo ""

# --- Deploy ---
if [ "\$DO_BUILD" = "true" ]; then

    if [ "\$DO_CLEAN_RESET" = "true" ]; then
        echo -e "\${RED}   Cleaning ALL mainnet data (volumes)...\${NC}"
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" docker compose -f \$COMPOSE_FILE down -v --remove-orphans 2>/dev/null || true
    fi

    # --- Coordinator Init ---
    if [ "\$DO_INIT_COORD" = "true" ]; then
        echo ""
        echo -e "\${YELLOW}   Initializing Coordinator...\${NC}"
        echo -e "   \${BOLD}IMPORTANT: cette clé est UNIQUE au mainnet.\${NC}"
        echo -e "   \${BOLD}Ne réutilise jamais la clé testnet ici.\${NC}"

        chmod 755 etc/pms
        chmod 755 etc/config

        # 1-4. Sealed key, signed treasury list, no plain-text copy
        #      (0.37.0 B4b — scripts/lib/mainnet-key-init.sh).
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" \\
        TOOLS_CLI="docker compose -f \$COMPOSE_FILE run --rm -T --entrypoint /usr/local/bin/tools-cli pms-engine" \\
        HOST_PMS_DIR=etc/pms CTR_PMS_DIR=/home/pms/config/pms \\
        CTR_CONFIG=/home/pms/config/config.mainnet.toml \\
        PASSPHRASE_FILE=secrets/coordinator-key-passphrase EXPECTED_UID=1000 \\
        ALLOW_REPLACE_KEY="\$DO_CLEAN_RESET" \\
            bash scripts/mainnet-key-init.sh

        # 5. Inject fee recipient addresses into config
        echo -e "\${YELLOW}   Injecting fee recipient addresses into config...\${NC}"
        COORD_ADDR=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['address'])" 2>/dev/null || echo "")
        TREASURY_ADDR=\$(python3 -c "import json; print(json.load(open('etc/pms/treasury-wallets.json'))['wallets'][0])" 2>/dev/null || echo "")
        COORD_PUBKEY=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['public_key'])" 2>/dev/null || echo "")

        if [ -n "\$COORD_ADDR" ]; then
            sed -i "s|^wallet_addresses = \\[\\]|wallet_addresses = [\"\$COORD_ADDR\"]|" \$CONFIG_FILE
            echo -e "   \${GREEN}admin.wallet_addresses = [\$COORD_ADDR]\${NC}"
        fi

        if [ -n "\$COORD_PUBKEY" ]; then
            if grep -q '^signer_pubkeys' \$CONFIG_FILE; then
                sed -i "s|^signer_pubkeys = .*|signer_pubkeys = [\"\$COORD_PUBKEY\"]|" \$CONFIG_FILE
            else
                sed -i "/^\\[admin\\]/a signer_pubkeys = [\"\$COORD_PUBKEY\"]" \$CONFIG_FILE
            fi
            echo -e "   \${GREEN}admin.signer_pubkeys = [\${COORD_PUBKEY:0:20}...]\${NC}"
        fi

        if [ -n "\$TREASURY_ADDR" ]; then
            if ! grep -q 'treasury_addresses' \$CONFIG_FILE; then
                sed -i "/^\\[fees\\]/a treasury_addresses = [\"\$TREASURY_ADDR\"]" \$CONFIG_FILE
                echo -e "   \${GREEN}fees.treasury_addresses = [\$TREASURY_ADDR]\${NC}"
            fi
        fi

        # Verify coordinator key
        echo -e "\${YELLOW}   Verifying coordinator key...\${NC}"
        if grep -q 'coordinator_public_key = ""' \$CONFIG_FILE; then
            echo -e "\${RED}   ERROR: Config NOT updated with coordinator key!\${NC}"
            exit 1
        else
            echo -e "\${GREEN}   Coordinator initialized successfully.\${NC}"
        fi
    fi

    # Start core services
    echo ""
    echo -e "\${YELLOW}   Starting core services (Engine, Gateway, Caddy, Prometheus, Alertmanager, cAdvisor)...\${NC}"
    export PMS_ADMIN_TOKEN="\$ADMIN_TOKEN"

    # Write the admin token where Prometheus can read it
    mkdir -p secrets
    printf '%s' "\$ADMIN_TOKEN" > secrets/prometheus_admin_token
    chmod 644 secrets/prometheus_admin_token
    echo -e "   \${GREEN}Prometheus admin token written\${NC}"

    # Telegram bot token placeholder (operator must replace with real
    # token to activate paging — same value as testnet, copy from
    # backup or testnet VPS).
    if [ ! -s secrets/telegram_bot_token ]; then
        printf '%s' 'PLACEHOLDER_PASTE_BOT_TOKEN_FROM_BOTFATHER_HERE' > secrets/telegram_bot_token
        echo -e "   \${YELLOW}Telegram bot token placeholder created — paging is OFF until you replace it.\${NC}"
        echo -e "   \${YELLOW}Action: copy the bot token from the testnet VPS (same bot, different channel).\${NC}"
    fi
    chmod 644 secrets/telegram_bot_token

    # Clean stale Compose state
    docker compose -f \$COMPOSE_FILE rm -f -s 2>/dev/null || true

    # Start services
    docker compose -f \$COMPOSE_FILE up -d --force-recreate --remove-orphans 2>&1 || true

    # Verify each core service is running
    for _svc in pms-engine:pms-engine-mainnet pms-gateway:pms-gateway-mainnet caddy:pms-caddy-mainnet prometheus:pms-prometheus-mainnet alertmanager:pms-alertmanager-mainnet cadvisor:pms-cadvisor-mainnet; do
        _compose_name=\${_svc%%:*}
        _container_name=\${_svc##*:}
        if ! docker ps --filter "name=\$_container_name" --filter "status=running" -q 2>/dev/null | grep -q .; then
            echo -e "\${YELLOW}   \$_container_name not running — retrying individually...\${NC}"
            docker compose -f \$COMPOSE_FILE up -d "\$_compose_name" 2>/dev/null || true
            sleep 2
        fi
    done

    echo -e "\${GREEN}   Core services started.\${NC}"

    # Wait for Engine
    echo "   Waiting for Engine..."
    for i in \$(seq 1 30); do
        if docker exec pms-engine-mainnet bash -c 'timeout 2 bash -c "</dev/tcp/127.0.0.1/8080"' 2>/dev/null; then
            echo -e "   \${GREEN}Engine is UP\${NC}"
            break
        fi
        if [ \$i -eq 30 ]; then
            echo -e "   \${RED}Engine failed to start!\${NC}"
            docker compose -f \$COMPOSE_FILE logs --tail 50 pms-engine
            exit 1
        fi
        echo -n "."
        sleep 1
    done

    # Wait for Gateway
    echo "   Waiting for Gateway..."
    for i in \$(seq 1 30); do
        if docker exec pms-gateway-mainnet bash -c 'timeout 2 bash -c "</dev/tcp/127.0.0.1/8443"' 2>/dev/null; then
            echo -e "   \${GREEN}Gateway is UP\${NC}"
            break
        fi
        if [ \$i -eq 30 ]; then
            echo -e "   \${RED}Gateway failed to start!\${NC}"
            docker compose -f \$COMPOSE_FILE logs --tail 50 pms-gateway
            exit 1
        fi
        echo -n "."
        sleep 1
    done

    # SDK API Key
    SDK_API_KEY=""
    if [ -f etc/pms/sdk-api-key.json ]; then
        SDK_API_KEY=\$(python3 -c "import json; print(json.load(open('etc/pms/sdk-api-key.json')).get('key',''))" 2>/dev/null || echo "")
        if [ -n "\$SDK_API_KEY" ]; then
            echo -e "   \${GREEN}Reusing existing SDK API Key: \${SDK_API_KEY:0:20}...\${NC}"
        fi
    fi

    if [ -z "\$SDK_API_KEY" ]; then
        echo -e "\${YELLOW}   Creating SDK API Key...\${NC}"

        API_KEY_RESPONSE=\$(docker compose -f \$COMPOSE_FILE exec -T pms-gateway \
            curl -sk -X POST \
            -H "Authorization: Bearer \$ADMIN_TOKEN" \
            -H "Content-Type: application/json" \
            -d '{"label": "SDK Default", "scopes": ["*"]}' \
            https://pms-engine:8080/admin/api-keys 2>/dev/null || echo "")

        if echo "\$API_KEY_RESPONSE" | grep -q '"key"'; then
            SDK_API_KEY=\$(echo "\$API_KEY_RESPONSE" | grep -o '"key"\s*:\s*"[^"]*"' | awk -F'"' '{print \$4}' 2>/dev/null || echo "")
            echo "\$API_KEY_RESPONSE" > etc/pms/sdk-api-key.json
            chmod 600 etc/pms/sdk-api-key.json
            echo -e "   \${GREEN}SDK API Key created: \${SDK_API_KEY:0:20}...\${NC}"
        else
            echo -e "   \${RED}Could not create API key. Response: \${API_KEY_RESPONSE}\${NC}"
        fi
    fi

    docker image prune -f 2>/dev/null || true

    echo ""
    echo -e "\${YELLOW}   Service Status:\${NC}"
    docker compose -f \$COMPOSE_FILE ps

else
    echo "   Skipping deploy (no build requested)."
fi

EOFREMOTE

# -----------------------------------------------------------------------------
# 6. Secure Backup
# -----------------------------------------------------------------------------
echo ""
if ask_yes_no "   Download Secure Backup (coordinator keys) locally?" "Y"; then
    echo -e "${YELLOW}[6/7] Downloading backup...${NC}"

    DEFAULT_FILENAME="pms-mainnet-$(date +%Y%m%d-%H%M%S).json"
    BACKUP_FILE=""

    if [ "$AUTO_YES" = "true" ]; then
        # Non-interactive: save to the operator backup folder (PMS_KEY_BACKUP_DIR,
        # see scripts/lib/operator-env.sh); when unset, fall back to backups/mainnet/ below.
        if [ -n "${PMS_KEY_BACKUP_DIR:-}" ]; then
            mkdir -p "$PMS_KEY_BACKUP_DIR"
            BACKUP_FILE="$PMS_KEY_BACKUP_DIR/$DEFAULT_FILENAME"
        fi
    elif command -v osascript &>/dev/null; then
        BACKUP_FILE=$(osascript -e "set fileName to choose file name with prompt \"Save PMS Mainnet Backup:\" default name \"$DEFAULT_FILENAME\" default location (path to desktop folder)" -e "POSIX path of fileName" 2>/dev/null)
    fi

    if [ -z "$BACKUP_FILE" ]; then
        BACKUP_DIR="backups/mainnet"
        mkdir -p "$BACKUP_DIR"
        BACKUP_FILE="$BACKUP_DIR/$DEFAULT_FILENAME"
    fi

    TMP_DIR=$(mktemp -d)

    # 0.37.0 B4b : rien de clair ne vient du VPS. La clé Coordinator est
    # rapatriée SCELLÉE ; sa passphrase part dans un fichier séparé, à ranger
    # ailleurs que l'enveloppe ; les clés de trésorerie n'ont jamais quitté
    # cette machine (LOCAL_KEYS_DIR).
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/coordinator.json" "$TMP_DIR/coordinator.json" 2>/dev/null || echo "{}" > "$TMP_DIR/coordinator.json"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/node.key.enc" "$TMP_DIR/node.key.enc" 2>/dev/null || echo "{}" > "$TMP_DIR/node.key.enc"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/node-secrets.enc" "$TMP_DIR/node-secrets.enc" 2>/dev/null || echo "{}" > "$TMP_DIR/node-secrets.enc"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/treasury-wallets.json" "$TMP_DIR/treasury-wallets.json" 2>/dev/null || echo "[]" > "$TMP_DIR/treasury-wallets.json"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/sdk-api-key.json" "$TMP_DIR/sdk-api-key.json" 2>/dev/null || echo "{}" > "$TMP_DIR/sdk-api-key.json"
    PASSPHRASE_BACKUP="${BACKUP_FILE%.json}.passphrase"
    (umask 077; scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/secrets/coordinator-key-passphrase" "$PASSPHRASE_BACKUP" 2>/dev/null) || PASSPHRASE_BACKUP=""

    (umask 077; python3 -c "
import json, os

def read_file(path, default):
    if not os.path.exists(path): return default
    with open(path, 'r') as f:
        content = f.read().strip()
        return content if content else default

data = {
    'deployment': {
        'type': 'mainnet',
        'domain': '$DOMAIN_NAME',
        'image_version': '$IMAGE_VERSION',
        'admin_token': '$ADMIN_TOKEN',
        'vps_ip': '$VPS_IP',
        'user': '$VPS_USER'
    },
    'coordinator': {
        'public': json.loads(read_file('$TMP_DIR/coordinator.json', '{}')),
        'sealed_key': json.loads(read_file('$TMP_DIR/node.key.enc', '{}')),
        'sealed_node_secrets': json.loads(read_file('$TMP_DIR/node-secrets.enc', '{}')),
        'passphrase_file': os.path.basename('$PASSPHRASE_BACKUP') or None
    },
    'treasury_public': json.loads(read_file('$TMP_DIR/treasury-wallets.json', '[]')),
    'treasury_keys_dir': '$LOCAL_KEYS_DIR' or None,
    'sdk_api_key': json.loads(read_file('$TMP_DIR/sdk-api-key.json', '{}'))
}
print(json.dumps(data, indent=2))
" > "$BACKUP_FILE")

    rm -rf "$TMP_DIR"

    echo -e "   ${GREEN}Backup saved: $BACKUP_FILE${NC} (sealed Coordinator key, admin token)"
    if [ -n "$PASSPHRASE_BACKUP" ]; then
        echo -e "   ${RED}Passphrase saved SEPARATELY: $PASSPHRASE_BACKUP${NC}"
        echo -e "   ${RED}Move it to a different medium (password manager / SLIP-39 shares) and delete it here:${NC}"
        echo -e "   ${RED}envelope + passphrase side by side = the key in clear.${NC}"
    fi
    if [ -n "$LOCAL_KEYS_DIR" ]; then
        echo -e "   ${RED}Treasury PRIVATE keys: $LOCAL_KEYS_DIR/treasury-keys/ (never uploaded) — back them up offline.${NC}"
    fi
else
    echo -e "${YELLOW}[6/7] Skipping backup.${NC}"
fi

# -----------------------------------------------------------------------------
# 7. Connectivity Check
# -----------------------------------------------------------------------------
echo ""
echo -e "${YELLOW}[7/7] Connectivity check...${NC}"

echo "   Testing: https://$DOMAIN_NAME/livez"
if HTTP_STATUS=$(curl -sk -o /dev/null -w "%{http_code}" "https://$DOMAIN_NAME/livez" 2>/dev/null); then
    if [ "$HTTP_STATUS" == "200" ]; then
        echo -e "   ${GREEN}$HTTP_STATUS OK — Mainnet is live!${NC}"
    else
        echo -e "   ${YELLOW}$HTTP_STATUS — Server reachable but returned error.${NC}"
    fi
else
    echo -e "   ${RED}Connection failed (DNS propagating or firewall).${NC}"
fi


# -----------------------------------------------------------------------------
# Mode restreint (protocole 2.10) — appliqué par la GOUVERNANCE, pas par config
# -----------------------------------------------------------------------------
# Activer = resserrage ⇒ timelock nul ⇒ propose puis enact immédiat. Le protocole
# refuserait un enact anticipé sur un desserrage ; ici il n'y en a pas.
if [ "$DO_RESTRICTED" = "true" ]; then
    echo ""
    echo -e "${YELLOW}Enabling RESTRICTED MODE (closed loop)...${NC}"

    GOV_URL="https://$DOMAIN_NAME/admin/governance"
    PROPOSE=$(curl -sk -X POST "$GOV_URL/propose" \
        -H "Authorization: Bearer $ADMIN_TOKEN" \
        -H "Content-Type: application/json" \
        -d '{"update":{"SetRestrictedMode":{"enabled":true}},"tier":"Constitution","reason":"closed-loop commitment (deploy)"}' \
        2>/dev/null || echo "{}")
    PROPOSAL_ID=$(echo "$PROPOSE" | python3 -c "import json,sys; print(json.load(sys.stdin).get('proposal_id',''))" 2>/dev/null || echo "")

    if [ -z "$PROPOSAL_ID" ]; then
        echo -e "   ${RED}Proposal failed — restricted mode NOT enabled.${NC}"
        echo -e "   Response: $PROPOSE"
    else
        ENACT=$(curl -sk -X POST "$GOV_URL/enact/$PROPOSAL_ID" \
            -H "Authorization: Bearer $ADMIN_TOKEN" \
            -H "Content-Type: application/json" \
            -d '{"reason":"tighten now"}' 2>/dev/null || echo "{}")
        # On ne fait pas confiance au code retour : on RELIT l'état public.
        sleep 2
        ACTIVE=$(curl -sk "https://$DOMAIN_NAME/v1/acceptors" 2>/dev/null \
            | python3 -c "import json,sys; print(json.load(sys.stdin).get('restricted_mode'))" 2>/dev/null || echo "unknown")
        if [ "$ACTIVE" = "True" ]; then
            echo -e "   ${GREEN}Restricted mode ACTIVE (verified via GET /v1/acceptors).${NC}"
            echo ""
            echo -e "   ${YELLOW}Two things to know now:${NC}"
            echo -e "   1. The acceptor registry is EMPTY: no third-party payment is possible"
            echo -e "      until you register acceptors."
            echo -e "        curl -X POST https://$DOMAIN_NAME/admin/acceptors \\"
            echo -e "          -H 'Authorization: Bearer <admin>' -d '{\"add\":[\"8e1...\"]}'"
            echo -e "   2. Lifting this mode costs ${BOLD}45 days${NC} of public notice"
            echo -e "      (Constitution tier). The protocol refuses any earlier enact."
        else
            echo -e "   ${RED}Enact did not take effect (restricted_mode=$ACTIVE).${NC}"
            echo -e "   Response: $ENACT"
        fi
    fi
else
    echo ""
    echo -e "   Restricted mode: ${BOLD}OFF${NC} (open network). Enable later with:"
    echo -e "     POST /admin/governance/propose {\"update\":{\"SetRestrictedMode\":{\"enabled\":true}},\"tier\":\"Constitution\"}"
    echo -e "     POST /admin/governance/enact/<id>   # immediate: enabling is a tightening"
fi

# -----------------------------------------------------------------------------
# Final Recap
# -----------------------------------------------------------------------------
COORD_JSON=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" "cat $REMOTE_DIR/etc/pms/coordinator.json 2>/dev/null" || echo "{}")

COORD_ADDRESS=""
COORD_PUBKEY=""

if [ -n "$COORD_JSON" ] && [ "$COORD_JSON" != "{}" ]; then
    COORD_ADDRESS=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('address',''))" 2>/dev/null || echo "")
    COORD_PUBKEY=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('public_key',''))" 2>/dev/null || echo "")
fi

echo ""
echo -e "${CYAN}===============================================${NC}"
echo -e "${CYAN}   PMS Mainnet Deployment Complete${NC}"
echo -e "${CYAN}===============================================${NC}"
echo ""
echo "   Services:"
echo "   - Mainnet API:     https://$DOMAIN_NAME"
echo "   - Dashboard:       https://$DOMAIN_NAME/dashboard/"
echo "   - Prometheus:      http://localhost:9091 (VPS only)"
echo "   - Alertmanager:    http://localhost:9093 (VPS only)"
echo "   - cAdvisor:        http://localhost:8082 (VPS only)"
echo ""
echo -e "   ${BOLD}Image version:${NC}   $IMAGE_VERSION"
echo ""
echo -e "   ${BOLD}Admin Token:${NC}"
echo -e "   - Token:       ${RED}$ADMIN_TOKEN${NC}"
echo ""
if [ -n "$COORD_ADDRESS" ]; then
    echo -e "   ${BOLD}Coordinator Wallet (MAINNET):${NC}"
    echo -e "   - Address:     ${GREEN}$COORD_ADDRESS${NC}"
    echo -e "   - Public Key:  $COORD_PUBKEY"
    echo -e "   - Private key: sealed in etc/pms/node.key.enc (never shown, never in clear)"
    echo ""
fi
echo "   Useful commands (on VPS):"
echo "   - Logs engine:      docker logs -f pms-engine-mainnet"
echo "   - Logs gateway:     docker logs -f pms-gateway-mainnet"
echo "   - Status:           docker compose -f $COMPOSE_FILE ps"
echo "   - Stop:             PMS_ADMIN_TOKEN=$ADMIN_TOKEN docker compose -f $COMPOSE_FILE down"
echo ""
echo -e "   ${YELLOW}Action required: configure mainnet Telegram channel chat_id in${NC}"
echo -e "   ${YELLOW}  etc/alertmanager/alertmanager.mainnet.yml then re-run upgrade-mainnet.sh${NC}"
echo -e "   ${YELLOW}  to push the change.${NC}"
echo ""
