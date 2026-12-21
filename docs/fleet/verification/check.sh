#!/usr/bin/env bash
# Run in a fresh directory so evidence never overwrites a previous run.
set -eu
jar=$(realpath "${TLC_JAR:?Set TLC_JAR to tla2tools.jar}")
work=$(mktemp -d)
printf 'TLC evidence in %s\n' "$work"
cp "$(dirname "$0")/FleetDelivery.tla" "$work/"
cd "$work"

for scenario in none live unfair post key fence run member partial; do
  fault=$scenario
  spec=Spec
  property=''
  expected='^Error: Invariant Safety is violated[.]?$'
  expect_success=0
  case "$scenario" in
    none|live) fault=none; expected='No error has been found'; expect_success=1 ;;
    unfair) fault=none; expected='^Error: Temporal (properties were|property Progress was) violated[.]?$' ;;
  esac
  if [ "$scenario" = live ]; then spec=LiveSpec; fi
  if [ "$scenario" = live ] || [ "$scenario" = unfair ]; then property='PROPERTY Progress'; fi
  printf 'SPECIFICATION %s\nCONSTANT Fault = "%s"\nINVARIANT Safety\n%s\n' \
    "$spec" "$fault" "$property" > "$scenario.cfg"
  rc=0
  java -Xmx768m -jar "$jar" -workers 1 -metadir "states-$scenario" \
    -config "$scenario.cfg" FleetDelivery.tla > "$scenario.log" 2>&1 || rc=$?
  if (( (rc == 0) != expect_success )) || ! grep -Eq "$expected" "$scenario.log"; then
    printf '%s: unexpected TLC result (exit %s)\n' "$scenario" "$rc" >&2
    tail -n 30 "$scenario.log"
    exit 1
  fi
  printf '%s: ' "$scenario"
  grep -Em1 "$expected" "$scenario.log"
  grep -E '^[0-9]+ states generated|^State [0-9]+:' "$scenario.log"
done
