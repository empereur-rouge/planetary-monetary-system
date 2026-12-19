#!/bin/bash
# =============================================================================
# Script de deploiement PMS Testnet (Engine + Gateway + Caddy + Simulator)
# =============================================================================
# Usage: ./deploy-testnet.sh <VPS_IP> [USER] [SSH_KEY]
#        ./deploy-testnet.sh --yes <VPS_IP> [USER] [SSH_KEY]
#
# Options:
#   --yes, -y   Non-interactive mode: auto-answers Y to build, N to clean reset,
#               N to init coordinator, Y to backup. Reuses existing admin token
#               from the VPS (or generates one). Useful for CI/CD and AI-driven deploys.
#
# SSH key auth recommended to avoid password prompts during long builds:
#   ssh-keygen -t ed25519 -f <SSH_KEY>
#   ssh-copy-id -i <SSH_KEY> <USER>@<VPS_IP>
#   ./deploy-testnet.sh <VPS_IP> <USER> <SSH_KEY>
#
# Architecture:
#   Internet -> Caddy (80/443, Let's Encrypt testnet.pms-network.com)
#                -> Gateway (8443, self-signed TLS interne)
#                    -> Engine (8080, HTTPS self-signed TLS interne)
#              Prometheus (9091, localhost only)
#              Simulator -> Gateway (97 agents, dashboard :9090)
#
# Les images Docker sont buildees EN LOCAL (cross-compile linux/amd64)
# puis transferees au VPS via scp + docker load.
# Plus aucun build Rust sur le VPS.

set -e

# Parse --yes / -y flag (can appear anywhere in args)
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

# SSH options: use key if provided, keep connection alive during long builds
SSH_OPTS="-o ServerAliveInterval=30 -o ServerAliveCountMax=5 -o ConnectTimeout=10"
if [ -n "$SSH_KEY" ]; then
    SSH_OPTS="$SSH_OPTS -i $SSH_KEY"
fi

DOMAIN_NAME="testnet.pms-network.com"
COMPOSE_FILE="docker-compose.testnet.yml"
CONFIG_FILE="etc/config/config.testnet.toml"
REMOTE_DIR="/opt/pms"
LOCAL_IMG_DIR="/tmp/pms-images"

# Couleurs
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
CYAN='\033[0;36m'
BOLD='\033[1m'
NC='\033[0m'

if [ -z "$VPS_IP" ]; then
    echo "Usage: $0 [--yes|-y] <VPS_IP> [USER] [SSH_KEY]"
    echo "Example: $0 <VPS_IP> <USER> <SSH_KEY>"
    echo "         $0 --yes <VPS_IP> <USER> <SSH_KEY>  # non-interactive"
    exit 1
fi

echo -e "${CYAN}===============================================${NC}"
echo -e "${CYAN}   PMS Testnet Deployment (Local Build)${NC}"
echo -e "${CYAN}===============================================${NC}"
echo "   Target: $VPS_USER@$VPS_IP"
echo "   Domain: $DOMAIN_NAME"
echo "   Stack:  Engine + Gateway + Caddy + Prometheus + Simulator"
echo -e "   Build:  ${BOLD}Local (cross-compile linux/amd64)${NC}"
if [ "$AUTO_YES" = "true" ]; then
    echo -e "   Mode:   ${YELLOW}NON-INTERACTIVE (--yes)${NC}"
fi
echo ""

