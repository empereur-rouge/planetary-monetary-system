#!/bin/bash
# =============================================================================
# E2E — profil de lancement `closed_loop` sur le VRAI binaire (0.35.0 A2).
# =============================================================================
# Démarre le moteur réel (`bin`) sur une base RocksDB jetable et des ports
# dédiés, puis vérifie, par HTTP et par le code de sortie du processus :
#
#   1. TOML `closed_loop` sur un DAG neuf  → le moteur démarre, a écrit
#      l'entrée en boucle fermée au DAG (visible dans /v1/config et
#      /v1/governance/history), refuse SetFeature(interdit) en 403/3073,
#      garde les lectures (A5 : anonyme 1001, registre brut 1040, adresse 1060),
#      l'on-ramp en 3073 et le faucet en 3075, sans créer de supply (A3).
#   2. Redémarrage, même TOML              → démarre, rien de réécrit.
#   3. TOML `open` contre ce DAG           → REFUSE de démarrer (exit ≠ 0).
#   4. TOML `closed_loop` + [features]
#      fiat_onramp = true                  → REFUSE de démarrer, nomme l'interrupteur.
#   5. [launch.limits] plus lâche que le DAG → REFUSE de démarrer (A6).
#   Les refus (3, 4, 5) doivent tomber avant tout réseau : aucune trace de l'API
#   ni du P2P dans le journal.
#   En 1 et 2 : les limites de [launch.limits] sont écrites au DAG une fois, avec
#   les adresses du Coordinator en exemption, et le jour du DAG (ChainDay) est
#   écrit au démarrage (A6).
#
# Usage : bash scripts/e2e-launch-profile.sh [--no-build]
# Rien n'est touché hors d'un dossier temporaire ; aucun serveur distant.
# =============================================================================
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/dag-pms-target}"
BIN="$CARGO_TARGET_DIR/release/bin"
API_PORT="${E2E_API_PORT:-18480}"
P2P_CLIENT_PORT="${E2E_CLIENT_PORT:-17481}"
P2P_PORT="${E2E_P2P_PORT:-17482}"
ADMIN_TOKEN="e2e-launch-profile-admin"
API="http://127.0.0.1:$API_PORT"

