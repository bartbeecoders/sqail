#!/usr/bin/env bash
# Redo the app screenshots on sqail.io (sqail.portal/src/screenshots/).
# Run it from the release's tag, so the site shows what people can download.
# Needs the test databases (scripts/db.sh up), a GPU and ImageMagick.
# admin.webp (the service's admin page) is taken by hand in a browser.
# Linux only: no .ps1 twin.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

cd "$ROOT"
need magick "install imagemagick"
raw=$(mktemp -d)
trap 'rm -rf "$raw"' EXIT
out="$ROOT/sqail.portal/src/screenshots"
mkdir -p "$out/thumbs"

info "taking the screenshots"
SQAIL_PORTAL_SHOTS="$raw" cargo test --release -p sqail-ui --test portal_shots -- --ignored
for png in "$raw"/*.png; do
    name=$(basename "$png" .png)
    magick "$png" -alpha off -quality 86 -define webp:method=6 "$out/$name.webp"
    magick "$png" -alpha off -resize 480x -quality 80 "$out/thumbs/$name.webp"
done
magick "$raw/editor.png" -alpha off -resize 1200x750 -gravity north -crop 1200x630+0+0 +repage \
    -quality 88 "$ROOT/sqail.portal/public/og.jpg"
ok "screenshots in $out"
