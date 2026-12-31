#!/usr/bin/env bash
set -euo pipefail

mapfile -t sources < <(
  find crates/rutex-app/src -name '*.rs' ! -name 'i18n.rs' | sort
)

xgettext \
  --language=Rust \
  --from-code=UTF-8 \
  --keyword=tr \
  --keyword=tr_plural:1,2 \
  --keyword=tr_plural_count:1,2 \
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
