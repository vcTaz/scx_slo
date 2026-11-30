// SPDX-License-Identifier: GPL-2.0-only
//
// scx_slo: user-space sched_ext scheduler built on scx_rustland_core.
// Derived from scx_rlfifo (sched-ext/scx v1.1.4, Andrea Righi).
//
// Modes:
//
//   scx_slo                      B4-partial: SCHED_EXT tasks only, any CPU
//   scx_slo --cpus 12-19         B5-fixedk:  SCHED_EXT tasks only, confined to 8 CPUs
//   scx_slo --slo-us 300         T-slo:      the controller (crates/slo-ctrl) picks
//                                            how many of --cpus batch tasks get, and
//                                            their slice, from probe reports
//   scx_slo --full               every task (not used by the experiments)
//
// In T-slo mode, slo-probe on the client sends one latency histogram per
// tick over UDP (--listen). Each report advances the controller one step;
// the new CPU set and slice apply to every task dispatched afterwards. With
// no reports, nothing changes. --ctrl-log records every tick.
//
// Prints one CSV line of dispatch statistics per second on stdout. Watch
// `congested`: tasks that overflow the user-space queue go to the shared
// DSQ and can run on any CPU, escaping --cpus (TAXONOMY R-overflow).

mod bpf_skel;
pub use bpf_skel::*;
pub mod bpf_intf;

#[rustfmt::skip]
mod bpf;

use std::mem::MaybeUninit;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use bpf::*;
use clap::Parser;
use libbpf_rs::OpenObject;
use scx_utils::UserExitInfo;
use scx_utils::libbpf_clap_opts::LibbpfOpts;
use slo_ctrl::{Config as CtrlConfig, Driver, Receiver};

#[derive(Parser, Debug, Clone)]
#[command(version, about = "scx_slo: SLO-aware sched_ext scheduler")]
struct Opts {
    /// Schedule every task. Default is partial mode: only tasks whose policy
    /// is SCHED_EXT (start them with tools/ext_exec); the rest stay on EEVDF.
    #[arg(long)]
    full: bool,

    /// CPUs that sched_ext tasks may run on, e.g. "12-19" or "0,2,4-7".
    /// Default: all CPUs.
    #[arg(long)]
    cpus: Option<String>,

    /// Time slice for dispatched tasks, in microseconds.
    #[arg(long, default_value_t = 5000)]
    slice_us: u64,

    /// Let the BPF side dispatch waking tasks straight to idle CPUs without
    /// asking user space. Faster, but bypasses --cpus, so it is refused
    /// together with --cpus.
    #[arg(long)]
    builtin_idle: bool,

    /// Enable the SLO controller with this p99 target, in microseconds.
    /// Batch tasks start on --k-min of --cpus at the shortest slice and earn
    /// CPUs back while the probe's p99 stays low. --slice-us is ignored.
    #[arg(long)]
    slo_us: Option<u64>,

    /// UDP address to receive slo-probe reports on (T-slo mode).
    #[arg(long, default_value = "0.0.0.0:7777")]
    listen: String,

    /// Write one CSV line per controller tick here (T-slo mode).
    #[arg(long)]
    ctrl_log: Option<PathBuf>,

    /// Restrict when short-window p99 exceeds this fraction of the SLO.
    #[arg(long, default_value_t = 0.9)]
    high_frac: f64,

    /// Give CPU back only while long-window p99 is below this fraction.
    #[arg(long, default_value_t = 0.7)]
    low_frac: f64,

    /// Each cut multiplies CPUs and slice by this.
    #[arg(long, default_value_t = 0.5)]
    cut_factor: f64,

    /// Fewest CPUs batch tasks are ever confined to.
    #[arg(long, default_value_t = 1)]
    k_min: u32,

    #[arg(long, default_value_t = 500)]
    slice_min_us: u64,

    #[arg(long, default_value_t = 20_000)]
    slice_max_us: u64,

    /// Ticks after a cut during which nothing is given back.
    #[arg(long, default_value_t = 5)]
    hold_ticks: u32,

    /// Calm ticks per recovery step.
    #[arg(long, default_value_t = 3)]
    recover_every_ticks: u32,

    /// Short and long p99 windows, in ticks.
    #[arg(long, default_value_t = 3)]
    short_ticks: usize,

    #[arg(long, default_value_t = 20)]
    long_ticks: usize,

    /// A window with fewer requests than this reports no p99.
    #[arg(long, default_value_t = 100)]
    min_samples: u64,
}

