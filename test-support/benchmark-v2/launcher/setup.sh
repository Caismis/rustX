#!/bin/bash
set -euo pipefail
out=$(realpath -m "$1")
native=$(realpath "$2")
mkdir "$out"
export TMPDIR=$out COREPACK_ENABLE_NETWORK=0 pnpm_config_verify_deps_before_run=false UV_OFFLINE=1
start=$SECONDS
for package in dev web-console tui protocol/app-server test-support/fake-provider tests/fixtures src/tools/native test-support/compaction-client-fixture.mts Cargo.toml Cargo.lock rust-toolchain.toml; do
  git archive 4866c45d9 "$package" | tar -xC "$out"
done
cd "$out"
mkdir -p target/debug bin
for binary in rustx rustx-execution-client rustx-code-mode-worker bash-supervisor interactive-supervisor workflow-renderer; do
  cp --reflink=auto "$native/$binary" target/debug/
done
sha256sum target/debug/* */pnpm-lock.yaml protocol/app-server/pnpm-lock.yaml > inputs.sha256
printf '#!/bin/sh\nexec corepack pnpm@11.13.1 "$@"\n' > bin/pnpm
chmod +x bin/pnpm
export PATH="$out/bin:$PATH"
for package in dev web-console tui protocol/app-server; do
  (cd "$package" && corepack pnpm@11.13.1 install --offline --frozen-lockfile --ignore-scripts)
done
(cd web-console && corepack pnpm@11.13.1 run build:host)
(cd test-support/fake-provider && uv sync --locked --offline)
echo "$((SECONDS-start))" > setup.seconds
