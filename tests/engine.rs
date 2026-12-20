use std::path::PathBuf;
use std::time::{Duration, Instant};

use veilpdf::book_pages::BookMap;
use veilpdf::engine::{
    resolve_pdfium_path, spawn_worker, Command, Event, RenderJob, RenderKey, Rendered, Renderer,
    BASE_WIDTH_PX, THUMB_WIDTH_PX,
};
use veilpdf::links::{hit_link, PdfPoint};
use veilpdf::tiles::{page_px_size, tile_count, tile_rect, TILE_PX};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn new_renderer() -> Renderer {
    let lib = resolve_pdfium_path()
        .expect("libpdfium.so bulunamadı (vendor/pdfium veya VEILPDF_PDFIUM_PATH)");
    Renderer::new(&lib).expect("PDFium yüklenemedi")
}

#[test]
fn opens_sample_with_metadata_and_outline() {
    let mut r = new_renderer();
    let meta = r.open(&fixture("sample.pdf")).expect("sample.pdf açılmalı");
    assert_eq!(meta.pages.len(), 4);
    assert!((meta.pages[0].width_pt - 595.0).abs() < 0.5);
    assert!((meta.pages[0].height_pt - 842.0).abs() < 0.5);
    // Last page is landscape.
    assert!((meta.pages[3].width_pt - 842.0).abs() < 0.5);
    assert!((meta.pages[3].height_pt - 595.0).abs() < 0.5);
    assert_eq!(meta.title.as_deref(), Some("VeilPDF Numune Belgesi"));
    assert_eq!(meta.book_map, None);

    let titles: Vec<_> = meta.outline.iter().map(|e| e.title.as_str()).collect();
    assert!(titles.contains(&"Bölüm 1: Giriş"), "outline: {titles:?}");
    assert!(
        titles.contains(&"1.1 Renkler ve çizgiler"),
        "outline: {titles:?}"
    );
    assert!(titles.contains(&"Ek: Manzara sayfa"), "outline: {titles:?}");

    let child = meta
        .outline
        .iter()
        .find(|e| e.title == "1.1 Renkler ve çizgiler")
        .unwrap();
    assert_eq!(child.depth, 1);
    assert_eq!(child.page, Some(0));
    let last = meta
        .outline
        .iter()
        .find(|e| e.title == "Ek: Manzara sayfa")
        .unwrap();
    assert_eq!(last.page, Some(3));
}

#[test]
fn detects_book_page_map_from_printed_footer_numbers() {
    let mut r = new_renderer();
    let meta = r
        .open(&fixture("book_pages.pdf"))
        .expect("book_pages.pdf açılmalı");
    assert_eq!(meta.pages.len(), 7);
    // Book page detection is deferred so it never blocks opening/first paint.
    assert_eq!(meta.book_map, None);
    let map = r.scan_book_map().expect("book map");
    assert_eq!(map, BookMap::new(-3));
    assert_eq!(map.book_page_for_pdf(3), 1);
    assert_eq!(map.book_page_for_pdf(6), 4);
    assert_eq!(map.pdf_index_for_book(1, meta.pages.len()), Some(3));
    assert_eq!(map.pdf_index_for_book(4, meta.pages.len()), Some(6));
    assert_eq!(map.book_total(meta.pages.len()), 4);
}

