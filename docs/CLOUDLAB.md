# Running the experiments on CloudLab

From an empty CloudLab account to measured baselines, the adaptive scheduler
(`T-slo`), a load sweep and a burst test. Expect about 1.5 hours to the first
results, mostly builds and one reboot.

> **Not yet run on CloudLab.** The scripts were written against the
> sched-ext/scx v1.1.4 and memtier_benchmark 2.5.2 sources and pass
> shellcheck. The controller, probe and parser are unit-tested, and the
> scheduler's Rust type-checks against stubs of the v1.1.4 bindings
> (`scheduler/typecheck/typecheck.sh`), but scx_slo has never been compiled
> with its BPF part or loaded. The first real run will probably need small
> fixes. Note what breaks and fix it in the repo.

## Short on time?

The minimum session for the presentation, about 2.5 hours after the
experiment is ready: steps 1–6 (setup, peak, W1 check with `T-slo`), the
short sweep and one burst run in step 7, then step 8.

## What runs where

| Node | LAN IP | Runs |
| --- | --- | --- |
| `server` | 10.10.1.1 | memcached, batch jobs (kernel build + ffmpeg), sched_ext schedulers, all `bench/` scripts |
| `client` | 10.10.1.2 | memtier_benchmark and `slo-probe`, driven from the server over ssh |

| Variant | Batch jobs run as | Scheduler loaded |
| --- | --- | --- |
| `B0-alone` | (none) | none |
| `B1-eevdf` | normal tasks, all CPUs | none |
| `B2-cgroup` | normal tasks in a systemd scope with `AllowedCPUs` = top `BATCH_K` CPUs | none |
| `B3-rustland` | normal tasks | stock `scx_rustland` (schedules everything, memcached included) |
| `B4-partial` | SCHED_EXT via `tools/ext_exec` | `scx_slo` partial mode, all CPUs |
| `B5-fixedk` | SCHED_EXT via `tools/ext_exec` | `scx_slo --cpus` = top `BATCH_K` CPUs |
| `T-slo` | SCHED_EXT via `tools/ext_exec` | `scx_slo --slo-us $SLO_US`: the controller picks how many CPUs (top `k` of all) and what slice batch tasks get |

`BATCH_K` defaults to half the CPUs (`bench/config.sh`).

How `T-slo` works: `slo-probe` on the client sends 4000 GETs/s to memcached
on a fixed schedule and measures each from its scheduled send time. Every
100 ms it sends that tick's latency histogram to scx_slo over UDP port 7777.
scx_slo runs the controller (`crates/slo-ctrl`) once per report and applies
the new CPU set and slice to every batch task it dispatches afterwards. It
starts at 1 CPU and the shortest slice and earns capacity back, so `T-slo`
runs get `SLO_SETTLE` (20 s) of extra settling: the ramp from one CPU takes about
0.3 s per CPU plus 3 s to grow the slice. The probe runs for every
variant, so all of them get the same per-tick latency record (`probe.csv`).

## 1. Start an experiment

1. CloudLab → **Experiments → Create Experiment Profile → Git Repo**, and enter
   `https://github.com/vcTaz/scx_slo`. CloudLab reads `profile.py` from the repo
   root (the repo is public). Alternatively, paste
   `profile.py` into a new profile's editor.
2. **Instantiate** it. Defaults are 2 × `xl170` (Utah), Ubuntu 24.04, 100 GB
   at `/mydata`. If no xl170s are free, try `c220g5` (Wisconsin), which has more CPUs.
3. Extend the experiment to cover your session (the default is a few hours).

## 2. Get the code onto both nodes

The server drives the client over ssh for the whole run, so give it its own
key. Agent forwarding (`ssh -A`) is not enough: the bench scripts lose it as
soon as you detach tmux and close your laptop. Once, from your laptop:

```sh
ssh <you>@<server-hostname> "ssh-keygen -q -t ed25519 -N '' -f ~/.ssh/id_ed25519 <<<n >/dev/null; cat ~/.ssh/id_ed25519.pub" \
  | ssh <you>@<client-hostname> 'cat >> ~/.ssh/authorized_keys'
ssh <you>@<server-hostname> 'ssh -o StrictHostKeyChecking=accept-new 10.10.1.2 true && echo ok'
```

