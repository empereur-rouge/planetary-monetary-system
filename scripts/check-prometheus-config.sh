#!/usr/bin/env bash
# Vérifie les configs Prometheus des stacks déployées (testnet, mainnet).
#
# Par fichier :
#   1. `promtool check config` (image prom/prometheus de la stack) : syntaxe,
#      règles de etc/prometheus/alerting_rules.yml, présence du
#      `credentials_file` (un token factice est monté à sa place).
#   2. Politique : les jobs `pms-engine` et `pms-gateway` envoient le token
#      admin (`credentials_file` ; leurs /metrics sont derrière
#      `require_local_or_admin`, sans token → 401), et le fichier a
#      `rule_files` et `alerting`.
# Sans argument, vérifie aussi le câblage de chaque stack <env> : son compose
# docker-compose.<env>.yml monte etc/prometheus/prometheus.<env>.yml,
# scripts/{deploy,upgrade}-<env>.sh l'envoient, et upgrade-<env>.sh envoie et
# lance scripts/remote/apply-monitoring.sh (historique : CHANGELOG 0.40.1).
#
# Usage :
#   scripts/check-prometheus-config.sh                 # testnet + mainnet
#   scripts/check-prometheus-config.sh <fichier.yml>…  # fichiers donnés
#
# Code de sortie non nul si un contrôle échoue. Docker requis. Lancé en
# pré-vol par scripts/{deploy,upgrade}-{testnet,mainnet}.sh.
set -euo pipefail

cd "$(dirname "$0")/.."

PROM_IMAGE="${PROM_IMAGE:-prom/prometheus:v2.45.0}"
RULES="etc/prometheus/alerting_rules.yml"
ENVS=(testnet mainnet)

if [ "$#" -gt 0 ]; then
    FILES=("$@")
else
    FILES=()
    for env in "${ENVS[@]}"; do FILES+=("etc/prometheus/prometheus.$env.yml"); done
fi

# Image tirée en silence (sa sortie de pull noierait le résultat de promtool).
docker image inspect "$PROM_IMAGE" >/dev/null 2>&1 || docker pull -q "$PROM_IMAGE" >/dev/null

TOKEN_DIR="$(mktemp -d)"
trap 'rm -rf "$TOKEN_DIR"' EXIT
printf 'dummy-token-for-promtool' > "$TOKEN_DIR/admin_token"
chmod 644 "$TOKEN_DIR/admin_token"

# Une ligne par job : "<job> oui|non" selon qu'il porte un credentials_file.
job_auth() {
    awk '
        /^[[:space:]]*-[[:space:]]*job_name:/ {
            if (job != "") print job, (auth ? "oui" : "non")
            job = $0; sub(/.*job_name:[[:space:]]*/, "", job); gsub(/["\047]/, "", job)
            auth = 0; next
        }
        job != "" && /^[[:space:]]*credentials_file:/ { auth = 1 }
        END { if (job != "") print job, (auth ? "oui" : "non") }
    ' "$1"
}

failed=0
for f in "${FILES[@]}"; do
    echo "== $f"
    if [ ! -f "$f" ]; then
        echo "   ÉCHEC : fichier absent"
        failed=1
        continue
    fi
    ok=1

    auths="$(job_auth "$f")"
    echo "   jobs (job credentials_file) :"
    sed 's/^/     /' <<<"$auths"
    for job in pms-engine pms-gateway; do
        if [ "$(awk -v j="$job" '$1 == j { print $2 }' <<<"$auths")" != "oui" ]; then
            echo "   ÉCHEC : le job $job n'envoie pas le token admin (credentials_file) → 401"
            ok=0
        fi
    done
    for key in rule_files alerting; do
        if ! grep -q "^$key:" "$f"; then
            echo "   ÉCHEC : section '$key' absente (règles ou alerting non chargés)"
            ok=0
        fi
    done

    rc=0
    out="$(docker run --rm --entrypoint promtool \
        -v "$PWD/$f:/etc/prometheus/prometheus.yml:ro" \
        -v "$PWD/$RULES:/etc/prometheus/alerting_rules.yml:ro" \
        -v "$TOKEN_DIR/admin_token:/etc/prometheus/admin_token:ro" \
        "$PROM_IMAGE" check config /etc/prometheus/prometheus.yml 2>&1)" || rc=$?
    sed 's/^/   promtool: /' <<<"$out"
    if [ "$rc" != 0 ]; then
        echo "   ÉCHEC : promtool check config"
        ok=0
    fi

    if [ "$ok" = 1 ]; then echo "   OK"; else failed=1; fi
done

# Câblage : chaque stack déployée monte et envoie SON fichier (le partage d'un
# même prometheus.yml avec le compose de test avait cassé le testnet).
if [ "$#" -eq 0 ]; then
    for env in "${ENVS[@]}"; do
        conf="etc/prometheus/prometheus.$env.yml"
        echo "== câblage $env"
        if grep -q "\./$conf:/etc/prometheus/prometheus.yml:ro" "docker-compose.$env.yml"; then
            echo "   OK : docker-compose.$env.yml monte $conf"
        else
            echo "   ÉCHEC : docker-compose.$env.yml ne monte pas $conf"
            failed=1
        fi
        for script in "scripts/deploy-$env.sh" "scripts/upgrade-$env.sh"; do
            if grep -q "scp .*$conf" "$script"; then
                echo "   OK : $script envoie $conf"
            else
                echo "   ÉCHEC : $script n'envoie pas $conf"
                failed=1
            fi
        done
        # L'upgrade doit aussi faire relire la config envoyée (sinon elle
        # n'est prise qu'au prochain redémarrage manuel de Prometheus).
        up="scripts/upgrade-$env.sh"
        if grep -q "scp .*scripts/remote/apply-monitoring.sh" "$up" \
            && grep -q "bash scripts/apply-monitoring.sh $env" "$up"; then
            echo "   OK : $up envoie et lance apply-monitoring.sh $env"
        else
            echo "   ÉCHEC : $up n'envoie pas ou ne lance pas apply-monitoring.sh $env"
            failed=1
        fi
    done
fi

if [ "$failed" = 1 ]; then
    echo "RÉSULTAT : ÉCHEC"
    exit 1
fi
echo "RÉSULTAT : OK"
