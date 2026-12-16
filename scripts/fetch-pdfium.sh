#!/usr/bin/env bash
# Fetch the pinned PDFium prebuilt shared library into vendor/pdfium/.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor/pdfium"
PDFIUM_VERSION="chromium/8206"
PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-linux-x64.tgz"
PDFIUM_SHA256="d9a0530e58ba813240eb699ad47c1c699e4dd6f967941b4a76ca1e9e61f38d89"

mkdir -p "$DEST"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading PDFium $PDFIUM_VERSION..."
curl -fL --retry 3 --retry-delay 2 -o "$TMP/pdfium.tgz" "$PDFIUM_URL"
echo "$PDFIUM_SHA256  $TMP/pdfium.tgz" | sha256sum -c -

tar -xzf "$TMP/pdfium.tgz" -C "$TMP" lib/libpdfium.so LICENSE VERSION 2>/dev/null || \
  tar -xzf "$TMP/pdfium.tgz" -C "$TMP" ./lib/libpdfium.so ./LICENSE ./VERSION

install -m 0644 "$TMP/lib/libpdfium.so" "$DEST/libpdfium.so"
install -m 0644 "$TMP/LICENSE" "$DEST/LICENSE"
install -m 0644 "$TMP/VERSION" "$DEST/VERSION"
echo "PDFium ready: $DEST/libpdfium.so ($(du -h "$DEST/libpdfium.so" | cut -f1), sha256 ok)"
