#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-target/release/rutex-app}"

if [[ ! -x "$BIN" ]]; then
  echo "Binary not found: $BIN (build with: cargo build --release)" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

mkdir -p \
  "$tmp_dir/valid/it/LC_MESSAGES" \
  "$tmp_dir/partial/it/LC_MESSAGES" \
  "$tmp_dir/empty/it/LC_MESSAGES" \
  "$tmp_dir/invalid/it/LC_MESSAGES"
msgfmt --check -o "$tmp_dir/valid/it/LC_MESSAGES/rutex.mo" po/it.po
cat > "$tmp_dir/partial.po" <<'EOF'
msgid ""
msgstr "Content-Type: text/plain; charset=UTF-8\n"

msgid "Settings"
msgstr "Impostazioni"
EOF
msgfmt -o "$tmp_dir/partial/it/LC_MESSAGES/rutex.mo" "$tmp_dir/partial.po"

run_check() {
  local locale_dir="$1"
  LC_ALL=it_IT.UTF-8 LANGUAGE=it RUTEX_LOCALEDIR="$locale_dir" "$BIN" --check-i18n
}

check_output() {
  local label="$1"
  local locale_dir="$2"
  local expected="$3"
  local output
  output="$(run_check "$locale_dir")"
  if [[ "$output" != "$expected" ]]; then
    echo "i18n check failed ($label): expected '$expected', got '$output'" >&2
    return 1
  fi
}

italian="$(printf '%s\n' 'Impostazioni' 'Apri cartella' 'Controllo del codice sorgente' '2 file')"
english="$(printf '%s\n' 'Settings' 'Open Folder' 'Source Control' '2 files')"
partially_italian="$(printf '%s\n' 'Impostazioni' 'Open Folder' 'Source Control' '2 files')"

if ! check_output "valid Italian catalog" "$tmp_dir/valid" "$italian"; then
  exit 1
fi

if ! check_output "incomplete Italian catalog" "$tmp_dir/partial" "$partially_italian"; then
  exit 1
fi

cat > "$tmp_dir/empty.po" <<'EOF'
msgid ""
msgstr "Content-Type: text/plain; charset=UTF-8\n"
EOF
msgfmt -o "$tmp_dir/empty/it/LC_MESSAGES/rutex.mo" "$tmp_dir/empty.po"
if ! check_output "empty catalog fallback" "$tmp_dir/empty" "$english"; then
  exit 1
fi

printf 'not a GNU gettext catalog\n' > "$tmp_dir/invalid/it/LC_MESSAGES/rutex.mo"
if ! check_output "invalid catalog fallback" "$tmp_dir/invalid" "$english"; then
  exit 1
fi

if ! check_output "missing catalog fallback" "$tmp_dir/missing" "$english"; then
  exit 1
fi

echo "i18n checks OK (valid, incomplete, empty, malformed and missing catalogs)"
