#!/usr/bin/env bash
# Supplemental check of the landed regression on the affected parent only.
set -euo pipefail
mkdir "$1"
export TMPDIR="$(realpath "$1")" COREPACK_ENABLE_NETWORK=0 RUSTX_FC_SEED=757 RUSTX_FC_SCALE=1 NO_COLOR=1
export pnpm_config_verify_deps_before_run=false
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git archive 224df059f web-console protocol/app-server tui | tar -x -C "$work"
git show 98678e819:web-console/test/workflow-authority.test.ts > "$work/web-console/test/workflow-authority.test.ts"
cd "$work"
for package in web-console protocol/app-server tui; do
  corepack pnpm@11.13.1 --dir "$package" install --offline --frozen-lockfile --ignore-scripts
done
corepack pnpm@11.13.1 --dir web-console run build:host
for rep in 1 2; do
  timeout -k 5 1200 corepack pnpm@11.13.1 --dir web-console exec vitest run test/workflow-authority.test.ts \
    --no-cache -t 'replaces an in-flight list when the scope changes' --reporter=json --outputFile.json="$TMPDIR/$rep.json"
done
