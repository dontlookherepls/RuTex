#!/usr/bin/env bash
set -uo pipefail

destination="${1:-}"
if [[ -z "$destination" ]]; then
  echo "warning: no translation output path; building without translations" >&2
  exit 0
fi

temporary="$(mktemp -d)" || {
  echo "warning: could not create translation workspace; keeping English fallback" >&2
  exit 0
}
trap 'rm -rf "$temporary"' EXIT

mapfile -t sources < <(
  find crates/rutex-app/src -name '*.rs' ! -name 'i18n.rs' | sort
)

if ! xgettext \
  --language=Rust \
  --from-code=UTF-8 \
  --keyword=tr \
  --keyword=tr_plural:1,2 \
  --keyword=tr_plural_count:1,2 \
  --add-comments=TRANSLATORS: \
  --no-location \
  --package-name=RuTex \
  --package-version="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')" \
  -o "$temporary/rutex.pot" \
  "${sources[@]}"; then
  echo "warning: could not extract translations; keeping English fallback" >&2
  exit 0
fi

if [[ ! -f po/it.po ]] || ! msgmerge \
  --no-fuzzy-matching \
  --no-location \
  --output-file="$temporary/it.po" \
  po/it.po \
  "$temporary/rutex.pot"; then
  echo "warning: could not merge Italian catalog; keeping English fallback" >&2
  exit 0
fi

if ! msgfmt --check -o "$temporary/rutex.mo" "$temporary/it.po"; then
  echo "warning: Italian catalog is invalid; keeping English fallback" >&2
  exit 0
fi

if ! install -D -m644 "$temporary/rutex.mo" "$destination"; then
  echo "warning: could not install Italian catalog; keeping English fallback" >&2
  exit 0
fi
