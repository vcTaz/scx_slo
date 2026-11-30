//! scx_slo controller (`CTRL` in docs/TAXONOMY.md).
//!
//! - [`window`]: per-tick latency histograms combined into a short and a long
//!   window, each reporting a p99.
//! - [`controller`]: a pure step function from (config, state, p99s) to the
//!   next state, which carries the batch core count `k` and batch slice.
//! - [`wire`]: the datagram the latency probe sends once per tick.
//! - [`driver`]: windows + controller, fed one probe report at a time.
//! - [`receiver`]: the UDP socket and log the scheduler uses at run time.
//!
//! Everything except [`receiver`] is free of I/O.

pub mod controller;
pub mod driver;
pub mod receiver;
pub mod window;
pub mod wire;

pub use controller::{step, Config, ConfigError, Mode, Observation, State};
pub use driver::{allowed_cpus, Driver, TickOutcome};
pub use receiver::Receiver;
pub use window::{bucket_index, bucket_upper_bound, Histogram, Windows, NR_BUCKETS};
pub use wire::{TickReport, WireError};
