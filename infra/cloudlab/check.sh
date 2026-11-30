#!/usr/bin/env bash
# Sanity checks on the server before running experiments. Exits non-zero on
# the first failure.
set -euo pipefail
source "$(dirname "$0")/env.sh"

ok() { printf '  \033[32mok\033[0m   %s\n' "$*"; }
bad() { printf '  \033[31mFAIL\033[0m %s\n' "$*"; exit 1; }

echo "Server checks ($(hostname), $(uname -r), $(nproc) CPUs)"
[ -e /sys/kernel/sched_ext/state ] && ok "sched_ext present (state: $(cat /sys/kernel/sched_ext/state))" || bad "no /sys/kernel/sched_ext: wrong kernel"
[ "$(cat /sys/kernel/sched_ext/state)" = disabled ] && ok "no sched_ext scheduler loaded" || bad "a sched_ext scheduler is already loaded: $(cat /sys/kernel/sched_ext/root/ops 2>/dev/null)"
[ -x "$SCHED_BIN" ] && ok "scx_slo built" || bad "missing $SCHED_BIN: run setup-server.sh"
[ -x "$RUSTLAND_BIN" ] && ok "scx_rustland built" || bad "missing $RUSTLAND_BIN: run setup-server.sh"
[ -x "$EXT_EXEC" ] && ok "ext_exec built" || bad "missing $EXT_EXEC: run setup-server.sh"
command -v memcached >/dev/null && ok "memcached installed" || bad "memcached missing"
[ -d "$KBUILD_DIR" ] && ok "kernel-build batch source present" || bad "missing $KBUILD_DIR"
[ -f "$FFMPEG_INPUT" ] && ok "ffmpeg batch input present" || bad "missing $FFMPEG_INPUT"
ssh -o BatchMode=yes -o ConnectTimeout=5 "$CLIENT_IP" true 2>/dev/null \
    && ok "passwordless ssh to client $CLIENT_IP" \
    || bad "cannot ssh to $CLIENT_IP without a password (give the server its own key: see docs/CLOUDLAB.md step 2)"
ssh -o BatchMode=yes "$CLIENT_IP" 'command -v memtier_benchmark' >/dev/null \
    && ok "memtier_benchmark on client" || bad "memtier_benchmark missing on client: run setup-client.sh there"
source "$REPO/bench/config.sh"
ssh -o BatchMode=yes "$CLIENT_IP" "test -x '$PROBE_BIN'" \
    && ok "slo-probe on client ($PROBE_BIN)" || bad "slo-probe missing on client at $PROBE_BIN: run setup-client.sh there"

# Load scx_slo for 3 s to prove the whole path works.
# shellcheck disable=SC2024
sudo "$SCHED_BIN" >/tmp/scx_slo_check.log 2>&1 &
pid=$!
for _ in $(seq 30); do [ "$(cat /sys/kernel/sched_ext/state)" = enabled ] && break; sleep 0.1; done
state=$(cat /sys/kernel/sched_ext/state)
ops=$(cat /sys/kernel/sched_ext/root/ops 2>/dev/null || echo '?')
sudo kill -INT "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
[ "$state" = enabled ] && ok "scx_slo loads (ops: $ops)" || bad "scx_slo did not load; see /tmp/scx_slo_check.log"
"$EXT_EXEC" true && ok "ext_exec can set SCHED_EXT" || bad "ext_exec failed"

# T-slo path end to end: memcached, the probe on the client, scx_slo with
# the controller. Expect controller ticks in the log within a few seconds.
pkill -x memcached 2>/dev/null || true
memcached -p "$MC_PORT" -l "$SERVER_IP" -t 2 -m 64 -U 0 &
mc=$!
sleep 0.5
log_file=/tmp/scx_slo_ctrl_check.csv
rm -f "$log_file"
# shellcheck disable=SC2024
sudo "$SCHED_BIN" --slo-us 1000 --listen "$SERVER_IP:$PROBE_PORT" --ctrl-log "$log_file" \
    >/tmp/scx_slo_tslo_check.log 2>&1 &
pid=$!
for _ in $(seq 30); do [ "$(cat /sys/kernel/sched_ext/state)" = enabled ] && break; sleep 0.1; done
ssh -o BatchMode=yes "$CLIENT_IP" "'$PROBE_BIN' --server $SERVER_IP:$MC_PORT --report $SERVER_IP:$PROBE_PORT --duration 3 --rate 1000" 2>/dev/null || true
# The scheduler polls when it has tasks to dispatch; give it some.
"$EXT_EXEC" sh -c 'for i in $(seq 50); do sleep 0.01; done' || true
sudo kill -INT "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
kill "$mc" 2>/dev/null || true
ticks=$(( $(sudo cat "$log_file" 2>/dev/null | wc -l) - 1 ))
[ "$ticks" -gt 5 ] && ok "T-slo: controller received $ticks probe ticks" \
    || bad "T-slo: controller logged no ticks; see /tmp/scx_slo_tslo_check.log, $log_file and the firewall for UDP $PROBE_PORT"
echo "All checks passed."
