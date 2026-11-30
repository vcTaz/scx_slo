# shellcheck shell=bash disable=SC2034
# Experiment settings. Override any value by exporting it before a run, e.g.
#   DURATION=30 bench/run.sh B1-eevdf 50000 1

# memcached (server)
MC_PORT="${MC_PORT:-11211}"
MC_THREADS="${MC_THREADS:-4}"
MC_MEMORY_MB="${MC_MEMORY_MB:-4096}"

# memtier_benchmark (client). Total connections = MT_THREADS * MT_CONNS.
MT_THREADS="${MT_THREADS:-4}"
MT_CONNS="${MT_CONNS:-25}"
MT_KEYS="${MT_KEYS:-100000}"
MT_VALUE_BYTES="${MT_VALUE_BYTES:-64}"
MT_RATIO="${MT_RATIO:-1:10}"            # set:get

# Run shape
DURATION="${DURATION:-60}"               # seconds of measured load
SETTLE="${SETTLE:-5}"                    # seconds of batch load before measuring

# Batch jobs: any of "kbuild ffmpeg"
BATCH="${BATCH:-kbuild ffmpeg}"
BATCH_JOBS="${BATCH_JOBS:-$(nproc)}"     # make -j

# Batch CPU set for B2-cgroup and B5-fixedk: the highest-numbered BATCH_K CPUs.
BATCH_K="${BATCH_K:-$(( $(nproc) / 2 ))}"
batch_cpuset() { local n; n=$(nproc); echo "$(( n - BATCH_K ))-$(( n - 1 ))"; }

# T-slo: the controller in scx_slo, fed by slo-probe on the client.
# The SLO comes from results/slo_us.txt (written by bench/peak.sh) unless set.
SLO_US="${SLO_US:-$(cat "$REPO/results/slo_us.txt" 2>/dev/null || echo 500)}"
PROBE_PORT="${PROBE_PORT:-7777}"         # UDP port scx_slo listens on
PROBE_RATE="${PROBE_RATE:-4000}"         # probe GETs per second (all variants)
PROBE_BIN="${PROBE_BIN:-$REPO/target/release/slo-probe}"   # same path on the client
SLO_SETTLE="${SLO_SETTLE:-20}"           # extra settle for T-slo: ramp from k_min is ~0.3 s per CPU + 3 s of slice
SCHED_EXTRA="${SCHED_EXTRA:-}"           # extra scx_slo flags for T-slo, e.g. "--cut-factor 0.7"

# Variants (docs/TAXONOMY.md section 4)
ALL_VARIANTS="B0-alone B1-eevdf B2-cgroup B3-rustland B4-partial B5-fixedk T-slo"