Hostnames are on the experiment's List View.

On **both** nodes, at the **same path** (the server starts the probe at
`~/scx_slo/target/release/slo-probe` on the client):

```sh
git clone https://github.com/vcTaz/scx_slo ~/scx_slo
# private repo or unpushed changes: rsync -a ./ <you>@<node>:~/scx_slo/ from your laptop
```

## 3. Set up the client (about 10 min: memtier_benchmark, Rust, slo-probe)

```sh
ssh <you>@<client-hostname>
~/scx_slo/infra/cloudlab/setup-client.sh
```

## 4. Set up the server (about 30–45 min, one reboot)

```sh
~/scx_slo/infra/cloudlab/setup-server.sh   # installs a sched_ext kernel, then says to reboot
sudo reboot
# log back in
~/scx_slo/infra/cloudlab/setup-server.sh   # builds scx_rustland, scx_slo, ext_exec; fetches batch inputs
~/scx_slo/infra/cloudlab/check.sh          # every line must say ok
```

If the first run stops with "lacks CONFIG_SCHED_CLASS_EXT", run
`infra/cloudlab/build-kernel.sh` (20–40 min), reboot, and continue.

**Once `check.sh` passes, snapshot the server:** in the experiment page, choose
the server node → **Create Disk Image**. Later experiments can then use that
image and skip step 4 (set the profile's `image` parameter to it).

Commit `scheduler/Cargo.lock` if the build changed it.

## 5. Find the peak and pick the SLO (about 4 min)

```sh
cd ~/scx_slo && bench/peak.sh
```

This measures memcached's maximum throughput alone, then p99 at 20–90% of it.
It saves the peak to `results/peak_qps.txt` and sets the SLO in
`results/slo_us.txt` to memcached's own p99 at 80% of peak: what it achieves
alone near its knee. To choose another value, edit that file (or set
`SLO_US=` for one run). Re-run the simulator with it if you want matching
simulated figures: `analysis/plot_sim.py --slo-us`.

## 6. The W1 check (about 8 min)

```sh
bench/w1_check.sh          # B0, B1, B4, B5, T-slo at 50% of peak
```

How to read it (TAXONOMY `R-class`):

- **B4 p99 ≈ B0 p99:** EEVDF beats sched_ext on contended CPUs, so partial
  mode alone protects memcached. scx_slo's value then has to come from batch
  throughput and SMT/cache interference.
- **B4 p99 ≈ B1 p99, or worse:** the controller has real work to do.
- **B5 vs B4:** what a static core split buys without feedback.
- **`sched_congested` above 0 for B5:** tasks escaped `--cpus` through the
  shared DSQ (`R-overflow`). Report it.
- **T-slo:** `slo_ok_pct` (share of 100 ms ticks within the SLO) should be
  near 100, with batch output well above `B2-cgroup`'s. `ctrl_mean_k` and
  `ctrl_k_changes_min` show what the controller did. If `ctrl.csv` is empty,
  the reports did not arrive (see Troubleshooting).

## 7. Sweeps and the burst test

Run these under tmux so they survive a dropped ssh (`tmux new -s exp`).

```sh
# Short sweep (about 35 min): 4 variants × 3 loads × 2 reps
VARIANTS="B1-eevdf B2-cgroup B5-fixedk T-slo" LOADS="30 50 70" REPS=2 bench/sweep.sh

# Burst (about 7 min): 30% -> 85% -> 30% of peak for 30/40/30 s
bench/burst.sh                                   # B1-eevdf, B2-cgroup, T-slo

# Full E-sweep (about 5 h): all 7 variants, 10–90%, 5 reps
bench/sweep.sh
```

`sweep.sh` and `burst.sh` skip runs that already have results, so re-running
resumes.

### Tuning T-slo without rebuilding

Every controller setting is a scx_slo flag; pass them with `SCHED_EXTRA`.
Use a separate `EXP` per setting so results don't mix. The simulator's
findings (docs/SIMULATION.md) suggest what to try:

```sh
# Over-cutting at high load: gentler cuts
SCHED_EXTRA="--cut-factor 0.7" EXP=tune-cut VARIANTS=T-slo LOADS="50 70 90" REPS=1 bench/sweep.sh
# Slow recovery at moderate load: narrower hysteresis band
SCHED_EXTRA="--low-frac 0.8" EXP=tune-band VARIANTS=T-slo LOADS="40 60" REPS=1 bench/sweep.sh
```

Other flags: `--high-frac`, `--k-min`, `--slice-min-us`, `--slice-max-us`,
`--hold-ticks`, `--recover-every-ticks`, `--short-ticks`, `--long-ticks`,
`--min-samples` (see `scx_slo --help`).

## 8. Bring results home

From your laptop:

```sh
rsync -a <you>@<server-hostname>:scx_slo/results/ ./results/
python3 analysis/parse_runs.py results/w1
.venv/bin/python analysis/plot_runs.py sweep results/sweep   # results/sweep/plots/sweep.{png,pdf}
.venv/bin/python analysis/plot_runs.py burst results/burst   # plots + burst_summary_rep1.csv
```

The sweep figure shows memtier p99, time within the SLO, and batch output
relative to EEVDF at the same load. The burst figure shows per-tick p99 for
each variant and, for `T-slo`, the controller's CPUs and slice over time; the
summary gives ticks over the SLO during the burst and the time until p99 is
back under it (the reaction time, `E-react`).

## One run by hand

```sh
bench/run.sh B5-fixedk 60000 1 adhoc                 # VARIANT QPS REP [EXPERIMENT]
DURATION=20 BATCH=kbuild BATCH_K=4 bench/run.sh B5-fixedk 60000 1 adhoc
```

Each run folder (`results/EXP/VARIANT/qpsN/repR/`) holds `meta.json`,
`memtier.json`/`memtier.txt` (latency, throughput), `probe.csv` (probe p50,
p99, p99.9 per 100 ms tick), `batch.json` (object files compiled and frames
encoded during the measured interval), `mpstat.txt` (CPU use), for scheduler
variants `sched.csv` (dispatch statistics, CPU count and slice per second)
and `sched.err`, and for `T-slo` `ctrl.csv` (the controller's input and
output every tick).

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `check.sh`: cannot ssh to client | Redo the key step in section 2; on the server, `ssh -o BatchMode=yes 10.10.1.2 true` must work |
| sched_ext state stays `enabled` after a crash | `sudo pkill -INT scx_slo scx_rustland`; the kernel also unloads a stalled scheduler by itself |
| `ext_exec: Invalid argument` | Kernel without sched_ext; check `uname -r` and `/sys/kernel/sched_ext` |
| Batch numbers are 0 | Look at `kbuild.log` / `ffmpeg.log` in the run folder |
| `B5-fixedk` p99 looks like `B1` | Check `sched_congested` in `sched.csv`: overflowing tasks run on any CPU |
| `memtier.json` missing | Look at `memtier.txt`; the client may not reach `10.10.1.1:11211` |
| `slo-probe exited at once` | `cat /tmp/probe.err` on the client; check `PROBE_BIN` points at the built binary |
| `T-slo`: `ctrl.csv` has only a header | Reports are not arriving: `sudo ss -ulpn \| grep 7777` on the server; `sudo tcpdump -ni any udp port 7777` while a run is going |
| `T-slo`: k never rises above 1 | p99 never drops below `low_frac` × SLO, or too few samples: check `p99_long_us` in `ctrl.csv`; raise the SLO or `--low-frac` |
| Is it the probe or the scheduler? | Run the controller alone, without sched_ext: `cargo run --release -p slo-ctrl --example listen -- --slo-us 300 --cpus $(nproc) --listen 10.10.1.1:7778 --log /tmp/ctrl.csv` and point a probe at port 7778 |
| scx_slo fails to build | Fix the error, and run `scheduler/typecheck/typecheck.sh` on your laptop before pushing |
