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
  expected='Invariant Safety is violated'
  case "$scenario" in
    none|live) fault=none; expected='No error has been found' ;;
    unfair) fault=none; expected='Temporal properties were violated' ;;
  esac
  if [ "$scenario" = live ]; then spec=LiveSpec; fi
  if [ "$scenario" = live ] || [ "$scenario" = unfair ]; then property='PROPERTY Progress'; fi
  printf 'SPECIFICATION %s\nCONSTANT Fault = "%s"\nINVARIANT Safety\n%s\n' \
    "$spec" "$fault" "$property" > "$scenario.cfg"
  rc=0
  java -Xmx768m -jar "$jar" -workers 1 -metadir "states-$scenario" \
    -config "$scenario.cfg" FleetDelivery.tla > "$scenario.log" 2>&1 || rc=$?
  if ! grep -Fq "$expected" "$scenario.log" || { [ "$fault" = none ] && [ "$scenario" != unfair ] && [ "$rc" != 0 ]; }; then
    tail -n 30 "$scenario.log"
    exit 1
  fi
  printf '%s: %s\n' "$scenario" "$expected"
  grep -E '^[0-9]+ states generated|^State [0-9]+:' "$scenario.log"
done