if [ "${1:-}" != "--no-build" ]; then
    echo "── build release bin"
    cargo build --release --bin bin >/dev/null
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/pms-e2e-launch.XXXXXX")"
ENGINE_PID=""
cleanup() {
    if [ -n "$ENGINE_PID" ] && kill -0 "$ENGINE_PID" 2>/dev/null; then
        kill "$ENGINE_PID" 2>/dev/null || true
        wait "$ENGINE_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

PASS=0
FAIL=0
ok()   { echo "   ✅ $1"; PASS=$((PASS + 1)); }
fail() { echo "   ❌ $1"; FAIL=$((FAIL + 1)); }

# Config dérivée de config.dev.toml : base jetable, ports dédiés, pas de TLS,
# et la section [launch] / [features] voulue (arguments : profil, features TOML).
write_config() {
    python3 -I - "$ROOT/etc/config/config.dev.toml" "$WORK/config.toml" "$WORK/rocks" \
        "$API_PORT" "$P2P_CLIENT_PORT" "$P2P_PORT" "$1" "${2:-}" "${GENESIS_SUPPLY:-}" "${LIMITS:-}" <<'PY'
import re, sys
src, dst, rocks, api, client, p2p, profile, features, genesis, limits = sys.argv[1:11]
text = open(src, encoding="utf-8").read()
# Retire les tables [tls] (dev l'autorise) et toute [launch]/[features] existante.
def drop_table(t, name):
    return re.sub(r"(?ms)^\[" + re.escape(name) + r"\]\n.*?(?=^\[|\Z)", "", t)
for name in ("tls", "launch", "features"):
    text = drop_table(text, name)
text = re.sub(r'(?m)^path = "data/pms-rocks"', f'path = "{rocks}"', text)
# Le nœud de dev n'est pas dans admin.signer_pubkeys : en mode dev, une liste
# vide laisse le Coordinator minter (genèse, émission de base). En production,
# la clé Coordinator DOIT y figurer.
text = re.sub(r'(?ms)^signer_pubkeys = \[.*?\]', 'signer_pubkeys = []', text, count=1)
text = re.sub(r'(?m)^api_addr\s*=.*$', f'api_addr  = "127.0.0.1:{api}"', text)
text = re.sub(r'(?m)^bind_addr = "127\.0\.0\.1:7001"', f'bind_addr = "127.0.0.1:{client}"', text)
text = re.sub(r'(?m)^bind_addr = "127\.0\.0\.1:7002"', f'bind_addr = "127.0.0.1:{p2p}"', text)
text += f'\n[launch]\nprofile = "{profile}"\n'
if genesis:
    text += f'genesis_supply = "{genesis}"\n'
if limits:
    text += "\n[launch.limits]\n" + limits.replace(";", "\n") + "\n"
if features:
    text += "\n[features]\n" + features.replace(";", "\n") + "\n"
open(dst, "w", encoding="utf-8").write(text)
PY
}

start_engine() {
    PMS_CONFIG="$WORK/config.toml" PMS_ADMIN_TOKEN_DEV="$ADMIN_TOKEN" PMS_NO_BROWSER=1 \
        "$BIN" >"$WORK/engine.log" 2>&1 &
    ENGINE_PID=$!
}

# Attend /livez (démarrage réussi) ou la fin du processus. Renvoie 0 si vivant.
wait_ready_or_exit() {
    for _ in $(seq 1 120); do
        if ! kill -0 "$ENGINE_PID" 2>/dev/null; then
            return 1
        fi
        if curl -fsS "$API/livez" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.5
    done
    echo "   (timeout: engine neither ready nor exited)"
    return 2
}

stop_engine() {
    kill "$ENGINE_PID" 2>/dev/null || true
    wait "$ENGINE_PID" 2>/dev/null || true
    ENGINE_PID=""
}

expect_refusal() {
    local label="$1" needle="$2"
    start_engine
    if wait_ready_or_exit; then
        fail "$label: engine STARTED (it must refuse)"
        stop_engine
        return
    fi
    local code=0
    wait "$ENGINE_PID" 2>/dev/null || code=$?
    ENGINE_PID=""
    local line
    line="$(grep -m1 'refusing to start' "$WORK/engine.log" || true)"
    echo "   exit=$code log: ${line:-<none>}"
    if [ "$code" -ne 0 ] && grep -qF "$needle" "$WORK/engine.log"; then
        ok "$label: refused to start (exit $code) — \"$needle\""
        # Le refus doit tomber AVANT tout réseau (bin/main.rs, étape 4b).
        if grep -qE 'serve_api starting|Launching connector|P2P listening' "$WORK/engine.log"; then
            fail "$label: the engine got as far as networking before refusing"
        else
            ok "$label: refused before any API / P2P was started"
        fi
    else
        fail "$label: expected non-zero exit and \"$needle\" in the log"
        tail -20 "$WORK/engine.log"
    fi
}

# Nombre d'entrées SetLaunchProfile dans GET /v1/governance/history ({"history": [...]}).
count_launch_proposals() {
    python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(sum(1 for p in d["history"] if "SetLaunchProfile" in json.dumps(p.get("update"))))'
}

# Nombre d'entrées SetTransferLimits dans l'historique de gouvernance.
count_limit_proposals() {
    python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(sum(1 for p in d["history"] if "SetTransferLimits" in json.dumps(p.get("update"))))'
}

json_get() { python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(eval(sys.argv[1], {"d": d}))' "$1"; }

echo "── 1. first boot, [launch] profile = closed_loop + genesis_supply, fresh DAG"
export GENESIS_SUPPLY="2500000"
export LIMITS='max_native_per_transfer = "10000";max_transfers_per_day = 100;new_address_cooldown_days = 1'
write_config closed_loop
start_engine
if wait_ready_or_exit; then
    cfg="$(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/config")"
    profile="$(echo "$cfg" | json_get 'd["launch_profile"]')"
    onramp="$(echo "$cfg" | json_get 'd["features"]["fiat_onramp"]')"
    fungible="$(echo "$cfg" | json_get 'd["features"]["fungible_market"]')"
    echo "   GET /v1/config → launch_profile=$profile fiat_onramp=$onramp fungible_market=$fungible"
    [ "$profile" = "closed_loop" ] && [ "$onramp" = "False" ] && [ "$fungible" = "False" ] \
        && ok "DAG adopted closed_loop, forbidden switches off" \
        || fail "DAG state after first boot"
    hist="$(curl -fsS "$API/v1/governance/history")"
    n="$(echo "$hist" | count_launch_proposals)"
    echo "   GET /v1/governance/history → SetLaunchProfile proposals: $n"
    [ "$n" = "1" ] && ok "adoption is a public governance record" || fail "governance history"
    # 0.35.0 A6 — [launch.limits] écrites au DAG, Coordinator exempté, jour du DAG écrit.
    limits="$(echo "$cfg" | json_get 'd.get("transfer_limits")')"
    echo "   GET /v1/config → transfer_limits=$limits"
    echo "$cfg" | python3 -I -c 'import json,sys; t=json.load(sys.stdin)["transfer_limits"]; sys.exit(0 if t["max_transfers_per_day"]==100 and t["max_native_per_transfer"]=="10000" and t["new_address_cooldown_days"]==1 and len(t.get("exempt",[]))>0 else 1)' \
        && ok "[launch.limits] written to the DAG, coordinator addresses exempted" || fail "transfer limits after first boot"
    n="$(echo "$hist" | count_limit_proposals)"
    echo "   SetTransferLimits proposals: $n"
    [ "$n" = "1" ] && ok "limits adoption is a public governance record" || fail "limits governance history"
    # /v1/blocks/range ne renvoie que les ids : on lit chaque bloc (opérateur).
    chain_day=""
    for _ in $(seq 1 20); do
        for id in $(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/blocks/range?limit=200" \
            | python3 -I -c 'import json,sys; print(" ".join(b["id"] for b in json.load(sys.stdin)["blocks"]))'); do
            day="$(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/blocks/$id" \
                | python3 -I -c 'import json,re,sys; m=re.search(r"ChainDay[^0-9]*day[^0-9]*([0-9]+)", json.dumps(json.load(sys.stdin))); print(m.group(1) if m else "")')"
            [ -n "$day" ] && chain_day="$day" && break
        done
        [ -n "$chain_day" ] && break
        sleep 0.5
    done
    today="$(python3 -I -c 'import time; print(int(time.time()*1000)//86400000)')"
    echo "   ChainDay block in the DAG → day=${chain_day:-<none>} (UTC day $today)"
    if [ "$chain_day" = "$today" ]; then
        ok "the coordinator wrote today's chain day at boot"
    else
        fail "no ChainDay for today"
        grep -iE 'chain day|pms_limits' "$WORK/engine.log" | tail -5 || true
    fi
    resp="$(curl -sS -X POST "$API/admin/config" -H "Authorization: Bearer $ADMIN_TOKEN" \
        -H 'content-type: application/json' \
        -d '{"SetFeature":{"feature":"market_pools","enabled":true}}' -w ' HTTP=%{http_code}')"
    echo "   POST /admin/config SetFeature(market_pools=true) → $resp"
    echo "$resp" | grep -q '"code":3073' && echo "$resp" | grep -q 'HTTP=403' \
        && ok "forbidden switch refused 403/3073" || fail "forbidden switch not refused"
    # 0.35.0 A3 — sous closed_loop : on-ramp 3073, faucet 3075, supply inchangée.
    supply_before="$(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/supply" | json_get 'd["circulating_supply"]')"
    echo "   native supply after first boot = $supply_before (genesis_supply = $GENESIS_SUPPLY)"
    python3 -I -c 'import sys; from decimal import Decimal as D; sys.exit(0 if D(sys.argv[1]) == D(sys.argv[2]) else 1)' "$supply_before" "$GENESIS_SUPPLY" \
        && ok "genesis allocation minted exactly once at first boot" || fail "genesis allocation"
    resp="$(curl -sS -X POST "$API/admin/onramp" -H "Authorization: Bearer $ADMIN_TOKEN" \
        -H 'content-type: application/json' \
        -d '{"to":"8e1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq","amount":"5","payment_ref":"stripe:ch_x"}' -w ' HTTP=%{http_code}')"
    echo "   POST /admin/onramp → $resp"
    echo "$resp" | grep -q '"code":3073' && ok "on-ramp refused 403/3073" || fail "on-ramp not refused"
    resp="$(curl -sS -X POST "$API/admin/faucet" -H "Authorization: Bearer $ADMIN_TOKEN" \
        -H 'content-type: application/json' \
        -d '{"to":"8e1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq","amount":"5"}' -w ' HTTP=%{http_code}')"
    echo "   POST /admin/faucet → $resp"
    echo "$resp" | grep -q '"code":3075' && ok "faucet refused 403/3075" || fail "faucet not refused"
    supply_after="$(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/supply" | json_get 'd["circulating_supply"]')"
    echo "   native supply before=$supply_before after=$supply_after"
    [ "$supply_before" = "$supply_after" ] && ok "no refused path created supply" || fail "supply changed"
    # 0.35.0 A5 — lectures sous closed_loop.
    resp="$(curl -sS "$API/v1/supply" -w ' HTTP=%{http_code}')"
    echo "   GET /v1/supply (anonymous) → $resp"
    echo "$resp" | grep -q '"code":1001' && echo "$resp" | grep -q 'HTTP=401' \
        && ok "anonymous read refused 401/1001" || fail "anonymous read not refused"
    code="$(curl -sS -o /dev/null -w '%{http_code}' "$API/v1/governance/pending")"
    echo "   GET /v1/governance/pending (anonymous) → HTTP=$code"
    [ "$code" = "200" ] && ok "governance announcements stay public" || fail "governance pending not public"
    key="$(curl -fsS -X POST "$API/admin/api-keys" -H "Authorization: Bearer $ADMIN_TOKEN" \
        -H 'content-type: application/json' -d '{"label":"e2e-app"}' | json_get 'd["key"]')"
    resp="$(curl -sS "$API/v1/blocks/range?limit=1" -H "X-API-Key: $key" -w ' HTTP=%{http_code}')"
    echo "   GET /v1/blocks/range (default '*' key) → ${resp:0:160}"
    echo "$resp" | grep -q '"code":1040' && ok "raw blocks need the ledger_read scope (403/1040)" || fail "raw blocks readable with a '*' key"
    code="$(curl -sS -o /dev/null -w '%{http_code}' "$API/v1/blocks/range?limit=1" -H "Authorization: Bearer $ADMIN_TOKEN")"
    echo "   GET /v1/blocks/range (admin token) → HTTP=$code"
    [ "$code" = "200" ] && ok "the operator reads raw blocks" || fail "operator cannot read raw blocks"
    resp="$(curl -sS "$API/v1/wallet/8e1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/utxos" -H "X-API-Key: $key" -w ' HTTP=%{http_code}')"
    echo "   GET /v1/wallet/{addr}/utxos (key, no owner proof) → $resp"
    echo "$resp" | grep -q '"code":1060' && ok "per-address read needs the owner's proof (401/1060)" || fail "per-address read without proof"
    stop_engine