#[test]
fn extracts_supported_uri_link_annotations_only() {
    let mut r = new_renderer();
    let meta = r
        .open(&fixture("links_qr.pdf"))
        .expect("links_qr.pdf açılmalı");
    assert_eq!(meta.pages.len(), 1);
    let links = r.page_links(0).expect("page links");
    let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://example.com/veilpdf-link?x=1",
            "mailto:ogrenci@example.com",
        ],
        "javascript: URIs and internal GoTo annotations must be skipped"
    );
    assert_eq!(links[0].rect.x0, 50.0);
    assert_eq!(links[0].rect.y0, 100.0);
    assert_eq!(links[0].rect.x1, 200.0);
    assert_eq!(links[0].rect.y1, 150.0);
    assert_eq!(
        hit_link(&links, PdfPoint { x: 125.0, y: 125.0 }).map(|l| l.url.as_str()),
        Some("https://example.com/veilpdf-link?x=1")
    );
    assert_eq!(
        hit_link(&links, PdfPoint { x: 100.0, y: 220.0 }).map(|l| l.url.as_str()),
        Some("mailto:ogrenci@example.com")
    );
    // The rejected javascript: annotation is not clickable.
    assert!(hit_link(&links, PdfPoint { x: 300.0, y: 125.0 }).is_none());
    assert!(
        r.page_links(5).is_err(),
        "out-of-range page must fail cleanly"
    );
}

#[test]
fn decodes_qr_codes_near_a_tapped_page_point() {
    let mut r = new_renderer();
    r.open(&fixture("links_qr.pdf")).unwrap();
    let links = r.page_links(0).unwrap();
    assert!(links
        .iter()
        .all(|l| l.url.contains("example.com") || l.url.starts_with("mailto:")));
    // The fixture QR has no link annotation and is centred at (372.5, 552.5).
    let tap = PdfPoint { x: 372.5, y: 552.5 };
    let codes = r.decode_qr_at(0, tap.x, tap.y).unwrap();
    assert_eq!(codes.len(), 1, "expected one decoded QR: {codes:?}");
    assert_eq!(codes[0].url, "https://example.com/veilpdf-qr?secret=42");
    assert!(codes[0].contains(tap));
    assert!(
        codes[0].contains(PdfPoint { x: 305.0, y: 485.0 }),
        "quad should cover the top-left finder pattern"
    );
    assert!(!codes[0].contains(PdfPoint { x: 250.0, y: 430.0 }));
    let center = codes[0].center();
    assert!(
        (center.x - tap.x).abs() < 6.0 && (center.y - tap.y).abs() < 6.0,
        "quad center {center:?} should map back near tap {tap:?}"
    );

    // Tapping near one corner still crops the whole QR (160 pt radius) and
    // maps the decoded quad back to the same page coordinates.
    let near_corner = PdfPoint { x: 304.0, y: 484.0 };
    let edge_codes = r.decode_qr_at(0, near_corner.x, near_corner.y).unwrap();
    assert_eq!(
        edge_codes.len(),
        1,
        "edge crop missed the QR: {edge_codes:?}"
    );
    assert!(edge_codes[0].contains(near_corner));
    assert_eq!(
        edge_codes[0].url,
        "https://example.com/veilpdf-qr?secret=42"
    );

    // A crop around an unrelated blank area contains no QR code.
    let blank = r.decode_qr_at(0, 40.0, 80.0).unwrap();
    assert!(blank.is_empty(), "unexpected QR in blank corner: {blank:?}");
    // Out-of-page coordinates never panic and yield no QR.
    assert!(r.decode_qr_at(0, -50.0, 900.0).unwrap().is_empty());
    assert!(r.decode_qr_at(5, 100.0, 100.0).is_err());
}

#[test]
fn broken_and_missing_files_fail_cleanly() {
    let mut r = new_renderer();
    assert!(r.open(&fixture("does-not-exist.pdf")).is_err());

    let unique = format!(
        "veilpdf-broken-{}-{}.pdf",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    );
    let broken = std::env::temp_dir().join(unique);
    std::fs::write(&broken, b"this is definitely not a PDF").unwrap();
    let err = r.open(&broken).unwrap_err();
    assert!(!err.is_empty());
    let _ = std::fs::remove_file(&broken);

    // The renderer must still work after a failed open.
    let meta = r.open(&fixture("sample.pdf")).unwrap();
    assert_eq!(meta.pages.len(), 4);
    assert!(r.render(&RenderJob::Base { page: 99 }).is_err());
}