# -----------------------------------------------------------------------------
# Fonctions Utilitaires
# -----------------------------------------------------------------------------
ask_yes_no() {
    local prompt="$1"
    local default="$2"
    local reply

    # Non-interactive mode: use the default answer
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

# -----------------------------------------------------------------------------
# 1. Token Admin
# -----------------------------------------------------------------------------
echo -e "${YELLOW}[1/7] Admin Token${NC}"

if [ "$AUTO_YES" = "true" ]; then
    # Non-interactive: try to extract token from existing backup, else generate
    ADMIN_TOKEN=""
    # Look for the most recent backup file (operator folder first, then local backups/)
    LATEST_BACKUP=""
    if [ -n "${PMS_KEY_BACKUP_DIR:-}" ]; then
        LATEST_BACKUP=$(ls -t "$PMS_KEY_BACKUP_DIR/pms-testnet-"*.json 2>/dev/null | head -1)
    fi
    if [ -z "$LATEST_BACKUP" ]; then
        LATEST_BACKUP=$(ls -t backups/pms-testnet-*.json 2>/dev/null | head -1)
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
# 2. Collecte des intentions
# -----------------------------------------------------------------------------
echo ""
echo -e "${YELLOW}[2/7] Select Actions${NC}"

DO_BUILD=false
if ask_yes_no "   Build & deploy Docker images?" "Y"; then
    DO_BUILD=true
fi

DO_CLEAN_RESET=false
if ask_yes_no "   [DANGER] Clean Reset (delete ALL testnet data/volumes)?" "N"; then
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

# -----------------------------------------------------------------------------
# 3. Local Build (cross-compile for linux/amd64)
# -----------------------------------------------------------------------------
if [ "$DO_BUILD" = "true" ]; then
    echo ""
    echo -e "${YELLOW}[3/7] Building images locally (linux/amd64)...${NC}"
    echo -e "   ${BOLD}This runs on YOUR machine, not the VPS.${NC}"

    mkdir -p "$LOCAL_IMG_DIR"

    # Setup buildx builder for cross-platform
    if ! docker buildx inspect pms-builder >/dev/null 2>&1; then
        echo -e "   Creating buildx builder..."
        docker buildx create --name pms-builder --use >/dev/null 2>&1
    else
        docker buildx use pms-builder >/dev/null 2>&1
    fi

    # Build Engine (pms-node:testnet)
    echo ""
    echo -e "   ${CYAN}[1/3] Building Engine...${NC}"
    docker buildx build \
        --platform linux/amd64 \
        -t pms-node:testnet \
        --output "type=docker,dest=$LOCAL_IMG_DIR/pms-node.tar" \
        .
    echo -e "   ${GREEN}Engine built.${NC}"

    # Build Gateway (pms-gateway:testnet)
    echo ""
    echo -e "   ${CYAN}[2/3] Building Gateway...${NC}"
    docker buildx build \
        --platform linux/amd64 \
        -t pms-gateway:testnet \
        -f Dockerfile.gateway \
        --output "type=docker,dest=$LOCAL_IMG_DIR/pms-gateway.tar" \
        .
    echo -e "   ${GREEN}Gateway built.${NC}"

    # Build Simulator (pms-simulator:testnet)
    echo ""
    echo -e "   ${CYAN}[3/3] Building Simulator...${NC}"
    docker buildx build \
        --platform linux/amd64 \
        -t pms-simulator:testnet \
        -f Dockerfile.simulator \
        --output "type=docker,dest=$LOCAL_IMG_DIR/pms-simulator.tar" \
        .
    echo -e "   ${GREEN}Simulator built.${NC}"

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

# Stop services BEFORE uploading to free disk space and prevent crash-loop
# from filling the disk during SCP transfer (containerd snapshots grow with each restart).
if [ "$DO_BUILD" = "true" ]; then
    echo -e "   Stopping services before upload (prevents disk fill during transfer)..."
    ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "
        cd $REMOTE_DIR 2>/dev/null || true
        PMS_ADMIN_TOKEN='placeholder' docker compose -f $COMPOSE_FILE down --remove-orphans 2>/dev/null || true
        docker rm -f pms-engine-testnet pms-gateway-testnet pms-caddy-testnet pms-prometheus-testnet pms-simulator-testnet 2>/dev/null || true
        docker ps -a --filter 'label=com.docker.compose.project=pms' -q | xargs docker rm -f 2>/dev/null || true
        docker image prune -f 2>/dev/null || true
    "
    echo -e "   ${GREEN}Services stopped, disk cleaned.${NC}"
fi

# Ensure remote directories exist
ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "mkdir -p $REMOTE_DIR/etc/config $REMOTE_DIR/etc/pms $REMOTE_DIR/secrets/tls $REMOTE_DIR/etc/prometheus $REMOTE_DIR/etc/alertmanager $REMOTE_DIR/tools/simulator"

# Transfer config files (always — they may have changed locally)
echo -e "   Uploading config files..."
scp -q $SSH_OPTS "$COMPOSE_FILE" "$VPS_USER@$VPS_IP:$REMOTE_DIR/$COMPOSE_FILE"

# If NOT re-initializing coordinator, preserve VPS-specific config values
# (gen-coordinator writes them on init; local copy has them empty)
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

# Restore VPS-specific config values if we saved them.
# IMPORTANT: Use heredocs (<< EOF) instead of ssh "..." for the sed commands.
# TOML values contain double quotes (e.g. coordinator_public_key = "02abc...").
# In ssh "...", those inner " break the shell quoting and get stripped,
# producing invalid TOML (key = 02abc... without quotes) → engine crash on restart.
# In heredocs, " is always a literal character — no quoting conflict.
if [ "$DO_INIT_COORD" = "false" ] && [ -n "$SAVED_COORD_KEY" ]; then
    echo -e "   Preserving VPS config values..."
    ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_KEYS_EOF
sed -i 's|^coordinator_public_key = .*|$SAVED_COORD_KEY|' $REMOTE_DIR/$CONFIG_FILE
sed -i 's|^coordinator_x25519_public_key = .*|$SAVED_X25519_KEY|' $REMOTE_DIR/$CONFIG_FILE
RESTORE_KEYS_EOF
    # Restore wallet_addresses (fee recipient)
    if [ -n "$SAVED_WALLET_ADDRS" ]; then
        ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_WALLET_EOF
sed -i 's|^wallet_addresses = .*|$SAVED_WALLET_ADDRS|' $REMOTE_DIR/$CONFIG_FILE
RESTORE_WALLET_EOF
    fi
    # Restore treasury_addresses (fee distribution)
    if [ -n "$SAVED_TREASURY_ADDRS" ]; then
        ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" << RESTORE_TREASURY_EOF
if grep -q '^treasury_addresses' $REMOTE_DIR/$CONFIG_FILE; then
    sed -i 's|^treasury_addresses = .*|$SAVED_TREASURY_ADDRS|' $REMOTE_DIR/$CONFIG_FILE
else
    sed -i '/^\[fees\]/a $SAVED_TREASURY_ADDRS' $REMOTE_DIR/$CONFIG_FILE
fi
RESTORE_TREASURY_EOF
    fi
    # Restore signer_pubkeys (mint policy authorization)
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

scp -q $SSH_OPTS tools/simulator/simulator.testnet.toml "$VPS_USER@$VPS_IP:$REMOTE_DIR/tools/simulator/simulator.testnet.toml"
scp -q $SSH_OPTS tools/simulator/agents_testnet.toml "$VPS_USER@$VPS_IP:$REMOTE_DIR/tools/simulator/agents_testnet.toml"
# Prometheus alerting bundle: rules file + alertmanager config. The
# alertmanager.yml ships with placeholder webhook URLs; alerts go to a
# `null` receiver until the operator pastes real Better Uptime /
# PagerDuty / Slack URLs. See documentation/runbooks/alerting.md.
[ -f etc/prometheus/alerting_rules.yml ] && \
    scp -q $SSH_OPTS etc/prometheus/alerting_rules.yml "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/prometheus/alerting_rules.yml"
[ -f etc/alertmanager/alertmanager.yml ] && \
    scp -q $SSH_OPTS etc/alertmanager/alertmanager.yml "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/alertmanager/alertmanager.yml"

# Boot-resiliency: same invariants as upgrade-testnet.sh — `compose.yaml`
# symlink → testnet, legacy `docker-compose.yml` disabled. See
# CLAUDE.md "Containers fantômes non-testnet au reboot".
ssh -T -q $SSH_OPTS "$VPS_USER@$VPS_IP" "cd $REMOTE_DIR && \
    ln -sf docker-compose.testnet.yml compose.yaml && \
    if [ -f docker-compose.yml ] && [ ! -L docker-compose.yml ]; then \
        mv docker-compose.yml docker-compose.legacy-prod.yml.disabled; \
        echo '   Disabled legacy docker-compose.yml'; \
    fi"
echo -e "   ${GREEN}Config files uploaded.${NC}"

# Transfer Docker images (only if we built them)
if [ "$DO_BUILD" = "true" ]; then
    echo -e "   Uploading Docker images to VPS (this may take a few minutes)..."
    ssh -T $SSH_OPTS "$VPS_USER@$VPS_IP" "mkdir -p /tmp/pms-images"

    for img in pms-node pms-gateway pms-simulator; do
        SIZE=$(du -sh "$LOCAL_IMG_DIR/$img.tar.gz" | awk '{print $1}')
        echo -e "   Uploading $img ($SIZE)..."
        scp $SSH_OPTS "$LOCAL_IMG_DIR/$img.tar.gz" "$VPS_USER@$VPS_IP:/tmp/pms-images/"
    done

    echo -e "   ${GREEN}All images uploaded.${NC}"

    # Cleanup local tarballs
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
DO_BUILD="$DO_BUILD"
DO_CLEAN_RESET="$DO_CLEAN_RESET"
DO_INIT_COORD="$DO_INIT_COORD"

GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

cd $REMOTE_DIR

# --- Load Docker images ---
if [ "\$DO_BUILD" = "true" ]; then
    # Remove old image layers BEFORE loading new ones.
    # docker load replaces the tag but containerd keeps old snapshot layers,
    # causing /var/lib/containerd/io.containerd.snapshotter.v1.overlayfs to
    # grow unboundedly (213G+ observed in production).
    echo -e "\${YELLOW}   Removing old images before load (prevents containerd bloat)...\${NC}"
    for img_tag in pms-node:testnet pms-gateway:testnet pms-simulator:testnet; do
        docker rmi "\$img_tag" 2>/dev/null || true
    done
    docker image prune -f 2>/dev/null || true

    echo -e "\${YELLOW}   Loading Docker images...\${NC}"
    for img in /tmp/pms-images/*.tar.gz; do
        NAME=\$(basename "\$img" .tar.gz)
        echo -n "   Loading \$NAME... "
        gunzip -c "\$img" | docker load 2>&1 | tail -1
    done
    rm -rf /tmp/pms-images
    echo -e "\${GREEN}   All images loaded.\${NC}"

    # Final prune: remove any remaining dangling images/layers
    echo -e "\${YELLOW}   Pruning dangling images...\${NC}"
    docker image prune -f 2>/dev/null || true
    echo -e "\${GREEN}   Docker prune done.\${NC}"
fi

# --- Setup secrets (only if missing) ---
echo -e "\${YELLOW}   Checking secrets...\${NC}"

if [ ! -f etc/pms/node.key ]; then
    openssl rand -hex 32 > etc/pms/node.key
    chmod 600 etc/pms/node.key
    echo -e "   \${GREEN}Generated node.key\${NC}"
fi

if [ ! -f etc/pms/api-keys.json ]; then
    echo '{"keys":[]}' > etc/pms/api-keys.json
    chmod 600 etc/pms/api-keys.json
    echo -e "   \${GREEN}Created empty api-keys.json\${NC}"
fi

if [ ! -f secrets/tls/cert.pem ]; then
    echo -e "   \${YELLOW}Generating TLS certificates...\${NC}"
    openssl req -x509 -newkey rsa:4096 -keyout secrets/tls/key.pem \
        -out secrets/tls/cert.pem -days 365 -nodes \
        -subj "/CN=pms-testnet" \
        -addext "subjectAltName=IP:127.0.0.1,DNS:localhost,DNS:pms-engine,DNS:pms-gateway" \
        2>/dev/null
    chmod 644 secrets/tls/*.pem
    echo -e "   \${GREEN}TLS certificates generated\${NC}"
fi

if [ ! -f etc/prometheus/prometheus.yml ]; then
    cat > etc/prometheus/prometheus.yml << 'PROM_EOF'
global:
  scrape_interval: 15s
  evaluation_interval: 15s

scrape_configs:
  # PMS Engine — full registry. /metrics returns 3 dashboard counters
  # per ledger; /metrics/all is the actual `prometheus::gather()` output
  # with all the v0.7.4 sampler + v0.7.5 per-stage diagnostic counters.
  # Auth: behind require_local_or_admin → admin token required from a
  # non-loopback container.
  - job_name: 'pms-engine'
    scheme: https
    tls_config:
      insecure_skip_verify: true
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/admin_token
    static_configs:
      - targets: ['pms-engine:8080']
    metrics_path: /metrics/all

  - job_name: 'pms-gateway'
    scheme: https
    tls_config:
      insecure_skip_verify: true
    static_configs:
      - targets: ['pms-gateway:8443']
    metrics_path: /metrics
PROM_EOF
    echo -e "   \${GREEN}Prometheus config created\${NC}"
fi

# Mount the admin token as a one-line file so Prometheus can authenticate
# /metrics/all. The actual file is written further down once $ADMIN_TOKEN
# is known (after env / wallet bootstrap). docker-compose.testnet.yml
# mounts it at /etc/prometheus/admin_token (ro).
mkdir -p secrets

# --- Caddyfile ---
cat > Caddyfile.testnet << CADDY_EOF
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
echo -e "   \${GREEN}Caddyfile.testnet generated\${NC}"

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
check_file "etc/pms/node.key" "true"
check_file "etc/pms/api-keys.json" "true"
check_file "secrets/tls/cert.pem" "true"
check_file "Caddyfile.testnet" "true"
check_file "etc/prometheus/prometheus.yml" "true"
check_file "tools/simulator/simulator.testnet.toml" "true"
check_file "tools/simulator/agents_testnet.toml" "true"

# Treasury only critical if NOT initializing coordinator
if [ "\$DO_INIT_COORD" = "true" ]; then
    check_file "etc/pms/coordinator.json" "false"
    check_file "etc/pms/treasury-wallets.json" "false"
else
    check_file "etc/pms/coordinator.json" "true"
    check_file "etc/pms/treasury-wallets.json" "true"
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

    # Services already stopped in step 4 (before upload to free disk space).
    # Clean reset removes Docker VOLUMES (RocksDB data, Caddy certs, Prometheus).
    if [ "\$DO_CLEAN_RESET" = "true" ]; then
        echo -e "\${RED}   Cleaning ALL testnet data (volumes)...\${NC}"
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" docker compose -f \$COMPOSE_FILE down -v --remove-orphans 2>/dev/null || true
    fi

    # --- Coordinator Init ---
    if [ "\$DO_INIT_COORD" = "true" ]; then
        echo ""
        echo -e "\${YELLOW}   Initializing Coordinator...\${NC}"

        chmod 755 etc/pms
        chmod 755 etc/config

        # 1. Gen Coordinator
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" docker compose -f \$COMPOSE_FILE run --rm --entrypoint /bin/bash pms-engine -c \
            "/usr/local/bin/tools-cli gen-coordinator \
            /home/pms/config/pms/coordinator.key \
            /home/pms/config/pms/coordinator.json \
            /home/pms/config/config.testnet.toml --force"

        # 2. Gen Treasury
        echo -e "\${YELLOW}   Generating Treasury...\${NC}"
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" docker compose -f \$COMPOSE_FILE run --rm --entrypoint /bin/bash pms-engine -c \
            "/usr/local/bin/tools-cli treasury-generate 1 \
            /home/pms/config/pms/treasury-keys \
            /home/pms/config/pms/treasury-wallets.json"

        # 3. Sign Treasury
        PMS_ADMIN_TOKEN="\$ADMIN_TOKEN" docker compose -f \$COMPOSE_FILE run --rm --entrypoint /bin/bash pms-engine -c \
            "/usr/local/bin/tools-cli treasury-sign \
            /home/pms/config/pms/coordinator.key \
            /home/pms/config/pms/treasury-wallets.json"

        # 4. Copy coordinator.key as node.key
        echo -e "\${YELLOW}   Setting node identity = coordinator key...\${NC}"
        cp etc/pms/coordinator.key etc/pms/node.key
        chmod 600 etc/pms/node.key
        echo -e "\${GREEN}   node.key = coordinator.key\${NC}"

        # 5. Inject fee recipient addresses into config
        echo -e "\${YELLOW}   Injecting fee recipient addresses into config...\${NC}"
        COORD_ADDR=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['address'])" 2>/dev/null || echo "")
        TREASURY_ADDR=\$(python3 -c "import json; d=json.load(open('etc/pms/treasury-wallets.json')); print(d[0]['address'] if isinstance(d,list) and d else d.get('wallets',[])[0]['address'] if 'wallets' in d else '')" 2>/dev/null || echo "")

        COORD_PUBKEY=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['public_key'])" 2>/dev/null || echo "")

        if [ -n "\$COORD_ADDR" ]; then
            # Set admin wallet_addresses = [coordinator address]
            sed -i "s|^wallet_addresses = \\[\\]|wallet_addresses = [\"\$COORD_ADDR\"]|" \$CONFIG_FILE
            echo -e "   \${GREEN}admin.wallet_addresses = [\$COORD_ADDR]\${NC}"
        fi

        if [ -n "\$COORD_PUBKEY" ]; then
            # Set admin signer_pubkeys = [coordinator public key] (required for mint policy in testnet/mainnet)
            if grep -q '^signer_pubkeys' \$CONFIG_FILE; then
                sed -i "s|^signer_pubkeys = .*|signer_pubkeys = [\"\$COORD_PUBKEY\"]|" \$CONFIG_FILE
            else
                sed -i "/^\\[admin\\]/a signer_pubkeys = [\"\$COORD_PUBKEY\"]" \$CONFIG_FILE
            fi
            echo -e "   \${GREEN}admin.signer_pubkeys = [\${COORD_PUBKEY:0:20}...]\${NC}"
        fi

        if [ -n "\$TREASURY_ADDR" ]; then
            # Add treasury_addresses under [fees] section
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

    # Extract coordinator credentials for simulator
    echo -e "\${YELLOW}   Extracting coordinator credentials for simulator...\${NC}"
    COORD_PRIV_KEY=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['private_key'])" 2>/dev/null || echo "")
    if [ -z "\$COORD_ADDR" ]; then
        COORD_ADDR=\$(python3 -c "import json; print(json.load(open('etc/pms/coordinator.json'))['address'])" 2>/dev/null || echo "")
    fi
    if [ -n "\$COORD_PRIV_KEY" ] && [ -n "\$COORD_ADDR" ]; then
        echo -e "   \${GREEN}Coordinator: \${COORD_ADDR:0:12}...\${NC}"
    else
        echo -e "   \${YELLOW}WARNING: Could not extract coordinator credentials.\${NC}"
    fi

    # Start core services FIRST (without simulator).
    # The simulator requires PMS_API_KEY which doesn't exist yet —
    # it's created via the Engine API below. Starting the simulator now
    # would cause it to enter its retry/backoff loop unnecessarily.
    echo ""
    echo -e "\${YELLOW}   Starting core services (Engine, Gateway, Caddy, Prometheus)...\${NC}"
    export PMS_ADMIN_TOKEN="\$ADMIN_TOKEN"
    export PMS_COORDINATOR_KEY="\$COORD_PRIV_KEY"
    export PMS_COORDINATOR_ADDR="\$COORD_ADDR"

    # Write the admin token where Prometheus can read it. The container
    # mounts secrets/prometheus_admin_token:/etc/prometheus/admin_token:ro
    # and the scrape config (etc/prometheus/prometheus.yml) references
    # the file via \`credentials_file\`. Without this Prometheus would
    # 401 against /metrics/all (require_local_or_admin denies non-
    # loopback callers without a token).
    mkdir -p secrets
    printf '%s' "\$ADMIN_TOKEN" > secrets/prometheus_admin_token
    # 644 (not 600): the prometheus container runs as `nobody` (uid
    # 65534) but the file is owned by `pms` (uid 1000). With 600 only
    # the owner can read, so prometheus's bearer-token credentials_file
    # lookup fails with "unable to read authorization credentials file"
    # and every /metrics/all scrape errors out. The token sits inside
    # /opt/pms/secrets which is itself 0750 owned by pms, so widening
    # to 644 only opens the file to other readers on the host that
    # already had directory access.
    chmod 644 secrets/prometheus_admin_token
    echo -e "   \${GREEN}Prometheus admin token written to secrets/prometheus_admin_token\${NC}"

    # Telegram bot token for Alertmanager. We write a placeholder if
    # the operator hasn't already provided a real token — the
    # alertmanager container's bind-mount needs the file to exist or
    # docker won't start the service. Until the placeholder is
    # replaced with a token from @BotFather and chat_id is set in
    # alertmanager.yml, alerts route to the null receiver. See
    # documentation/runbooks/alerting.md.
    if [ ! -s secrets/telegram_bot_token ]; then
        printf '%s' 'PLACEHOLDER_PASTE_BOT_TOKEN_FROM_BOTFATHER_HERE' > secrets/telegram_bot_token
        echo -e "   \${YELLOW}Telegram bot token placeholder created at secrets/telegram_bot_token (paging is OFF until you replace it).\${NC}"
    fi
    chmod 644 secrets/telegram_bot_token
    # Clean stale Docker Compose state (ghost container fix).
    # Docker Compose v2 can desync with containerd, leaving phantom container
    # references that cause "No such container" errors on recreate.
    docker compose -f \$COMPOSE_FILE rm -f -s 2>/dev/null || true
    docker ps -a --filter "label=com.docker.compose.project=pms" -q | xargs docker rm -f 2>/dev/null || true

    # Start services. Use || true because ghost containers may cause a non-zero
    # exit even though the real services are created successfully.
    docker compose -f \$COMPOSE_FILE up -d --force-recreate --remove-orphans pms-engine pms-gateway caddy prometheus 2>&1 || true

    # Verify each core service is running (retry individually if ghost blocked it)
    for _svc in pms-engine:pms-engine-testnet pms-gateway:pms-gateway-testnet caddy:pms-caddy-testnet prometheus:pms-prometheus-testnet; do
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
        if docker exec pms-engine-testnet bash -c 'timeout 2 bash -c "</dev/tcp/127.0.0.1/8080"' 2>/dev/null; then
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
        if docker exec pms-gateway-testnet bash -c 'timeout 2 bash -c "</dev/tcp/127.0.0.1/8443"' 2>/dev/null; then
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

    # --- SDK API Key (before simulator can work) ---
    # Engine port 8080 is internal-only (Docker expose, not ports).
    # Use docker exec in the gateway container (has curl + is on internal network).
    echo ""

    # Reuse existing API key if available (survives across redeploys).
    # Both sdk-api-key.json (plaintext) and api-keys.json (hashes) are on the
    # host filesystem — they survive docker compose down -v (only volumes are wiped).
    SDK_API_KEY=""
    if [ -f etc/pms/sdk-api-key.json ]; then
        SDK_API_KEY=\$(python3 -c "import json; print(json.load(open('etc/pms/sdk-api-key.json')).get('key',''))" 2>/dev/null || echo "")
        if [ -n "\$SDK_API_KEY" ]; then
            echo -e "   \${GREEN}Reusing existing SDK API Key: \${SDK_API_KEY:0:20}...\${NC}"
        fi
    fi

    if [ -z "\$SDK_API_KEY" ]; then
        echo -e "\${YELLOW}   Creating SDK API Key...\${NC}"

        # Engine serves HTTPS with self-signed cert (testnet simulates prod config)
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
            echo -e "   \${YELLOW}Simulator will not work without an API key.\${NC}"
        fi
    fi

    # Start simulator ONLY if all required credentials are available
    if [ -n "\$SDK_API_KEY" ] && [ -n "\$COORD_PRIV_KEY" ] && [ -n "\$COORD_ADDR" ]; then
        echo -e "   \${YELLOW}Starting simulator with credentials...\${NC}"
        export PMS_API_KEY="\$SDK_API_KEY"
        export PMS_COORDINATOR_KEY="\$COORD_PRIV_KEY"
        export PMS_COORDINATOR_ADDR="\$COORD_ADDR"
        docker compose -f \$COMPOSE_FILE up -d --force-recreate --remove-orphans pms-simulator 2>&1 || true
        if ! docker ps --filter "name=pms-simulator-testnet" --filter "status=running" -q 2>/dev/null | grep -q .; then
            echo -e "\${YELLOW}   Simulator not running — retrying...\${NC}"
            docker compose -f \$COMPOSE_FILE up -d pms-simulator 2>/dev/null || true
            sleep 2
        fi

        # Wait for Simulator
        echo "   Waiting for Simulator..."
        for i in \$(seq 1 30); do
            if curl -sf http://127.0.0.1:9090/ > /dev/null 2>&1; then
                echo -e "   \${GREEN}Simulator is UP\${NC}"
                break
            fi
            if [ \$i -eq 30 ]; then
                echo -e "   \${YELLOW}Simulator not responding yet.\${NC}"
                echo "   Check logs: docker logs -f pms-simulator-testnet"
            fi
            echo -n "."
            sleep 1
        done
    else
        echo -e "   \${RED}Simulator NOT started — missing required credentials:\${NC}"
        [ -z "\$SDK_API_KEY" ] && echo -e "   \${RED}  - PMS_API_KEY (SDK API key creation failed)\${NC}"
        [ -z "\$COORD_PRIV_KEY" ] && echo -e "   \${RED}  - PMS_COORDINATOR_KEY (coordinator.json missing/invalid)\${NC}"
        [ -z "\$COORD_ADDR" ] && echo -e "   \${RED}  - PMS_COORDINATOR_ADDR (coordinator.json missing/invalid)\${NC}"
        echo -e "   \${YELLOW}Fix the issue then start manually:\${NC}"
        echo "   PMS_ADMIN_TOKEN=xxx PMS_API_KEY=xxx PMS_COORDINATOR_KEY=xxx PMS_COORDINATOR_ADDR=xxx docker compose -f \$COMPOSE_FILE up -d pms-simulator"
    fi
    echo ""

    # --- Containerd snapshot cleanup ---
    # docker rmi before docker load (done above) handles most bloat.
    # For leaked orphan snapshots, a root cron is needed (ctr requires root).
    # Install once manually as root on the VPS:
    #   (crontab -l 2>/dev/null; echo '# PMS: containerd snapshot cleanup (prevents overlayfs bloat)'; echo '0 4 * * * /usr/bin/docker image prune -f && /usr/bin/ctr -n moby snapshots ls -q 2>/dev/null | while read s; do /usr/bin/ctr -n moby snapshots rm "$s" 2>/dev/null; done') | crontab -
    docker image prune -f 2>/dev/null || true

    # Final status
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

    DEFAULT_FILENAME="pms-testnet-$(date +%Y%m%d-%H%M%S).json"
    BACKUP_FILE=""

    if [ "$AUTO_YES" = "true" ]; then
        # Non-interactive: save to the operator backup folder (PMS_KEY_BACKUP_DIR,
        # see scripts/lib/operator-env.sh); when unset, fall back to backups/ below.
        if [ -n "${PMS_KEY_BACKUP_DIR:-}" ]; then
            mkdir -p "$PMS_KEY_BACKUP_DIR"
            BACKUP_FILE="$PMS_KEY_BACKUP_DIR/$DEFAULT_FILENAME"
        fi
    elif command -v osascript &>/dev/null; then
        BACKUP_FILE=$(osascript -e "set fileName to choose file name with prompt \"Save PMS Testnet Backup:\" default name \"$DEFAULT_FILENAME\" default location (path to desktop folder)" -e "POSIX path of fileName" 2>/dev/null)
    fi

    if [ -z "$BACKUP_FILE" ]; then
        BACKUP_DIR="backups"
        mkdir -p "$BACKUP_DIR"
        BACKUP_FILE="$BACKUP_DIR/$DEFAULT_FILENAME"
    fi

    TMP_DIR=$(mktemp -d)

    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/coordinator.json" "$TMP_DIR/coordinator.json" 2>/dev/null || echo "{}" > "$TMP_DIR/coordinator.json"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/coordinator.key" "$TMP_DIR/coordinator.key" 2>/dev/null || touch "$TMP_DIR/coordinator.key"
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/treasury-wallets.json" "$TMP_DIR/treasury-wallets.json" 2>/dev/null || echo "[]" > "$TMP_DIR/treasury-wallets.json"

    mkdir -p "$TMP_DIR/treasury-keys"
    scp -q $SSH_OPTS -r "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/treasury-keys/*" "$TMP_DIR/treasury-keys/" 2>/dev/null || true
    scp -q $SSH_OPTS "$VPS_USER@$VPS_IP:$REMOTE_DIR/etc/pms/sdk-api-key.json" "$TMP_DIR/sdk-api-key.json" 2>/dev/null || echo "{}" > "$TMP_DIR/sdk-api-key.json"

    # sdk-api-key.json is kept on the VPS for reuse across redeploys.
    # It is protected by chmod 600 and only accessible by the pms user.

    python3 -c "
import json, os, glob

def read_file(path, default):
    if not os.path.exists(path): return default
    with open(path, 'r') as f:
        content = f.read().strip()
        return content if content else default

coord_json = json.loads(read_file('$TMP_DIR/coordinator.json', '{}'))
coord_key = read_file('$TMP_DIR/coordinator.key', '')
treasury = json.loads(read_file('$TMP_DIR/treasury-wallets.json', '[]'))

treasury_keys = []
for kf in glob.glob('$TMP_DIR/treasury-keys/*.json'):
    try:
        with open(kf, 'r') as f:
            treasury_keys.append(json.load(f))
    except: pass

sdk_api_key = json.loads(read_file('$TMP_DIR/sdk-api-key.json', '{}'))

data = {
    'deployment': {
        'type': 'testnet',
        'domain': '$DOMAIN_NAME',
        'admin_token': '$ADMIN_TOKEN',
        'vps_ip': '$VPS_IP',
        'user': '$VPS_USER'
    },
    'coordinator': {
        'wallet': coord_json,
        'private_key_hex': coord_key
    },
    'treasury_public': treasury,
    'treasury_keys': treasury_keys,
    'sdk_api_key': sdk_api_key
}
print(json.dumps(data, indent=2))
" > "$BACKUP_FILE"

    rm -rf "$TMP_DIR"

    echo -e "   ${GREEN}Backup saved: $BACKUP_FILE${NC}"
    echo -e "   ${RED}KEEP THIS FILE SECRET — contains private keys!${NC}"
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
        echo -e "   ${GREEN}$HTTP_STATUS OK — Testnet is live!${NC}"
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
# Final Recap: fetch coordinator wallet info from VPS
# -----------------------------------------------------------------------------
COORD_JSON=$(ssh -q $SSH_OPTS "$VPS_USER@$VPS_IP" "cat $REMOTE_DIR/etc/pms/coordinator.json 2>/dev/null" || echo "{}")

COORD_ADDRESS=""
COORD_PRIVKEY=""
COORD_PUBKEY=""
COORD_MNEMONIC=""

if [ -n "$COORD_JSON" ] && [ "$COORD_JSON" != "{}" ]; then
    COORD_ADDRESS=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('address',''))" 2>/dev/null || echo "")
    COORD_PRIVKEY=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('private_key',''))" 2>/dev/null || echo "")
    COORD_PUBKEY=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('public_key',''))" 2>/dev/null || echo "")
    COORD_MNEMONIC=$(echo "$COORD_JSON" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('mnemonic','') or '')" 2>/dev/null || echo "")
fi

echo ""
echo -e "${CYAN}===============================================${NC}"
echo -e "${CYAN}   PMS Testnet Deployment Complete${NC}"
echo -e "${CYAN}===============================================${NC}"
echo ""
echo "   Services:"
echo "   - Testnet API:     https://$DOMAIN_NAME"
echo "   - Dashboard:       https://$DOMAIN_NAME/dashboard/"
echo "   - Simulator:       http://$VPS_IP:9090"
echo "   - Prometheus:      http://localhost:9091 (VPS only)"
echo ""
echo -e "   ${BOLD}Admin Token:${NC}"
echo -e "   - Token:       ${RED}$ADMIN_TOKEN${NC}"
echo ""
if [ -n "$COORD_ADDRESS" ]; then
    echo -e "   ${BOLD}Coordinator Wallet:${NC}"
    echo -e "   - Address:     ${GREEN}$COORD_ADDRESS${NC}"
    echo -e "   - Private Key: ${RED}$COORD_PRIVKEY${NC}"
    echo -e "   - Public Key:  $COORD_PUBKEY"
    if [ -n "$COORD_MNEMONIC" ]; then
        echo -e "   - Mnemonic:    ${RED}$COORD_MNEMONIC${NC}"
    else
        echo -e "   - Mnemonic:    ${YELLOW}(not available — generated from raw key)${NC}"
    fi
    echo ""
    echo -e "   ${RED}KEEP PRIVATE KEY & MNEMONIC SECRET!${NC}"
    echo ""
fi
echo "   Useful commands (on VPS):"
echo "   - Logs engine:     docker logs -f pms-engine-testnet"
echo "   - Logs simulator:  docker logs -f pms-simulator-testnet"
echo "   - Status:          docker compose -f $COMPOSE_FILE ps"
echo "   - Stop:            PMS_ADMIN_TOKEN=$ADMIN_TOKEN docker compose -f $COMPOSE_FILE down"
echo ""
