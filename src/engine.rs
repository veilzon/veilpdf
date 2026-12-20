//! PDFium worker thread and tiled page renderer.
//!
//! Every PDFium call happens on the single worker thread spawned by
//! [`spawn_worker`]. The UI sends [`Command`]s and receives [`Event`]s carrying
//! raw BGRA pixel buffers; it never touches PDFium directly.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::Instant;

use pdfium_render::prelude::*;

use crate::book_pages::{
    detect_printed_page_number, infer_book_map, sample_indices, BookMap, TextChar,
    EDGE_BAND_FRACTION,
};
use crate::links::{
    sanitize_url, LinkRect, PageLink, PdfPoint, QrCode, QR_SCAN_HALF_PT, QR_SCAN_SCALE,
};
use crate::model::{DocumentMeta, OutlineEntry, PageInfo};
use crate::tiles::{page_px_size, tile_rect, TileRect};

/// Width in device pixels of the cached low-resolution base preview.
pub const BASE_WIDTH_PX: u32 = 700;
/// Width in device pixels of sidebar thumbnails.
pub const THUMB_WIDTH_PX: u32 = 160;
/// Number of pages sampled for printed ("book") page number detection.
const BOOK_SCAN_SAMPLE_PAGES: usize = 16;
/// Maximum consecutive same-page tiles rendered per single page load.
const MAX_TILE_BATCH: usize = 4;

