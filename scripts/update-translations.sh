#!/usr/bin/env bash
set -euo pipefail

sources=(
  crates/rutex-app/src/main.rs
  crates/rutex-app/src/selection_toolbar.rs
  crates/rutex-app/src/pdf_preview.rs
)

xgettext \
  --language=Rust \
  --from-code=UTF-8 \
  --keyword=tr \
  --add-comments=TRANSLATORS: \
  --package-name=RuTex \
  --package-version="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')" \
  -o po/rutex.pot \
  "${sources[@]}"

if [[ -f po/it.po ]]; then
  msgmerge --update --no-fuzzy-matching --backup=none po/it.po po/rutex.pot
fi

echo "Updated po/rutex.pot and po/it.po"
