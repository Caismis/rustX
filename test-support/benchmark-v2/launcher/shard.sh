#!/bin/bash
set -euo pipefail
root=$1
selection=$2
: > "$selection.server"
bash "$(dirname "$0")/image.sh" "$root" > "$selection.server" 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || true; wait "$server" || true' EXIT
for attempt in {1..120}; do
  endpoint=$(awk '/^Listening on / {print $3}' "$selection.server")
  if [[ -n $endpoint ]]; then
    export RUSTX_BROWSER_WS_ENDPOINT=$endpoint
    pnpm exec playwright test --test-list "$selection" --reporter="list,json,$(dirname "$0")/progress.mjs"
    exit 0
  fi
  kill -0 "$server" || break
  sleep 1
done
printf 'Browser server unavailable. See %s.server\n' "$selection" >&2
exit 2
