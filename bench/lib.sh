# shellcheck shell=bash disable=SC2034
# Helpers for bench/*.sh. Source after infra/cloudlab/env.sh and bench/config.sh.
# Everything runs on the server; the client is driven over ssh.

BATCH_PIDS=()
SCHED_PID=""
MC_PID=""
PROBE_ON=""

client() { ssh -o BatchMode=yes "$CLIENT_IP" "$@"; }

sched_state() { cat /sys/kernel/sched_ext/state 2>/dev/null || echo missing; }

wait_sched_state() {   # wait_sched_state enabled|disabled
    for _ in $(seq 100); do [ "$(sched_state)" = "$1" ] && return 0; sleep 0.1; done
    die "sched_ext state is '$(sched_state)', expected '$1'"
}

# kill_matching SIGNAL PATH: kill every process whose command line contains
# PATH. The bracket keeps the pattern from matching sudo's and pkill's own
# command lines; without it, sudo kills itself and leaves the terminal raw.
kill_matching() {
    sudo pkill "-$1" -f "[${2:0:1}]${2:1}" 2>/dev/null || true
}

# Wait up to 5 s for every memcached to exit, then force it.
reap_memcached() {
    pkill -x memcached 2>/dev/null || true
    for _ in $(seq 50); do pgrep -x memcached >/dev/null || return 0; sleep 0.1; done
    pkill -KILL -x memcached 2>/dev/null || true
    sleep 0.2
}

start_memcached() {
    reap_memcached
    memcached -p "$MC_PORT" -l "$SERVER_IP" -t "$MC_THREADS" -m "$MC_MEMORY_MB" -c 8192 -U 0 &
    MC_PID=$!
    sleep 1
    kill -0 "$MC_PID" 2>/dev/null || die "memcached failed to start"
    # Load every key once so GETs hit.
    client memtier_benchmark -s "$SERVER_IP" -p "$MC_PORT" --protocol=memcache_text \
        -t 1 -c 1 --ratio=1:0 --key-pattern=P:P --key-maximum="$MT_KEYS" \
        -d "$MT_VALUE_BYTES" --requests=allkeys --hide-histogram >/dev/null 2>&1 \
        || die "populating memcached from the client failed"
}

stop_memcached() {
    reap_memcached
    MC_PID=""
}

# start_sched VARIANT OUTDIR
start_sched() {
    local variant=$1 out=$2 cmd=()
    case $variant in
        B3-rustland) cmd=("$RUSTLAND_BIN") ;;
        B4-partial)  cmd=("$SCHED_BIN") ;;
        B5-fixedk)   cmd=("$SCHED_BIN" --cpus "$(batch_cpuset)") ;;
        T-slo)
            local extra=()
            read -ra extra <<<"$SCHED_EXTRA"
            cmd=("$SCHED_BIN" --slo-us "$SLO_US" --listen "$SERVER_IP:$PROBE_PORT"
                 --ctrl-log "$out/ctrl.csv" "${extra[@]}") ;;
        *) return 0 ;;
    esac
    [ "$(sched_state)" = disabled ] || die "a sched_ext scheduler is already loaded"
    # shellcheck disable=SC2024  # logs should be owned by the user
    sudo "${cmd[@]}" >"$out/sched.csv" 2>"$out/sched.err" &
    SCHED_PID=$!
    wait_sched_state enabled
    cat /sys/kernel/sched_ext/root/ops >"$out/sched_ops.txt" 2>/dev/null || true
}

stop_sched() {
    [ -n "$SCHED_PID" ] || return 0
    sudo pkill -INT -P "$SCHED_PID" 2>/dev/null || true   # sudo's child is the scheduler
    sudo kill -INT "$SCHED_PID" 2>/dev/null || true
    wait "$SCHED_PID" 2>/dev/null || true
    SCHED_PID=""
    wait_sched_state disabled
}

