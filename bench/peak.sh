#!/usr/bin/env bash
# Find memcached's capacity alone (B0-alone), then its p99 at fractions of
# it. The results set the load axis for every sweep and inform the SLO.
#
#   bench/peak.sh            -> results/peak/, results/peak_qps.txt
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source "$here/../infra/cloudlab/env.sh"
source "$here/config.sh"

DURATION=${PEAK_DURATION:-30} "$here/run.sh" B0-alone 0 1 peak
max=$(jq -r '.. | objects | select(has("Totals")) | .Totals["Ops/sec"]' \
      "$REPO/results/peak/B0-alone/qps0/rep1/memtier.json" | head -1)
max=${max%.*}
[ -n "$max" ] && [ "$max" -gt 0 ] || die "could not read Ops/sec from memtier output"
log "Unlimited-rate throughput: $max ops/s"

# Latency curve alone: the knee of this curve is a sensible SLO.
for pct in 20 40 60 70 80 90; do
    qps=$(( max * pct / 100 ))
    DURATION=${PEAK_DURATION:-30} "$here/run.sh" B0-alone "$qps" 1 peak
done

echo "$max" >"$REPO/results/peak_qps.txt"
python3 "$REPO/analysis/parse_runs.py" "$REPO/results/peak"
log "Saved peak $max ops/s to results/peak_qps.txt."

# Default SLO: memcached's own p99 at 80% of peak, i.e. what it achieves
# alone near its knee. T-slo must hold co-located latency to that.
# Override: echo 250 > results/slo_us.txt (or SLO_US=250 for one run).
if [ ! -f "$REPO/results/slo_us.txt" ]; then
    slo=$(cd "$REPO/analysis" && python3 -c "
import sys; from pathlib import Path; from parse_runs import parse_run
print(round(parse_run(Path(sys.argv[1]))['p99_us']))" "$REPO/results/peak/B0-alone/qps$(( max * 80 / 100 ))/rep1")
    echo "$slo" >"$REPO/results/slo_us.txt"
    log "SLO set to ${slo} us (B0-alone p99 at 80% of peak) in results/slo_us.txt. Edit that file to change it."
else
    log "Keeping the SLO in results/slo_us.txt: $(cat "$REPO/results/slo_us.txt") us."
fi
