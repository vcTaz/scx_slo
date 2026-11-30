#!/usr/bin/env bash
# One run point: bench/run.sh VARIANT QPS REP [EXPERIMENT]
#
#   VARIANT     B0-alone | B1-eevdf | B2-cgroup | B3-rustland | B4-partial | B5-fixedk | T-slo
#   QPS         total memcached requests/s offered by the client (0 = unlimited)
#   REP         repetition number
#   EXPERIMENT  results subfolder (default: adhoc)
#
# Writes results/EXPERIMENT/VARIANT/qpsQPS/repREP/.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source "$here/../infra/cloudlab/env.sh"
source "$here/config.sh"
source "$here/lib.sh"

[ $# -ge 3 ] || die "usage: $0 VARIANT QPS REP [EXPERIMENT]"
variant=$1 qps=$2 rep=$3 exp=${4:-adhoc}
[[ " $ALL_VARIANTS " == *" $variant "* ]] || die "unknown variant '$variant' (one of: $ALL_VARIANTS)"

OUT="$REPO/results/$exp/$variant/qps$qps/rep$rep"
rm -rf "$OUT" && mkdir -p "$OUT"
trap cleanup_all EXIT

write_meta "$variant" "$qps" "$rep" "$exp"

log "$variant qps=$qps rep=$rep -> $OUT"
setup_point "$variant"

mpstat -P ALL 1 "$DURATION" >"$OUT/mpstat.txt" 2>&1 &
mpstat_pid=$!
run_memtier "$qps" "$OUT"
wait "$mpstat_pid" 2>/dev/null || true

teardown_point
trap - EXIT

python3 "$REPO/analysis/parse_runs.py" --one "$OUT"
