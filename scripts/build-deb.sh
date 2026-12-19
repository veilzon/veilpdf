#!/usr/bin/env bash
# Build veilpdf_<version>_<arch>.deb from an already-built release binary.
# Intended to run inside Debian 12 / Pardus 23 (dpkg-dev required), e.g. in CI.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION="$(grep -m1 '^version = ' Cargo.toml | sed -E 's/version = "([^"]+)"/\1/')"
ARCH="${ARCH:-amd64}"
BIN="target/release/veilpdf"
PDFIUM="vendor/pdfium/libpdfium.so"
OUT_DIR="$ROOT/target/deb"
STAGE="$OUT_DIR/veilpdf_${VERSION}_${ARCH}"

[ -x "$BIN" ] || { echo "error: $BIN not built (run cargo build --release --locked)" >&2; exit 1; }
[ -f "$PDFIUM" ] || { echo "error: $PDFIUM missing (run scripts/fetch-pdfium.sh)" >&2; exit 1; }

rm -rf "$STAGE"
mkdir -p \
  "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/lib/veilpdf" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/metainfo" \
  "$STAGE/usr/share/doc/veilpdf" \
  "$STAGE/usr/share/icons/hicolor/scalable/apps" \
  "$STAGE/usr/share/icons/hicolor/symbolic/apps"

install -m 0755 "$BIN" "$STAGE/usr/bin/veilpdf"
install -m 0644 "$PDFIUM" "$STAGE/usr/lib/veilpdf/libpdfium.so"
install -m 0644 data/io.github.veilzon.VeilPdf.desktop "$STAGE/usr/share/applications/io.github.veilzon.VeilPdf.desktop"
install -m 0644 data/io.github.veilzon.VeilPdf.metainfo.xml "$STAGE/usr/share/metainfo/io.github.veilzon.VeilPdf.metainfo.xml"
install -m 0644 data/icons/io.github.veilzon.VeilPdf.svg "$STAGE/usr/share/icons/hicolor/scalable/apps/io.github.veilzon.VeilPdf.svg"
install -m 0644 data/icons/io.github.veilzon.VeilPdf-symbolic.svg "$STAGE/usr/share/icons/hicolor/symbolic/apps/io.github.veilzon.VeilPdf-symbolic.svg"
for size in 16 32 48 64 128 256 512; do
  mkdir -p "$STAGE/usr/share/icons/hicolor/${size}x${size}/apps"
  install -m 0644 "data/icons/io.github.veilzon.VeilPdf-${size}.png" \
    "$STAGE/usr/share/icons/hicolor/${size}x${size}/apps/io.github.veilzon.VeilPdf.png"
done

install -m 0644 LICENSE "$STAGE/usr/share/doc/veilpdf/LICENSE"
install -m 0644 THIRD-PARTY-NOTICES.md "$STAGE/usr/share/doc/veilpdf/THIRD-PARTY-NOTICES.md"
install -m 0644 vendor/pdfium/LICENSE "$STAGE/usr/share/doc/veilpdf/PDFium-LICENSE.txt"
gzip -9n -c THIRD-PARTY-NOTICES.md > "$STAGE/usr/share/doc/veilpdf/THIRD-PARTY-NOTICES.md.gz"

# Compute shared-library dependencies from the built binary.
TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT
mkdir -p "$TMPD/debian"
cat > "$TMPD/debian/control" <<EOF
Source: veilpdf
Section: office
Priority: optional
Maintainer: veilzon <veilzon@users.noreply.github.com>
Standards-Version: 4.6.2

Package: veilpdf
Architecture: any
Depends: \${shlibs:Depends}, \${misc:Depends}
Description: Fast, touch-friendly PDF reader
EOF
SHLIBS_LINE="$(cd "$TMPD" && dpkg-shlibdeps -O -e"$STAGE/usr/bin/veilpdf" 2>/dev/null | grep '^shlibs:Depends=' || true)"
SHLIBS="${SHLIBS_LINE#shlibs:Depends=}"
if [ -z "$SHLIBS" ]; then
  echo "warning: dpkg-shlibdeps produced no dependencies; using static fallback" >&2
  SHLIBS="libc6 (>= 2.36), libgtk-4-1, libadwaita-1-0, libglib2.0-0, libcairo2, libpango-1.0-0, libgdk-pixbuf-2.0-0"
fi
DEPENDS="$SHLIBS, xdg-utils, pkexec, apt"

INSTALLED_SIZE="$(du -sk "$STAGE/usr" | cut -f1)"
cat > "$STAGE/DEBIAN/control" <<EOF
Package: veilpdf
Version: ${VERSION}
Architecture: ${ARCH}
Maintainer: veilzon <veilzon@users.noreply.github.com>
Installed-Size: ${INSTALLED_SIZE}
Depends: ${DEPENDS}
Recommends: fonts-dejavu-core, xdg-utils
Section: office
Priority: optional
Homepage: https://github.com/veilzon/veilpdf
Description: Fast, touch-friendly PDF reader for Pardus 23 / ETAP 23
 VeilPDF is a lightweight PDF reader written in Rust with libadwaita and
 PDFium. It features Okular-style continuous scrolling, tiled vector
 rendering for lag-free high zoom, thumbnails and an outline sidebar,
 touch drag with inertia, pinch zoom, a fullscreen presentation mode,
 in-app updates via GitHub and polkit, and a one-click "set as default
 PDF reader" action. PDFium is bundled in /usr/lib/veilpdf so no extra
 system packages are needed.
EOF

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
  fi
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
  fi
fi
exit 0
EOF
cat > "$STAGE/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
  fi
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
  fi
fi
exit 0
EOF
chmod 0755 "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/postrm"
chmod 0644 "$STAGE/DEBIAN/control"

OUT="$OUT_DIR/veilpdf_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$STAGE" "$OUT" >/dev/null
echo "Built $OUT"
dpkg-deb -I "$OUT" | sed -n '1,20p'
