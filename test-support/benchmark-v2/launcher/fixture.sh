#!/bin/bash
# Build only the two member libraries re-exported by the root example.
set -euo pipefail
out=$(realpath "$1")
export TMPDIR=$out CARGO_HOME=$out/cargo CARGO_TARGET_DIR=$out/member-build
mkdir -p "$CARGO_HOME" "$out/target/debug/examples"
cp -a --reflink=auto "$HOME/.cargo/registry" "$CARGO_HOME/"
git archive 4866c45d9 Cargo.toml Cargo.lock rust-toolchain.toml crates src examples/document_artifact_fixture.rs | tar -xC "$out"
cd "$out"
cargo build -j 2 --offline --locked -p rustx-identity -p rustx-durable --lib
python3 - <<'PY'
from pathlib import Path
src = Path('examples/document_artifact_fixture.rs').read_text()
Path('fixture.rs').write_text(src.replace('rustx::runtime::identity::', 'rustx_identity::').replace('rustx::tools::artifacts::', 'rustx_durable::artifacts::'))
PY
lib=$CARGO_TARGET_DIR/debug
search=()
for dir in "$lib"/build/*/*/out; do search+=(-L "dependency=$dir"); done
rustc --edition=2024 "${search[@]}" --extern "rustx_identity=$lib/librustx_identity.rlib" \
  --extern "rustx_durable=$lib/librustx_durable.rlib" fixture.rs -o target/debug/examples/document_artifact_fixture
