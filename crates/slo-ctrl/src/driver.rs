//! Windows + controller, advanced by one probe report at a time.
//!
//! Each report is one tick. A gap in sequence numbers (lost datagrams) is
//! filled with empty ticks, so the windows keep covering the same span of
//! time. A duplicate or reordered report is dropped. A sequence number that
//! goes backwards by more than a window means the probe restarted, and is
//! accepted as a new start.
//!
//! No report, no tick: if the probe dies, the levers stay where they are.

use crate::controller::{step, Config, ConfigError, Observation, State};
use crate::window::{Histogram, Windows};
use crate::wire::TickReport;

pub struct Driver {
    cfg: Config,
    state: State,
    windows: Windows,
    long_ticks: usize,
    last_seq: Option<u32>,
    /// Reports applied.
    pub ticks: u64,
    /// Ticks inferred lost from sequence gaps.
    pub lost: u64,
}

/// What one report did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickOutcome {
    pub seq: u32,
    /// Requests in this tick's histogram.
    pub samples: u64,
    pub obs: Observation,
    pub state: State,
    /// `k` or the slice changed.
    pub changed: bool,
}

impl Driver {
    pub fn new(
        cfg: Config,
        short_ticks: usize,
        long_ticks: usize,
        min_samples: u64,
    ) -> Result<Self, ConfigError> {
        cfg.validate()?;
        Ok(Self {
            state: State::initial(&cfg),
            cfg,
            windows: Windows::new(short_ticks, long_ticks, min_samples),
            long_ticks,
            last_seq: None,
            ticks: 0,
            lost: 0,
        })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Apply one report. `None` if it was a duplicate or arrived out of order.
    pub fn on_report(&mut self, report: TickReport) -> Option<TickOutcome> {
        if let Some(last) = self.last_seq {
            if report.seq == last {
                return None;
            }
            if report.seq < last {
                let back = last - report.seq;
                if back as usize <= self.long_ticks {
                    return None; // reordered
                }
                // Probe restarted: treat as a fresh sequence.
            } else {
                let gap = (report.seq - last - 1) as usize;
                self.lost += gap as u64;
                for _ in 0..gap.min(self.long_ticks) {
                    self.windows.push(Histogram::new());
                }
            }
        }
        self.last_seq = Some(report.seq);

        let samples = report.hist.total();
        self.windows.push(report.hist);
        let obs = self.windows.observation();
        let next = step(&self.cfg, &self.state, obs);
        let changed = next.k != self.state.k || next.slice_ns != self.state.slice_ns;
        self.state = next;
        self.ticks += 1;
        Some(TickOutcome {
            seq: report.seq,
            samples,
            obs,
            state: next,
            changed,
        })
    }
}

/// The CPUs batch tasks may use when the controller allows `k` of `pool`:
/// the highest-numbered `k`, matching the static split in bench/config.sh.
/// `pool` must be sorted; `k` is clamped to `1..=pool.len()`.
pub fn allowed_cpus(pool: &[i32], k: u32) -> &[i32] {
    let k = (k as usize).clamp(1, pool.len().max(1)).min(pool.len());
    &pool[pool.len() - k..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::Mode;

    fn hist(latency_ns: u64, n: u64) -> Histogram {
        let mut h = Histogram::new();
        for _ in 0..n {
            h.record(latency_ns);
        }
        h
    }

    fn driver() -> Driver {
        let mut cfg = Config::with_k_max(8);
        cfg.slo_ns = 500_000;
        Driver::new(cfg, 3, 20, 100).unwrap()
    }

    fn report(seq: u32, latency_ns: u64) -> TickReport {
        TickReport {
            seq,
            hist: hist(latency_ns, 200),
        }
    }

    #[test]
    fn calm_reports_give_cores_back() {
        let mut d = driver();
        assert_eq!(d.state().k, 1);
        for seq in 0..40 {
            d.on_report(report(seq, 100_000));
        }
        assert_eq!(d.state().k, 8);
        assert!(d.state().slice_ns > 500_000);
    }

    #[test]
    fn high_latency_cuts() {
        let mut d = driver();
        for seq in 0..40 {
            d.on_report(report(seq, 100_000));
        }
        let before = *d.state();
        let out = d.on_report(report(40, 2_000_000)).unwrap();
        assert!(out.changed);
        assert_eq!(out.state.mode, Mode::Restrict);
        assert!(out.state.k < before.k);
    }

    #[test]
    fn duplicates_and_reordering_are_dropped() {
        let mut d = driver();
        assert!(d.on_report(report(5, 100_000)).is_some());
        assert!(d.on_report(report(5, 100_000)).is_none());
        assert!(d.on_report(report(3, 100_000)).is_none());
        assert_eq!(d.ticks, 1);
    }

    #[test]
    fn gaps_count_as_lost_and_restart_is_accepted() {
        let mut d = driver();
        d.on_report(report(100, 100_000));
        d.on_report(report(104, 100_000));
        assert_eq!(d.lost, 3);
        // Probe restarted from 0.
        assert!(d.on_report(report(0, 100_000)).is_some());
        assert_eq!(d.ticks, 3);
    }

    #[test]
    fn empty_reports_hold() {
        let mut d = driver();
        for seq in 0..40 {
            let out = d
                .on_report(TickReport {
                    seq,
                    hist: Histogram::new(),
                })
                .unwrap();
            assert!(!out.changed);
        }
        assert_eq!(d.state().k, 1);
    }

    #[test]
    fn allowed_cpus_takes_the_top_k() {
        let pool = [0, 1, 2, 3, 4, 5, 6, 7];
        assert_eq!(allowed_cpus(&pool, 3), &[5, 6, 7]);
        assert_eq!(allowed_cpus(&pool, 0), &[7]);
        assert_eq!(allowed_cpus(&pool, 99), &pool);
        assert_eq!(allowed_cpus(&[], 2), &[] as &[i32]);
    }
}