/// Render flags from `fpdfview.h`: draw annotation appearances and cap
/// PDFium's decoded-image cache so huge embedded images cannot exhaust memory.
/// The prebuilt Linux PDFium ignores `FPDF_LCD_TEXT` (verified pixel-identical
/// with and without it), so text stays grayscale-antialiased at 1:1 tiles;
/// sharpness comes from fit-width sizing and device-pixel alignment instead.
const FPDF_ANNOT_FLAG: i32 = 0x01;
const FPDF_RENDER_LIMITEDIMAGECACHE_FLAG: i32 = 0x200;
const RENDER_FLAGS: i32 = FPDF_ANNOT_FLAG | FPDF_RENDER_LIMITEDIMAGECACHE_FLAG;
/// `FPDFBitmap_BGRA` from `fpdfview.h` (byte order B, G, R, A in memory).
const FPDF_BITMAP_BGRA: i32 = 4;
const FPDF_ERR_PASSWORD: u64 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RenderKey {
    Base {
        page: usize,
    },
    Tile {
        page: usize,
        col: u32,
        row: u32,
        scale_q: u32,
    },
    Thumb {
        page: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum RenderJob {
    Base {
        page: usize,
    },
    Tile {
        page: usize,
        col: u32,
        row: u32,
        scale_q: u32,
        /// Pixels per PDF point (logical zoom * DPR * 96/72).
        scale: f32,
        tile_px: u32,
    },
    Thumb {
        page: usize,
        width: u32,
    },
}

impl RenderJob {
    pub fn key(&self) -> RenderKey {
        match self {
            RenderJob::Base { page } => RenderKey::Base { page: *page },
            RenderJob::Tile {
                page,
                col,
                row,
                scale_q,
                ..
            } => RenderKey::Tile {
                page: *page,
                col: *col,
                row: *row,
                scale_q: *scale_q,
            },
            RenderJob::Thumb { page, .. } => RenderKey::Thumb { page: *page },
        }
    }
}

/// A rendered BGRA image with opaque alpha (stride == width * 4).
#[derive(Clone, Debug)]
pub struct Rendered {
    pub key: RenderKey,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Rendered {
    pub fn byte_len(&self) -> usize {
        self.bgra.len()
    }

    /// BGR bytes at (x, y) — handy in tests where PDFium writes B,G,R,X.
    pub fn pixel_bgr(&self, x: u32, y: u32) -> Option<(u8, u8, u8)> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = ((y * self.width + x) * 4) as usize;
        Some((self.bgra[i], self.bgra[i + 1], self.bgra[i + 2]))
    }
}

#[derive(Debug)]
pub enum Command {
    Open {
        generation: u64,
        path: PathBuf,
    },
    SetJobs {
        generation: u64,
        jobs: Vec<RenderJob>,
    },
    /// Scans URI link annotations for the given pages on demand. Answered with
    /// one `Event::PageLinks` per scanned page.
    ScanLinks {
        generation: u64,
        pages: Vec<usize>,
    },
    /// Detects the printed-page offset after pending render jobs are done.
    /// Answered with `Event::BookMapReady`.
    ScanBookMap {
        generation: u64,
    },
    /// Decodes QR codes in a small crop around a tapped page point (top-left
    /// PDF points). Answered with `Event::QrDecoded`.
    DecodeQr {
        generation: u64,
        page: usize,
        x_pt: f32,
        y_pt: f32,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    Opened {
        generation: u64,
        meta: DocumentMeta,
    },
    Failed {
        generation: u64,
        message: String,
    },
    Rendered {
        generation: u64,
        image: Rendered,
        elapsed_ms: f32,
    },
    PageLinks {
        generation: u64,
        page: usize,
        links: Vec<PageLink>,
    },
    BookMapReady {
        generation: u64,
        book_map: Option<BookMap>,
    },
    QrDecoded {
        generation: u64,
        page: usize,
        codes: Vec<QrCode>,
        /// The decoded QR containing the originally tapped point, if any.
        hit: Option<QrCode>,
        /// Link annotations of the tapped page (scanned lazily if needed).
        links: Vec<PageLink>,
        /// The link annotation containing the originally tapped point, if any.
        link_hit: Option<PageLink>,
    },
}

/// Finds `libpdfium.so` in the standard locations for both the installed
/// package and a development build.
pub fn resolve_pdfium_path() -> Option<PathBuf> {
    if let Some(env) = std::env::var_os("VEILPDF_PDFIUM_PATH") {
        let p = PathBuf::from(env);
        let p = if p.is_dir() {
            p.join("libpdfium.so")
        } else {
            p
        };
        if p.is_file() {
            return Some(p);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("libpdfium.so"));
            candidates.push(dir.join("../lib/veilpdf/libpdfium.so"));
            candidates.push(dir.join("../../vendor/pdfium/libpdfium.so"));
            candidates.push(dir.join("../../../vendor/pdfium/libpdfium.so"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("vendor/pdfium/libpdfium.so"));
    }
    candidates.push(PathBuf::from("/usr/lib/veilpdf/libpdfium.so"));
    candidates.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libpdfium.so"));
    candidates.push(PathBuf::from("/usr/lib64/libpdfium.so"));
    candidates.push(PathBuf::from("/usr/local/lib/libpdfium.so"));
    candidates.into_iter().find(|p| p.is_file())
}

static PDFIUM: OnceLock<Result<&'static Pdfium, String>> = OnceLock::new();

fn pdfium_bindings(path: &Path) -> Result<&'static Pdfium, String> {
    let result = PDFIUM.get_or_init(|| {
        let bindings = Pdfium::bind_to_library(path)
            .map_err(|e| format!("PDFium kütüphanesi yüklenemedi ({}): {e}", path.display()))?;
        Ok(Box::leak(Box::new(Pdfium::new(bindings))) as &'static Pdfium)
    });
    match result {
        Ok(p) => Ok(*p),
        Err(e) => Err(e.clone()),
    }
}

/// PDFium-backed renderer. Not `Sync`; use it from one thread at a time.
pub struct Renderer {
    pdfium: &'static Pdfium,
    doc: Option<OpenDoc>,
}

struct OpenDoc {
    raw: FPDF_DOCUMENT,
    meta: DocumentMeta,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.close_doc();
    }
}

impl Renderer {
    pub fn new(pdfium_path: &Path) -> Result<Self, String> {
        let pdfium = pdfium_bindings(pdfium_path)?;
        crate::perf::mark("engine.renderer_new");
        Ok(Self { pdfium, doc: None })
    }

    fn bindings(&self) -> &'static dyn PdfiumLibraryBindings {
        self.pdfium.bindings()
    }

    fn close_doc(&mut self) {
        if let Some(doc) = self.doc.take() {
            unsafe {
                self.bindings().FPDF_CloseDocument(doc.raw);
            }
        }
    }

    /// Opens a PDF, replacing any previously open document.
    pub fn open(&mut self, path: &Path) -> Result<DocumentMeta, String> {
        crate::perf::mark("engine.open.start");
        self.close_doc();

        let path_str = path
            .to_str()
            .ok_or_else(|| "Dosya yolu geçersiz karakterler içeriyor.".to_string())?;
        if !path.is_file() {
            return Err("Dosya bulunamadı.".to_string());
        }

        let b = self.bindings();
        let raw = unsafe { b.FPDF_LoadDocument(path_str, None) };
        crate::perf::mark("engine.load_document");
        if raw.is_null() {
            let code = unsafe { b.FPDF_GetLastError() } as u64;
            return Err(match code {
                FPDF_ERR_PASSWORD => {
                    "Bu PDF parola korumalı; parola girişi henüz desteklenmiyor.".to_string()
                }
                2 => "Dosya açılamadı (bulunamadı veya izin yok).".to_string(),
                3 => "Dosya geçerli bir PDF değil veya bozuk.".to_string(),
                5 => "PDF güvenlik ilkesi nedeniyle açılamıyor.".to_string(),
                _ => format!("PDF açılamadı (PDFium hata kodu {code})."),
            });
        }

        let page_count = unsafe { b.FPDF_GetPageCount(raw) };
        if page_count <= 0 {
            unsafe { b.FPDF_CloseDocument(raw) };
            return Err("Belgede açılabilir sayfa bulunamadı.".to_string());
        }

        let page_total = page_count as usize;
        // Read page sizes from the page tree only; FPDF_LoadPage would parse
        // every page's content stream and make opening large textbooks slow.
        let mut pages = Vec::with_capacity(page_total);
        for index in 0..page_count {
            let mut size = FS_SIZEF {
                width: 0.0,
                height: 0.0,
            };
            let info = if unsafe { b.FPDF_GetPageSizeByIndexF(raw, index, &mut size) } != 0 {
                PageInfo {
                    width_pt: size.width,
                    height_pt: size.height,
                }
                .sanitized()
            } else {
                PageInfo {
                    width_pt: 595.0,
                    height_pt: 842.0,
                }
            };
            pages.push(info);
        }
        crate::perf::mark("engine.page_sizes");

        let title = get_meta_text(b, raw, "Title").filter(|t| !t.is_empty());
        let outline = collect_outline(b, raw, pages.len());

        let meta = DocumentMeta {
            pages,
            outline,
            title,
            book_map: None,
        };
        self.doc = Some(OpenDoc {
            raw,
            meta: meta.clone(),
        });
        crate::perf::mark("engine.open.done");
        Ok(meta)
    }

    pub fn page_count(&self) -> usize {
        self.doc.as_ref().map(|d| d.meta.pages.len()).unwrap_or(0)
    }

    fn start_book_scan(&self, generation: u64) -> Option<BookScanState> {
        let doc = self.doc.as_ref()?;
        let page_total = doc.meta.pages.len();
        Some(BookScanState {
            generation,
            sample: sample_indices(page_total, BOOK_SCAN_SAMPLE_PAGES),
            cursor: 0,
            labels: vec![None; page_total],
            offset_counts: Vec::new(),
            finished: false,
        })
    }

    fn detect_book_page_label(&self, index0: usize) -> Option<u32> {
        let doc = self.doc.as_ref()?;
        let info = doc.meta.pages.get(index0)?;
        let b = self.bindings();
        let page = unsafe { b.FPDF_LoadPage(doc.raw, index0 as i32) };
        if page.is_null() {
            return None;
        }
        let chars = collect_edge_text_chars(b, page, info.height_pt);
        let label = detect_printed_page_number(&chars, info.width_pt as f64, info.height_pt as f64);
        unsafe { b.FPDF_ClosePage(page) };
        label
    }

    /// Detects the printed-page offset by sampling text glyphs in the top and
    /// bottom edge bands. The worker interleaves this with render jobs so it
    /// never delays first paint or blocks scrolling for long.
    pub fn scan_book_map(&self) -> Option<BookMap> {
        let mut state = self.start_book_scan(0)?;
        while !step_book_scan(self, &mut state) {}
        infer_book_map(&state.labels)
    }

    /// Loads one page and extracts its URI link annotations. Called on demand
    /// after the first paint instead of scanning every page at open.
    pub fn page_links(&self, page_index: usize) -> Result<Vec<PageLink>, String> {
        let doc = self
            .doc
            .as_ref()
            .ok_or_else(|| "Açık belge yok.".to_string())?;
        let info = doc
            .meta
            .pages
            .get(page_index)
            .ok_or_else(|| format!("Sayfa aralık dışı: {page_index}"))?;
        let b = self.bindings();
        let page = unsafe { b.FPDF_LoadPage(doc.raw, page_index as i32) };
        if page.is_null() {
            return Err(format!("Sayfa yüklenemedi: {page_index}"));
        }
        let links = if info.width_pt.is_finite()
            && info.height_pt.is_finite()
            && info.width_pt > 0.0
            && info.height_pt > 0.0
        {
            collect_page_links(b, doc.raw, page, info.height_pt)
        } else {
            Vec::new()
        };
        unsafe { b.FPDF_ClosePage(page) };
        Ok(links)
    }

    /// Renders several tiles of the same page while keeping the PDFium page
    /// loaded once, avoiding a content-stream parse per tile. Each successful
    /// tile is delivered immediately through `on_tile`.
    pub fn render_tile_batch<F>(
        &self,
        jobs: &[RenderJob],
        mut on_tile: F,
    ) -> Vec<Result<(), String>>
    where
        F: FnMut(Rendered),
    {
        let Some(doc) = self.doc.as_ref() else {
            return jobs
                .iter()
                .map(|_| Err("Açık belge yok.".to_string()))
                .collect();
        };
        let Some(first) = jobs.first() else {
            return Vec::new();
        };
        let RenderJob::Tile {
            page: first_page, ..
        } = first
        else {
            return jobs
                .iter()
                .map(|job| self.render(job).map(&mut on_tile))
                .collect();
        };
        let same_page = jobs
            .iter()
            .all(|job| matches!(job, RenderJob::Tile { page, .. } if page == first_page));
        if !same_page {
            return jobs
                .iter()
                .map(|job| self.render(job).map(&mut on_tile))
                .collect();
        }
        let Some(info) = doc.meta.pages.get(*first_page) else {
            let err = format!("Sayfa aralık dışı: {first_page}");
            return jobs.iter().map(|_| Err(err.clone())).collect();
        };
        let b = self.bindings();
        let page = unsafe { b.FPDF_LoadPage(doc.raw, *first_page as i32) };
        if page.is_null() {
            let err = format!("Sayfa yüklenemedi: {first_page}");
            return jobs.iter().map(|_| Err(err.clone())).collect();
        }
        let mut results = Vec::with_capacity(jobs.len());
        for job in jobs {
            let result = (|| -> Result<Rendered, String> {
                let RenderJob::Tile {
                    col,
                    row,
                    scale,
                    tile_px,
                    ..
                } = job
                else {
                    return Err("Toplu render yalnızca döşemeler içindir.".to_string());
                };
                let key = job.key();
                let page_px = page_px_size(info, *scale);
                let rect = tile_rect(page_px, *tile_px, *col, *row)
                    .ok_or_else(|| format!("Döşeme aralık dışı: {col},{row}"))?;
                let sx = page_px.0 as f32 / info.width_pt.max(0.01);
                let sy = page_px.1 as f32 / info.height_pt.max(0.01);
                let (w, h, bgra) = self.render_pixels_loaded(
                    b,
                    page,
                    sx,
                    sy,
                    (rect.x, rect.y),
                    (rect.width, rect.height),
                )?;
                Ok(Rendered {
                    key,
                    width: w,
                    height: h,
                    bgra,
                })
            })();
            match result {
                Ok(image) => {
                    on_tile(image);
                    results.push(Ok(()));
                }
                Err(err) => results.push(Err(err)),
            }
        }
        unsafe { b.FPDF_ClosePage(page) };
        results
    }

    /// Renders the requested preview, thumbnail or tile.
    pub fn render(&self, job: &RenderJob) -> Result<Rendered, String> {
        let doc = self
            .doc
            .as_ref()
            .ok_or_else(|| "Açık belge yok.".to_string())?;
        let key = job.key();

        match job {
            RenderJob::Base { page } => {
                let info = doc
                    .meta
                    .pages
                    .get(*page)
                    .ok_or_else(|| format!("Sayfa aralık dışı: {page}"))?;
                let scale = BASE_WIDTH_PX as f32 / info.width_pt;
                let px = page_px_size(info, scale);
                self.render_region(doc.raw, *page, (px.0, px.1), (0, 0), (px.0, px.1), key)
            }
            RenderJob::Thumb { page, width } => {
                let info = doc
                    .meta
                    .pages
                    .get(*page)
                    .ok_or_else(|| format!("Sayfa aralık dışı: {page}"))?;
                let scale = (*width).max(8) as f32 / info.width_pt;
                let px = page_px_size(info, scale);
                self.render_region(doc.raw, *page, (px.0, px.1), (0, 0), (px.0, px.1), key)
            }
            RenderJob::Tile {
                page,
                col,
                row,
                scale,
                tile_px,
                ..
            } => {
                let info = doc
                    .meta
                    .pages
                    .get(*page)
                    .ok_or_else(|| format!("Sayfa aralık dışı: {page}"))?;
                let px = page_px_size(info, *scale);
                let rect = tile_rect(px, *tile_px, *col, *row)
                    .ok_or_else(|| format!("Döşeme aralık dışı: {col},{row}"))?;
                self.render_region(
                    doc.raw,
                    *page,
                    px,
                    (rect.x, rect.y),
                    (rect.width, rect.height),
                    key,
                )
            }
        }
    }

    /// Renders a whole page at `scale` pixels per point. Used by tests and the
    /// self-test as a reference; the viewer itself never calls this at high zoom.
    pub fn render_full_page(&self, page: usize, scale: f32) -> Result<Rendered, String> {
        let doc = self
            .doc
            .as_ref()
            .ok_or_else(|| "Açık belge yok.".to_string())?;
        let info = doc
            .meta
            .pages
            .get(page)
            .ok_or_else(|| format!("Sayfa aralık dışı: {page}"))?;
        let px = page_px_size(info, scale);
        let key = RenderKey::Tile {
            page,
            col: 0,
            row: 0,
            scale_q: (scale * 1000.0).round() as u32,
        };
        self.render_region(doc.raw, page, px, (0, 0), px, key)
    }

    fn page_px_scale(&self, page: usize, px: (u32, u32)) -> Result<(f32, f32), String> {
        let doc = self
            .doc
            .as_ref()
            .ok_or_else(|| "Açık belge yok.".to_string())?;
        let info = doc
            .meta
            .pages
            .get(page)
            .ok_or_else(|| format!("Sayfa aralık dışı: {page}"))?;
        Ok((px.0 as f32 / info.width_pt, px.1 as f32 / info.height_pt))
    }

    /// Renders a crop around a tapped page point and decodes all QR codes in
    /// it. Returned quads are in top-left-origin PDF points.
    pub fn decode_qr_at(
        &self,
        page_index: usize,
        tap_x_pt: f32,
        tap_y_pt: f32,
    ) -> Result<Vec<QrCode>, String> {
        let doc = self
            .doc
            .as_ref()
            .ok_or_else(|| "Açık belge yok.".to_string())?;
        let info = doc
            .meta
            .pages
            .get(page_index)
            .ok_or_else(|| format!("Sayfa aralık dışı: {page_index}"))?;
        if !tap_x_pt.is_finite()
            || !tap_y_pt.is_finite()
            || tap_x_pt < 0.0
            || tap_y_pt < 0.0
            || tap_x_pt > info.width_pt
            || tap_y_pt > info.height_pt
        {
            return Ok(Vec::new());
        }

        let x0 = (tap_x_pt - QR_SCAN_HALF_PT).clamp(0.0, info.width_pt);
        let y0 = (tap_y_pt - QR_SCAN_HALF_PT).clamp(0.0, info.height_pt);
        let x1 = (tap_x_pt + QR_SCAN_HALF_PT).clamp(0.0, info.width_pt);
        let y1 = (tap_y_pt + QR_SCAN_HALF_PT).clamp(0.0, info.height_pt);
        if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
            return Ok(Vec::new());
        }

        let full_px = page_px_size(info, QR_SCAN_SCALE);
        let sx = full_px.0 as f32 / info.width_pt.max(0.01);
        let sy = full_px.1 as f32 / info.height_pt.max(0.01);
        let origin_x = ((x0 * sx).floor() as i64).clamp(0, full_px.0 as i64 - 1) as u32;
        let origin_y = ((y0 * sy).floor() as i64).clamp(0, full_px.1 as i64 - 1) as u32;
        let end_x = ((x1 * sx).ceil() as i64).clamp(origin_x as i64 + 1, full_px.0 as i64) as u32;
        let end_y = ((y1 * sy).ceil() as i64).clamp(origin_y as i64 + 1, full_px.1 as i64) as u32;
        let out_px = (end_x - origin_x, end_y - origin_y);

        let (w, h, bgra) =
            self.render_pixels(doc.raw, page_index, full_px, (origin_x, origin_y), out_px)?;

        let pixel_count = (w as usize).saturating_mul(h as usize);
        let mut luma = Vec::with_capacity(pixel_count);
        for px in bgra.chunks_exact(4) {
            let b = px[0] as u32;
            let g = px[1] as u32;
            let r = px[2] as u32;
            luma.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
        }
        let w_usize = w as usize;
        let mut prepared =
            rqrr::PreparedImage::prepare_from_greyscale(w_usize, h as usize, |x, y| {
                luma[y * w_usize + x]
            });
        let grids = prepared.detect_grids();
        let mut codes: Vec<QrCode> = Vec::new();
        for grid in grids {
            let Ok((_meta, text)) = grid.decode() else {
                continue;
            };
            let Some(url) = sanitize_url(&text) else {
                continue;
            };
            let mut quad = [PdfPoint { x: 0.0, y: 0.0 }; 4];
            for (slot, point) in quad.iter_mut().zip(grid.bounds.iter()) {
                *slot = PdfPoint {
                    x: (origin_x as f32 + point.x as f32) / sx,
                    y: (origin_y as f32 + point.y as f32) / sy,
                };
            }
            let code = QrCode { url, quad };
            if !codes
                .iter()
                .any(|existing| existing.url == code.url && existing.center() == code.center())
            {
                codes.push(code);
            }
        }
        Ok(codes)
    }

    fn render_region(
        &self,
        raw_doc: FPDF_DOCUMENT,
        page_index: usize,
        page_px: (u32, u32),
        origin_px: (u32, u32),
        out_px: (u32, u32),
        key: RenderKey,
    ) -> Result<Rendered, String> {
        let (w, h, bgra) = self.render_pixels(raw_doc, page_index, page_px, origin_px, out_px)?;
        Ok(Rendered {
            key,
            width: w,
            height: h,
            bgra,
        })
    }

    fn render_pixels(
        &self,
        raw_doc: FPDF_DOCUMENT,
        page_index: usize,
        page_px: (u32, u32),
        origin_px: (u32, u32),
        out_px: (u32, u32),
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let (sx, sy) = self.page_px_scale(page_index, page_px)?;
        let b = self.bindings();

        let page = unsafe { b.FPDF_LoadPage(raw_doc, page_index as i32) };
        if page.is_null() {
            return Err(format!("Sayfa yüklenemedi: {page_index}"));
        }
        let result = self.render_pixels_loaded(b, page, sx, sy, origin_px, out_px);
        unsafe { b.FPDF_ClosePage(page) };
        result
    }

    fn render_pixels_loaded(
        &self,
        b: &dyn PdfiumLibraryBindings,
        page: FPDF_PAGE,
        sx: f32,
        sy: f32,
        origin_px: (u32, u32),
        out_px: (u32, u32),
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let (w, h) = out_px;
        if w == 0 || h == 0 {
            return Err("Geçersiz render boyutu.".to_string());
        }
        let stride = (w as usize) * 4;
        let mut bgra = vec![0u8; stride * h as usize];

        let bitmap = unsafe {
            b.FPDFBitmap_CreateEx(
                w as i32,
                h as i32,
                FPDF_BITMAP_BGRA,
                bgra.as_mut_ptr() as *mut std::ffi::c_void,
                stride as i32,
            )
        };
        if bitmap.is_null() {
            return Err("PDFium bitmap oluşturulamadı.".to_string());
        }

        unsafe {
            let _ = b.FPDFBitmap_FillRect(bitmap, 0, 0, w as i32, h as i32, 0xFFFF_FFFF);
            let matrix = FS_MATRIX {
                a: sx,
                b: 0.0,
                c: 0.0,
                d: sy,
                e: -(origin_px.0 as f32),
                f: -(origin_px.1 as f32),
            };
            let clip = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: w as f32,
                bottom: h as f32,
            };
            b.FPDF_RenderPageBitmapWithMatrix(bitmap, page, &matrix, &clip, RENDER_FLAGS);
            b.FPDFBitmap_Destroy(bitmap);
        }

        // PDFium fills BGRx bytes; make alpha explicitly opaque.
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 0xFF;
        }
        Ok((w, h, bgra))
    }
}

