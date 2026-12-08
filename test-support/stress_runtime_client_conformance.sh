#!/usr/bin/env bash
# Exercise native receipt and journal reader interleavings under CPU contention.
# The harness is the rustx lib test binary staged by prepare_native_tests.py.
# Usage:
#   HARNESS=<rustx lib test binary> [REPO=<checkout>] [ITER=120] [BURNERS=28] \
#     test-support/stress_runtime_client_conformance.sh
set -u

HARNESS="${HARNESS:?set HARNESS to the rustx lib test binary}"
REPO="${REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
ITER="${ITER:-120}"
BURNERS="${BURNERS:-28}"
TEST=scripted_suites::runtime_client::conformance::parallel_tools_keep_independent_identities::direct

cd "$REPO" || exit 1

burner_pids=()
cleanup() {
  if ((${#burner_pids[@]})); then
    kill "${burner_pids[@]}" 2>/dev/null
    wait "${burner_pids[@]}" 2>/dev/null
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
for ((index=0; index<BURNERS; index++)); do
  (while :; do :; done) &
  burner_pids+=("$!")
done

passed=0
duplicate=0
unavailable=0
other=0
first_duplicate=""
first_unavailable=""
first_other=""

for ((i=1; i<=ITER; i++)); do
  if out=$("$HARNESS" --exact "$TEST" --nocapture --test-threads=1 2>&1) &&
    grep -Fq 'test result: ok. 1 passed; 0 failed' <<<"$out"; then
    passed=$((passed + 1))
  elif grep -qE 'left: \[("call-[ab]", )+"call-[ab]", "call-[ab]"' <<<"$out"; then
    duplicate=$((duplicate + 1))
    if [ -z "$first_duplicate" ]; then
      first_duplicate="iteration $i"$'\n'"$(grep -E 'panicked at|left:|right:' <<<"$out")"
    fi
  elif grep -q 'ContentSourceUnavailable' <<<"$out"; then
    unavailable=$((unavailable + 1))
    if [ -z "$first_unavailable" ]; then
      first_unavailable="iteration $i"$'\n'"$(grep -E 'panicked at|expected a successful' <<<"$out")"
    fi
  else
    other=$((other + 1))
    if [ -z "$first_other" ]; then
      first_other="iteration $i"$'\n'"$out"
    fi
  fi
done

printf 'repo: %s\nharness: %s\ntest: %s\niterations: %s (burners: %s)\n' "$REPO" "$HARNESS" "$TEST" "$ITER" "$BURNERS"
printf 'passed: %s\nduplicate ToolExecutionStarted: %s\ncheckpoint ContentSourceUnavailable: %s\nother failures: %s\n' "$passed" "$duplicate" "$unavailable" "$other"
if [ -n "$first_duplicate" ]; then
  printf '%s\n' '--- first duplicate ---' "$first_duplicate"
fi
if [ -n "$first_unavailable" ]; then
  printf '%s\n' '--- first unavailable checkpoint ---' "$first_unavailable"
fi
if [ -n "$first_other" ]; then
  printf '%s\n' '--- first other failure ---' "$first_other"
fi
((passed == ITER))
