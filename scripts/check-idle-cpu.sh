#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-target/release/rutex-app}"
MAX_TICKS="${RUTEX_IDLE_MAX_TICKS:-30}"

if [[ -z "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]]; then
  echo "Skipping idle CPU check: no display server available."
  exit 0
fi

if [[ ! -x "$BIN" ]]; then
  echo "Binary not found: $BIN (build with: cargo build --release)" >&2
  exit 1
fi

log_file="$(mktemp)"
"$BIN" >"$log_file" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  rm -f "$log_file"
}
trap cleanup EXIT

sleep 4
if ! kill -0 "$pid" 2>/dev/null; then
  echo "Application exited before measurement." >&2
  cat "$log_file" >&2 || true
  exit 1
fi
u1=$(awk '{print $14}' "/proc/$pid/stat")
sleep 4
u2=$(awk '{print $14}' "/proc/$pid/stat")
ticks=$((u2 - u1))

echo "Idle UI CPU ticks over 4s: $ticks (limit: $MAX_TICKS)"
if (( ticks > MAX_TICKS )); then
  echo "Idle CPU regression detected." >&2
  exit 1
fi
