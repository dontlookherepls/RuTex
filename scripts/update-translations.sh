#!/usr/bin/env bash
set -euo pipefail

mapfile -t sources < <(
  find crates/rutex-app/src -name '*.rs' ! -name 'i18n.rs' | sort
)

# Keep the catalogs reproducible: preserve the existing POT-Creation-Date
# instead of deriving it from the current commit or wall clock.
existing_pot_date=""
if [[ -f po/rutex.pot ]]; then
  existing_pot_date="$(sed -n 's/^"POT-Creation-Date: \(.*\)\\n"$/\1/p' po/rutex.pot | head -n 1)"
fi
pot_date="${existing_pot_date:-$(date -u '+%Y-%m-%d %H:%M+0000')}"

xgettext \
  --language=Rust \
  --from-code=UTF-8 \
  --keyword=tr \
  --keyword=tr_plural:1,2 \
  --keyword=tr_plural_count:1,2 \
  --add-comments=TRANSLATORS: \
  --no-location \
  --sort-output \
  --package-name=RuTex \
  --package-version="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')" \
  -o po/rutex.pot \
  "${sources[@]}"

sed -i -E "s/^\"POT-Creation-Date: .*\\\\n\"$/\"POT-Creation-Date: ${pot_date}\\\\n\"/" po/rutex.pot

if [[ -f po/it.po ]]; then
  msgmerge \
    --update \
    --no-fuzzy-matching \
    --no-location \
    --backup=none \
    po/it.po \
    po/rutex.pot
  sed -i -E "s/^\"POT-Creation-Date: .*\\\\n\"$/\"POT-Creation-Date: ${pot_date}\\\\n\"/" po/it.po
fi

echo "Updated po/rutex.pot and po/it.po"