else
    fail "engine did not start"; tail -30 "$WORK/engine.log"
fi

echo "── 2. restart, same TOML"
start_engine
if wait_ready_or_exit; then
    hist="$(curl -fsS "$API/v1/governance/history")"
    n="$(echo "$hist" | count_launch_proposals)"
    echo "   SetLaunchProfile proposals after restart: $n"
    [ "$n" = "1" ] && ok "restart is conforming, nothing rewritten" || fail "restart rewrote governance"
    n="$(echo "$hist" | count_limit_proposals)"
    [ "$n" = "1" ] && ok "restart rewrote no transfer limits" || fail "restart rewrote transfer limits ($n)"
    supply_restart="$(curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" "$API/v1/supply" | json_get 'd["circulating_supply"]')"
    echo "   native supply after restart = $supply_restart"
    python3 -I -c 'import sys; from decimal import Decimal as D; sys.exit(0 if D(sys.argv[1]) == D(sys.argv[2]) else 1)' "$supply_restart" "$GENESIS_SUPPLY" \
        && ok "no second genesis on restart" || fail "supply changed on restart"
    stop_engine
else
    fail "engine did not restart"; tail -30 "$WORK/engine.log"
fi

echo "── 3. TOML says open, DAG is closed_loop"
write_config open
expect_refusal "toml open vs dag closed_loop" "leaving it requires a Constitution governance proposal"

echo "── 4. TOML closed_loop + [features] fiat_onramp = true"
write_config closed_loop "fiat_onramp = true"
expect_refusal "feature mismatch" "[features] fiat_onramp = true but the DAG has false"

echo "── 5. [launch.limits] looser than the DAG (200/day vs 100/day)"
export LIMITS='max_native_per_transfer = "10000";max_transfers_per_day = 200;new_address_cooldown_days = 1'
write_config closed_loop
expect_refusal "looser transfer limits" "would loosen the transfer limits recorded in the DAG"

echo ""
echo "RESULT: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
