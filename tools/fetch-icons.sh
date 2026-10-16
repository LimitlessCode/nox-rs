#!/usr/bin/env bash
# Vendor the SVG icon packs into assets/icons/. Dev-time only: nothing at
# runtime ever downloads anything (the app ships a rasterized atlas).
#
#   tools/fetch-icons.sh [--force]
#
# Reads assets/icons/packs.tsv (pack, label, licence, url_template, ...) and
# assets/icons/manifest.tsv (canonical, pack, file) and writes
#   assets/icons/<pack>/<file>.svg
#   assets/icons/<pack>/LICENSE
#   assets/icons/SOURCES.txt     provenance: sha256, bytes, url for every file
# Idempotent: an existing non-empty .svg is kept unless --force.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
A="$ROOT/assets/icons"
PACKS="$A/packs.tsv"
MANIFEST="$A/manifest.tsv"
FORCE=0
[ "${1:-}" = "--force" ] && FORCE=1

[ -r "$PACKS" ] || { echo "fetch-icons: missing $PACKS" >&2; exit 1; }
[ -r "$MANIFEST" ] || { echo "fetch-icons: missing $MANIFEST" >&2; exit 1; }
command -v curl >/dev/null || { echo "fetch-icons: curl not found" >&2; exit 1; }

rows() { grep -v '^[[:space:]]*#' "$1" | grep -v '^[[:space:]]*$'; }

dl() { # url dest
  local url=$1 dest=$2 tmp
  tmp=$(mktemp)
  if ! curl -fsSL --max-time 60 -o "$tmp" "$url"; then
    rm -f "$tmp"
    echo "FAIL $url" >&2
    return 1
  fi
  local n
  n=$(stat -c%s "$tmp")
  if [ "$n" -lt 100 ]; then
    rm -f "$tmp"
    echo "FAIL $url (only $n bytes)" >&2
    return 1
  fi
  mkdir -p "$(dirname "$dest")"
  mv "$tmp" "$dest"
  printf '%s  %8d  %s\n' "$(sha256sum "$dest" | cut -d' ' -f1)" "$n" "$url" >>"$A/SOURCES.txt.tmp"
}

echo "==> fetching $(rows "$MANIFEST" | wc -l) icon files + $(rows "$PACKS" | wc -l) licences"
: >"$A/SOURCES.txt.tmp"
fails=0
while IFS=$'\t' read -r pack label license url_tmpl weight scale lic_url; do
  # per-pack licence
  if [ ! -s "$A/$pack/LICENSE" ] || [ "$FORCE" = 1 ]; then
    dl "$lic_url" "$A/$pack/LICENSE" || fails=$((fails + 1))
  fi
done < <(rows "$PACKS")

while IFS=$'\t' read -r canon pack file; do
  dest="$A/$pack/$file.svg"
  if [ -s "$dest" ] && [ "$FORCE" = 0 ]; then
    printf '%s  %8d  %s\n' "$(sha256sum "$dest" | cut -d' ' -f1)" "$(stat -c%s "$dest")" "cached:$pack/$file.svg" >>"$A/SOURCES.txt.tmp"
    continue
  fi
  url=$(while IFS=$'\t' read -r p _l _lic tmpl _w _s _lu; do
    [ "$p" = "$pack" ] && printf '%s' "${tmpl//\{file\}/$file}" && break
  done < <(rows "$PACKS"))
  [ -n "$url" ] || { echo "no url for pack $pack" >&2; fails=$((fails + 1)); continue; }
  dl "$url" "$dest" || fails=$((fails + 1))
done < <(rows "$MANIFEST")

if [ "$fails" -gt 0 ]; then
  rm -f "$A/SOURCES.txt.tmp"
  echo "fetch-icons: $fails download(s) failed" >&2
  exit 1
fi
{
  echo "# vendored by tools/fetch-icons.sh -- sha256  bytes  url"
  echo "# packs.tsv + manifest.tsv in this directory are the source of truth."
  date -u '+# fetched %Y-%m-%dT%H:%M:%SZ'
  sort -k3 "$A/SOURCES.txt.tmp"
} >"$A/SOURCES.txt"
rm -f "$A/SOURCES.txt.tmp"

echo "==> ok"
for d in "$A"/*/; do
  p=$(basename "$d")
  printf '    %-10s %2d svg  %6d bytes  %s\n' "$p" \
    "$(find "$d" -name '*.svg' | wc -l)" \
    "$(du -sb "$d" | cut -f1)" \
    "$(head -1 "$d/LICENSE" 2>/dev/null | tr -d '\r')"
done