# Prefix that places a batch job for VARIANT on the right CPUs/class.
batch_prefix() {
    case $1 in
        B2-cgroup)
            echo "sudo systemd-run --scope --quiet --collect --uid=$(id -u) --gid=$(id -g) -p AllowedCPUs=$(batch_cpuset) --unit=scxslo-batch-$$-$RANDOM" ;;
        B4-partial|B5-fixedk|T-slo) echo "$EXT_EXEC" ;;
        *) echo "" ;;
    esac
}

# start_batch VARIANT OUTDIR
start_batch() {
    local variant=$1 out=$2 prefix
    [ "$variant" = B0-alone ] && return 0
    touch "$out/.batch_start"
    for job in $BATCH; do
        # Per job: B2's prefix names a systemd scope, and two jobs sharing a
        # name race, so one of them fails to start.
        prefix=$(batch_prefix "$variant")
        case $job in
            kbuild)
                make -C "$KBUILD_DIR" -s clean
                # shellcheck disable=SC2086
                setsid $prefix make -C "$KBUILD_DIR" -s -k -j"$BATCH_JOBS" vmlinux >"$out/kbuild.log" 2>&1 &
                BATCH_PIDS+=($!) ;;
            ffmpeg)
                # shellcheck disable=SC2086
                setsid $prefix ffmpeg -nostdin -loglevel error -y -stream_loop -1 -i "$FFMPEG_INPUT" \
                    -c:v libx264 -preset medium -f null - -progress "$out/ffmpeg_progress.txt" \
                    >"$out/ffmpeg.log" 2>&1 &
                BATCH_PIDS+=($!) ;;
            *) die "unknown batch job '$job'" ;;
        esac
    done
}

stop_batch() {
    local out=$1
    for pid in "${BATCH_PIDS[@]}"; do
        sudo kill -TERM -- "-$pid" 2>/dev/null || sudo kill -TERM "$pid" 2>/dev/null || true
    done
    sudo systemctl stop 'scxslo-batch-*.scope' 2>/dev/null || true
    sleep 1
    kill_matching KILL "$KBUILD_DIR"
    kill_matching KILL "$FFMPEG_INPUT"
    BATCH_PIDS=()
    if [ -f "$out/.batch_start" ]; then
        # Batch throughput during the measured interval only (from
        # mark_measure_start), so variants with a longer settle are not credited
        # for it: object files compiled and frames encoded.
        local since="$out/.batch_start" frames0=0 objs=0 frames=0
        if [ -f "$out/.measure_start" ]; then
            since="$out/.measure_start"
            frames0=$(cat "$out/.frames_at_start" 2>/dev/null || echo 0)
        fi
        [[ " $BATCH " == *" kbuild "* ]] && objs=$(find "$KBUILD_DIR" -name '*.o' -newer "$since" | wc -l)
        frames=$(ffmpeg_frames "$out")
        printf '{"kbuild_objects": %s, "ffmpeg_frames": %s}\n' "${objs:-0}" "$(( ${frames:-0} - ${frames0:-0} ))" >"$out/batch.json"
    fi
}

ffmpeg_frames() {
    local f=$1/ffmpeg_progress.txt n=0
    [ -f "$f" ] && n=$(grep -o '^frame=[0-9]*' "$f" | tail -1 | cut -d= -f2)
    echo "${n:-0}"
}

# Call when the measured interval starts.
mark_measure_start() {
    touch "$OUT/.measure_start"
    ffmpeg_frames "$OUT" >"$OUT/.frames_at_start"
}

