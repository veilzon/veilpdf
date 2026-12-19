#!/usr/bin/env python3
"""Generate deterministic PDF fixtures for VeilPDF tests and CI benchmarks.

Usage: python3 scripts/gen_fixtures.py [output_dir]
"""
import os
import struct
import sys
import zlib

A4_W, A4_H = 595.0, 842.0


class PdfBuilder:
    def __init__(self):
        self.objects = []

    def reserve(self):
        self.objects.append(None)
        return len(self.objects)

    def put(self, num, data):
        self.objects[num - 1] = data if isinstance(data, bytes) else data.encode("latin-1")

    def add(self, data):
        num = self.reserve()
        self.put(num, data)
        return num

    def stream(self, num, dictionary, payload, compress=True):
        if compress:
            payload = zlib.compress(payload, 9)
            dictionary = dictionary + " /Filter /FlateDecode"
        head = f"<< {dictionary} /Length {len(payload)} >>\nstream\n".encode("latin-1")
        self.put(num, head + payload + b"\nendstream")

    def build(self, root, info=None):
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offsets = [0] * (len(self.objects) + 1)
        for i, obj in enumerate(self.objects, start=1):
            if obj is None:
                raise ValueError(f"object {i} was reserved but never filled")
            offsets[i] = len(out)
            out += f"{i} 0 obj\n".encode("latin-1")
            out += obj
            out += b"\nendobj\n"
        xref = len(out)
        out += f"xref\n0 {len(self.objects) + 1}\n".encode("latin-1")
        out += b"0000000000 65535 f \n"
        for i in range(1, len(self.objects) + 1):
            out += f"{offsets[i]:010d} 00000 n \n".encode("latin-1")
        info_part = f" /Info {info} 0 R" if info else ""
        out += (
            f"trailer\n<< /Size {len(self.objects) + 1} /Root {root} 0 R{info_part} >>\n"
            f"startxref\n{xref}\n%%EOF\n"
        ).encode("latin-1")
        return bytes(out)


def pdf_text(title):
    raw = b"\xfe\xff" + title.encode("utf-16-be")
    return "<" + raw.hex().upper() + ">"


def text_ops(x, y, size, text, rgb=(0.1, 0.1, 0.15)):
    r, g, b = rgb
    return (
        f"BT {r:.3f} {g:.3f} {b:.3f} rg /F1 {size} Tf 1 0 0 1 {x:.1f} {y:.1f} Tm "
        f"({text}) Tj ET\n"
    )


def rect_ops(x, y, w, h, rgb):
    r, g, b = rgb
    return f"{r:.3f} {g:.3f} {b:.3f} rg {x:.1f} {y:.1f} {w:.1f} {h:.1f} re f\n"


