#!/usr/bin/env bash
# Type-check and unit-test scheduler/src/main.rs without clang or a BPF
# toolchain: the generated BPF modules are replaced by bpf_stub.rs, and
# libbpf-rs / scx_utils by small stubs with the same signatures (scx v1.1.4).
#
#   scheduler/typecheck/typecheck.sh
#
# It catches Rust errors (types, borrows, option handling) before a CloudLab
# session. It cannot catch BPF or kernel problems; only a real build can.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
build="$here/build"
mkdir -p "$build/src"

cat >"$build/Cargo.toml" <<EOF
[workspace]
[package]
name = "scx_slo_typecheck"
version = "0.0.0"
edition = "2024"
[dependencies]
anyhow = "1"
clap = { version = "4", features = ["derive"] }
libbpf-rs = { path = "$here/stub/libbpf-rs" }
scx_utils = { path = "$here/stub/scx_utils" }
slo-ctrl = { path = "$repo/crates/slo-ctrl" }
EOF

python3 - "$repo/scheduler/src/main.rs" "$here/bpf_stub.rs" "$build/src/main.rs" <<'PY'
import sys
src, stub, out = (open(p).read() if i < 2 else p for i, p in enumerate(sys.argv[1:]))
decl = """mod bpf_skel;
pub use bpf_skel::*;
pub mod bpf_intf;

#[rustfmt::skip]
mod bpf;
"""
if decl not in src:
    sys.exit("typecheck: the module declarations in main.rs changed; update typecheck.sh")
open(out, "w").write("#![allow(clippy::default_constructed_unit_structs)]\n" + src.replace(decl, stub))
PY

cd "$build"
cargo clippy --all-targets -- -D warnings
cargo test
echo "scheduler type-check passed (stubbed BPF; not a real build)"
