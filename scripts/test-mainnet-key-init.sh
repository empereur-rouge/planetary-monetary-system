#!/usr/bin/env bash
# =============================================================================
# test-mainnet-key-init.sh — vrai chemin de la garde de clé mainnet (0.37.0 B4b)
#
# 1. Rejoue scripts/lib/mainnet-key-init.sh (le script que deploy-mainnet.sh
#    lance sur le VPS) avec le vrai `tools-cli`, dans une copie de
#    l'arborescence /opt/pms : config.mainnet.toml livré, trésorerie générée
#    « côté opérateur », copies claires héritées à nettoyer.
# 2. Démarre le VRAI moteur (`bin`) en mode mainnet sur le résultat et vérifie
#    qu'il charge l'enveloppe, se reconnaît Coordinator et valide la signature
#    de la trésorerie.
# 3. Vérifie les refus : copie claire à côté de l'enveloppe, passphrase en
#    variable d'environnement, réinitialisation qui écraserait la clé.
#
# Usage : bash scripts/test-mainnet-key-init.sh
#   PMS_TARGET_DIR  dossier cargo (défaut /tmp/dag-pms-target)
#   KEEP_TMP=1      garde le dossier de travail pour inspection
# Sortie non nulle au premier écart.
# =============================================================================
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="${PMS_TARGET_DIR:-/tmp/dag-pms-target}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/pms-mainnet-key.XXXXXX")"
ENGINE_PID=""
cleanup() {
    [ -n "$ENGINE_PID" ] && kill "$ENGINE_PID" 2>/dev/null || true
    if [ "${KEEP_TMP:-0}" = "1" ]; then echo "kept: $WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT

pass() { printf '  PASS  %s\n' "$*"; }
fail() { printf '  FAIL  %s\n' "$*" >&2; exit 1; }

echo "== build (tools-cli, bin) =="
(cd "$ROOT" && CARGO_TARGET_DIR="$TARGET" cargo build -q -p tools-cli -p bin)
CLI="$TARGET/debug/tools-cli"
BIN="$TARGET/debug/bin"

# --- Layout mirroring /opt/pms ----------------------------------------------
mkdir -p "$WORK/etc/pms" "$WORK/etc/config" "$WORK/secrets" "$WORK/tls" "$WORK/data" "$WORK/operator"
CFG="$WORK/etc/config/config.mainnet.toml"
sed -e "s|/home/pms/data|$WORK/data|g" \
    -e "s|/home/pms/config/pms|$WORK/etc/pms|g" \
    -e "s|/home/pms/tls|$WORK/tls|g" \
    -e 's|0.0.0.0:8443|127.0.0.1:28443|' \
    -e 's|0.0.0.0:8080|127.0.0.1:28080|' \
    -e 's|0.0.0.0:3000|127.0.0.1:23000|' \
    "$ROOT/etc/config/config.mainnet.toml" > "$CFG"
echo '{"keys":[]}' > "$WORK/etc/pms/api-keys.json"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
    -subj "/CN=localhost" -keyout "$WORK/tls/key.pem" -out "$WORK/tls/cert.pem" 2>/dev/null
chmod 600 "$WORK/tls/key.pem"

# Legacy plain-text copies a pre-0.37 deploy would have left behind.
head -c 32 /dev/urandom | xxd -p -c 64 > "$WORK/etc/pms/node.key"
cp "$WORK/etc/pms/node.key" "$WORK/etc/pms/coordinator.key"
mkdir -p "$WORK/etc/pms/treasury-keys" && echo '{}' > "$WORK/etc/pms/treasury-keys/treasury-1.json"

# Operator side: treasury generated locally, only the address list uploaded.
(umask 077; "$CLI" treasury-generate 1 "$WORK/operator/treasury-keys" "$WORK/operator/treasury-wallets.json" > /dev/null)
cp "$WORK/operator/treasury-wallets.json" "$WORK/etc/pms/treasury-wallets.json"

echo "== 1. mainnet-key-init.sh with the real tools-cli =="
run_init() {
    TOOLS_CLI="$CLI" HOST_PMS_DIR="$WORK/etc/pms" CTR_PMS_DIR="$WORK/etc/pms" \
    CTR_CONFIG="$CFG" PASSPHRASE_FILE="$WORK/secrets/coordinator-key-passphrase" \
    EXPECTED_UID="$(id -u)" ALLOW_REPLACE_KEY="${1:-false}" \
        bash "$ROOT/scripts/lib/mainnet-key-init.sh"
}
run_init

[ -s "$WORK/etc/pms/node.key.enc" ] && pass "sealed envelope written" || fail "no envelope"
[ -s "$WORK/etc/pms/node-secrets.enc" ] && pass "node secrets sealed apart (B4c)" || fail "no node secrets"
PUB=$(python3 -c "import json;print(json.load(open('$WORK/etc/pms/coordinator.json'))['public_key'])")
python3 - "$WORK/etc/pms/coordinator.json" <<'PY' || fail "coordinator.json carries private material"
import json, sys
d = json.load(open(sys.argv[1]))
assert "private_key" not in d and "mnemonic" not in d, d
PY
pass "coordinator.json is public only (pk ${PUB:0:20}…)"
grep -q "^coordinator_public_key = \"$PUB\"" "$CFG" && pass "config carries the sealed key's public key" || fail "config not updated"
SIG=$(python3 -c "import json;print(json.load(open('$WORK/etc/pms/treasury-wallets.json'))['signature'])")
[ -n "$SIG" ] && pass "treasury list signed with the envelope (${SIG:0:16}…)" || fail "treasury not signed"
for f in node.key coordinator.key treasury-keys; do
    [ ! -e "$WORK/etc/pms/$f" ] || fail "legacy $f still present"
done
pass "legacy plain-text copies removed"
mode=$(stat -f %Lp "$WORK/secrets/coordinator-key-passphrase" 2>/dev/null || stat -c %a "$WORK/secrets/coordinator-key-passphrase")
[ "$mode" = "600" ] && pass "passphrase file 0600" || fail "passphrase mode $mode"
if grep -rqE '[0-9a-f]{64}' "$WORK/etc/pms" --include='*.key' 2>/dev/null; then fail "a hex key file remains"; fi

if run_init > "$WORK/reinit.log" 2>&1; then fail "re-init replaced the key in service"; fi
grep -q "refusing to replace the Coordinator key in service" "$WORK/reinit.log" \
    && pass "re-init without ALLOW_REPLACE_KEY refused" || { cat "$WORK/reinit.log"; fail "wrong re-init error"; }
run_init true > "$WORK/replace.log" 2>&1 || { cat "$WORK/replace.log"; fail "re-init with ALLOW_REPLACE_KEY=true failed"; }
PUB2=$(python3 -c "import json;print(json.load(open('$WORK/etc/pms/coordinator.json'))['public_key'])")
[ "$PUB2" != "$PUB" ] && pass "ALLOW_REPLACE_KEY=true (Clean Reset) replaces the key (${PUB2:0:20}…)" || fail "key not replaced"
grep -q "^coordinator_public_key = \"$PUB2\"" "$CFG" || fail "config not updated after replace"
PUB="$PUB2"

echo "== 2. real engine boot in mainnet mode =="
boot() {
    local log="$1"; shift
    env -u PMS_COORDINATOR_KEY_PASSPHRASE -u PMS_COORDINATOR_KEY_PASSPHRASE_FILE \
        PMS_CONFIG="$CFG" PMS_ADMIN_TOKEN=test-admin-token RUST_LOG="warn,pms_server=info" "$@" \
        "$BIN" --config "$CFG" > "$log" 2>&1 &
    ENGINE_PID=$!
}
# Waits for the engine API; prints GET /v1/coordinator/info on stdout.
wait_info() {
    local log="$1" info=""
    for _ in $(seq 1 90); do
        if info=$(curl -sfk -H "Authorization: Bearer test-admin-token" https://127.0.0.1:28080/v1/coordinator/info 2>/dev/null); then
            printf '%s' "$info"; return 0
        fi
        kill -0 "$ENGINE_PID" 2>/dev/null || { tail -30 "$log" >&2; fail "engine exited during boot ($log)"; }
        sleep 1
    done
    tail -30 "$log" >&2; fail "engine API never answered ($log)"
}
boot "$WORK/engine.log" PMS_COORDINATOR_KEY_PASSPHRASE_FILE="$WORK/secrets/coordinator-key-passphrase"
INFO=$(wait_info "$WORK/engine.log")
grep -q "\[node-key\] loaded from encrypted envelope" "$WORK/engine.log" \
    && pass "engine loaded the encrypted envelope" || fail "no envelope load line"
grep -q "Treasury wallets loaded" "$WORK/engine.log" \
    && pass "treasury signature verified at boot" || { grep -i treasury "$WORK/engine.log" | head || true; fail "treasury not verified"; }
python3 -c "import json,sys; d=json.loads(sys.argv[1]); print('  /v1/coordinator/info → is_coordinator=%s pk=%s… shards=%d' % (d['is_coordinator'], d['secp256k1_pubkey'][:20], d['coord_shard_count']))" "$INFO"
python3 - "$INFO" "$PUB" <<'PY' || fail "coordinator info mismatch"
import json, sys
info, pub = json.loads(sys.argv[1]), sys.argv[2]
assert info["is_coordinator"] is True, info
assert info["secp256k1_pubkey"].lower() == pub.lower(), (info, pub)
PY
pass "engine is the Coordinator with the sealed key"
grep -q "node secrets file $WORK/etc/pms/node-secrets.enc" "$WORK/engine.log" \
    && pass "engine read its node secrets from the sealed file" || fail "node secrets not read from the file"
kill "$ENGINE_PID"; wait "$ENGINE_PID" 2>/dev/null || true; ENGINE_PID=""

# Same key WITHOUT the node-secrets file (v1 derivation from the key): the
# published X25519 key and the 32 shard addresses must be identical.
grep -v '^node_secrets_encrypted_path' "$CFG" > "$CFG.nosecrets"
cp "$CFG" "$CFG.withsecrets"; cp "$CFG.nosecrets" "$CFG"
boot "$WORK/engine-v1.log" PMS_COORDINATOR_KEY_PASSPHRASE_FILE="$WORK/secrets/coordinator-key-passphrase"
INFO_V1=$(wait_info "$WORK/engine-v1.log")
grep -q "node secrets derived from the signing key (v1)" "$WORK/engine-v1.log" \
    || fail "v1 boot did not derive its node secrets"
kill "$ENGINE_PID"; wait "$ENGINE_PID" 2>/dev/null || true; ENGINE_PID=""
cp "$CFG.withsecrets" "$CFG"
python3 - "$INFO" "$INFO_V1" <<'PY' || fail "node secrets change the published keys or shards"
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["x25519_pubkey"] == b["x25519_pubkey"], (a["x25519_pubkey"], b["x25519_pubkey"])
assert [s["address"] for s in a["shards"]] == [s["address"] for s in b["shards"]]
print("  x25519 and %d shard addresses identical with and without node secrets" % len(a["shards"]))
PY
pass "node secrets reproduce the v1 X25519 key and shard addresses"

echo "== 3. refusals =="
expect_refusal() {
    local name="$1" needle="$2"; shift 2
    boot "$WORK/$name.log" "$@"
    for _ in $(seq 1 30); do kill -0 "$ENGINE_PID" 2>/dev/null || break; sleep 1; done
    if kill -0 "$ENGINE_PID" 2>/dev/null; then fail "$name: engine kept running"; fi
    local rc=0
    wait "$ENGINE_PID" 2>/dev/null || rc=$?
    ENGINE_PID=""
    [ "$rc" -ne 0 ] || fail "$name: engine exited 0 instead of refusing"
    grep -q "$needle" "$WORK/$name.log" \
        && pass "$name: refused — $(grep -o "$needle.*" "$WORK/$name.log" | head -1 | cut -c1-110)" \
        || { tail -20 "$WORK/$name.log"; fail "$name: wrong or missing refusal"; }
}
# Shipped config (no plain path): a leftover node.key next to the envelope.
head -c 32 /dev/urandom | xxd -p -c 64 > "$WORK/etc/pms/node.key"; chmod 600 "$WORK/etc/pms/node.key"
expect_refusal plain_copy "copy of the node key" \
    PMS_COORDINATOR_KEY_PASSPHRASE_FILE="$WORK/secrets/coordinator-key-passphrase"
rm -f "$WORK/etc/pms/node.key"
expect_refusal env_passphrase "must come from a file" \
    PMS_COORDINATOR_KEY_PASSPHRASE="$(cat "$WORK/secrets/coordinator-key-passphrase")"
chmod 644 "$WORK/secrets/coordinator-key-passphrase"
expect_refusal loose_passphrase "permissive mode 644" \
    PMS_COORDINATOR_KEY_PASSPHRASE_FILE="$WORK/secrets/coordinator-key-passphrase"

echo "ALL CHECKS PASSED"