def build_sample():
    b = PdfBuilder()
    catalog = b.reserve()
    pages = b.reserve()
    font = b.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")

    page_specs = [
        {
            "w": A4_W,
            "h": A4_H,
            "content": (
                rect_ops(80, 720, 180, 90, (0.86, 0.16, 0.12))      # top-left red
                + rect_ops(340, 80, 180, 130, (0.08, 0.32, 0.80))     # bottom-right blue
                + rect_ops(80, 400, 435, 7, (0.95, 0.30, 0.0))        # rust orange bar
                + rect_ops(80, 370, 290, 7, (0.20, 0.20, 0.24))
                + text_ops(80, 520, 30, "VeilPDF sample - page 1")
                + text_ops(80, 480, 16, "Rust + libadwaita + PDFium")
                + text_ops(80, 300, 14, "Top-left red, bottom-right blue.")
            ),
        },
        {
            "w": A4_W,
            "h": A4_H,
            "content": (
                rect_ops(80, 80, 200, 150, (0.10, 0.62, 0.36))
                + text_ops(80, 640, 30, "Page 2 - Continuous scrolling")
                + "".join(
                    f"0.25 0.27 0.35 rg 80 {560 - i * 34} {435 - (i % 4) * 28} 10 re f\n"
                    for i in range(12)
                )
            ),
        },
        {
            "w": A4_W,
            "h": A4_H,
            "content": (
                rect_ops(80, 620, 435, 140, (0.96, 0.74, 0.10))
                + text_ops(80, 560, 30, "Page 3 - High zoom text check")
                + text_ops(80, 520, 9, "Small 9pt text must stay crisp when zoomed to 800 percent.")
                + "".join(
                    text_ops(80, 480 - i * 22, 12, f"Line {i + 1}: The quick brown fox jumps over the lazy dog 0123456789.")
                    for i in range(16)
                )
            ),
        },
        {
            "w": A4_H,
            "h": A4_W,
            "content": (
                rect_ops(80, 460, 220, 90, (0.58, 0.22, 0.74))
                + rect_ops(560, 80, 200, 110, (0.05, 0.55, 0.62))
                + text_ops(80, 380, 28, "Page 4 - Landscape page")
                + text_ops(80, 330, 14, "Mixed page sizes are laid out with a shared zoom factor.")
            ),
        },
    ]

    page_objs = []
    for spec in page_specs:
        content = b.add(b"")
        b.stream(content, "", spec["content"].encode("latin-1"))
        page_objs.append((content, spec["w"], spec["h"]))

    # Outline: root -> (Chapter 1 -> 1.1), Chapter 2, Landscape page
    outlines = b.reserve()
    o1 = b.reserve()
    o1a = b.reserve()
    o2 = b.reserve()
    o3 = b.reserve()

    page_ids = []
    for content, w, h in page_objs:
        pid = b.add(
            f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 {w:.0f} {h:.0f}] "
            f"/Resources << /Font << /F1 {font} 0 R >> >> /Contents {content} 0 R >>"
        )
        page_ids.append(pid)

    kids = " ".join(f"{pid} 0 R" for pid in page_ids)
    b.put(pages, f"<< /Type /Pages /Kids [{kids}] /Count {len(page_ids)} >>")
    b.put(
        catalog,
        f"<< /Type /Catalog /Pages {pages} 0 R /Outlines {outlines} 0 R /PageMode /UseOutlines >>",
    )

    b.put(
        outlines,
        f"<< /Type /Outlines /First {o1} 0 R /Last {o3} 0 R /Count 4 >>",
    )
    b.put(
        o1,
        f"<< /Title {pdf_text('Bölüm 1: Giriş')} /Parent {outlines} 0 R /Next {o2} 0 R "
        f"/First {o1a} 0 R /Last {o1a} 0 R /Count 1 /Dest [{page_ids[0]} 0 R /Fit] >>",
    )
    b.put(
        o1a,
        f"<< /Title {pdf_text('1.1 Renkler ve çizgiler')} /Parent {o1} 0 R /Dest [{page_ids[0]} 0 R /Fit] >>",
    )
    b.put(
        o2,
        f"<< /Title {pdf_text('Bölüm 2: Sürekli kaydırma')} /Parent {outlines} 0 R /Prev {o1} 0 R "
        f"/Next {o3} 0 R /Dest [{page_ids[1]} 0 R /Fit] >>",
    )
    b.put(
        o3,
        f"<< /Title {pdf_text('Ek: Manzara sayfa')} /Parent {outlines} 0 R /Prev {o2} 0 R "
        f"/Dest [{page_ids[3]} 0 R /Fit] >>",
    )

    info = b.add(f"<< /Title {pdf_text('VeilPDF Numune Belgesi')} /Author (veilzon) >>")
    return b.build(catalog, info)


