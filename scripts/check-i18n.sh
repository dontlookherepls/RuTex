#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-target/release/rutex-app}"

if [[ ! -x "$BIN" ]]; then
  echo "Binary not found: $BIN (build with: cargo build --release)" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

mkdir -p "$tmp_dir/it/LC_MESSAGES"
msgfmt --check -o "$tmp_dir/it/LC_MESSAGES/rutex.mo" po/it.po

output="$(
  LC_ALL=it_IT.UTF-8 LANG=it_IT.UTF-8 LANGUAGE=it_IT:it \
    RUTEX_LOCALEDIR="$tmp_dir" "$BIN" --check-i18n
)"
expected="$(printf '%s\n' 'Impostazioni' 'Apri cartella' 'Controllo del codice sorgente' '2 file')"
if [[ "$output" != "$expected" ]]; then
  echo "Translation check failed: expected '$expected', got '$output'" >&2
  exit 1
fi
echo "i18n check OK"
printf '%s\n' "$output"
