#!/usr/bin/env bash
# Load burst (E-burst): reaction time to a sudden load step.
#
#   bench/burst.sh                                 B1-eevdf B2-cgroup T-slo, 1 rep
#   VARIANTS="T-slo" LOW=30 HIGH=85 REPS=3 bench/burst.sh
#
# Offered load: LOW% of peak for PRE seconds, HIGH% for BURST seconds, then
# LOW% for POST seconds. A base memtier runs at LOW% throughout; a second one
# adds (HIGH-LOW)% during the burst. memtier's own percentiles mix the three
# phases; the per-tick probe log (probe.csv) and, for T-slo, the controller
# log (ctrl.csv) give the time series. Plot: analysis/plot_burst.py.
#
# Writes results/$EXP/VARIANT/burst/repR/ with meta.json carrying the burst
# start and end as Unix times (server clock).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source "$here/../infra/cloudlab/env.sh"
source "$here/config.sh"
source "$here/lib.sh"

[ -f "$REPO/results/peak_qps.txt" ] || die "run bench/peak.sh first"
peak=$(cat "$REPO/results/peak_qps.txt")
VARIANTS=${VARIANTS:-"B1-eevdf B2-cgroup T-slo"}
LOW=${LOW:-30} HIGH=${HIGH:-85}
PRE=${PRE:-30} BURST=${BURST:-40} POST=${POST:-30}
REPS=${REPS:-1}
EXP=${EXP:-burst}
(( HIGH > LOW )) || die "HIGH must be above LOW"

base_qps=$(( peak * LOW / 100 ))
extra_qps=$(( peak * (HIGH - LOW) / 100 ))
total=$(( PRE + BURST + POST ))
# shellcheck disable=SC2034  # read by write_meta
DURATION=$total

for rep in $(seq "$REPS"); do
    for v in $VARIANTS; do
        [[ " $ALL_VARIANTS " == *" $v "* ]] || die "unknown variant '$v'"
        OUT="$REPO/results/$EXP/$v/burst/rep$rep"
        if [ -f "$OUT/memtier.json" ]; then
            log "skip $v rep=$rep (done)"
            continue
        fi
        rm -rf "$OUT" && mkdir -p "$OUT"
        trap cleanup_all EXIT
        log "$v burst ${LOW}% -> ${HIGH}% -> ${LOW}% (${PRE}s/${BURST}s/${POST}s) rep=$rep -> $OUT"

        write_meta "$v" "$base_qps" "$rep" "$EXP"
        setup_point "$v"
        mpstat -P ALL 1 "$total" >"$OUT/mpstat.txt" 2>&1 &
        mpstat_pid=$!
        t0=$(date +%s.%N)
        run_memtier "$base_qps" "$OUT" memtier "$total" &
        base_pid=$!
        sleep "$PRE"
        b0=$(date +%s.%N)
        run_memtier "$extra_qps" "$OUT" memtier_burst "$BURST"
        b1=$(date +%s.%N)
        wait "$base_pid" || die "base memtier failed; see $OUT/memtier.txt"
        wait "$mpstat_pid" 2>/dev/null || true

        write_meta "$v" "$base_qps" "$rep" "$EXP" \
            ", \"burst\": {\"low_pct\": $LOW, \"high_pct\": $HIGH, \"peak_qps\": $peak, \"extra_qps\": $extra_qps, \"load_start_unix\": $t0, \"start_unix\": $b0, \"end_unix\": $b1}"
        teardown_point
        trap - EXIT
        python3 "$REPO/analysis/parse_runs.py" --one "$OUT" || true
    done
done

"$REPO/.venv/bin/python" "$REPO/analysis/plot_runs.py" burst "$REPO/results/$EXP" 2>/dev/null \
    || log "Plot on your laptop: .venv/bin/python analysis/plot_runs.py burst results/$EXP"