def make_heavy_image(width, height):
    """A structured 24-bit RGB image that exercises large-image scaling."""
    bands = [
        (244, 76, 0),
        (255, 190, 40),
        (30, 48, 88),
        (112, 42, 160),
        (20, 140, 110),
        (255, 255, 255),
    ]
    row_base = bytearray()
    for x in range(width):
        t = x / max(1, width - 1)
        r = int(18 + 34 * t)
        g = int(24 + 26 * t)
        b = int(52 + 48 * t)
        row_base += bytes((r, g, b))
    out = bytearray()
    for y in range(height):
        row = bytearray(row_base)
        # Diagonal colored ribbon.
        for k, (r, g, b) in enumerate(bands):
            x0 = int((k * width) / (len(bands) + 1) + (y * 0.35))
            x1 = min(width, x0 + width // 14)
            if 0 <= x0 < width:
                seg = bytes((r, g, b)) * (x1 - x0)
                row[x0 * 3 : x1 * 3] = seg
        # A darker horizontal grid line every 96 rows and a bright edge.
        if y % 96 == 0:
            row[0 : width * 3] = bytes((250, 250, 252)) * width
        out += row
    return bytes(out)


def build_heavy():
    b = PdfBuilder()
    catalog = b.reserve()
    pages = b.reserve()
    font = b.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")

    img_w, img_h = 3200, 2200
    image_data = make_heavy_image(img_w, img_h)
    image = b.reserve()
    b.stream(
        image,
        f"/Type /XObject /Subtype /Image /Width {img_w} /Height {img_h} "
        f"/ColorSpace /DeviceRGB /BitsPerComponent 8",
        image_data,
    )

    # Page 1: one very large image scaled to fit the page.
    p1_content = (
        "q 435 0 0 299.06 80 470 cm /Im1 Do Q\n"
        + text_ops(80, 420, 24, "Heavy fixture - 3200 x 2200 embedded image")
        + text_ops(80, 390, 12, "Tiles must stay 512 px and never allocate a page-sized high-resolution bitmap.")
    )
    c1 = b.add(b"")
    b.stream(c1, "", p1_content.encode("latin-1"))

    # Page 2: dense vector text (many glyphs, challenging at high zoom).
    lines = []
    for i in range(160):
        lines.append(
            text_ops(
                44 + (i % 2) * 260,
                800 - (i // 2) * 10.0,
                8,
                f"{i:03d} Rust libadwaita PDFium tile rendering with crisp vector text 0123456789.",
            )
        )
    c2 = b.add(b"")
    b.stream(c2, "", "".join(lines).encode("latin-1"))

    p1 = b.add(
        f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 595 842] "
        f"/Resources << /Font << /F1 {font} 0 R >> /XObject << /Im1 {image} 0 R >> >> /Contents {c1} 0 R >>"
    )
    p2 = b.add(
        f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 595 842] "
        f"/Resources << /Font << /F1 {font} 0 R >> >> /Contents {c2} 0 R >>"
    )
    b.put(pages, f"<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 >>")
    b.put(catalog, f"<< /Type /Catalog /Pages {pages} 0 R >>")
    info = b.add(f"<< /Title (VeilPDF Heavy Benchmark Fixture) /Author (veilzon) >>")
    return b.build(catalog, info)


