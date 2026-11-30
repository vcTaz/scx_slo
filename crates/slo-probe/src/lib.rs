//! memcached latency probe (`PROBE` in docs/TAXONOMY.md, socket variant).
//!
//! Runs on the client node. `conns` connections each send `get` requests at
//! a fixed share of `rate`, on a fixed schedule. Latency is measured from the
//! *scheduled* send time, so a stalled server shows up as latency instead of
//! as fewer samples (no coordinated omission). Every tick, the histogram of
//! that tick's latencies goes to the scheduler as one UDP datagram
//! ([`slo_ctrl::wire`]) and, optionally, one line of a CSV log.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slo_ctrl::wire::encode;
use slo_ctrl::Histogram;

#[derive(Clone, Debug)]
pub struct ProbeConfig {
    /// memcached address, e.g. 10.10.1.1:11211.
    pub server: String,
    /// Where scx_slo listens for reports, e.g. 10.10.1.1:7777.
    pub report: String,
    /// Total requests per second over all connections.
    pub rate: f64,
    pub conns: usize,
    pub tick: Duration,
    /// Keys are `{key_prefix}1` ..= `{key_prefix}{keys}`, memtier's naming.
    pub keys: u64,
    pub key_prefix: String,
    /// Stop after this long; `None` runs until `stop` is set.
    pub duration: Option<Duration>,
    pub log: Option<PathBuf>,
    /// Per-request socket timeout.
    pub timeout: Duration,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            server: "10.10.1.1:11211".into(),
            report: "10.10.1.1:7777".into(),
            rate: 4000.0,
            conns: 4,
            tick: Duration::from_millis(100),
            keys: 100_000,
            key_prefix: "memtier-".into(),
            duration: None,
            log: None,
            timeout: Duration::from_secs(1),
        }
    }
}

pub const LOG_HEADER: &str = "unix_s,seq,samples,errors,p50_us,p99_us,p999_us,max_us\n";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub ticks: u32,
    pub samples: u64,
    pub errors: u64,
}

struct Shared {
    hist: Mutex<Histogram>,
    errors: AtomicU64,
}

