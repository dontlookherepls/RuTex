#!/usr/bin/env bash
set -euo pipefail

RUNS="${RUTEX_GIT_STRESS_RUNS:-10}"

for run in $(seq 1 "$RUNS"); do
  echo "rutex-git stress run ${run}/${RUNS}"
  cargo test -p rutex-git --lib --locked --quiet
done

echo "rutex-git stress OK (${RUNS} runs)"
