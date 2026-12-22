#!/usr/bin/env bash
# =============================================================================
# perf-b6.sh — banc de performance reproductible (0.39.0 B6, docs/PERF_B6.md)
#
# Lance `crates/pms-server/tests/perf_b6.rs` (moteur complet en process, profil
# closed_loop, set d'UTXOs préchargé) pour chaque scénario demandé, puis
# imprime un tableau de synthèse lu dans les rapports JSON
# (benchmark_results/perf_b6/<scénario>-<horodatage>.json).
#
# Usage :
#   bash scripts/perf-b6.sh engine http game snapshot     (tous les scénarios)
#   PERF_UTXOS=4000000 PERF_RATES=4000,10000 bash scripts/perf-b6.sh engine
#   bash scripts/perf-b6.sh --summary <rapport.json>...   (relire des rapports)
#
# Variables (défauts dans perf_b6.rs) : PERF_UTXOS, PERF_HOLDERS,
# PERF_SPENDERS, PERF_RATES, PERF_SECS, PERF_LANES, PERF_CLIENTS,
# PERF_GAME_BATCHES, PERF_GAME_PAYOUTS, PERF_SETTLE, PERF_WAL_MB.
#
# Les rapports gardent la machine (CPU, cœurs, RAM) et la version : un chiffre
# n'a de sens qu'avec la machine qui l'a produit.
# =============================================================================
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PMS_CONFIG="${PMS_CONFIG:-$ROOT/etc/config/config.dev.toml}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/dag-pms-target}"

summary() {
  python3 - "$@" <<'PY'
import json, sys
for path in sys.argv[1:]:
    d = json.load(open(path))
    print(f"\n## {d['scenario']} — {d['timestamp']} — {d['machine']} — v{d['software_version']}")
    p = d.get("preload", {})
    print(f"preload: {p.get('utxos')} UTXOs in {p.get('secs', 0):.1f}s, RSS {p.get('rss_mib')} MiB, RocksDB {p.get('rocksdb_mib')} MiB")
    if d["scenario"] == "snapshot":
        print(json.dumps(d["extra"], indent=1))
        continue
    print("| offered tx/s | achieved tx/s | % | p50 ms | p99 ms | inflight | CPU cores | µs CPU/tx | balance upd/s | RocksDB lag | RSS MiB | disk B/tx |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|")
    for s in d["steps"]:
        e, pr, l = s["engine"], s["process"], s["latency_ms"]
        print(f"| {s['offered_tps']} | {s['achieved_tps']:.0f} | {s['achieved_ratio']*100:.1f} | {l['p50']:.2f} | {l['p99']:.2f} | "
              f"{s['inflight_littles_law']} | {pr['cpu_cores_busy']} | {pr['cpu_us_per_tx']:.0f} | "
              f"{e['balance_updates_per_sec']:.0f} | {e['rocksdb_lag_blocks_at_end']:.0f} | {pr['rss_mib']:.0f} | {s.get('disk_bytes_per_tx', '-')} |")
        st = s.get("extra", {}).get("settlements")
        if st:
            print(f"|  ↳ game batches | {st['achieved_batches_per_sec']} of {st['offered_batches_per_sec']}/s × {st['payouts_per_batch']} payouts = {st['payouts_per_sec']:.0f} payouts/s, p50 {st['latency_ms']['p50']} ms, p99 {st['latency_ms']['p99']} ms |")
    stages = d["steps"][-1]["engine"]["stage_us_per_block"] if d["steps"] else {}
    print(f"persist stages at the last step (µs/block): {stages}")
PY
}

if [[ "${1:-}" == "--summary" ]]; then
  shift; summary "$@"; exit 0
fi
[[ $# -ge 1 ]] || { sed -n '2,22p' "$0"; exit 2; }

REPORTS=()
FAILED=0
for scenario in "$@"; do
  echo "══ perf_b6 scenario=$scenario"
  before=$(ls -1 benchmark_results/perf_b6/"$scenario"-*.json 2>/dev/null | wc -l)
  PERF_SCENARIO="$scenario" cargo test --release -p pms-server --test perf_b6 -- --ignored --nocapture \
    2>&1 | grep -E "^\[|panicked|^Error|test result"
  rc=${PIPESTATUS[0]}
  [[ $rc -ne 0 ]] && { echo "   ✗ scenario $scenario failed (exit $rc)"; FAILED=1; }
  after=$(ls -1 benchmark_results/perf_b6/"$scenario"-*.json 2>/dev/null | wc -l)
  [[ $after -gt $before ]] && REPORTS+=("$(ls -1t benchmark_results/perf_b6/"$scenario"-*.json | head -1)")
done
[[ ${#REPORTS[@]} -gt 0 ]] && summary "${REPORTS[@]}"
exit $FAILED