fn get_meta_text(b: &dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT, tag: &str) -> Option<String> {
    unsafe {
        let needed = b.FPDF_GetMetaText(doc, tag, std::ptr::null_mut(), 0) as usize;
        if needed <= 2 {
            return None;
        }
        let mut buf = vec![0u8; needed];
        let written = b.FPDF_GetMetaText(
            doc,
            tag,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            needed as u64,
        ) as usize;
        if written == 0 {
            return None;
        }
        buf.truncate(written.min(buf.len()));
        let text = decode_pdf_text(&buf);
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn collect_outline(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    page_count: usize,
) -> Vec<OutlineEntry> {
    let mut out = Vec::new();
    const MAX_DEPTH: u32 = 12;
    const MAX_ENTRIES: usize = 4000;

    unsafe fn walk(
        b: &dyn PdfiumLibraryBindings,
        doc: FPDF_DOCUMENT,
        first: FPDF_BOOKMARK,
        depth: u32,
        page_count: usize,
        out: &mut Vec<OutlineEntry>,
    ) {
        let mut current = first;
        let mut guard = 0usize;
        while !current.is_null() && guard < 10_000 && out.len() < MAX_ENTRIES {
            guard += 1;

            let title = bookmark_title(b, current);
            let dest = b.FPDFBookmark_GetDest(doc, current);
            let page = if dest.is_null() {
                None
            } else {
                let idx = b.FPDFDest_GetDestPageIndex(doc, dest);
                if idx >= 0 && (idx as usize) < page_count {
                    Some(idx as usize)
                } else {
                    None
                }
            };
            out.push(OutlineEntry {
                title: if title.is_empty() {
                    "Adsız başlık".to_string()
                } else {
                    title
                },
                page,
                depth,
            });

            if depth + 1 < MAX_DEPTH {
                let child = b.FPDFBookmark_GetFirstChild(doc, current);
                if !child.is_null() {
                    walk(b, doc, child, depth + 1, page_count, out);
                }
            }
            current = b.FPDFBookmark_GetNextSibling(doc, current);
        }
    }

    unsafe fn bookmark_title(b: &dyn PdfiumLibraryBindings, bm: FPDF_BOOKMARK) -> String {
        let needed = b.FPDFBookmark_GetTitle(bm, std::ptr::null_mut(), 0) as usize;
        if needed == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; needed];
        let written =
            b.FPDFBookmark_GetTitle(bm, buf.as_mut_ptr() as *mut std::ffi::c_void, needed as u64)
                as usize;
        if written == 0 {
            return String::new();
        }
        buf.truncate(written.min(buf.len()));
        decode_pdf_text(&buf)
    }

    unsafe {
        let first = b.FPDFBookmark_GetFirstChild(doc, std::ptr::null_mut());
        if !first.is_null() {
            walk(b, doc, first, 0, page_count, &mut out);
        }
    }
    out
}

/// Collects text glyph boxes from the top and bottom edge bands of a page.
/// Only these bands are needed to detect the printed page number, so the
/// intermediate vector stays small even for text-heavy pages.
fn collect_edge_text_chars(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    page_height_pt: f32,
) -> Vec<TextChar> {
    let mut out = Vec::new();
    if !page_height_pt.is_finite() || page_height_pt <= 0.0 {
        return out;
    }
    let height = page_height_pt as f64;
    let band = height * EDGE_BAND_FRACTION;
    unsafe {
        let text_page = b.FPDFText_LoadPage(page);
        if text_page.is_null() {
            return out;
        }
        let count = b.FPDFText_CountChars(text_page);
        if count > 0 {
            for i in 0..count {
                let unicode = b.FPDFText_GetUnicode(text_page, i) as u32;
                let Some(ch) = char::from_u32(unicode) else {
                    continue;
                };
                if ch == '\0' || ch.is_control() {
                    continue;
                }
                let (mut left, mut right, mut bottom, mut top) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
                if b.FPDFText_GetCharBox(text_page, i, &mut left, &mut right, &mut bottom, &mut top)
                    == 0
                {
                    continue;
                }
                if !(left.is_finite() && right.is_finite() && bottom.is_finite() && top.is_finite())
                {
                    continue;
                }
                let center_y = (bottom + top) * 0.5;
                if center_y < 0.0 || center_y > height {
                    continue;
                }
                if center_y <= band || center_y >= height - band {
                    let ch = if ch.is_whitespace() { ' ' } else { ch };
                    out.push(TextChar::new(ch, left, right, bottom, top));
                }
            }
        }
        b.FPDFText_ClosePage(text_page);
    }
    out
}

fn collect_page_links(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    page: FPDF_PAGE,
    page_height_pt: f32,
) -> Vec<PageLink> {
    const FPDF_ANNOT_LINK_SUBTYPE: i32 = 2;
    const PDFACTION_URI_TYPE: std::os::raw::c_ulong = 3;
    const MAX_LINKS_PER_PAGE: usize = 4096;

    let mut links = Vec::new();
    unsafe {
        let count = b.FPDFPage_GetAnnotCount(page);
        if count <= 0 {
            return links;
        }
        let limit = (count as usize).min(MAX_LINKS_PER_PAGE);
        for index in 0..limit {
            let annot = b.FPDFPage_GetAnnot(page, index as i32);
            if annot.is_null() {
                continue;
            }
            let subtype = b.FPDFAnnot_GetSubtype(annot);
            if subtype == FPDF_ANNOT_LINK_SUBTYPE {
                let link = b.FPDFAnnot_GetLink(annot);
                if !link.is_null() {
                    let action = b.FPDFLink_GetAction(link);
                    if !action.is_null() && b.FPDFAction_GetType(action) == PDFACTION_URI_TYPE {
                        if let Some(url) = action_uri_path(b, doc, action) {
                            let mut raw = FS_RECTF {
                                left: 0.0,
                                top: 0.0,
                                right: 0.0,
                                bottom: 0.0,
                            };
                            if b.FPDFAnnot_GetRect(annot, &mut raw) != 0 {
                                let rect = LinkRect::from_pdf_user_rect(
                                    page_height_pt,
                                    raw.left,
                                    raw.top,
                                    raw.right,
                                    raw.bottom,
                                );
                                if rect.x0.is_finite()
                                    && rect.y0.is_finite()
                                    && rect.x1.is_finite()
                                    && rect.y1.is_finite()
                                    && rect.width() > 0.1
                                    && rect.height() > 0.1
                                {
                                    links.push(PageLink { url, rect });
                                }
                            }
                        }
                    }
                }
            }
            b.FPDFPage_CloseAnnot(annot);
        }
    }
    links
}

fn action_uri_path(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    action: FPDF_ACTION,
) -> Option<String> {
    unsafe {
        let needed = b.FPDFAction_GetURIPath(doc, action, std::ptr::null_mut(), 0) as usize;
        if needed <= 1 {
            return None;
        }
        let mut buf = vec![0u8; needed];
        let written = b.FPDFAction_GetURIPath(
            doc,
            action,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            needed as std::os::raw::c_ulong,
        ) as usize;
        if written == 0 {
            return None;
        }
        buf.truncate(written.min(buf.len()));
        while buf.last() == Some(&0) {
            buf.pop();
        }
        let text = String::from_utf8_lossy(&buf);
        sanitize_url(&text)
    }
}

/// Decodes the UTF-16 strings returned by PDFium's metadata and bookmark APIs.
///
/// PDFium returns UTF-16LE *without* a BOM and includes a trailing NUL code
/// unit; UTF-16BE with BOM is handled as well for completeness.
pub fn decode_pdf_text(bytes: &[u8]) -> String {
    let (le, body) = if bytes.starts_with(&[0xFF, 0xFE]) {
        (true, &bytes[2..])
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        (false, &bytes[2..])
    } else {
        (true, bytes)
    };

    let mut units: Vec<u16> = body
        .chunks_exact(2)
        .map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    if let Some(nul) = units.iter().position(|&u| u == 0) {
        units.truncate(nul);
    }
    String::from_utf16_lossy(&units).trim().to_string()
}

/// Incremental printed-page sampling state owned by the worker.
struct BookScanState {
    generation: u64,
    sample: Vec<usize>,
    cursor: usize,
    labels: Vec<Option<u32>>,
    offset_counts: Vec<(i64, usize)>,
    finished: bool,
}

/// Scans at most one sampled page. Returns true once sampling is complete
/// (all samples visited or five pages agreed on the same non-zero offset).
fn step_book_scan(renderer: &Renderer, state: &mut BookScanState) -> bool {
    if state.finished {
        return true;
    }
    if let Some(&index0) = state.sample.get(state.cursor) {
        state.cursor += 1;
        if let Some(number) = renderer.detect_book_page_label(index0) {
            state.labels[index0] = Some(number);
            let offset = number as i64 - (index0 as i64 + 1);
            if let Some(entry) = state.offset_counts.iter_mut().find(|(o, _)| *o == offset) {
                entry.1 += 1;
            } else {
                state.offset_counts.push((offset, 1));
            }
            // Five pages agreeing on the same non-zero offset is decisive;
            // stop sampling early on consistent textbooks.
            if offset != 0
                && state
                    .offset_counts
                    .iter()
                    .any(|(o, count)| *o == offset && *count >= 5)
            {
                state.finished = true;
            }
        }
    }
    if state.cursor >= state.sample.len() {
        state.finished = true;
    }
    state.finished
}

/// Starts the single PDFium worker thread.
pub fn spawn_worker(
    pdfium_path: PathBuf,
    commands: async_channel::Receiver<Command>,
    events: async_channel::Sender<Event>,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("veilpdf-render".to_string())
        .spawn(move || worker_main(pdfium_path, commands, events))
        .expect("render worker thread")
}

fn worker_main(
    pdfium_path: PathBuf,
    commands: async_channel::Receiver<Command>,
    events: async_channel::Sender<Event>,
) {
    let mut renderer: Option<Renderer> = None;
    let mut init_error: Option<String> = None;
    match Renderer::new(&pdfium_path) {
        Ok(r) => renderer = Some(r),
        Err(e) => init_error = Some(e),
    }

    let mut generation: u64 = 0;
    let mut current_doc = false;
    let mut pending: VecDeque<RenderJob> = VecDeque::new();
    let mut last_completed: Option<(u64, RenderKey)> = None;
    let mut book_scan: Option<BookScanState> = None;
    let mut just_scanned = false;
    let mut rendered_generation: Option<u64> = None;

    loop {
        // Always apply newly arrived commands before choosing the next job so
        // stale pending tiles are dropped immediately when the view changes.
        loop {
            match commands.try_recv() {
                Ok(cmd) => match handle_command(
                    cmd,
                    &mut renderer,
                    &init_error,
                    &events,
                    &mut generation,
                    &mut current_doc,
                    &mut pending,
                    &mut last_completed,
                    &mut book_scan,
                ) {
                    ControlFlow::Continue => {}
                    ControlFlow::Stop => return,
                },
                Err(async_channel::TryRecvError::Empty) => break,
                Err(async_channel::TryRecvError::Closed) => return,
            }
        }

        // Low-priority book-page scan: progresses page by page while idle and
        // interleaves one sampled page between render jobs once the first page
        // of this generation has been painted.
        if book_scan.is_some() {
            let idle = pending.is_empty();
            let first_painted = current_doc && rendered_generation == Some(generation);
            if idle || (!just_scanned && first_painted) {
                let mut finished = true;
                let mut finished_generation = generation;
                let mut finished_map = None;
                if let (Some(state), Some(r)) = (book_scan.as_mut(), renderer.as_ref()) {
                    finished = step_book_scan(r, state);
                    finished_generation = state.generation;
                    if finished {
                        finished_map = Some(infer_book_map(&state.labels));
                    }
                }
                just_scanned = true;
                if finished {
                    book_scan = None;
                    just_scanned = false;
                    crate::perf::mark("engine.book_scan.done");
                    let _ = events.send_blocking(Event::BookMapReady {
                        generation: finished_generation,
                        book_map: finished_map.flatten(),
                    });
                }
                continue;
            }
        }

        if let Some(job) = pending.pop_front() {
            let Some(r) = renderer.as_ref() else { continue };
            if !current_doc {
                continue;
            }
            if last_completed.as_ref() == Some(&(generation, job.key())) {
                // The UI has not yet observed this exact result; don't render it twice.
                continue;
            }
            if let RenderJob::Tile {
                page: tile_page, ..
            } = &job
            {
                // Keep the PDFium page loaded across up to a few consecutive
                // tiles of the same page; events are still sent per tile.
                let tile_page = *tile_page;
                let mut batch = vec![job];
                while batch.len() < MAX_TILE_BATCH {
                    let same_page = matches!(
                        pending.front(),
                        Some(RenderJob::Tile { page, .. }) if *page == tile_page
                    );
                    if !same_page {
                        break;
                    }
                    let Some(next) = pending.pop_front() else {
                        break;
                    };
                    if last_completed.as_ref() == Some(&(generation, next.key())) {
                        continue;
                    }
                    batch.push(next);
                }
                let started = Instant::now();
                let mut last_key: Option<RenderKey> = None;
                let results = r.render_tile_batch(&batch, |image| {
                    last_key = Some(image.key.clone());
                    let _ = events.send_blocking(Event::Rendered {
                        generation,
                        image,
                        elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                    });
                });
                if let Some(key) = last_key {
                    last_completed = Some((generation, key));
                    rendered_generation = Some(generation);
                    just_scanned = false;
                }
                for err in results.into_iter().filter_map(Result::err) {
                    eprintln!("[veilpdf] render job failed: {err}");
                }
                continue;
            }
            let key = job.key();
            let started = Instant::now();
            match r.render(&job) {
                Ok(image) => {
                    last_completed = Some((generation, key));
                    rendered_generation = Some(generation);
                    just_scanned = false;
                    let _ = events.send_blocking(Event::Rendered {
                        generation,
                        image,
                        elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                    });
                }
                Err(err) => {
                    eprintln!("[veilpdf] render job failed: {err}");
                }
            }
            continue;
        }

        // Nothing to render: sleep until the next command.
        match commands.recv_blocking() {
            Ok(cmd) => {
                if let ControlFlow::Stop = handle_command(
                    cmd,
                    &mut renderer,
                    &init_error,
                    &events,
                    &mut generation,
                    &mut current_doc,
                    &mut pending,
                    &mut last_completed,
                    &mut book_scan,
                ) {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

enum ControlFlow {
    Continue,
    Stop,
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: Command,
    renderer: &mut Option<Renderer>,
    init_error: &Option<String>,
    events: &async_channel::Sender<Event>,
    generation: &mut u64,
    current_doc: &mut bool,
    pending: &mut VecDeque<RenderJob>,
    last_completed: &mut Option<(u64, RenderKey)>,
    book_scan: &mut Option<BookScanState>,
) -> ControlFlow {
    match cmd {
        Command::Shutdown => ControlFlow::Stop,
        Command::Open {
            generation: gen,
            path,
        } => {
            *generation = gen;
            *current_doc = false;
            pending.clear();
            *last_completed = None;
            *book_scan = None;
            if let Some(err) = init_error {
                let _ = events.send_blocking(Event::Failed {
                    generation: gen,
                    message: err.clone(),
                });
                return ControlFlow::Continue;
            }
            let Some(r) = renderer.as_mut() else {
                let _ = events.send_blocking(Event::Failed {
                    generation: gen,
                    message: "Render motoru başlatılamadı.".to_string(),
                });
                return ControlFlow::Continue;
            };
            match r.open(&path) {
                Ok(meta) => {
                    *current_doc = true;
                    let _ = events.send_blocking(Event::Opened {
                        generation: gen,
                        meta,
                    });
                }
                Err(message) => {
                    let _ = events.send_blocking(Event::Failed {
                        generation: gen,
                        message,
                    });
                }
            }
            ControlFlow::Continue
        }
        Command::SetJobs {
            generation: gen,
            jobs,
        } => {
            if gen == *generation && *current_doc {
                pending.clear();
                pending.extend(jobs);
            }
            ControlFlow::Continue
        }
        Command::ScanBookMap { generation: gen } => {
            if gen == *generation && *current_doc && book_scan.is_none() {
                if let Some(r) = renderer.as_ref() {
                    *book_scan = r.start_book_scan(gen);
                    crate::perf::mark("engine.book_scan.start");
                }
            }
            ControlFlow::Continue
        }
        Command::ScanLinks {
            generation: gen,
            pages,
        } => {
            if gen == *generation && *current_doc {
                if let Some(r) = renderer.as_ref() {
                    for page in pages {
                        if page >= r.page_count() {
                            continue;
                        }
                        if let Ok(links) = r.page_links(page) {
                            let _ = events.send_blocking(Event::PageLinks {
                                generation: gen,
                                page,
                                links,
                            });
                        }
                    }
                }
            }
            ControlFlow::Continue
        }
        Command::DecodeQr {
            generation: gen,
            page,
            x_pt,
            y_pt,
        } => {
            if gen == *generation && *current_doc {
                if let Some(r) = renderer.as_ref() {
                    let links = r.page_links(page).unwrap_or_default();
                    let tap = PdfPoint { x: x_pt, y: y_pt };
                    let link_hit = crate::links::hit_link(&links, tap).cloned();
                    if link_hit.is_some() {
                        let _ = events.send_blocking(Event::QrDecoded {
                            generation: gen,
                            page,
                            codes: Vec::new(),
                            hit: None,
                            links,
                            link_hit,
                        });
                    } else {
                        match r.decode_qr_at(page, x_pt, y_pt) {
                            Ok(codes) => {
                                let hit = crate::links::hit_qr(&codes, tap).cloned();
                                let _ = events.send_blocking(Event::QrDecoded {
                                    generation: gen,
                                    page,
                                    codes,
                                    hit,
                                    links,
                                    link_hit: None,
                                });
                            }
                            Err(err) => {
                                eprintln!("[veilpdf] QR taraması başarısız: {err}");
                            }
                        }
                    }
                }
            }
            ControlFlow::Continue
        }
    }
}

/// Convenience for tests: full-page render helper over a `Renderer`.
pub fn render_tile_reference(
    renderer: &Renderer,
    page: usize,
    scale: f32,
    tile_px: u32,
    col: u32,
    row: u32,
) -> Result<Rendered, String> {
    let scale_q = (scale * 1000.0).round() as u32;
    renderer.render(&RenderJob::Tile {
        page,
        col,
        row,
        scale_q,
        scale,
        tile_px,
    })
}

#[allow(dead_code)]
fn _assert_tile_rect_used(_: TileRect) {}
