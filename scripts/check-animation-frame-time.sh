#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-target/release/examples/animation_bench}"
MAX_P99_MS="${RUTEX_ANIMATION_P99_MAX_MS:-}"

if [[ -z "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]]; then
  echo "Skipping animation benchmark: no display server available."
  exit 0
fi

if [[ ! -x "$BIN" ]]; then
  echo "Binary not found: $BIN (build with: cargo build --release --example animation_bench)" >&2
  exit 1
fi

output="$("$BIN" 2>&1)"
echo "$output"
if [[ -n "$MAX_P99_MS" ]]; then
  p99="$(sed -n 's/.*p99=\([0-9.]*\)ms.*/\1/p' <<<"$output" | tail -1)"
  if [[ -z "$p99" ]]; then
    echo "Could not parse p99 frame time from benchmark output." >&2
    exit 1
  fi
  awk -v p99="$p99" -v limit="$MAX_P99_MS" 'BEGIN { exit !(p99 > limit) }' && {
    echo "Animation p99 frame time ${p99}ms exceeds limit ${MAX_P99_MS}ms." >&2
    exit 1
  }
fi
