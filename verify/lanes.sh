#!/usr/bin/env bash
set -u
shard=${OCTAVO_TEST_SHARD%/*}
total=${OCTAVO_TEST_SHARD#*/}
lanes=2
logs=$(mktemp -d)
pids=()
for ((lane = 0; lane < lanes; lane++)); do
  OCTAVO_TEST_SHARD="$((shard + lane * total))/$((total * lanes))" node --test --test-force-exit "$@" > "$logs/$lane" 2>&1 &
  pids+=($!)
done
status=0
for ((lane = 0; lane < lanes; lane++)); do
  wait "${pids[$lane]}" || status=1
  cat "$logs/$lane"
done
exit $status
