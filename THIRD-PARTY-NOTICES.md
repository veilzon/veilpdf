# Third-party notices

VeilPDF is distributed under the MIT License (see `LICENSE`). It uses the
following third-party components at build time or bundles them in the `.deb`
package.

## Bundled binary: PDFium

The `.deb` package bundles `libpdfium.so` built from Chromium's PDFium
(`chromium/8206`, PDFium 161.0.8206.0) distributed by
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries).
The archive's `LICENSE` text is installed as
`/usr/share/doc/veilpdf/PDFium-LICENSE.txt`.

PDFium itself is Copyright 2014 The PDFium Authors and is licensed under the
BSD 3-Clause License:

```
Copyright 2014 The PDFium Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice,
   this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of Google Inc. nor the names of its contributors may be
   used to endorse or promote products derived from this software without
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
```

The binary archive also contains third-party libraries (FreeType, libjpeg-
turbo, OpenJPEG, Little CMS, libpng, zlib, libtiff, ICU and others); their
license texts and PDFium's build arguments are listed in the archive's
`licenses/` directory and `args.gn` on the release page:
<https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8206>.

## Dynamically linked system libraries (not bundled)

- GTK 4 (`libgtk-4-1`) — LGPL-2.1-or-later
- libadwaita (`libadwaita-1-0`) — LGPL-2.1-or-later
- GLib / GIO / GObject (`libglib2.0-0`) — LGPL-2.1-or-later
- Cairo, Pango, GDK-Pixbuf, Graphene — LGPL-2.1-or-later / MIT
- XDG utilities (`xdg-utils`) — MIT (used at runtime for the default-reader action)

## Rust crates

Rust dependencies are pinned in `Cargo.lock`. Their licenses are recorded in
their crate metadata and are predominantly MIT / Apache-2.0. Main direct
dependencies:

- `gtk4`, `gdk4`, `glib`, `gio`, `graphene` (gtk-rs) — MIT
- `libadwaita` (libadwaita-rs) — MIT
- `pdfium-render` — MIT OR Apache-2.0
- `async-channel` — Apache-2.0 OR MIT
- transitive crates — MIT / Apache-2.0 / BSD-style licenses (see `cargo metadata`)
