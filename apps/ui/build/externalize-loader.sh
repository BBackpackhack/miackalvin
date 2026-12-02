#!/bin/sh
# Trunk post-build hook: move the inline wasm loader `<script type="module">`
# that trunk injects into index.html into a content-hashed external file.
# The instance serves the UI with `script-src 'self' 'wasm-unsafe-eval'`
# (no inline scripts), so the loader must not be inline.
set -eu

dir="${TRUNK_STAGING_DIR:?TRUNK_STAGING_DIR not set (run via trunk)}"
html="$dir/index.html"
tmp="$dir/.loader.js"

awk '
  /<script type="module">/ { inside = 1; next }
  inside && /<\/script>/   { inside = 0; next }
  inside                   { print }
' "$html" > "$tmp"

if [ ! -s "$tmp" ]; then
  rm -f "$tmp"
  exit 0
fi

if command -v sha256sum >/dev/null 2>&1; then
  hash=$(sha256sum <"$tmp" | cut -c1-16)
else
  hash=$(cksum <"$tmp" | cut -d' ' -f1)
fi
name="loader-$hash.js"
mv "$tmp" "$dir/$name"

awk -v src="/$name" '
  /<script type="module">/ { inside = 1; printf "<script type=\"module\" src=\"%s\"></script>\n", src; next }
  inside && /<\/script>/   { inside = 0; next }
  !inside                  { print }
' "$html" > "$html.tmp"
mv "$html.tmp" "$html"
