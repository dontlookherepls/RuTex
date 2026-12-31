#!/usr/bin/env bash
set -euo pipefail

sources=(
  crates/rutex-app/src/main.rs
  crates/rutex-app/src/menu.rs
  crates/rutex-app/src/selection_toolbar.rs
  crates/rutex-app/src/pdf_preview.rs
  crates/rutex-app/src/source_control.rs
  crates/rutex-app/src/file_tree.rs
  crates/rutex-app/src/app/*.rs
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

commit_epoch="$(git log -1 --format=%ct 2>/dev/null || echo 0)"
pot_date="$(date -u -d "@${commit_epoch}" '+%Y-%m-%d %H:%M+0000')"
sed -i -E "s/^\"POT-Creation-Date: .*\\\\n\"$/\"POT-Creation-Date: ${pot_date}\\\\n\"/" po/rutex.pot

if [[ -f po/it.po ]]; then
  msgmerge --update --no-fuzzy-matching --backup=none po/it.po po/rutex.pot
fi

echo "Updated po/rutex.pot and po/it.po"
