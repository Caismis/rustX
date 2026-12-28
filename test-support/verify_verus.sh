#!/usr/bin/env bash
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/verus"
cargo +1.100.1 verus verify --fwd-verus-args-to roots --locked \
  -p rustx-types -p rustx --features rustx/vstd,rustx-types/vstd --lib -- --no-cheating
