#!/bin/bash
. "$(dirname "$0")/lib/operator-env.sh"
VPS_IP="$1"
VPS_USER="${2:-${PMS_VPS_USER:-}}"
require_vps_user "$VPS_USER"

if [ -z "$VPS_IP" ]; then
    echo "Usage: ./check_caddy_logs.sh <VPS_IP> [USER]"
    echo "Example: ./check_caddy_logs.sh <VPS_IP> <USER>"
    exit 1
fi

echo "🔍 Fetching Caddy logs from $VPS_USER@$VPS_IP..."
ssh -t $VPS_USER@$VPS_IP "cd /opt/pms && docker compose logs --tail 100 caddy"
