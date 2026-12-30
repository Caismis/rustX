#!/usr/bin/env bash
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/verus"
# vstd is a dependency only under the cfg Verus itself sets, which Cargo
# cannot see; this makes Cargo resolve it for the proof run alone.
export RUSTFLAGS="--cfg verus_only"
cargo +1.100.1 verus verify --fwd-verus-args-to roots --locked \
  -p rustx-types -p rustx --lib -- --no-cheating