# run_memtier QPS OUTDIR [NAME] [SECONDS]  (QPS=0 means unlimited)
# Writes OUTDIR/NAME.txt and OUTDIR/NAME.json (NAME defaults to memtier).
run_memtier() {
    local qps=$1 out=$2 name=${3:-memtier} secs=${4:-$DURATION}
    local rate_flag="" conns=$(( MT_THREADS * MT_CONNS ))
    if [ "$qps" -gt 0 ]; then
        rate_flag="--rate-limiting=$(( (qps + conns - 1) / conns ))"
    fi
    client memtier_benchmark -s "$SERVER_IP" -p "$MC_PORT" --protocol=memcache_text \
        -t "$MT_THREADS" -c "$MT_CONNS" --test-time="$secs" --ratio="$MT_RATIO" \
        --key-pattern=R:R --key-maximum="$MT_KEYS" -d "$MT_VALUE_BYTES" \
        --distinct-client-seed $rate_flag --print-percentiles=50,90,99,99.9 \
        --hide-histogram --json-out-file="/tmp/$name.json" >"$out/$name.txt" 2>&1 \
        || die "memtier_benchmark failed; see $out/$name.txt"
    scp -q -o BatchMode=yes "$CLIENT_IP:/tmp/$name.json" "$out/$name.json"
}

# slo-probe on the client: fixed-rate GETs, one latency histogram per 100 ms
# tick, sent to scx_slo (T-slo) and logged for every variant.
start_probe() {
    client "pkill -x slo-probe 2>/dev/null; rm -f /tmp/probe.csv; \
        nohup '$PROBE_BIN' --server $SERVER_IP:$MC_PORT --report $SERVER_IP:$PROBE_PORT \
        --rate $PROBE_RATE --keys $MT_KEYS --log /tmp/probe.csv >/tmp/probe.err 2>&1 </dev/null &" \
        || die "could not start slo-probe on the client"
    PROBE_ON=1
    sleep 0.5
    client 'pgrep -x slo-probe >/dev/null' || die "slo-probe exited at once; see /tmp/probe.err on the client"
}

# stop_probe OUTDIR: stop it and copy its log into the run folder.
stop_probe() {
    [ -n "$PROBE_ON" ] || return 0
    client 'pkill -x slo-probe' 2>/dev/null || true
    PROBE_ON=""
    sleep 0.3
    scp -q -o BatchMode=yes "$CLIENT_IP:/tmp/probe.csv" "$1/probe.csv" 2>/dev/null || true
    scp -q -o BatchMode=yes "$CLIENT_IP:/tmp/probe.err" "$1/probe.err" 2>/dev/null || true
}

# write_meta VARIANT QPS REP EXPERIMENT [EXTRA_JSON_FIELDS], into $OUT.
write_meta() {
    local variant=$1 qps=$2 rep=$3 exp=$4 fields=${5:-} cpus=all
    [[ $variant == B2-cgroup || $variant == B5-fixedk ]] && cpus=$(batch_cpuset)
    cat >"$OUT/meta.json" <<EOF
{"variant": "$variant", "qps": $qps, "rep": $rep, "experiment": "$exp",
 "duration_s": $DURATION, "batch": "$BATCH", "batch_jobs": $BATCH_JOBS, "batch_cpus": "$cpus",
 "slo_us": $SLO_US, "sched_extra": "$SCHED_EXTRA", "probe_rate": $PROBE_RATE,
 "kernel": "$(uname -r)", "nproc": $(nproc), "git": "$(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo unknown)",
 "started": "$(date -Is)"$fields}
EOF
}

# Bring up one run point in $OUT: memcached, probe, scheduler, batch, settle.
setup_point() {
    local variant=$1
    start_memcached
    start_probe
    start_sched "$variant" "$OUT"
    start_batch "$variant" "$OUT"
    sleep "$SETTLE"
    if [ "$variant" = T-slo ]; then sleep "$SLO_SETTLE"; fi
    mark_measure_start
}

teardown_point() {
    stop_batch "$OUT"
    stop_probe "$OUT"
    stop_sched
    stop_memcached
}

cleanup_all() {
    stop_batch "${OUT:-/tmp}" 2>/dev/null || true
    stop_probe "${OUT:-/tmp}" 2>/dev/null || true
    [ -n "$SCHED_PID" ] && stop_sched || true
    stop_memcached
    pkill -x mpstat 2>/dev/null || true
}
