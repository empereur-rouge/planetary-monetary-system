#!/usr/bin/env bash
# Harnais de scripts/remote/apply-monitoring.sh, sans VPS : `docker` et `curl`
# sont remplacés par des faux sur le PATH. Le faux docker journalise ses appels
# (pour vérifier les conteneurs visés) et peut faire échouer un reload ; le
# faux curl rejoue une suite de réponses /api/v1/targets, une par appel (la
# dernière se répète). Couvre les noms de conteneurs/compose par stack,
# l'attente de découverte des cibles (liste vide juste après un recreate),
# l'attente du premier scrape, une cible en 401, aucune cible, et un reload
# en échec.
#
# Usage : scripts/test-apply-monitoring.sh   (sortie non nulle si un cas échoue)
set -u

cd "$(dirname "$0")/.."
SCRIPT="$PWD/scripts/remote/apply-monitoring.sh"

T() { printf '{"labels":{"job":"%s"},"health":"%s","lastError":"%s"}' "$1" "$2" "${3:-}"; }
EMPTY='{"status":"success","data":{"activeTargets":[],"droppedTargets":[]}}'
UNKNOWN="{\"status\":\"success\",\"data\":{\"activeTargets\":[$(T pms-engine unknown),$(T pms-gateway up)]}}"
ALL_UP="{\"status\":\"success\",\"data\":{\"activeTargets\":[$(T pms-engine up),$(T pms-gateway up),$(T alertmanager up),$(T cadvisor up)]}}"
ONE_401="{\"status\":\"success\",\"data\":{\"activeTargets\":[$(T pms-engine down 'server returned HTTP status 401 Unauthorized'),$(T pms-gateway up)]}}"

failures=0

# run_case <nom> <env> <réponses séparées par \n> <code attendu> <motifs attendus…>
# Variables optionnelles : FAIL_RELOAD (conteneur dont le reload échoue),
# MONITORING_WAIT_S, EXPECT_CALLS (nombre d'appels /api/v1/targets attendu).
run_case() {
    local name="$1" env="$2" responses="$3" want_rc="$4"; shift 4
    local dir; dir="$(mktemp -d)"
    mkdir -p "$dir/bin"
    printf '%s\n' "$responses" > "$dir/responses"
    echo 0 > "$dir/curl_calls"
    : > "$dir/docker.log"

    cat > "$dir/bin/docker" <<EOF
#!/usr/bin/env bash
echo "docker \$*" >> "$dir/docker.log"
if [ "\$1" = exec ] && [ -n "\${FAIL_RELOAD:-}" ] && [ "\$2" = "\$FAIL_RELOAD" ] && [[ "\$*" == *-/reload* ]]; then
    exit 1
fi
exit 0
EOF
    cat > "$dir/bin/curl" <<EOF
#!/usr/bin/env bash
n=\$(cat "$dir/curl_calls"); n=\$((n + 1)); echo "\$n" > "$dir/curl_calls"
total=\$(wc -l < "$dir/responses")
[ "\$n" -gt "\$total" ] && n=\$total
sed -n "\${n}p" "$dir/responses"
EOF
    chmod +x "$dir/bin/docker" "$dir/bin/curl"

    local out rc
    out="$(cd "$dir" && PATH="$dir/bin:$PATH" bash "$SCRIPT" "$env" 2>&1)"; rc=$?
    local calls; calls=$(cat "$dir/curl_calls")

    echo "=== $name (env=$env) : code=$rc, appels /api/v1/targets=$calls"
    sed 's/\x1b\[[0-9;]*m//g; s/^/    | /' <<<"$out"
    echo "    docker :"
    sed 's/^/    > /' "$dir/docker.log"

    local ok=1
    if [ "$rc" != "$want_rc" ]; then echo "    ÉCHEC : code $rc, attendu $want_rc"; ok=0; fi
    if [ -n "${EXPECT_CALLS:-}" ] && [ "$calls" != "$EXPECT_CALLS" ]; then
        echo "    ÉCHEC : $calls appels /api/v1/targets, attendu $EXPECT_CALLS"; ok=0
    fi
    local pat
    for pat in "$@"; do
        if ! grep -qF -- "$pat" <<<"$out$(printf '\n')$(cat "$dir/docker.log")"; then
            echo "    ÉCHEC : motif absent : $pat"; ok=0
        fi
    done
    if [ "$ok" = 1 ]; then echo "    OK"; else failures=$((failures + 1)); fi
    rm -rf "$dir"
}

# 1. Mainnet nominal : liste vide (juste après recreate), puis une cible
#    sans premier scrape, puis tout up. Le rapport doit attendre la 3e
#    réponse et viser les conteneurs/compose -mainnet.
EXPECT_CALLS=3 run_case "mainnet : vide → unknown → up" mainnet "$EMPTY
$UNKNOWN
$ALL_UP" 0 \
    "docker compose -f docker-compose.mainnet.yml up -d prometheus alertmanager cadvisor" \
    "docker exec pms-prometheus-mainnet wget -qO- --post-data= http://127.0.0.1:9090/-/reload" \
    "docker exec pms-alertmanager-mainnet wget -qO- --post-data= http://127.0.0.1:9093/-/reload" \
    "pms-prometheus-mainnet config reloaded" \
    "pms-alertmanager-mainnet config reloaded" \
    "   pms-engine     up" "   cadvisor       up"

# 2. Testnet : mêmes étapes, conteneurs -testnet.
run_case "testnet : tout up" testnet "$ALL_UP" 0 \
    "docker compose -f docker-compose.testnet.yml up -d prometheus alertmanager cadvisor" \
    "pms-prometheus-testnet config reloaded" \
    "pms-alertmanager-testnet config reloaded"

# 3. Une cible en 401 (token absent) : rapport + avertissement + code 1.
run_case "mainnet : engine en 401" mainnet "$ONE_401" 1 \
    "   pms-engine     down    server returned HTTP status 401 Unauthorized" \
    "WARNING: some Prometheus targets are not up"

# 4. Aucune cible découverte dans le délai : avertissement + code 1.
MONITORING_WAIT_S=3 EXPECT_CALLS=3 run_case "mainnet : aucune cible" mainnet "$EMPTY" 1 \
    "no active target yet" \
    "WARNING: some Prometheus targets are not up"

# 5. Reload de l'alertmanager en échec : signalé, le reste continue.
FAIL_RELOAD=pms-alertmanager-mainnet run_case "mainnet : reload alertmanager en échec" mainnet "$ALL_UP" 0 \
    "pms-prometheus-mainnet config reloaded" \
    "pms-alertmanager-mainnet reload failed"

# 6. Stack inconnue : refus.
run_case "stack inconnue" devnet "$ALL_UP" 2 "usage: apply-monitoring.sh <testnet|mainnet>"

echo
if [ "$failures" -gt 0 ]; then
    echo "RÉSULTAT : $failures cas en échec"
    exit 1
fi
echo "RÉSULTAT : OK (6 cas)"