impl Opts {
    /// The controller and its socket, for T-slo mode.
    fn receiver(&self, pool: &[i32]) -> Result<Option<Receiver>> {
        let Some(slo_us) = self.slo_us else {
            return Ok(None);
        };
        let mut cfg = CtrlConfig::with_k_max(pool.len() as u32);
        cfg.slo_ns = slo_us * 1000;
        cfg.high_frac = self.high_frac;
        cfg.low_frac = self.low_frac;
        cfg.cut_factor = self.cut_factor;
        cfg.k_min = self.k_min.min(pool.len() as u32);
        cfg.slice_min_ns = self.slice_min_us * 1000;
        cfg.slice_max_ns = self.slice_max_us * 1000;
        cfg.hold_ticks = self.hold_ticks;
        cfg.recover_every_ticks = self.recover_every_ticks;
        if self.short_ticks == 0 || self.short_ticks > self.long_ticks {
            bail!("need 1 <= --short-ticks <= --long-ticks");
        }
        let driver = Driver::new(cfg, self.short_ticks, self.long_ticks, self.min_samples)
            .map_err(|e| anyhow::anyhow!("invalid controller settings: {e:?}"))?;
        let rx = Receiver::bind(
            &self.listen,
            driver,
            pool.to_vec(),
            self.ctrl_log.as_deref(),
        )
        .with_context(|| format!("listening for probe reports on {}", self.listen))?;
        Ok(Some(rx))
    }
}

struct Scheduler<'a> {
    bpf: BpfScheduler<'a>,
    nr_cpus: usize,
    /// T-slo mode: probe reports in, CPU set and slice out.
    ctrl: Option<&'a mut Receiver>,
    /// allowed[cpu] is true if sched_ext tasks may run there.
    allowed: Vec<bool>,
    allowed_list: Vec<i32>,
    confined: bool,
    next_rr: usize,
    slice_ns: u64,
}

impl<'a> Scheduler<'a> {
    fn init(
        opts: &Opts,
        cpus: &[i32],
        nr_cpus: usize,
        ctrl: Option<&'a mut Receiver>,
        open_object: &'a mut MaybeUninit<OpenObject>,
    ) -> Result<Self> {
        let slice_ns = opts.slice_us * 1000;
        let bpf = BpfScheduler::init(
            open_object,
            LibbpfOpts::default().into_bpf_open_opts(),
            0,                 // exit_dump_len: default
            !opts.full,        // partial: only SCHED_EXT tasks
            false,             // debug
            opts.builtin_idle, // builtin_idle: off so every task goes through pick_cpu
            false,             // numa_local
            slice_ns,          // default slice for tasks the BPF side dispatches itself
            "slo",
        )?;
        let mut sched = Self {
            bpf,
            nr_cpus,
            ctrl,
            confined: false,
            allowed: Vec::new(),
            allowed_list: Vec::new(),
            next_rr: 0,
            slice_ns,
        };
        let levers = sched.ctrl.as_ref().map(|c| {
            let (set, slice) = c.levers();
            (set.to_vec(), slice)
        });
        match levers {
            Some((set, slice)) => sched.set_levers(&set, slice),
            None => sched.set_levers(cpus, slice_ns),
        }
        Ok(sched)
    }

    /// Confine future dispatches to `cpus` with time slice `slice_ns`.
    /// Tasks already running finish their current slice where they are.
    fn set_levers(&mut self, cpus: &[i32], slice_ns: u64) {
        self.allowed.clear();
        self.allowed.resize(self.nr_cpus, false);
        for &c in cpus {
            self.allowed[c as usize] = true;
        }
        self.allowed_list.clear();
        self.allowed_list.extend_from_slice(cpus);
        self.confined = cpus.len() < self.nr_cpus;
        self.next_rr = 0;
        self.slice_ns = slice_ns;
    }

    /// T-slo: apply any probe reports that arrived since the last call.
    fn poll_ctrl(&mut self) {
        let Some(ctrl) = self.ctrl.as_mut() else {
            return;
        };
        if !ctrl.poll() {
            return;
        }
        let (set, slice) = ctrl.levers();
        // Copy out to end the borrow of ctrl; at most nr_cpus entries.
        let set = set.to_vec();
        self.set_levers(&set, slice);
    }

    fn is_allowed(&self, cpu: i32) -> bool {
        cpu >= 0 && self.allowed.get(cpu as usize).copied().unwrap_or(false)
    }

    /// Choose the CPU for a task: an idle allowed CPU if there is one, else
    /// the task's previous CPU if allowed (cache-warm), else round-robin
    /// over the allowed set. Unconfined, any idle CPU or the first free one.
    fn pick_cpu(&mut self, task: &QueuedTask) -> i32 {
        let idle = self.bpf.select_cpu(task.pid, task.cpu, task.flags);
        if !self.confined {
            return if idle >= 0 { idle } else { RL_CPU_ANY };
        }
        if self.is_allowed(idle) {
            return idle;
        }
        if self.is_allowed(task.cpu) {
            return task.cpu;
        }
        self.next_rr = (self.next_rr + 1) % self.allowed_list.len();
        self.allowed_list[self.next_rr]
    }