/// Run until `cfg.duration` elapses or `stop` is set.
pub fn run(cfg: &ProbeConfig, stop: &Arc<AtomicBool>) -> io::Result<Summary> {
    if cfg.rate <= 0.0 || cfg.conns == 0 || cfg.keys == 0 || cfg.tick.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rate, conns, keys and tick must be positive",
        ));
    }
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect(&cfg.report)?;
    let mut log = match &cfg.log {
        Some(p) => {
            let mut f = File::create(p)?;
            f.write_all(LOG_HEADER.as_bytes())?;
            Some(f)
        }
        None => None,
    };

    let shared = Arc::new(Shared {
        hist: Mutex::new(Histogram::new()),
        errors: AtomicU64::new(0),
    });
    let start = Instant::now();
    let workers: Vec<_> = (0..cfg.conns)
        .map(|i| {
            let (cfg, shared, stop) = (cfg.clone(), shared.clone(), stop.clone());
            thread::spawn(move || worker(i, &cfg, start, &shared, &stop))
        })
        .collect();

    let mut sum = Summary::default();
    let mut last_errors = 0;
    for seq in 0u32.. {
        let due = start + cfg.tick * (seq + 1);
        sleep_until(due, stop);
        let tick = std::mem::take(&mut *shared.hist.lock().unwrap());
        // The scheduler may not be listening (baseline variants): ignore errors.
        let _ = sock.send(&encode(seq, &tick));

        let errors = shared.errors.load(Ordering::Relaxed);
        sum.ticks += 1;
        sum.samples += tick.total();
        if let Some(f) = log.as_mut() {
            let q = |p: f64| {
                tick.quantile(p)
                    .map(|ns| format!("{:.1}", ns as f64 / 1000.0))
                    .unwrap_or_default()
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let line = format!(
                "{now:.3},{seq},{},{},{},{},{},{}\n",
                tick.total(),
                errors - last_errors,
                q(0.5),
                q(0.99),
                q(0.999),
                q(1.0)
            );
            f.write_all(line.as_bytes())?;
        }
        last_errors = errors;

        let expired = cfg.duration.is_some_and(|d| start.elapsed() >= d);
        if expired || stop.load(Ordering::Relaxed) {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for w in workers {
        let _ = w.join();
    }
    sum.errors = shared.errors.load(Ordering::Relaxed);
    Ok(sum)
}

fn sleep_until(t: Instant, stop: &AtomicBool) {
    loop {
        let now = Instant::now();
        if now >= t || stop.load(Ordering::Relaxed) {
            return;
        }
        thread::sleep((t - now).min(Duration::from_millis(50)));
    }
}

fn worker(i: usize, cfg: &ProbeConfig, start: Instant, shared: &Shared, stop: &AtomicBool) {
    let interval = Duration::from_secs_f64(cfg.conns as f64 / cfg.rate);
    // Stagger connections across one interval.
    let mut next = start + interval.mul_f64(i as f64 / cfg.conns as f64);
    let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ ((i as u64 + 1) << 32) ^ std::process::id() as u64;
    let mut conn: Option<Conn> = None;
    while !stop.load(Ordering::Relaxed) {
        sleep_until(next, stop);
        let now = Instant::now();
        // More than a second behind (server gone): restart the schedule
        // instead of bursting to catch up.
        if now > next + Duration::from_secs(1) {
            next = now;
        }
        if conn.is_none() {
            match Conn::open(&cfg.server, cfg.timeout) {
                Ok(c) => conn = Some(c),
                Err(_) => {
                    shared.errors.fetch_add(1, Ordering::Relaxed);
                    next += Duration::from_millis(100);
                    continue;
                }
            }
        }
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let key = rng % cfg.keys + 1;
        let c = conn.as_mut().expect("connected above");
        match c.get(&cfg.key_prefix, key) {
            Ok(()) => {
                let lat = Instant::now().saturating_duration_since(next);
                shared.hist.lock().unwrap().record(lat.as_nanos() as u64);
            }
            Err(_) => {
                shared.errors.fetch_add(1, Ordering::Relaxed);
                conn = None;
            }
        }
        next += interval;
    }
}

/// One memcached text-protocol connection.
pub struct Conn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    line: String,
    value: Vec<u8>,
}

impl Conn {
    pub fn open(addr: &str, timeout: Duration) -> io::Result<Self> {
        let sa = addr
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
        let s = TcpStream::connect_timeout(&sa, timeout)?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(timeout))?;
        s.set_write_timeout(Some(timeout))?;
        Ok(Self {
            reader: BufReader::new(s.try_clone()?),
            writer: s,
            line: String::new(),
            value: Vec::new(),
        })
    }

    /// `get` one key and read the whole reply. A miss is not an error.
    pub fn get(&mut self, prefix: &str, key: u64) -> io::Result<()> {
        write!(self.writer, "get {prefix}{key}\r\n")?;
        self.read_line()?;
        if self.line.starts_with("VALUE ") {
            let bytes: usize = self
                .line
                .split_whitespace()
                .nth(3)
                .and_then(|b| b.parse().ok())
                .ok_or_else(|| bad("malformed VALUE line"))?;
            self.value.resize(bytes + 2, 0);
            self.reader.read_exact(&mut self.value)?;
            self.read_line()?;
        }
        if self.line == "END\r\n" {
            Ok(())
        } else {
            Err(bad("unexpected reply"))
        }
    }

    fn read_line(&mut self) -> io::Result<()> {
        self.line.clear();
        if self.reader.read_line(&mut self.line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed",
            ));
        }
        Ok(())
    }
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use slo_ctrl::wire::{decode, MAX_DATAGRAM};
    use std::net::TcpListener;

    /// Minimal memcached: even keys hit with a 3-byte value, odd keys miss.
    fn fake_memcached() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    for line in BufReader::new(s).lines() {
                        let Ok(line) = line else { return };
                        let key = line.trim_start_matches("get ").trim().to_string();
                        let n: u64 = key.trim_start_matches("memtier-").parse().unwrap();
                        let reply = if n.is_multiple_of(2) {
                            format!("VALUE {key} 0 3\r\nEND\r\nEND\r\n")
                        } else {
                            "END\r\n".to_string()
                        };
                        if w.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    #[test]
    fn get_parses_hits_and_misses() {
        // The value deliberately contains "END\r\n" to check framing.
        let mut c = Conn::open(&fake_memcached(), Duration::from_secs(1)).unwrap();
        for k in 1..=10 {
            c.get("memtier-", k).unwrap();
        }
    }

    #[test]
    fn sends_one_report_per_tick() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let dir = std::env::temp_dir().join(format!("slo-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ProbeConfig {
            server: fake_memcached(),
            report: rx.local_addr().unwrap().to_string(),
            rate: 2000.0,
            conns: 2,
            tick: Duration::from_millis(50),
            keys: 100,
            duration: Some(Duration::from_millis(500)),
            log: Some(dir.join("probe.csv")),
            ..ProbeConfig::default()
        };
        let sum = run(&cfg, &Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(sum.errors, 0);
        assert!(sum.ticks >= 9, "{sum:?}");
        // ~1000 requests in 0.5 s; allow for a slow test machine.
        assert!(sum.samples > 500, "{sum:?}");

        let mut buf = [0u8; MAX_DATAGRAM];
        let mut seqs = Vec::new();
        let mut total = 0;
        for _ in 0..sum.ticks {
            let n = rx.recv(&mut buf).unwrap();
            let r = decode(&buf[..n]).unwrap();
            seqs.push(r.seq);
            total += r.hist.total();
        }
        assert_eq!(seqs, (0..sum.ticks).collect::<Vec<_>>());
        assert_eq!(total, sum.samples);

        let log = std::fs::read_to_string(dir.join("probe.csv")).unwrap();
        assert!(log.starts_with(LOG_HEADER));
        assert_eq!(log.lines().count() as u32, sum.ticks + 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
