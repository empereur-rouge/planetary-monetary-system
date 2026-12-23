#!/usr/bin/env bash
# Applique la config de monitoring d'une stack déployée. Tourne SUR LE VPS,
# depuis le dossier de la stack (/opt/pms), avec l'env du compose déjà
# exportée (PMS_ADMIN_TOKEN, IMAGE_VERSION…). Envoyé et lancé par
# scripts/upgrade-{testnet,mainnet}.sh quand la config est mise à jour.
#
#   1. `docker compose up -d prometheus alertmanager cadvisor` : sans
#      --force-recreate, ne recrée un service que si sa définition compose a
#      changé (ex. un montage), et crée ceux qui manquent. Ils restent hors des
#      services forcés à se recréer : recréer Prometheus coupe sa collecte.
#   2. Pour Prometheus puis l'alertmanager : attente bornée de /-/ready, puis
#      POST /-/reload, qui fait relire les fichiers que l'upload vient
#      d'écraser (un bind-mount écrasé n'est pas relu tout seul).
#   3. État de chaque cible Prometheus, après découverte des cibles et premier
#      scrape de chacune (juste après un recreate, Prometheus est ready avec
#      `activeTargets: []`). Avertissement si une cible n'est pas up (401 =
#      token admin absent) ou si aucune n'est découverte.
#
# Usage : bash scripts/apply-monitoring.sh <testnet|mainnet>
# Code de sortie : 0 si toutes les cibles sont up, 1 sinon (l'appelant
# continue : le moteur est déjà en place). Testé par
# scripts/test-apply-monitoring.sh.
set -u

ENV="${1:-}"
case "$ENV" in
    testnet|mainnet) ;;
    *) echo "usage: apply-monitoring.sh <testnet|mainnet>" >&2; exit 2 ;;
esac

COMPOSE_FILE="docker-compose.$ENV.yml"
PROM_URL="${PROM_URL:-http://127.0.0.1:9091}"
WAIT_S="${MONITORING_WAIT_S:-45}"

GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

echo -e "${YELLOW}   Applying monitoring config ($ENV)...${NC}"
docker compose -f "$COMPOSE_FILE" up -d prometheus alertmanager cadvisor 2>&1 || true

for svc in prometheus:9090 alertmanager:9093; do
    container="pms-${svc%%:*}-$ENV"
    port="${svc#*:}"
    for _ in $(seq 1 30); do
        docker exec "$container" wget -qO- "http://127.0.0.1:$port/-/ready" >/dev/null 2>&1 && break
        sleep 1
    done
    if docker exec "$container" wget -qO- --post-data='' "http://127.0.0.1:$port/-/reload" >/dev/null 2>&1; then
        echo -e "   ${GREEN}$container config reloaded${NC}"
    else
        echo -e "   ${RED}$container reload failed (check: docker logs $container)${NC}"
    fi
done

echo -e "${YELLOW}   Prometheus targets (waiting for a first scrape of each):${NC}"
targets='{}'
for _ in $(seq 1 "$WAIT_S"); do
    targets=$(curl -s "$PROM_URL/api/v1/targets" 2>/dev/null || echo '{}')
    if grep -q '"activeTargets":\[{' <<<"$targets" && ! grep -q '"health":"unknown"' <<<"$targets"; then
        break
    fi
    sleep 1
done

if python3 -c '
import json, sys
try:
    targets = json.load(sys.stdin)["data"]["activeTargets"]
except Exception as e:
    print("   cannot read targets:", e); sys.exit(1)
for t in targets:
    print("   %-14s %-7s %s" % (t["labels"].get("job", "?"), t["health"], t.get("lastError") or ""))
if not targets:
    print("   no active target yet"); sys.exit(1)
sys.exit(0 if all(t["health"] == "up" for t in targets) else 1)
' <<<"$targets"; then
    exit 0
fi
echo -e "   ${RED}WARNING: some Prometheus targets are not up — monitoring is blind on them.${NC}"
exit 1