    fn dispatch_tasks(&mut self) {
        while let Ok(Some(task)) = self.bpf.dequeue_task() {
            let mut dispatched = DispatchedTask::new(&task);
            dispatched.cpu = self.pick_cpu(&task);
            dispatched.slice_ns = self.slice_ns;
            if let Err(e) = self.bpf.dispatch_task(&dispatched) {
                eprintln!("dispatch of pid {} failed: {e}", task.pid);
            }
        }
        // Sleeps until more tasks need scheduling.
        self.bpf.notify_complete(0);
    }

    fn print_stats(&mut self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        // Each counter accessor borrows self.bpf mutably: read them one at a time.
        let b = &mut self.bpf;
        let counters = [
            *b.nr_user_dispatches_mut(),
            *b.nr_kernel_dispatches_mut(),
            *b.nr_cancel_dispatches_mut(),
            *b.nr_bounce_dispatches_mut(),
            *b.nr_failed_dispatches_mut(),
            *b.nr_sched_congested_mut(),
            *b.nr_queued_mut(),
            *b.nr_scheduled_mut(),
        ];
        let [
            user,
            kernel,
            cancel,
            bounce,
            failed,
            congested,
            queued,
            scheduled,
        ] = counters;
        println!(
            "{now:.3},{user},{kernel},{cancel},{bounce},{failed},{congested},{queued},{scheduled},{},{}",
            self.allowed_list.len(),
            self.slice_ns / 1000,
        );
    }

    fn run(&mut self) -> Result<UserExitInfo> {
        let mut last = Instant::now();
        while !self.bpf.exited() {
            self.poll_ctrl();
            self.dispatch_tasks();
            if last.elapsed().as_secs() >= 1 {
                self.print_stats();
                last = Instant::now();
            }
        }
        self.bpf.shutdown_and_report()
    }
}

/// Parse "0-3,8,10-11" into sorted, deduplicated CPU ids below `nr_cpus`.
fn parse_cpu_list(s: &str, nr_cpus: usize) -> Result<Vec<i32>> {
    let mut cpus = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (lo, hi) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse::<usize>()?, b.trim().parse::<usize>()?),
            None => {
                let c = part
                    .parse::<usize>()
                    .with_context(|| format!("bad CPU '{part}'"))?;
                (c, c)
            }
        };
        if lo > hi || hi >= nr_cpus {
            bail!("CPU range '{part}' is invalid for {nr_cpus} CPUs");
        }
        cpus.extend((lo..=hi).map(|c| c as i32));
    }
    cpus.sort_unstable();
    cpus.dedup();
    if cpus.is_empty() {
        bail!("empty CPU list '{s}'");
    }
    Ok(cpus)
}

fn main() -> Result<()> {
    let opts = Opts::parse();
    if opts.builtin_idle && (opts.cpus.is_some() || opts.slo_us.is_some()) {
        bail!(
            "--builtin-idle lets tasks escape the CPU limit; it cannot be combined with --cpus or --slo-us"
        );
    }
    if opts.slice_us == 0 {
        bail!("--slice-us must be positive");
    }
    let nr_cpus = libbpf_rs::num_possible_cpus().context("counting CPUs")?;
    let cpus = match &opts.cpus {
        Some(s) => parse_cpu_list(s, nr_cpus)?,
        None => (0..nr_cpus as i32).collect(),
    };

    // Bind the probe socket and open the log before init() (R-seccomp).
    let mut ctrl = opts.receiver(&cpus)?;

    println!(
        "# scx_slo mode={} cpus={} slice_us={} builtin_idle={} slo_us={} listen={}",
        if opts.full { "full" } else { "partial" },
        opts.cpus.as_deref().unwrap_or("all"),
        opts.slice_us,
        opts.builtin_idle,
        opts.slo_us.map_or("off".to_string(), |v| v.to_string()),
        if ctrl.is_some() {
            opts.listen.as_str()
        } else {
            "-"
        },
    );
    println!(
        "unix_s,user_dispatches,kernel_dispatches,cancel,bounce,failed,congested,queued,scheduled,cpus,slice_us"
    );

    // Everything above runs before init(): init() locks memory and installs
    // a seccomp filter that blocks new mmaps (TAXONOMY R-seccomp).
    let mut open_object = MaybeUninit::uninit();
    loop {
        let mut sched = Scheduler::init(&opts, &cpus, nr_cpus, ctrl.as_mut(), &mut open_object)?;
        if !sched.run()?.should_restart() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_cpu_list;

    #[test]
    fn parses_cpu_lists() {
        assert_eq!(parse_cpu_list("0-3", 8).unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(parse_cpu_list("5, 1-2,2", 8).unwrap(), vec![1, 2, 5]);
        assert!(parse_cpu_list("6-9", 8).is_err());
        assert!(parse_cpu_list("3-1", 8).is_err());
        assert!(parse_cpu_list("", 8).is_err());
        assert!(parse_cpu_list("x", 8).is_err());
    }
}
