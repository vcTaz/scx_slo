//! Run-time glue for the scheduler: a non-blocking UDP socket that receives
//! probe reports, a [`Driver`], and an optional per-tick CSV log.
//!
//! Create it before the scheduler's `init()`, which locks memory and
//! installs a seccomp filter (TAXONOMY R-seccomp). After that, [`Receiver::poll`]
//! only reads from the socket and writes to an already-open file.

use std::fs::File;
use std::io::{self, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::controller::Mode;
use crate::driver::{allowed_cpus, Driver, TickOutcome};
use crate::wire::{decode, MAX_DATAGRAM};

/// Header of the per-tick log written by [`Receiver`].
pub const LOG_HEADER: &str = "unix_s,seq,samples,p99_short_us,p99_long_us,mode,k,slice_us\n";

pub struct Receiver {
    sock: UdpSocket,
    buf: Vec<u8>,
    driver: Driver,
    pool: Vec<i32>,
    log: Option<File>,
    /// Datagrams that failed to decode.
    pub bad: u64,
}

impl Receiver {
    /// `pool`: sorted CPUs batch tasks may ever use; the driver's `k_max`
    /// must not exceed its length.
    pub fn bind(
        addr: impl ToSocketAddrs,
        driver: Driver,
        pool: Vec<i32>,
        log_path: Option<&Path>,
    ) -> io::Result<Self> {
        if pool.is_empty() || driver.config().k_max as usize > pool.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "k_max must be between 1 and the number of pool CPUs",
            ));
        }
        let sock = UdpSocket::bind(addr)?;
        sock.set_nonblocking(true)?;
        let log = match log_path {
            Some(p) => {
                let mut f = File::create(p)?;
                f.write_all(LOG_HEADER.as_bytes())?;
                Some(f)
            }
            None => None,
        };
        Ok(Self {
            sock,
            buf: vec![0; MAX_DATAGRAM + 1],
            driver,
            pool,
            log,
            bad: 0,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    pub fn driver(&self) -> &Driver {
        &self.driver
    }

    /// CPUs batch tasks may use now, and their slice.
    pub fn levers(&self) -> (&[i32], u64) {
        let s = self.driver.state();
        (allowed_cpus(&self.pool, s.k), s.slice_ns)
    }

    /// Apply every report waiting on the socket. True if the levers changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            let n = match self.sock.recv(&mut self.buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // ICMP errors and the like: nothing to apply.
                Err(_) => break,
            };
            let report = match decode(&self.buf[..n]) {
                Ok(r) => r,
                Err(_) => {
                    self.bad += 1;
                    continue;
                }
            };
            if let Some(out) = self.driver.on_report(report) {
                changed |= out.changed;
                self.write_log(&out);
            }
        }
        changed
    }

    fn write_log(&mut self, out: &TickOutcome) {
        let Some(f) = self.log.as_mut() else { return };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let us = |v: Option<u64>| {
            v.map(|ns| format!("{:.1}", ns as f64 / 1000.0))
                .unwrap_or_default()
        };
        let mode = match out.state.mode {
            Mode::Restrict => "restrict",
            Mode::Hold => "hold",
            Mode::Recover => "recover",
        };
        let line = format!(
            "{now:.3},{},{},{},{},{mode},{},{}\n",
            out.seq,
            out.samples,
            us(out.obs.p99_short_ns),
            us(out.obs.p99_long_ns),
            out.state.k,
            out.state.slice_ns / 1000,
        );
        // A failed log write must not stop the scheduler.
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::Config;
    use crate::window::Histogram;
    use crate::wire::encode;
    use std::time::{Duration, Instant};

    fn hist(latency_ns: u64, n: u64) -> Histogram {
        let mut h = Histogram::new();
        for _ in 0..n {
            h.record(latency_ns);
        }
        h
    }

    fn poll_until(rx: &mut Receiver, ticks: u64) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while rx.driver().ticks < ticks && Instant::now() < deadline {
            rx.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn reports_over_udp_move_the_levers() {
        let mut cfg = Config::with_k_max(4);
        cfg.slo_ns = 500_000;
        let driver = Driver::new(cfg, 3, 20, 100).unwrap();
        let dir = std::env::temp_dir().join(format!("slo-rx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("ctrl.csv");
        let mut rx = Receiver::bind("127.0.0.1:0", driver, vec![4, 5, 6, 7], Some(&log)).unwrap();
        assert_eq!(rx.levers(), (&[7][..], 500_000));

        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = rx.local_addr().unwrap();
        tx.send_to(b"garbage", to).unwrap();
        for seq in 0..30 {
            tx.send_to(&encode(seq, &hist(100_000, 200)), to).unwrap();
        }
        poll_until(&mut rx, 30);
        assert_eq!(rx.bad, 1);
        assert_eq!(rx.levers().0, &[4, 5, 6, 7]);

        tx.send_to(&encode(30, &hist(5_000_000, 200)), to).unwrap();
        poll_until(&mut rx, 31);
        assert!(rx.levers().0.len() < 4);

        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with(LOG_HEADER));
        assert_eq!(text.lines().count(), 32);
        assert!(text.lines().last().unwrap().contains(",restrict,"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_k_max_beyond_pool() {
        let driver = Driver::new(Config::with_k_max(8), 3, 20, 100).unwrap();
        assert!(Receiver::bind("127.0.0.1:0", driver, vec![0, 1], None).is_err());
    }
}