#[test]
fn base_render_has_expected_size_orientation_and_colors() {
    let mut r = new_renderer();
    r.open(&fixture("sample.pdf")).unwrap();
    let base = r.render(&RenderJob::Base { page: 0 }).unwrap();
    assert_eq!(base.key, RenderKey::Base { page: 0 });
    assert_eq!(base.width, BASE_WIDTH_PX);
    let expected_h = (842.0f32 * (BASE_WIDTH_PX as f32 / 595.0)).ceil() as u32;
    assert_eq!(base.height, expected_h);
    assert_eq!(base.bgra.len(), (base.width * base.height * 4) as usize);
    assert!(base.bgra.chunks_exact(4).all(|p| p[3] == 0xFF));

    let s = BASE_WIDTH_PX as f32 / 595.0;
    // PDF red block: x 80..260, y 720..810 (origin bottom-left) => top-left in image.
    let red = base
        .pixel_bgr(((80.0 + 90.0) * s) as u32, ((842.0 - 765.0) * s) as u32)
        .unwrap();
    assert!(
        red.2 > 170 && red.1 < 90 && red.0 < 90,
        "top-left should be red, got BGR {red:?}"
    );

    // PDF blue block: x 340..520, y 80..210 => bottom-right in image.
    let blue = base
        .pixel_bgr(((340.0 + 90.0) * s) as u32, ((842.0 - 145.0) * s) as u32)
        .unwrap();
    assert!(
        blue.0 > 150 && blue.2 < 80,
        "bottom-right should be blue, got BGR {blue:?}"
    );

    // Plain paper in the middle.
    let paper = base
        .pixel_bgr((297.0 * s) as u32, ((842.0 - 600.0) * s) as u32)
        .unwrap();
    assert!(
        paper.0 > 240 && paper.1 > 240 && paper.2 > 240,
        "middle should be white, got {paper:?}"
    );
}

#[test]
fn thumbnail_is_small_and_keeps_aspect_ratio() {
    let mut r = new_renderer();
    r.open(&fixture("sample.pdf")).unwrap();
    let thumb = r
        .render(&RenderJob::Thumb {
            page: 3,
            width: THUMB_WIDTH_PX,
        })
        .unwrap();
    assert_eq!(thumb.width, THUMB_WIDTH_PX);
    // Landscape page: height < width.
    assert!(thumb.height < thumb.width);
    assert_eq!(thumb.key, RenderKey::Thumb { page: 3 });
}