def build_links_qr():
    """One-page fixture with URI link annotations, rejected annotations and
    an unannotated QR code drawn as vector rectangles."""
    qr_rows = [
        "#######........#.###..#######",
        "#.....#..##...##.#..#.#.....#",
        "#.###.#...###....#..#.#.###.#",
        "#.###.#..####..#..##..#.###.#",
        "#.###.#....#...####...#.###.#",
        "#.....#.#....#.#..###.#.....#",
        "#######.#.#.#.#.#.#.#.#######",
        ".........####.#.##.##........",
        "#..#.##.#...##......##.#.....",
        ".#.##...#.#..##.###.#.#..#..#",
        "..#.#.#.##..##..#.##...#####.",
        "....#......#.##......#.##.##.",
        ".###.###..##.##.##.####..#.##",
        ".#..#..####...#..#.#.#.......",
        ".....##....#.#...#..##..#####",
        "#.#....##...##.###.###.#.#.#.",
        "....#.#.#...###..#..##.....#.",
        ".##..#.###..#.#.#....###.#..#",
        "#.###.##..#..#...#...##.#..##",
        "..#.#..###.#.#..##.##.###..##",
        "#.#.####.#.##.#...#######.#..",
        "........##.#.#..#..##...#.###",
        "#######..###.##.#...#.#.#..#.",
        "#.....#.###.##..#.#.#...####.",
        "#.###.#...###.##.#..#####....",
        "#.###.#.##...##.#######.####.",
        "#.###.#..####...###.....###.#",
        "#.....#..###.....####.#....#.",
        "#######.#####...##..#.####.#.",
    ]
    page_w, page_h = 600.0, 800.0
    cell = 5.0
    qx, qy_top = 300.0, 480.0
    ops = ["1 1 1 rg", f"0 0 {page_w:g} {page_h:g} re f", "0 0 0 rg"]
    for r, row in enumerate(qr_rows):
        for c, ch in enumerate(row):
            if ch == "#":
                x0 = qx + c * cell
                y0 = page_h - (qy_top + (r + 1) * cell)
                ops.append(f"{x0:g} {y0:g} {cell:g} {cell:g} re f")
    content = ("\n".join(ops) + "\n").encode("ascii")

    b = PdfBuilder()
    catalog = b.reserve()
    pages = b.reserve()
    page = b.reserve()
    contents = b.add(b"")
    b.stream(contents, "", content, compress=False)
    link1 = b.add(
        f"<< /Type /Annot /Subtype /Link /Rect [50 650 200 700] /Border [0 0 0] "
        f"/A << /S /URI /URI (https://example.com/veilpdf-link?x=1) >> >>"
    )
    link2 = b.add(
        "<< /Type /Annot /Subtype /Link /Rect [50 550 220 600] /Border [0 0 0] "
        "/A << /S /URI /URI (mailto:ogrenci@example.com) >> >>"
    )
    rejected = b.add(
        "<< /Type /Annot /Subtype /Link /Rect [250 650 400 700] /Border [0 0 0] "
        "/A << /S /URI /URI (javascript:alert\\(1\\)) >> >>"
    )
    internal = b.add(
        f"<< /Type /Annot /Subtype /Link /Rect [250 550 400 600] /Border [0 0 0] "
        f"/Dest [{page} 0 R /Fit] >>"
    )
    b.put(
        page,
        f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] "
        f"/Resources << >> /Contents {contents} 0 R "
        f"/Annots [{link1} 0 R {link2} 0 R {rejected} 0 R {internal} 0 R] >>",
    )
    b.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    b.put(catalog, f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return b.build(catalog)


def build_book_pages():
    """Textbook-like fixture: 3 unnumbered front pages, then footer numbers
    1..4 on PDF pages 4..7 (constant printed-page offset -3)."""
    b = PdfBuilder()
    catalog = b.reserve()
    pages = b.reserve()
    font = b.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")

    contents = []
    for idx in range(7):
        if idx < 3:
            ops = (
                text_ops(60, 720, 26, f"On sayfa {idx + 1}")
                + text_ops(60, 680, 12, "Basili sayfa numarasi yok.")
                + text_ops(280, 420, 10, "2024")
            )
        else:
            printed = idx - 2  # PDF pages 4..7 -> printed 1..4
            ops = (
                text_ops(40, 790, 9, "1. Tema / ENERJI")
                + text_ops(60, 650, 24, f"Bolum {printed}")
                + text_ops(60, 600, 12, "Bu sayfanin altinda basili sayfa numarasi var.")
                + text_ops(292, 24, 10, str(printed))
            )
        cid = b.add(b"")
        b.stream(cid, "", ops.encode("latin-1"))
        contents.append(cid)

    page_ids = []
    for cid in contents:
        pid = b.add(
            f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 {A4_W:.0f} {A4_H:.0f}] "
            f"/Resources << /Font << /F1 {font} 0 R >> >> /Contents {cid} 0 R >>"
        )
        page_ids.append(pid)

    kids = " ".join(f"{pid} 0 R" for pid in page_ids)
    b.put(pages, f"<< /Type /Pages /Kids [{kids}] /Count {len(page_ids)} >>")
    b.put(catalog, f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return b.build(catalog)


def main():
    out_dir = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "..", "tests", "fixtures"
    )
    os.makedirs(out_dir, exist_ok=True)
    sample = build_sample()
    with open(os.path.join(out_dir, "sample.pdf"), "wb") as f:
        f.write(sample)
    heavy = build_heavy()
    with open(os.path.join(out_dir, "heavy.pdf"), "wb") as f:
        f.write(heavy)
    links_qr = build_links_qr()
    with open(os.path.join(out_dir, "links_qr.pdf"), "wb") as f:
        f.write(links_qr)
    book_pages = build_book_pages()
    with open(os.path.join(out_dir, "book_pages.pdf"), "wb") as f:
        f.write(book_pages)
    print(f"sample.pdf:     {len(sample)} bytes")
    print(f"heavy.pdf:      {len(heavy)} bytes")
    print(f"links_qr.pdf:   {len(links_qr)} bytes")
    print(f"book_pages.pdf: {len(book_pages)} bytes")


if __name__ == "__main__":
    main()
