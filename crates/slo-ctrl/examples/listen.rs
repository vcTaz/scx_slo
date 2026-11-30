//! The controller half of scx_slo without sched_ext: receive slo-probe
//! reports, run the controller, log every tick. For testing the probe and
//! the controller on any machine.
//!
//!     cargo run --release -p slo-ctrl --example listen -- \
//!         --slo-us 300 --cpus 16 --listen 127.0.0.1:7777 --log ctrl.csv --seconds 60

use std::path::PathBuf;
use std::time::{Duration, Instant};

use slo_ctrl::{Config, Driver, Receiver};

fn main() {
    let mut slo_us = 500u64;
    let mut cpus = 16u32;
    let mut listen = "0.0.0.0:7777".to_string();
    let mut log: Option<PathBuf> = None;
    let mut seconds = 60u64;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let val = args
            .next()
            .unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--slo-us" => slo_us = val.parse().expect("--slo-us"),
            "--cpus" => cpus = val.parse().expect("--cpus"),
            "--listen" => listen = val,
            "--log" => log = Some(val.into()),
            "--seconds" => seconds = val.parse().expect("--seconds"),
            _ => panic!("unknown option {flag}"),
        }
    }
    let mut cfg = Config::with_k_max(cpus);
    cfg.slo_ns = slo_us * 1000;
    let driver = Driver::new(cfg, 3, 20, 100).expect("valid config");
    let pool: Vec<i32> = (0..cpus as i32).collect();
    let mut rx = Receiver::bind(&listen, driver, pool, log.as_deref()).expect("bind");
    eprintln!(
        "listen: {} SLO {slo_us} us, {cpus} CPUs",
        rx.local_addr().unwrap()
    );

    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if rx.poll() {
            let (set, slice) = rx.levers();
            eprintln!("k={} slice={}us", set.len(), slice / 1000);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let d = rx.driver();
    eprintln!(
        "listen: {} ticks, {} lost, {} bad datagrams, final k={} slice={}us",
        d.ticks,
        d.lost,
        rx.bad,
        d.state().k,
        d.state().slice_ns / 1000
    );
}