#[test]
fn tiles_match_full_page_render_at_high_zoom() {
    let mut r = new_renderer();
    let meta = r.open(&fixture("sample.pdf")).unwrap();
    let scale = 3.0f32; // 300% at 96 DPI relative to points, i.e. 288 DPI.
    let page = 0usize;
    let full = r.render_full_page(page, scale).unwrap();
    let px = page_px_size(&meta.pages[page], scale);
    assert_eq!((full.width, full.height), px);

    let (cols, rows) = tile_count(px, TILE_PX);
    let mut stitched = vec![0u8; (px.0 * px.1 * 4) as usize];
    // PDFium's path rasterizer can nudge glyph anti-aliasing slightly for text
    // runs that cross a tile's clip edge (the first ~96px after the left seam
    // and the 2px seam itself). Outside that band tiles must match the full-page
    // reference exactly; inside it only tiny AA differences are tolerated.
    const AA_BAND_PX: u32 = 96;
    let mut interior_diffs = 0usize;
    let mut interior_max_diff = 0i32;
    let mut interior_total = 0usize;
    let mut band_diffs = 0usize;
    let mut band_max_diff = 0i32;
    for row in 0..rows {
        for col in 0..cols {
            let rect = tile_rect(px, TILE_PX, col, row).unwrap();
            assert!(rect.width <= TILE_PX && rect.height <= TILE_PX);
            let scale_q = (scale * 1000.0).round() as u32;
            let tile = r
                .render(&RenderJob::Tile {
                    page,
                    col,
                    row,
                    scale_q,
                    scale,
                    tile_px: TILE_PX,
                })
                .unwrap();
            assert_eq!(
                tile.key,
                RenderKey::Tile {
                    page,
                    col,
                    row,
                    scale_q
                }
            );
            assert_eq!((tile.width, tile.height), (rect.width, rect.height));
            assert_eq!(tile.bgra.len(), (rect.width * rect.height * 4) as usize);
            for ty in 0..rect.height {
                let dst = (((rect.y + ty) * px.0 + rect.x) * 4) as usize;
                let src = (ty * rect.width * 4) as usize;
                let len = (rect.width * 4) as usize;
                stitched[dst..dst + len].copy_from_slice(&tile.bgra[src..src + len]);
            }
            if rect.width > 4 && rect.height > 4 {
                for ty in 0..rect.height {
                    for tx in 0..rect.width {
                        let src = ((ty * rect.width + tx) * 4) as usize;
                        let dst = ((((rect.y + ty) * px.0) + rect.x + tx) * 4) as usize;
                        let in_band = tx < AA_BAND_PX
                            || tx >= rect.width - 2
                            || ty < 2
                            || ty >= rect.height - 2;
                        let mut worst = 0i32;
                        for c in 0..3 {
                            let d = (tile.bgra[src + c] as i32 - full.bgra[dst + c] as i32).abs();
                            worst = worst.max(d);
                        }
                        if in_band {
                            if worst > 0 {
                                band_diffs += 1;
                                band_max_diff = band_max_diff.max(worst);
                            }
                        } else {
                            interior_total += 1;
                            if worst > 0 {
                                interior_diffs += 1;
                                interior_max_diff = interior_max_diff.max(worst);
                            }
                        }
                    }
                }
            }
        }
    }

    assert_eq!(
        interior_max_diff, 0,
        "tile interior differs from full-page render ({} pixels)",
        interior_diffs
    );
    assert!(interior_total > 1_000_000);
    let band_frac = band_diffs as f32 / (px.0 * px.1) as f32;
    assert!(
        band_frac < 0.002 && band_max_diff <= 130,
        "unexpected AA mismatch at tile seams: band_diffs={band_diffs}, band_max_diff={band_max_diff}"
    );

    // Stitched output must also look right as a whole (spot-check the red block).
    let red = (|| {
        let i = ((100u32 * px.0 + 300u32) * 4) as usize;
        (stitched[i], stitched[i + 1], stitched[i + 2])
    })();
    assert!(
        red.2 > 170 && red.0 < 90,
        "stitched image lost orientation: {red:?}"
    );
}

#[test]
fn heavy_image_tiles_stay_bounded_in_size() {
    let mut r = new_renderer();
    let meta = r.open(&fixture("heavy.pdf")).unwrap();
    assert_eq!(meta.pages.len(), 2);
    let scale = 4.0f32;
    let px = page_px_size(&meta.pages[0], scale);
    assert!(px.0 > 2000 && px.1 > 3000);
    let started = Instant::now();
    let tile = r
        .render(&RenderJob::Tile {
            page: 0,
            col: 1,
            row: 2,
            scale_q: (scale * 1000.0).round() as u32,
            scale,
            tile_px: TILE_PX,
        })
        .unwrap();
    let elapsed = started.elapsed();
    assert!(tile.width <= TILE_PX && tile.height <= TILE_PX);
    assert_eq!(tile.bgra.len(), (tile.width * tile.height * 4) as usize);
    // The tile must contain image content, not just paper white.
    let non_white = tile
        .bgra
        .chunks_exact(4)
        .filter(|p| p[0] < 245 || p[1] < 245 || p[2] < 245)
        .count();
    assert!(
        non_white > (tile.width * tile.height) as usize / 4,
        "tile looks blank"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "heavy tile took {elapsed:?}"
    );
}

