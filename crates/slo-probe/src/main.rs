//! slo-probe: see the library docs. Run on the client node:
//!
//!     slo-probe --server 10.10.1.1:11211 --report 10.10.1.1:7777 --log probe.csv
//!
//! Stops after --duration seconds, or runs until killed. The log is written
//! one line per tick, so killing it loses nothing.

use std::path::PathBuf;
use std::process::exit;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use slo_probe::{run, ProbeConfig};

const USAGE: &str = "usage: slo-probe [--server HOST:PORT] [--report HOST:PORT] [--rate REQ_PER_S]
                 [--conns N] [--tick-ms MS] [--keys N] [--key-prefix S]
                 [--duration S] [--log PATH] [--timeout-ms MS]

Defaults: --server 10.10.1.1:11211 --report 10.10.1.1:7777 --rate 4000 --conns 4
          --tick-ms 100 --keys 100000 --key-prefix memtier- --timeout-ms 1000";

fn parse() -> Result<ProbeConfig, String> {
    let mut cfg = ProbeConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "-h" || flag == "--help" {
            println!("{USAGE}");
            exit(0);
        }
        let val = args.next().ok_or(format!("{flag} needs a value"))?;
        let num = |v: &str| {
            v.parse::<f64>()
                .map_err(|_| format!("{flag}: '{v}' is not a number"))
        };
        match flag.as_str() {
            "--server" => cfg.server = val,
            "--report" => cfg.report = val,
            "--rate" => cfg.rate = num(&val)?,
            "--conns" => cfg.conns = num(&val)? as usize,
            "--tick-ms" => cfg.tick = Duration::from_millis(num(&val)? as u64),
            "--keys" => cfg.keys = num(&val)? as u64,
            "--key-prefix" => cfg.key_prefix = val,
            "--duration" => cfg.duration = Some(Duration::from_secs_f64(num(&val)?)),
            "--log" => cfg.log = Some(PathBuf::from(val)),
            "--timeout-ms" => cfg.timeout = Duration::from_millis(num(&val)? as u64),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    Ok(cfg)
}

fn main() {
    let cfg = match parse() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("slo-probe: {e}\n{USAGE}");
            exit(2);
        }
    };
    eprintln!(
        "slo-probe: {} req/s over {} conns to {}, reports to {} every {:?}",
        cfg.rate, cfg.conns, cfg.server, cfg.report, cfg.tick
    );
    match run(&cfg, &Arc::new(AtomicBool::new(false))) {
        Ok(s) => eprintln!(
            "slo-probe: {} ticks, {} requests, {} errors",
            s.ticks, s.samples, s.errors
        ),
        Err(e) => {
            eprintln!("slo-probe: {e}");
            exit(1);
        }
    }
}