#[test]
fn tile_batch_render_matches_individual_renders() {
    let mut r = new_renderer();
    let meta = r.open(&fixture("sample.pdf")).unwrap();
    let scale = 3.0f32;
    let px = page_px_size(&meta.pages[0], scale);
    let scale_q = (scale * 1000.0).round() as u32;
    let mut jobs = Vec::new();
    for (col, row) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        if tile_rect(px, TILE_PX, col, row).is_some() {
            jobs.push(RenderJob::Tile {
                page: 0,
                col,
                row,
                scale_q,
                scale,
                tile_px: TILE_PX,
            });
        }
    }
    assert!(jobs.len() >= 2);
    let individual: Vec<Rendered> = jobs.iter().map(|job| r.render(job).unwrap()).collect();
    let mut batched: Vec<Rendered> = Vec::new();
    let results = r.render_tile_batch(&jobs, |image| batched.push(image));
    assert!(results.iter().all(|result| result.is_ok()));
    assert_eq!(batched.len(), individual.len());
    for (single, group) in individual.iter().zip(batched.iter()) {
        assert_eq!(single.key, group.key);
        assert_eq!((single.width, single.height), (group.width, group.height));
        assert_eq!(single.bgra, group.bgra);
    }

    // An invalid tile only fails its own slot; valid tiles still arrive.
    let invalid = RenderJob::Tile {
        page: 0,
        col: 99,
        row: 0,
        scale_q,
        scale,
        tile_px: TILE_PX,
    };
    let mut received = 0usize;
    let results = r.render_tile_batch(&[jobs[0].clone(), invalid], |_| received += 1);
    assert!(results[0].is_ok());
    assert!(results[1].is_err());
    assert_eq!(received, 1);
}

#[test]
fn worker_scans_links_on_demand_and_decodes_qr_for_current_generation_only() {
    let lib = resolve_pdfium_path().unwrap();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (evt_tx, evt_rx) = async_channel::unbounded();
    let handle = spawn_worker(lib, cmd_rx, evt_tx);

    cmd_tx
        .send_blocking(Command::Open {
            generation: 21,
            path: fixture("links_qr.pdf"),
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::Opened { generation, meta } => {
            assert_eq!(generation, 21);
            assert_eq!(meta.pages.len(), 1);
        }
        other => panic!("expected Opened, got {other:?}"),
    }

    // Links are scanned lazily per page instead of during open.
    cmd_tx
        .send_blocking(Command::ScanLinks {
            generation: 20,
            pages: vec![0],
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::ScanLinks {
            generation: 21,
            pages: vec![0],
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::PageLinks {
            generation,
            page,
            links,
        } => {
            assert_eq!(generation, 21);
            assert_eq!(page, 0);
            assert_eq!(links.len(), 2);
            assert_eq!(links[0].url, "https://example.com/veilpdf-link?x=1");
        }
        other => panic!("expected PageLinks, got {other:?}"),
    }
    assert!(
        evt_rx.try_recv().is_err(),
        "stale ScanLinks request must not be answered"
    );

    // A tap on a link resolves through the worker even if the page links were
    // not scanned by the UI yet, and skips the QR crop scan.
    cmd_tx
        .send_blocking(Command::DecodeQr {
            generation: 21,
            page: 0,
            x_pt: 125.0,
            y_pt: 125.0,
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::QrDecoded {
            generation,
            page,
            codes,
            link_hit,
            links,
            ..
        } => {
            assert_eq!(generation, 21);
            assert_eq!(page, 0);
            assert!(codes.is_empty());
            assert_eq!(
                link_hit.as_ref().map(|l| l.url.as_str()),
                Some("https://example.com/veilpdf-link?x=1")
            );
            assert_eq!(links.len(), 2);
        }
        other => panic!("expected link hit in QrDecoded, got {other:?}"),
    }

    cmd_tx
        .send_blocking(Command::DecodeQr {
            generation: 20,
            page: 0,
            x_pt: 372.5,
            y_pt: 552.5,
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert!(evt_rx.try_recv().is_err(), "stale QR request answered");

    cmd_tx
        .send_blocking(Command::DecodeQr {
            generation: 21,
            page: 0,
            x_pt: 372.5,
            y_pt: 552.5,
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::QrDecoded {
            generation,
            page,
            codes,
            hit,
            link_hit,
            ..
        } => {
            assert_eq!(generation, 21);
            assert_eq!(page, 0);
            assert_eq!(codes.len(), 1);
            assert!(link_hit.is_none());
            assert_eq!(
                hit.as_ref().map(|c| c.url.as_str()),
                Some(codes[0].url.as_str())
            );
        }
        other => panic!("expected QrDecoded, got {other:?}"),
    }

    cmd_tx
        .send_blocking(Command::DecodeQr {
            generation: 21,
            page: 0,
            x_pt: 40.0,
            y_pt: 80.0,
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::QrDecoded {
            codes,
            hit,
            link_hit,
            ..
        } => {
            assert!(codes.is_empty());
            assert!(hit.is_none());
            assert!(link_hit.is_none());
        }
        other => panic!("expected empty QrDecoded, got {other:?}"),
    }

    cmd_tx.send_blocking(Command::Shutdown).unwrap();
    handle.join().unwrap();
}

#[test]
fn worker_runs_book_map_scan_only_after_pending_renders() {
    let lib = resolve_pdfium_path().unwrap();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (evt_tx, evt_rx) = async_channel::unbounded();
    let handle = spawn_worker(lib, cmd_rx, evt_tx);

    cmd_tx
        .send_blocking(Command::Open {
            generation: 3,
            path: fixture("book_pages.pdf"),
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::Opened { generation, meta } => {
            assert_eq!(generation, 3);
            assert_eq!(meta.book_map, None, "open must not block on book scan");
        }
        other => panic!("expected Opened, got {other:?}"),
    }

    // The scan request arrives after a render job; the render must finish first.
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 3,
            jobs: vec![RenderJob::Base { page: 0 }],
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::ScanBookMap { generation: 3 })
        .unwrap();
    let first = evt_rx.recv_blocking().unwrap();
    let second = evt_rx.recv_blocking().unwrap();
    assert!(
        matches!(first, Event::Rendered { generation: 3, .. }),
        "render job must run before book scan, got {first:?}"
    );
    match second {
        Event::BookMapReady {
            generation,
            book_map,
        } => {
            assert_eq!(generation, 3);
            assert_eq!(book_map, Some(BookMap::new(-3)));
        }
        other => panic!("expected BookMapReady, got {other:?}"),
    }

    cmd_tx.send_blocking(Command::Shutdown).unwrap();
    handle.join().unwrap();
}

#[test]
fn worker_interleaves_book_scan_with_render_jobs() {
    let lib = resolve_pdfium_path().unwrap();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (evt_tx, evt_rx) = async_channel::unbounded();
    let handle = spawn_worker(lib, cmd_rx, evt_tx);

    cmd_tx
        .send_blocking(Command::Open {
            generation: 5,
            path: fixture("book_pages.pdf"),
        })
        .unwrap();
    match evt_rx.recv_blocking().unwrap() {
        Event::Opened { generation, .. } => assert_eq!(generation, 5),
        other => panic!("expected Opened, got {other:?}"),
    }

    // Alternate two base keys so consecutive jobs are not deduplicated.
    let jobs: Vec<RenderJob> = (0..12).map(|i| RenderJob::Base { page: i % 2 }).collect();
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 5,
            jobs,
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::ScanBookMap { generation: 5 })
        .unwrap();

    let mut rendered_before = 0usize;
    let mut rendered_after = 0usize;
    let mut got_map = false;
    loop {
        match evt_rx.recv_blocking().unwrap() {
            Event::Rendered {
                generation, image, ..
            } => {
                assert_eq!(generation, 5);
                assert!(matches!(image.key, RenderKey::Base { .. }));
                if got_map {
                    rendered_after += 1;
                } else {
                    rendered_before += 1;
                }
            }
            Event::BookMapReady {
                generation,
                book_map,
            } => {
                assert_eq!(generation, 5);
                assert_eq!(book_map, Some(BookMap::new(-3)));
                got_map = true;
            }
            other => panic!("unexpected event: {other:?}"),
        }
        if rendered_before + rendered_after == 12 && got_map {
            break;
        }
    }
    assert_eq!(rendered_before + rendered_after, 12);
    assert!(
        rendered_after > 0,
        "book scan should finish while renders remain: before={rendered_before}, after={rendered_after}"
    );

    cmd_tx.send_blocking(Command::Shutdown).unwrap();
    handle.join().unwrap();
}

#[test]
fn worker_supersedes_pending_jobs_and_reports_failures() {
    let lib = resolve_pdfium_path().unwrap();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (evt_tx, evt_rx) = async_channel::unbounded();
    let handle = spawn_worker(lib, cmd_rx, evt_tx);

    let path = fixture("sample.pdf");
    let scale = 2.0f32;
    let scale_q = 2000;
    let mut many = Vec::new();
    for col in 0..4 {
        for row in 0..5 {
            many.push(RenderJob::Tile {
                page: 0,
                col,
                row,
                scale_q,
                scale,
                tile_px: TILE_PX,
            });
        }
    }
    many.push(RenderJob::Tile {
        page: 1,
        col: 0,
        row: 0,
        scale_q,
        scale,
        tile_px: TILE_PX,
    });

    cmd_tx
        .send_blocking(Command::Open {
            generation: 7,
            path: path.clone(),
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 7,
            jobs: many,
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 7,
            jobs: vec![RenderJob::Base { page: 3 }],
        })
        .unwrap();

    let mut opened = false;
    let mut rendered = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while (!opened || rendered.is_empty()) && Instant::now() < deadline {
        match evt_rx.recv_blocking() {
            Ok(Event::Opened { generation, meta }) => {
                assert_eq!(generation, 7);
                assert_eq!(meta.pages.len(), 4);
                opened = true;
            }
            Ok(Event::Rendered {
                generation, image, ..
            }) => {
                assert_eq!(generation, 7);
                rendered.push(image.key);
            }
            Ok(Event::Failed { message, .. }) => panic!("unexpected failure: {message}"),
            Ok(Event::QrDecoded { .. }) => panic!("unexpected QR event"),
            Ok(Event::PageLinks { .. }) => panic!("unexpected link event"),
            Ok(Event::BookMapReady { .. }) => panic!("unexpected book map event"),
            Err(_) => break,
        }
    }
    assert!(opened, "Opened event not received");
    assert_eq!(rendered, vec![RenderKey::Base { page: 3 }]);

    // Give the worker a moment; no stale tile job may trickle in.
    std::thread::sleep(Duration::from_millis(150));
    assert!(evt_rx.try_recv().is_err(), "stale jobs were not superseded");

    // Stale generation jobs are ignored, current generation works.
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 6,
            jobs: vec![RenderJob::Base { page: 0 }],
        })
        .unwrap();
    cmd_tx
        .send_blocking(Command::SetJobs {
            generation: 7,
            jobs: vec![RenderJob::Thumb {
                page: 1,
                width: THUMB_WIDTH_PX,
            }],
        })
        .unwrap();
    match evt_rx.recv_blocking() {
        Ok(Event::Rendered {
            generation, image, ..
        }) => {
            assert_eq!(generation, 7);
            assert_eq!(image.key, RenderKey::Thumb { page: 1 });
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Failure path on a new generation.
    cmd_tx
        .send_blocking(Command::Open {
            generation: 8,
            path: fixture("not-a-pdf.pdf"),
        })
        .unwrap();
    match evt_rx.recv_blocking() {
        Ok(Event::Failed {
            generation,
            message,
        }) => {
            assert_eq!(generation, 8);
            assert!(!message.is_empty());
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    cmd_tx.send_blocking(Command::Shutdown).unwrap();
    handle.join().unwrap();
}
