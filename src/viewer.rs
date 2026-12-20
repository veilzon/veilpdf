//! Viewer controller: pure job planning, caches, interaction state and syncing
//! the GTK widgets with the current document/view.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use libadwaita as adw;

use crate::book_pages::BookMap;
use crate::cache::ByteLru;
use crate::canvas::DocumentCanvas;
use crate::engine::{spawn_worker, Command, Event, RenderJob, RenderKey, Rendered, THUMB_WIDTH_PX};
use crate::links::{
    hit_link, hit_qr, locate_page_point, merge_qr_codes, open_external_url, PageLink, QrCode,
};
use crate::memory::{detect_budget, MemoryBudget};
use crate::model::{
    build_layout, capture_anchor, clamp_scroll, clamp_zoom, compute_fit_zoom, next_zoom_in,
    next_zoom_out, page_at_viewport_center, restore_scroll, scroll_for_page, zoom_percent,
    DocumentMeta, Layout, PageBox, ZoomAnchor, ZoomMode, PT_TO_PX,
};
use crate::progress::{self, SavedPosition};
use crate::recent;
use crate::sidebar::SidebarUi;
use crate::tiles::{page_px_size, tile_rect, visible_tiles, TileRect, TILE_MARGIN_PX, TILE_PX};

const SETTLE_MS: u64 = 140;
const PROGRESS_SAVE_MS: u64 = 600;
const HUD_HIDE_SECS: u32 = 3;
const KINETIC_FRICTION: f32 = 4.6;
const KINETIC_STOP_SPEED: f32 = 28.0;
const EASE_RATE: f32 = 18.0;

// ---------------------------------------------------------------------------
// Pure job planning (unit-testable without GTK)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
}

fn page_center_dist2(page: &PageBox, cx: f32, cy: f32, dpr: f32) -> f32 {
    let px = page.x + page.width * 0.5;
    let py = page.y + page.height * 0.5;
    let dx = (px - cx) * dpr;
    let dy = (py - cy) * dpr;
    dx * dx + dy * dy
}

/// Computes the ordered list of render jobs for the current view.
///
/// Order: base previews for visible pages, base previews for adjacent pages,
/// sharp tiles for visible pages (center-first, only when not interacting),
/// then requested thumbnails. Jobs already cached are skipped.
pub fn plan_jobs(
    meta: &DocumentMeta,
    layout: &Layout,
    viewport: Viewport,
    dpr: f32,
    interacting: bool,
    wanted_thumbs: &[usize],
    is_cached: impl Fn(&RenderKey) -> bool,
) -> Vec<RenderJob> {
    let mut jobs = Vec::new();
    if meta.pages.is_empty()
        || layout.pages.is_empty()
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return jobs;
    }
    let dpr = dpr.max(0.1);
    let vx0 = viewport.scroll_x;
    let vy0 = viewport.scroll_y;
    let vx1 = vx0 + viewport.width;
    let vy1 = vy0 + viewport.height;
    let vcx = (vx0 + vx1) * 0.5;
    let vcy = (vy0 + vy1) * 0.5;

    let mut visible: Vec<&PageBox> = layout
        .pages
        .iter()
        .filter(|p| p.x < vx1 && p.x + p.width > vx0 && p.y < vy1 && p.y + p.height > vy0)
        .collect();
    if visible.is_empty() {
        return jobs;
    }
    visible.sort_by(|a, b| {
        page_center_dist2(a, vcx, vcy, dpr)
            .total_cmp(&page_center_dist2(b, vcx, vcy, dpr))
            .then(a.page.cmp(&b.page))
    });

    let visible_ids: HashSet<usize> = visible.iter().map(|p| p.page).collect();
    let mut neighbor_ids: Vec<usize> = Vec::new();
    let first = visible.iter().map(|p| p.page).min().unwrap_or(0);
    let last = visible.iter().map(|p| p.page).max().unwrap_or(0);
    if first > 0 {
        neighbor_ids.push(first - 1);
    }
    if last + 1 < layout.pages.len() {
        neighbor_ids.push(last + 1);
    }
    neighbor_ids.retain(|p| !visible_ids.contains(p));

    // 1. Base previews for visible pages.
    for p in &visible {
        let key = RenderKey::Base { page: p.page };
        if !is_cached(&key) {
            jobs.push(RenderJob::Base { page: p.page });
        }
    }

    // 2. Base previews for adjacent pages (keeps fast scrolling filled in).
    for page in neighbor_ids {
        let key = RenderKey::Base { page };
        if !is_cached(&key) {
            jobs.push(RenderJob::Base { page });
        }
    }

    // 3. Sharp screen-resolution tiles (skipped while a gesture/animation runs).
    if !interacting {
        let scale = layout.zoom.max(0.01) * PT_TO_PX * dpr;
        let scale_q = (scale * 1000.0).round() as u32;
        let mut tile_jobs: Vec<(f32, RenderJob)> = Vec::new();

        for p in &visible {
            let Some(info) = meta.pages.get(p.page) else {
                continue;
            };
            let page_px = page_px_size(info, scale);
            let ix0 = (vx0 - p.x).max(0.0);
            let iy0 = (vy0 - p.y).max(0.0);
            let ix1 = (vx1 - p.x).min(p.width);
            let iy1 = (vy1 - p.y).min(p.height);
            if ix1 <= ix0 || iy1 <= iy0 {
                continue;
            }
            let visible_px = (ix0 * dpr, iy0 * dpr, ix1 * dpr, iy1 * dpr);
            let coords = visible_tiles(page_px, TILE_PX, visible_px, TILE_MARGIN_PX);
            let view_cx = (vcx - p.x) * dpr;
            let view_cy = (vcy - p.y) * dpr;
            for (col, row) in coords {
                let key = RenderKey::Tile {
                    page: p.page,
                    col,
                    row,
                    scale_q,
                };
                if is_cached(&key) {
                    continue;
                }
                let Some(rect) = tile_rect(page_px, TILE_PX, col, row) else {
                    continue;
                };
                let tcx = rect.x as f32 + rect.width as f32 * 0.5;
                let tcy = rect.y as f32 + rect.height as f32 * 0.5;
                let dist = (tcx - view_cx).powi(2) + (tcy - view_cy).powi(2);
                tile_jobs.push((
                    dist,
                    RenderJob::Tile {
                        page: p.page,
                        col,
                        row,
                        scale_q,
                        scale,
                        tile_px: TILE_PX,
                    },
                ));
            }
        }
        tile_jobs.sort_by(|a, b| {
            a.0.total_cmp(&b.0).then_with(|| {
                let ka = a.1.key();
                let kb = b.1.key();
                format!("{ka:?}").cmp(&format!("{kb:?}"))
            })
        });
        jobs.extend(tile_jobs.into_iter().map(|(_, job)| job));
    }

    // 4. Thumbnails last (they are tiny but not urgent).
    for &page in wanted_thumbs {
        if page >= meta.pages.len() {
            continue;
        }
        let key = RenderKey::Thumb { page };
        if !is_cached(&key) {
            jobs.push(RenderJob::Thumb {
                page,
                width: THUMB_WIDTH_PX,
            });
        }
    }

    jobs
}

// ---------------------------------------------------------------------------
// Core state
// ---------------------------------------------------------------------------

pub struct ActiveDoc {
    pub path: PathBuf,
    pub meta: DocumentMeta,
    pub layout: Layout,
    /// URI link annotations scanned lazily per 0-based page.
    pub links: HashMap<usize, Vec<PageLink>>,
}

pub struct ViewerCore {
    pub doc: Option<ActiveDoc>,
    pub generation: u64,
    pub pending_path: Option<PathBuf>,
    pub loading: bool,
    pub zoom_mode: ZoomMode,
    pub zoom: f32,
    pub view_w: f32,
    pub view_h: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub dpr: f32,
    pub interacting: bool,
    pub budget: MemoryBudget,
    pub base_cache: ByteLru<RenderKey, gdk::Texture>,
    pub tile_cache: ByteLru<RenderKey, gdk::Texture>,
    pub thumbs: HashMap<usize, (gdk::Texture, usize)>,
    pub thumb_order: VecDeque<usize>,
    pub thumb_used_bytes: usize,
    pub thumb_budget_bytes: usize,
    pub wanted_thumbs: Vec<usize>,
    /// Pages whose link scan request is in flight on the worker.
    pub links_in_flight: HashSet<usize>,
    /// QR targets decoded so far, per page (top-left-origin PDF points).
    pub qr_cache: HashMap<usize, Vec<QrCode>>,
    pub current_page: usize,
    pub fullscreen: bool,
    pub sidebar_open: bool,
    pub flap_before_fullscreen: bool,
    pub sidebar_populated: bool,
}

impl ViewerCore {
    pub fn new() -> Self {
        let budget = detect_budget();
        Self {
            doc: None,
            generation: 0,
            pending_path: None,
            loading: false,
            zoom_mode: ZoomMode::FitWidth,
            zoom: 1.0,
            view_w: 1100.0,
            view_h: 760.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            dpr: 1.0,
            interacting: false,
            budget,
            base_cache: ByteLru::new(budget.base_bytes),
            tile_cache: ByteLru::new(budget.tile_bytes),
            thumbs: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumb_used_bytes: 0,
            thumb_budget_bytes: budget.thumb_bytes,
            wanted_thumbs: Vec::new(),
            links_in_flight: HashSet::new(),
            qr_cache: HashMap::new(),
            current_page: 0,
            fullscreen: false,
            sidebar_open: true,
            flap_before_fullscreen: true,
            sidebar_populated: false,
        }
    }

    /// Pages currently intersecting the viewport, in layout order.
    pub fn visible_page_indices(&self) -> Vec<usize> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let vx0 = self.scroll_x;
        let vy0 = self.scroll_y;
        let vx1 = vx0 + self.view_w;
        let vy1 = vy0 + self.view_h;
        doc.layout
            .pages
            .iter()
            .filter(|p| p.x < vx1 && p.x + p.width > vx0 && p.y < vy1 && p.y + p.height > vy0)
            .map(|p| p.page)
            .collect()
    }

    pub fn is_cached(&self, key: &RenderKey) -> bool {
        match key {
            RenderKey::Base { .. } => self.base_cache.contains_key(key),
            RenderKey::Tile { .. } => self.tile_cache.contains_key(key),
            RenderKey::Thumb { page } => self.thumbs.contains_key(page),
        }
    }

    pub fn viewport(&self) -> Viewport {
        Viewport {
            width: self.view_w,
            height: self.view_h,
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
        }
    }

    pub fn render_scale(&self) -> f32 {
        self.zoom.max(0.01) * PT_TO_PX * self.dpr.max(0.1)
    }

    pub fn update_current_page(&mut self) {
        self.current_page = match &self.doc {
            Some(doc) => page_at_viewport_center(&doc.layout, self.scroll_y, self.view_h),
            None => 0,
        };
    }

    pub fn clamp_scroll_here(&mut self) {
        if let Some(doc) = &self.doc {
            let (x, y) = clamp_scroll(
                self.scroll_x,
                self.scroll_y,
                &doc.layout,
                self.view_w,
                self.view_h,
            );
            self.scroll_x = x;
            self.scroll_y = y;
            self.update_current_page();
        }
    }

    /// Clears cache pins, pins everything visible at the current zoom, and
    /// returns the ordered render jobs for this view.
    pub fn plan(&mut self) -> Vec<RenderJob> {
        self.base_cache.clear_pins();
        self.tile_cache.clear_pins();

        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let viewport = self.viewport();
        let dpr = self.dpr.max(0.1);
        let scale = self.render_scale();
        let scale_q = (scale * 1000.0).round() as u32;
        let vx0 = viewport.scroll_x;
        let vy0 = viewport.scroll_y;
        let vx1 = vx0 + viewport.width;
        let vy1 = vy0 + viewport.height;

        let mut visible_bases = Vec::new();
        let mut visible_tiles_keys = Vec::new();
        for p in &doc.layout.pages {
            if p.x < vx1 && p.x + p.width > vx0 && p.y < vy1 && p.y + p.height > vy0 {
                let base_key = RenderKey::Base { page: p.page };
                self.base_cache.pin(base_key.clone(), true);
                visible_bases.push(base_key);
                if let Some(info) = doc.meta.pages.get(p.page) {
                    let page_px = page_px_size(info, scale);
                    let ix0 = (vx0 - p.x).max(0.0) * dpr;
                    let iy0 = (vy0 - p.y).max(0.0) * dpr;
                    let ix1 = (vx1 - p.x).min(p.width) * dpr;
                    let iy1 = (vy1 - p.y).min(p.height) * dpr;
                    for (col, row) in
                        visible_tiles(page_px, TILE_PX, (ix0, iy0, ix1, iy1), TILE_MARGIN_PX)
                    {
                        visible_tiles_keys.push(RenderKey::Tile {
                            page: p.page,
                            col,
                            row,
                            scale_q,
                        });
                    }
                }
            }
        }
        for key in visible_tiles_keys {
            self.tile_cache.pin(key, true);
        }
        let _ = visible_bases;
        let _ = scale_q;

        let meta = &doc.meta;
        let layout = &doc.layout;
        plan_jobs(
            meta,
            layout,
            viewport,
            dpr,
            self.interacting,
            &self.wanted_thumbs,
            |key| self.is_cached(key),
        )
    }

    /// Recomputes the vertical position so that the anchored point stays under
    /// the focal point after zooming. Used by resize (fit modes).
    fn apply_zoom(&mut self, mode: ZoomMode, new_zoom: f32, focal_x: f32, focal_y: f32) {
        let new_zoom = clamp_zoom(new_zoom);
        let Some(doc) = &mut self.doc else {
            self.zoom_mode = mode;
            self.zoom = new_zoom;
            return;
        };
        let anchor = capture_anchor(
            &doc.layout,
            self.scroll_x + focal_x,
            self.scroll_y + focal_y,
            self.view_w,
            self.view_h,
            self.scroll_y,
        );
        self.zoom = new_zoom;
        self.zoom_mode = mode;
        doc.layout = build_layout(&doc.meta.pages, new_zoom, self.view_w, self.view_h);
        if let Some(anchor) = anchor {
            let (sx, sy) = restore_scroll(
                &doc.layout,
                anchor,
                focal_x,
                focal_y,
                self.view_w,
                self.view_h,
            );
            self.scroll_x = sx;
            self.scroll_y = sy;
        } else {
            self.clamp_scroll_here();
        }
        self.update_current_page();
    }

    pub fn zoom_about(&mut self, mode: ZoomMode, new_zoom: f32, focal_x: f32, focal_y: f32) {
        self.apply_zoom(mode, new_zoom, focal_x, focal_y);
    }

    pub fn zoom_step_about(&mut self, zoom: f32, focal_x: f32, focal_y: f32) {
        self.apply_zoom(ZoomMode::Custom(clamp_zoom(zoom)), zoom, focal_x, focal_y);
    }

    pub fn set_fit_mode(&mut self, mode: ZoomMode) {
        let zoom = match &self.doc {
            Some(doc) => compute_fit_zoom(mode, &doc.meta.pages, self.view_w, self.view_h),
            None => 1.0,
        };
        self.apply_zoom(mode, zoom, self.view_w * 0.5, self.view_h * 0.5);
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) {
        let width = width.max(1.0);
        let height = height.max(1.0);
        if (width - self.view_w).abs() < 0.5 && (height - self.view_h).abs() < 0.5 {
            return;
        }
        let old_center_anchor = self.doc.as_ref().and_then(|doc| {
            capture_anchor(
                &doc.layout,
                self.scroll_x + self.view_w * 0.5,
                self.scroll_y + self.view_h * 0.5,
                self.view_w,
                self.view_h,
                self.scroll_y,
            )
        });
        self.view_w = width;
        self.view_h = height;
        let fit_mode = matches!(self.zoom_mode, ZoomMode::FitWidth | ZoomMode::FitPage);
        let Some(doc) = &mut self.doc else {
            return;
        };
        let old_zoom = self.zoom;
        let new_zoom = if fit_mode {
            compute_fit_zoom(self.zoom_mode, &doc.meta.pages, width, height)
        } else {
            self.zoom
        };
        if (new_zoom - old_zoom).abs() > 1e-4 {
            let cap = self.tile_cache.cap_bytes();
            self.tile_cache = ByteLru::new(cap);
        }
        self.zoom = new_zoom;
        doc.layout = build_layout(&doc.meta.pages, new_zoom, width, height);
        if let Some(anchor) = old_center_anchor {
            let (sx, sy) = restore_scroll(
                &doc.layout,
                anchor,
                width * 0.5,
                height * 0.5,
                width,
                height,
            );
            self.scroll_x = sx;
            self.scroll_y = sy;
        } else {
            self.clamp_scroll_here();
        }
        self.update_current_page();
    }

    /// Inserts a thumbnail, evicting least-recently-used thumbnails until the
    /// byte budget is met. Returns evicted page indices so the sidebar can
    /// drop its picture references and release the textures.
    pub fn insert_thumb(&mut self, page: usize, texture: gdk::Texture, bytes: usize) -> Vec<usize> {
        if let Some((_, old_bytes)) = self.thumbs.remove(&page) {
            self.thumb_used_bytes = self.thumb_used_bytes.saturating_sub(old_bytes);
            self.thumb_order.retain(|&p| p != page);
        }
        self.thumb_order.push_back(page);
        self.thumbs.insert(page, (texture, bytes));
        self.thumb_used_bytes += bytes;
        let mut evicted = Vec::new();
        while self.thumb_used_bytes > self.thumb_budget_bytes && self.thumb_order.len() > 1 {
            let Some(old) = self.thumb_order.pop_front() else {
                break;
            };
            if old == page {
                self.thumb_order.push_back(old);
                break;
            }
            if let Some((_, old_bytes)) = self.thumbs.remove(&old) {
                self.thumb_used_bytes = self.thumb_used_bytes.saturating_sub(old_bytes);
                evicted.push(old);
            }
        }
        evicted
    }

    pub fn zoom_mode_name(&self) -> &'static str {
        match self.zoom_mode {
            ZoomMode::FitWidth => "Genişliğe sığdır",
            ZoomMode::FitPage => "Sayfaya sığdır",
            ZoomMode::Custom(_) => "Özel",
        }
    }
}

// ---------------------------------------------------------------------------
// UI handles shared with the Viewer
// ---------------------------------------------------------------------------

pub struct UiHandles {
    pub window: gtk::ApplicationWindow,
    pub header: adw::HeaderBar,
    pub sidebar_btn: gtk::Button,
    pub stack: gtk::Stack,
    pub loader_spinner: gtk::Spinner,
    pub loader_overlay: gtk::Box,
    pub canvas: DocumentCanvas,
    pub sidebar_revealer: gtk::Revealer,
    pub sidebar_sep: gtk::Separator,
    pub sidebar: SidebarUi,
    pub status_bar: gtk::Box,
    pub status_label: gtk::Label,
    pub title_label: gtk::Label,
    pub page_box: gtk::Box,
    pub page_entry: gtk::Entry,
    pub page_total_label: gtk::Label,
    pub prev_page_btn: gtk::Button,
    pub next_page_btn: gtk::Button,
    pub zoom_group: gtk::Box,
    pub zoom_label: gtk::Label,
    pub zoom_in_btn: gtk::Button,
    pub zoom_out_btn: gtk::Button,
    pub zoom_menu_btn: gtk::MenuButton,
    pub zoom_popover: gtk::Popover,
    pub fullscreen_btn: gtk::Button,
    pub vadj: gtk::Adjustment,
    pub scrollbar: gtk::Scrollbar,
    pub hud: gtk::Revealer,
    pub hud_page_label: gtk::Label,
    pub hud_zoom_label: gtk::Label,
    pub hud_prev_btn: gtk::Button,
    pub hud_next_btn: gtk::Button,
    pub hud_zoom_in_btn: gtk::Button,
    pub hud_zoom_out_btn: gtk::Button,
    pub hud_exit_btn: gtk::Button,
    pub toast_overlay: adw::ToastOverlay,
}

impl UiHandles {
    pub fn toast(&self, message: &str) {
        let toast = adw::Toast::new(message);
        toast.set_timeout(3);
        self.toast_overlay.add_toast(toast);
    }
}

// ---------------------------------------------------------------------------
// Animations and gestures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum ScrollAnim {
    None,
    Kinetic { vx: f32, vy: f32, last_t: f64 },
    Ease { target_x: f32, target_y: f32 },
}

#[derive(Clone, Copy, Debug)]
struct DragState {
    start_scroll_x: f32,
    start_scroll_y: f32,
    last_ox: f64,
    last_oy: f64,
    last_t: f64,
    vel_x: f32,
    vel_y: f32,
}

#[derive(Clone, Copy, Debug)]
struct PinchState {
    start_zoom: f32,
    anchor: Option<ZoomAnchor>,
}

fn now_secs() -> f64 {
    glib::monotonic_time() as f64 / 1_000_000.0
}

/// Chooses the stack page while a document is loading or open: never flash
/// the welcome screen during an open operation.
pub fn stack_page_for(has_doc: bool, loading: bool) -> &'static str {
    if has_doc || loading {
        "viewer"
    } else {
        "welcome"
    }
}

/// Text shown in the page box, status bar and fullscreen HUD for the current
/// page. When a document has a printed-page map (e.g. PDF page 15 is printed
/// page 14), the page entry displays and accepts book page numbers while the
/// status bar shows both numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageIndicator {
    pub entry: String,
    pub total_label: String,
    pub status: String,
    pub hud: String,
    pub placeholder: &'static str,
    pub tooltip: String,
}

impl PageIndicator {
    pub fn new(
        current_page0: usize,
        total: usize,
        book_map: Option<BookMap>,
        zoom: f32,
        mode_name: &str,
    ) -> Self {
        let pdf_page = current_page0 + 1;
        let zoom_pct = zoom_percent(zoom);
        let Some(map) = book_map else {
            return Self {
                entry: pdf_page.to_string(),
                total_label: format!("/ {total}"),
                status: format!("Sayfa {pdf_page} / {total} · %{zoom_pct} {mode_name}"),
                hud: format!("{pdf_page} / {total}"),
                placeholder: "1",
                tooltip: "Sayfa numarası (Enter ile git)".to_string(),
            };
        };
        let book_page = map.book_page_for_pdf(current_page0);
        let book_total = map.book_total(total).max(1);
        let numbered = book_page > 0;
        let entry = if numbered {
            book_page.to_string()
        } else {
            String::new()
        };
        let status = if numbered {
            format!("Kitap {book_page} · PDF {pdf_page} / {total} · %{zoom_pct} {mode_name}")
        } else {
            format!("PDF {pdf_page} / {total} · %{zoom_pct} {mode_name}")
        };
        let hud = if numbered {
            format!("Kitap {book_page} / {book_total}")
        } else {
            format!("{pdf_page} / {total}")
        };
        Self {
            entry,
            total_label: format!("/ {book_total}"),
            status,
            hud,
            placeholder: "–",
            tooltip: "Kitap sayfası numarası (Enter ile git)".to_string(),
        }
    }

    /// Resolves typed page-box input to a 0-based PDF page index. Book maps
    /// interpret the number as the printed page number; results are clamped to
    /// the document bounds.
    pub fn target_page(input: i64, total: usize, book_map: Option<BookMap>) -> Option<usize> {
        if total == 0 {
            return None;
        }
        if input <= 0 {
            return Some(0);
        }
        if let Some(map) = book_map {
            return map.pdf_index_for_book(input, total);
        }
        if input == 1 {
            return Some(0);
        }
        let last = (total - 1) as i64;
        Some((input - 1).min(last) as usize)
    }
}

pub fn texture_from_rendered(image: Rendered) -> (gdk::Texture, usize) {
    let bytes_len = image.width as usize * image.height as usize * 4;
    let bytes = glib::Bytes::from_owned(image.bgra);
    let memory = gdk::MemoryTexture::new(
        image.width as i32,
        image.height as i32,
        gdk::MemoryFormat::B8g8r8a8,
        &bytes,
        image.width as usize * 4,
    );
    (memory.upcast(), bytes_len)
}

// ---------------------------------------------------------------------------
// Viewer
// ---------------------------------------------------------------------------

pub struct Viewer {
    pub core: RefCell<ViewerCore>,
    pub ui: UiHandles,
    pub worker_tx: async_channel::Sender<Command>,
    settle_token: Cell<u64>,
    pub(crate) syncing_scrollbar: Cell<bool>,
    pub(crate) syncing_ui: Cell<bool>,
    last_ui_page: Cell<Option<usize>>,
    anim: RefCell<ScrollAnim>,
    drag: Cell<Option<DragState>>,
    pinch: Cell<Option<PinchState>>,
    hud_token: Cell<u64>,
    last_pointer: Cell<(f64, f64)>,
    redraw_page: Cell<Option<usize>>,
    hover_clickable: Cell<bool>,
    tap_moved: Cell<bool>,
    progress_token: Cell<u64>,
    sidebar_pending: Cell<bool>,
}

impl Viewer {
    pub fn new(ui: UiHandles, pdfium_path: PathBuf) -> Rc<Self> {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (evt_tx, evt_rx) = async_channel::unbounded();
        spawn_worker(pdfium_path, cmd_rx, evt_tx);

        let viewer = Rc::new(Viewer {
            core: RefCell::new(ViewerCore::new()),
            ui,
            worker_tx: cmd_tx,
            settle_token: Cell::new(0),
            syncing_scrollbar: Cell::new(false),
            syncing_ui: Cell::new(false),
            last_ui_page: Cell::new(None),
            anim: RefCell::new(ScrollAnim::None),
            drag: Cell::new(None),
            pinch: Cell::new(None),
            hud_token: Cell::new(0),
            last_pointer: Cell::new((100.0, 100.0)),
            redraw_page: Cell::new(None),
            hover_clickable: Cell::new(false),
            tap_moved: Cell::new(false),
            progress_token: Cell::new(0),
            sidebar_pending: Cell::new(false),
        });

        viewer.ui.canvas.set_viewer(Rc::downgrade(&viewer));
        viewer.ui.canvas.set_hexpand(true);
        viewer.ui.canvas.set_vexpand(true);

        // Worker events -> main thread.
        let weak = Rc::downgrade(&viewer);
        glib::spawn_future_local(async move {
            while let Ok(event) = evt_rx.recv().await {
                let Some(viewer) = weak.upgrade() else {
                    break;
                };
                viewer.handle_event(event);
            }
        });

        // Theme changes redraw the canvas background.
        let weak = Rc::downgrade(&viewer);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(v) = weak.upgrade() {
                v.ui.canvas.queue_draw();
            }
        });

        // Persist the reading position once more when the window closes.
        let weak = Rc::downgrade(&viewer);
        viewer.ui.window.connect_close_request(move |_| {
            if let Some(v) = weak.upgrade() {
                v.flush_progress();
            }
            glib::Propagation::Proceed
        });

        viewer
    }

    pub fn toast(&self, message: &str) {
        self.ui.toast(message);
    }

    /// Returns a cached thumbnail texture for `page`, if it is still in the
    /// byte-budgeted thumbnail cache. Used when virtualized sidebar rows bind.
    pub fn cached_thumbnail(&self, page: usize) -> Option<gdk::Texture> {
        let core = self.core.borrow();
        core.thumbs.get(&page).map(|(texture, _)| texture.clone())
    }

    // ----- Reading position --------------------------------------------------

    fn capture_progress(&self) -> Option<(PathBuf, SavedPosition)> {
        let core = self.core.borrow();
        let doc = core.doc.as_ref()?;
        let anchor = capture_anchor(
            &doc.layout,
            core.scroll_x + core.view_w * 0.5,
            core.scroll_y + core.view_h * 0.5,
            core.view_w,
            core.view_h,
            core.scroll_y,
        )?;
        let zoom = match core.zoom_mode {
            ZoomMode::Custom(_) => ZoomMode::Custom(core.zoom),
            other => other,
        };
        Some((
            doc.path.clone(),
            SavedPosition {
                page: anchor.page,
                fx: anchor.fx,
                fy: anchor.fy,
                zoom,
            },
        ))
    }

    fn save_progress_now(&self) {
        if let Some((path, position)) = self.capture_progress() {
            progress::save_for(&path, &position);
        }
    }

    fn schedule_progress_save(self: &Rc<Self>) {
        let token = self.progress_token.get().wrapping_add(1);
        self.progress_token.set(token);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(PROGRESS_SAVE_MS), move || {
            let Some(viewer) = weak.upgrade() else {
                return;
            };
            if viewer.progress_token.get() != token {
                return;
            }
            viewer.save_progress_now();
        });
    }

    /// Cancels any pending debounce and writes the current position immediately.
    pub fn flush_progress(self: &Rc<Self>) {
        self.progress_token
            .set(self.progress_token.get().wrapping_add(1));
        self.save_progress_now();
    }

    // ----- Opening documents -------------------------------------------------

    pub fn open_document(self: &Rc<Self>, path: PathBuf) {
        let path = path.canonicalize().unwrap_or(path);
        if !path.is_file() {
            self.toast("Dosya bulunamadı.");
            return;
        }
        self.flush_progress();
        self.stop_animation();
        self.drag.set(None);
        self.pinch.set(None);

        let generation = {
            let mut core = self.core.borrow_mut();
            core.generation = core.generation.wrapping_add(1);
            core.loading = true;
            core.doc = None;
            core.pending_path = Some(path.clone());
            core.interacting = false;
            core.wanted_thumbs.clear();
            core.zoom_mode = ZoomMode::FitWidth;
            core.zoom = 1.0;
            core.scroll_x = 0.0;
            core.scroll_y = 0.0;
            core.current_page = 0;
            let budget = detect_budget();
            core.budget = budget;
            core.base_cache = ByteLru::new(budget.base_bytes);
            core.tile_cache = ByteLru::new(budget.tile_bytes);
            core.thumbs.clear();
            core.thumb_order.clear();
            core.thumb_used_bytes = 0;
            core.thumb_budget_bytes = budget.thumb_bytes;
            core.qr_cache.clear();
            core.links_in_flight.clear();
            core.sidebar_populated = false;
            core.generation
        };
        self.sidebar_pending.set(true);
        self.tap_moved.set(false);
        self.set_hover_clickable(false);
        self.last_ui_page.set(None);
        self.redraw_page.set(None);
        self.ui.sidebar.clear();
        self.ui.loader_spinner.set_visible(true);
        self.ui.loader_spinner.start();
        let _ = self
            .worker_tx
            .send_blocking(Command::Open { generation, path });
        crate::perf::mark("viewer.open_sent");
        self.sync_ui();
        self.ui.canvas.queue_draw();
    }

    fn handle_event(self: &Rc<Self>, event: Event) {
        match event {
            Event::Opened { generation, meta } => {
                {
                    let mut core = self.core.borrow_mut();
                    if generation != core.generation || core.pending_path.is_none() {
                        return;
                    }
                    let Some(path) = core.pending_path.take() else {
                        return;
                    };
                    core.loading = false;
                    let saved = progress::load_for(&path, meta.pages.len());
                    let initial =
                        progress::initial_view(&meta, core.view_w, core.view_h, saved.as_ref());
                    core.zoom = initial.zoom;
                    core.zoom_mode = initial.zoom_mode;
                    core.scroll_x = initial.scroll_x;
                    core.scroll_y = initial.scroll_y;
                    core.current_page = initial.current_page;
                    core.qr_cache.clear();
                    core.links_in_flight.clear();
                    core.sidebar_populated = false;
                    core.doc = Some(ActiveDoc {
                        path,
                        meta,
                        layout: initial.layout,
                        links: HashMap::new(),
                    });
                }
                crate::perf::mark("viewer.opened_event");
                self.progress_token
                    .set(self.progress_token.get().wrapping_add(1));
                self.ui.stack.set_visible_child_name("viewer");
                self.last_ui_page.set(None);
                self.redraw_page.set(None);
                self.sync_ui();
                self.sync_scrollbar();
                // Plan the first page render before any sidebar work.
                self.plan_jobs();
                crate::perf::mark("viewer.first_jobs_sent");
                self.inhibit_idle();
                self.ui.canvas.queue_draw();
            }
            Event::Failed {
                generation,
                message,
            } => {
                {
                    let mut core = self.core.borrow_mut();
                    if generation != core.generation {
                        return;
                    }
                    core.loading = false;
                    core.pending_path = None;
                    core.doc = None;
                    core.sidebar_populated = false;
                }
                self.sidebar_pending.set(false);
                self.ui.sidebar.clear();
                self.sync_ui();
                self.toast(&message);
                self.ui.canvas.queue_draw();
            }
            Event::Rendered {
                generation, image, ..
            } => {
                let key = image.key.clone();
                match key {
                    RenderKey::Thumb { page } => {
                        let (texture, bytes) = texture_from_rendered(image);
                        let evicted = {
                            let mut core = self.core.borrow_mut();
                            if generation != core.generation {
                                return;
                            }
                            core.insert_thumb(page, texture.clone(), bytes)
                        };
                        for old in evicted {
                            self.ui.sidebar.clear_thumbnail(old);
                        }
                        self.ui.sidebar.set_thumbnail(page, &texture);
                        self.redraw_page.set(None);
                    }
                    RenderKey::Base { .. } => {
                        let (texture, bytes) = texture_from_rendered(image);
                        let first_base = {
                            let mut core = self.core.borrow_mut();
                            if generation != core.generation {
                                return;
                            }
                            core.base_cache.insert(key, texture, bytes);
                            self.sidebar_pending.replace(false)
                        };
                        crate::perf::mark("viewer.base_received");
                        self.ui.canvas.queue_draw();
                        if first_base {
                            self.schedule_sidebar_populate(generation);
                        }
                    }
                    RenderKey::Tile { .. } => {
                        let (texture, bytes) = texture_from_rendered(image);
                        {
                            let mut core = self.core.borrow_mut();
                            if generation != core.generation {
                                return;
                            }
                            core.tile_cache.insert(key, texture, bytes);
                        }
                        self.ui.canvas.queue_draw();
                    }
                }
            }
            Event::PageLinks {
                generation,
                page,
                links,
            } => {
                {
                    let mut core = self.core.borrow_mut();
                    if generation != core.generation {
                        return;
                    }
                    core.links_in_flight.remove(&page);
                    if let Some(doc) = core.doc.as_mut() {
                        doc.links.insert(page, links);
                    }
                }
                self.refresh_hover_cursor();
            }
            Event::BookMapReady {
                generation,
                book_map,
            } => {
                let meta = {
                    let mut core = self.core.borrow_mut();
                    if generation != core.generation {
                        return;
                    }
                    let Some(doc) = core.doc.as_mut() else {
                        return;
                    };
                    doc.meta.book_map = book_map;
                    doc.meta.clone()
                };
                self.ui.sidebar.update_page_labels(&meta);
                self.redraw_page.set(None);
                self.sync_ui();
            }
            Event::QrDecoded {
                generation,
                page,
                codes,
                hit,
                links,
                link_hit,
            } => {
                let hit_url = {
                    let mut core = self.core.borrow_mut();
                    if generation != core.generation || core.doc.is_none() {
                        return;
                    }
                    core.links_in_flight.remove(&page);
                    let cache = core.qr_cache.entry(page).or_default();
                    merge_qr_codes(cache, codes);
                    if let Some(doc) = core.doc.as_mut() {
                        doc.links.insert(page, links);
                    }
                    link_hit
                        .map(|link| link.url)
                        .or_else(|| hit.map(|code| code.url))
                };
                if let Some(url) = hit_url {
                    self.activate_url(&url);
                }
                self.refresh_hover_cursor();
            }
        }
    }

    /// Defers sidebar construction until after the first page preview is on
    /// screen, so widget creation never delays first paint.
    fn schedule_sidebar_populate(self: &Rc<Self>, generation: u64) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(viewer) = weak.upgrade() else {
                return;
            };
            viewer.populate_sidebar_now(generation);
        });
    }

    fn populate_sidebar_now(self: &Rc<Self>, generation: u64) {
        let (meta, path, current_page, sidebar_open, fullscreen) = {
            let core = self.core.borrow();
            if generation != core.generation {
                return;
            }
            let Some(doc) = &core.doc else {
                return;
            };
            (
                doc.meta.clone(),
                doc.path.clone(),
                core.current_page,
                core.sidebar_open,
                core.fullscreen,
            )
        };
        crate::perf::mark("viewer.sidebar_populate.start");
        self.ui.sidebar.populate(&meta, &Rc::downgrade(self));
        crate::perf::mark("viewer.sidebar_populate.done");
        {
            let mut core = self.core.borrow_mut();
            if generation != core.generation {
                return;
            }
            core.sidebar_populated = true;
            core.sidebar_open = sidebar_open;
        }
        self.redraw_page.set(None);
        self.last_ui_page.set(None);
        self.apply_sidebar(!fullscreen && sidebar_open);
        self.ui.sidebar.set_current_page(current_page);
        self.last_ui_page.set(Some(current_page));
        recent::add(&path);
        self.refresh_thumb_requests();
        self.request_visible_links();
        let _ = self
            .worker_tx
            .send_blocking(Command::ScanBookMap { generation });
    }

    /// Requests URI link annotations for the pages currently on screen, once
    /// per page. Called after the first paint and whenever scrolling settles.
    pub fn request_visible_links(self: &Rc<Self>) {
        let (generation, pages) = {
            let core = self.core.borrow();
            let Some(doc) = &core.doc else {
                return;
            };
            let pages: Vec<usize> = core
                .visible_page_indices()
                .into_iter()
                .filter(|page| {
                    !doc.links.contains_key(page) && !core.links_in_flight.contains(page)
                })
                .take(4)
                .collect();
            if pages.is_empty() {
                return;
            }
            (core.generation, pages)
        };
        {
            let mut core = self.core.borrow_mut();
            for &page in &pages {
                core.links_in_flight.insert(page);
            }
        }
        let _ = self
            .worker_tx
            .send_blocking(Command::ScanLinks { generation, pages });
    }

    // ----- Planning ----------------------------------------------------------

    pub fn plan_jobs(self: &Rc<Self>) {
        let (jobs, generation) = {
            let mut core = self.core.borrow_mut();
            if core.doc.is_none() {
                return;
            }
            (core.plan(), core.generation)
        };
        let _ = self
            .worker_tx
            .send_blocking(Command::SetJobs { generation, jobs });
    }

    pub fn request_thumbs(self: &Rc<Self>, pages: Vec<usize>) {
        {
            let mut core = self.core.borrow_mut();
            let total = core.doc.as_ref().map(|d| d.meta.pages.len()).unwrap_or(0);
            let mut wanted: Vec<usize> = pages.into_iter().filter(|p| *p < total).collect();
            wanted.sort_unstable();
            wanted.dedup();
            if core.wanted_thumbs == wanted {
                return;
            }
            core.wanted_thumbs = wanted;
        }
        self.plan_jobs();
    }

    pub fn refresh_thumb_requests(self: &Rc<Self>) {
        let pages = self.ui.sidebar.visible_thumb_range();
        self.request_thumbs(pages);
    }

    // ----- Viewport / zoom / navigasyon --------------------------------------

    pub fn set_viewport(self: &Rc<Self>, width: i32, height: i32) {
        if width <= 1 || height <= 1 {
            return;
        }
        {
            let mut core = self.core.borrow_mut();
            let dpr = WidgetExt::scale_factor(&self.ui.canvas).max(1) as f32;
            core.dpr = dpr;
            core.set_viewport(width as f32, height as f32);
        }
        self.sync_scrollbar();
        self.sync_indicators();
        self.plan_jobs();
        self.ui.canvas.queue_draw();
        self.schedule_progress_save();
    }

    pub fn zoom_in(self: &Rc<Self>) {
        let (mode, zoom, fx, fy) = {
            let core = self.core.borrow();
            if core.doc.is_none() {
                return;
            }
            (
                ZoomMode::Custom(next_zoom_in(core.zoom)),
                next_zoom_in(core.zoom),
                core.view_w * 0.5,
                core.view_h * 0.5,
            )
        };
        self.core.borrow_mut().zoom_about(mode, zoom, fx, fy);
        self.after_zoom_change();
    }

    pub fn zoom_out(self: &Rc<Self>) {
        let (zoom, fx, fy) = {
            let core = self.core.borrow();
            if core.doc.is_none() {
                return;
            }
            (
                next_zoom_out(core.zoom),
                core.view_w * 0.5,
                core.view_h * 0.5,
            )
        };
        self.core
            .borrow_mut()
            .zoom_about(ZoomMode::Custom(zoom), zoom, fx, fy);
        self.after_zoom_change();
    }

    pub fn set_zoom_mode(self: &Rc<Self>, mode: ZoomMode) {
        self.ui.zoom_popover.popdown();
        self.stop_animation();
        {
            let mut core = self.core.borrow_mut();
            if core.doc.is_none() {
                return;
            }
            core.set_fit_mode(mode);
        }
        self.after_zoom_change();
    }

    pub fn set_zoom_percent(self: &Rc<Self>, percent: f32) {
        self.ui.zoom_popover.popdown();
        self.stop_animation();
        {
            let mut core = self.core.borrow_mut();
            if core.doc.is_none() {
                return;
            }
            let fx = core.view_w * 0.5;
            let fy = core.view_h * 0.5;
            core.zoom_step_about(percent / 100.0, fx, fy);
        }
        self.after_zoom_change();
    }

    fn after_zoom_change(self: &Rc<Self>) {
        {
            let mut core = self.core.borrow_mut();
            let cap = core.tile_cache.cap_bytes();
            core.tile_cache = ByteLru::new(cap);
        }
        self.sync_scrollbar();
        self.sync_indicators();
        self.plan_jobs();
        self.ui.canvas.queue_draw();
        self.refresh_hover_cursor();
        self.schedule_progress_save();
    }

    pub fn jump_to_page(self: &Rc<Self>, page: usize) {
        let (tx, ty) = {
            let core = self.core.borrow();
            let Some(doc) = &core.doc else {
                return;
            };
            let total = doc.meta.pages.len();
            if total == 0 {
                return;
            }
            let page = page.min(total - 1);
            let y = scroll_for_page(&doc.layout, page, core.view_h);
            let x = if doc.layout.content_width <= core.view_w + 0.5 {
                0.0
            } else {
                // Zoomed in: start at the page's horizontal center.
                let p = &doc.layout.pages[page];
                let target = p.x + p.width * 0.5 - core.view_w * 0.5;
                target
            };
            let (x, y) = clamp_scroll(x, y, &doc.layout, core.view_w, core.view_h);
            (x, y)
        };
        self.animate_to(tx, ty);
    }

    pub fn go_to_page_number(self: &Rc<Self>, number: i64) {
        let target = {
            let core = self.core.borrow();
            let Some(doc) = &core.doc else {
                return;
            };
            PageIndicator::target_page(number, doc.meta.pages.len(), doc.meta.book_map)
        };
        if let Some(target) = target {
            self.jump_to_page(target);
        }
    }

    pub fn next_page(self: &Rc<Self>) {
        let (cur, total) = {
            let core = self.core.borrow();
            (
                core.current_page,
                core.doc.as_ref().map(|d| d.meta.pages.len()).unwrap_or(0),
            )
        };
        if total > 0 && cur + 1 < total {
            self.jump_to_page(cur + 1);
        }
    }

    pub fn prev_page(self: &Rc<Self>) {
        let cur = self.core.borrow().current_page;
        if cur > 0 {
            self.jump_to_page(cur - 1);
        }
    }

    fn animate_to(self: &Rc<Self>, target_x: f32, target_y: f32) {
        let (sx, sy) = {
            let core = self.core.borrow();
            (core.scroll_x, core.scroll_y)
        };
        if (sx - target_x).abs() < 0.5 && (sy - target_y).abs() < 0.5 {
            // Normalize the page box when the target is already on screen
            // (e.g. typing a clamped/out-of-range page number).
            self.sync_indicators();
            return;
        }
        self.begin_interaction();
        *self.anim.borrow_mut() = ScrollAnim::Ease { target_x, target_y };
        self.ui.canvas.ensure_tick();
        self.plan_jobs();
    }

    fn stop_animation(&self) {
        *self.anim.borrow_mut() = ScrollAnim::None;
    }

    // ----- Interactions ------------------------------------------------------

    fn begin_interaction(self: &Rc<Self>) {
        self.settle_token
            .set(self.settle_token.get().wrapping_add(1));
        self.core.borrow_mut().interacting = true;
    }

    fn schedule_settle(self: &Rc<Self>) {
        let token = self.settle_token.get().wrapping_add(1);
        self.settle_token.set(token);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(SETTLE_MS), move || {
            let Some(viewer) = weak.upgrade() else {
                return;
            };
            if viewer.settle_token.get() != token {
                return;
            }
            let interacting = viewer.core.borrow().interacting;
            if interacting {
                viewer.finish_interaction();
            }
        });
    }

    pub fn finish_interaction(self: &Rc<Self>) {
        self.settle_token
            .set(self.settle_token.get().wrapping_add(1));
        let was = {
            let mut core = self.core.borrow_mut();
            let was = core.interacting;
            core.interacting = false;
            was
        };
        if was {
            self.plan_jobs();
            self.request_visible_links();
            self.refresh_hover_cursor();
            self.schedule_progress_save();
        }
    }

    pub fn on_drag_begin(self: &Rc<Self>, _x: f64, _y: f64) {
        let (sx, sy) = {
            let core = self.core.borrow();
            if core.doc.is_none() {
                return;
            }
            (core.scroll_x, core.scroll_y)
        };
        self.stop_animation();
        self.pinch.set(None);
        self.set_hover_clickable(false);
        self.drag.set(Some(DragState {
            start_scroll_x: sx,
            start_scroll_y: sy,
            last_ox: 0.0,
            last_oy: 0.0,
            last_t: now_secs(),
            vel_x: 0.0,
            vel_y: 0.0,
        }));
        self.begin_interaction();
        self.plan_jobs();
    }

    pub fn on_drag_update(self: &Rc<Self>, offset_x: f64, offset_y: f64) {
        let Some(mut drag) = self.drag.get() else {
            return;
        };
        if offset_x.abs() > 6.0 || offset_y.abs() > 6.0 {
            self.tap_moved.set(true);
        }
        let now = now_secs();
        let dt = (now - drag.last_t).max(0.001);
        let dox = offset_x - drag.last_ox;
        let doy = offset_y - drag.last_oy;
        if dt > 0.0005 {
            let vx = (-dox / dt) as f32;
            let vy = (-doy / dt) as f32;
            drag.vel_x = drag.vel_x * 0.35 + vx * 0.65;
            drag.vel_y = drag.vel_y * 0.35 + vy * 0.65;
        }
        drag.last_ox = offset_x;
        drag.last_oy = offset_y;
        drag.last_t = now;
        self.drag.set(Some(drag));

        self.set_scroll_from_gesture(
            drag.start_scroll_x - offset_x as f32,
            drag.start_scroll_y - offset_y as f32,
        );
    }

    pub fn on_drag_end(self: &Rc<Self>, _offset_x: f64, _offset_y: f64) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let age = now_secs() - drag.last_t;
        let (vx, vy) = if age < 0.09 {
            (
                drag.vel_x.clamp(-9000.0, 9000.0),
                drag.vel_y.clamp(-9000.0, 9000.0),
            )
        } else {
            (0.0, 0.0)
        };
        if vx.hypot(vy) > 140.0 {
            let now = now_secs();
            *self.anim.borrow_mut() = ScrollAnim::Kinetic {
                vx,
                vy,
                last_t: now,
            };
            self.set_hover_clickable(false);
            self.ui.canvas.ensure_tick();
        } else {
            self.finish_interaction();
        }
    }

    fn set_scroll_from_gesture(self: &Rc<Self>, x: f32, y: f32) {
        let page_changed;
        {
            let mut core = self.core.borrow_mut();
            let Some(doc) = &core.doc else {
                return;
            };
            let (cx, cy) = clamp_scroll(x, y, &doc.layout, core.view_w, core.view_h);
            core.scroll_x = cx;
            core.scroll_y = cy;
            let old = core.current_page;
            core.update_current_page();
            page_changed = old != core.current_page;
        }
        self.sync_scrollbar_value();
        self.sync_indicators();
        if page_changed {
            self.plan_jobs();
        }
        self.ui.canvas.queue_draw();
    }

    pub fn on_pinch_begin(self: &Rc<Self>) {
        let start_zoom = {
            let core = self.core.borrow();
            if core.doc.is_none() {
                return;
            }
            core.zoom
        };
        self.stop_animation();
        self.drag.set(None);
        self.pinch.set(Some(PinchState {
            start_zoom,
            anchor: None,
        }));
        self.tap_moved.set(true);
        self.set_hover_clickable(false);
        {
            let mut core = self.core.borrow_mut();
            let cap = core.tile_cache.cap_bytes();
            core.tile_cache = ByteLru::new(cap);
        }
        self.begin_interaction();
        self.plan_jobs();
    }

    pub fn on_pinch_scale(self: &Rc<Self>, scale: f64, focal: (f64, f64)) {
        let Some(mut pinch) = self.pinch.get() else {
            return;
        };
        let fx = focal.0 as f32;
        let fy = focal.1 as f32;
        let new_zoom = clamp_zoom(pinch.start_zoom * scale as f32);
        {
            let mut core = self.core.borrow_mut();
            if core.doc.is_none() {
                return;
            }
            if pinch.anchor.is_none() {
                pinch.anchor = core.doc.as_ref().and_then(|doc| {
                    capture_anchor(
                        &doc.layout,
                        core.scroll_x + fx,
                        core.scroll_y + fy,
                        core.view_w,
                        core.view_h,
                        core.scroll_y,
                    )
                });
                self.pinch.set(Some(pinch));
            }
            let Some(anchor) = pinch.anchor else {
                return;
            };
            core.zoom = new_zoom;
            core.zoom_mode = ZoomMode::Custom(new_zoom);
            let (vw, vh) = (core.view_w, core.view_h);
            if let Some(doc) = &mut core.doc {
                doc.layout = build_layout(&doc.meta.pages, new_zoom, vw, vh);
                let (sx, sy) = restore_scroll(&doc.layout, anchor, fx, fy, vw, vh);
                core.scroll_x = sx;
                core.scroll_y = sy;
            }
            core.update_current_page();
        }
        self.sync_scrollbar_value();
        self.sync_indicators();
        self.ui.canvas.queue_draw();
    }

    pub fn on_pinch_end(self: &Rc<Self>) {
        if self.pinch.take().is_some() {
            self.plan_jobs();
            self.finish_interaction();
        }
    }

    pub fn on_scroll(self: &Rc<Self>, dx: f64, dy: f64, ctrl: bool) {
        let has_doc = self.core.borrow().doc.is_some();
        if !has_doc {
            return;
        }
        if ctrl {
            let (zoom, fx, fy) = {
                let core = self.core.borrow();
                let fx = (self.last_pointer.get().0 as f32).clamp(0.0, core.view_w);
                let fy = (self.last_pointer.get().1 as f32).clamp(0.0, core.view_h);
                let zoom = if dy < 0.0 {
                    next_zoom_in(core.zoom)
                } else {
                    next_zoom_out(core.zoom)
                };
                (zoom, fx, fy)
            };
            self.stop_animation();
            self.core.borrow_mut().zoom_step_about(zoom, fx, fy);
            self.after_zoom_change();
            return;
        }

        let (cur_x, cur_y, mut target_x, mut target_y) = {
            let core = self.core.borrow();
            let (tx, ty) = match *self.anim.borrow() {
                ScrollAnim::Ease { target_x, target_y } => (target_x, target_y),
                _ => (core.scroll_x, core.scroll_y),
            };
            (core.scroll_x, core.scroll_y, tx, ty)
        };
        const STEP: f32 = 70.0;
        target_y += dy as f32 * STEP;
        target_x += dx as f32 * STEP;
        let (tx, ty) = {
            let core = self.core.borrow();
            let Some(doc) = &core.doc else {
                return;
            };
            clamp_scroll(target_x, target_y, &doc.layout, core.view_w, core.view_h)
        };
        target_x = tx;
        target_y = ty;
        if (target_x - cur_x).abs() < 0.1 && (target_y - cur_y).abs() < 0.1 {
            return;
        }
        self.drag.set(None);
        self.pinch.set(None);
        self.begin_interaction();
        *self.anim.borrow_mut() = ScrollAnim::Ease { target_x, target_y };
        self.ui.canvas.ensure_tick();
        self.plan_jobs();
    }

    fn interactive_url_at(&self, x: f32, y: f32) -> Option<String> {
        let core = self.core.borrow();
        let doc = core.doc.as_ref()?;
        let (page, point) = locate_page_point(
            &doc.layout,
            &doc.meta.pages,
            core.scroll_x,
            core.scroll_y,
            x,
            y,
        )?;
        if let Some(link) = doc
            .links
            .get(&page)
            .and_then(|links| hit_link(links, point))
        {
            return Some(link.url.clone());
        }
        let codes = core.qr_cache.get(&page)?;
        hit_qr(codes, point).map(|code| code.url.clone())
    }

    fn clickable_at(&self, x: f32, y: f32) -> bool {
        let core = self.core.borrow();
        let Some(doc) = core.doc.as_ref() else {
            return false;
        };
        let Some((page, point)) = locate_page_point(
            &doc.layout,
            &doc.meta.pages,
            core.scroll_x,
            core.scroll_y,
            x,
            y,
        ) else {
            return false;
        };
        if doc
            .links
            .get(&page)
            .is_some_and(|links| hit_link(links, point).is_some())
        {
            return true;
        }
        core.qr_cache
            .get(&page)
            .is_some_and(|codes| hit_qr(codes, point).is_some())
    }

    fn set_hover_clickable(&self, clickable: bool) {
        if self.hover_clickable.replace(clickable) != clickable {
            self.ui
                .canvas
                .set_cursor_from_name(Some(if clickable { "pointer" } else { "grab" }));
        }
    }

    /// Updates the mouse pointer so links and already-decoded QR codes show a
    /// hand cursor, while ordinary page areas keep the grab cursor.
    pub fn refresh_hover_cursor(&self) {
        if self.drag.get().is_some() || self.pinch.get().is_some() {
            self.set_hover_clickable(false);
            return;
        }
        let (x, y) = self.last_pointer.get();
        let clickable = self.clickable_at(x as f32, y as f32);
        self.set_hover_clickable(clickable);
    }

    fn activate_url(&self, url: &str) {
        if let Err(message) = open_external_url(url) {
            self.toast(&message);
        }
    }

    fn request_qr_decode_at(&self, x: f32, y: f32) {
        let request = {
            let core = self.core.borrow();
            let Some(doc) = core.doc.as_ref() else {
                return;
            };
            let Some((page, point)) = locate_page_point(
                &doc.layout,
                &doc.meta.pages,
                core.scroll_x,
                core.scroll_y,
                x,
                y,
            ) else {
                return;
            };
            (core.generation, page, point)
        };
        let _ = self.worker_tx.send_blocking(Command::DecodeQr {
            generation: request.0,
            page: request.1,
            x_pt: request.2.x,
            y_pt: request.2.y,
        });
    }

    pub fn on_canvas_press(&self) {
        self.tap_moved.set(false);
    }

    pub fn on_pointer_motion(self: &Rc<Self>, x: f64, y: f64) {
        self.last_pointer.set((x, y));
        if self.core.borrow().fullscreen && y < 48.0 {
            self.show_hud();
        }
        self.refresh_hover_cursor();
    }

    pub fn on_pointer_leave(self: &Rc<Self>) {
        self.last_pointer.set((-10000.0, -10000.0));
        self.set_hover_clickable(false);
    }

    pub fn on_canvas_tap(self: &Rc<Self>, x: f64, y: f64, presses: i32) {
        if self.tap_moved.get() {
            return;
        }
        if self.core.borrow().fullscreen {
            self.show_hud();
        }
        // A double click already fired its first activation; don't open twice.
        if presses > 1 {
            return;
        }
        let (xf, yf) = (x as f32, y as f32);
        if let Some(url) = self.interactive_url_at(xf, yf) {
            self.activate_url(&url);
            return;
        }
        // No link annotation or cached QR under the pointer: let the worker
        // scan a small crop around the tap for an unannotated QR image.
        self.request_qr_decode_at(xf, yf);
    }

    /// Called every frame while an animation is active. Returns true to keep ticking.
    pub fn on_tick(self: &Rc<Self>) -> bool {
        let now = now_secs();
        let anim = *self.anim.borrow();
        match anim {
            ScrollAnim::None => false,
            ScrollAnim::Kinetic {
                mut vx,
                mut vy,
                last_t,
            } => {
                let dt = ((now - last_t) as f32).clamp(0.0, 0.05);
                let decay = (-KINETIC_FRICTION * dt).exp();
                vx *= decay;
                vy *= decay;

                let (at_edge_x, at_edge_y);
                {
                    let mut core = self.core.borrow_mut();
                    let Some(doc) = &core.doc else {
                        *self.anim.borrow_mut() = ScrollAnim::None;
                        return false;
                    };
                    let nx = core.scroll_x + vx * dt;
                    let ny = core.scroll_y + vy * dt;
                    let (cx, cy) = clamp_scroll(nx, ny, &doc.layout, core.view_w, core.view_h);
                    at_edge_x = (cx - nx).abs() > 0.01;
                    at_edge_y = (cy - ny).abs() > 0.01;
                    core.scroll_x = cx;
                    core.scroll_y = cy;
                    core.update_current_page();
                }
                if at_edge_x {
                    vx = 0.0;
                }
                if at_edge_y {
                    vy = 0.0;
                }
                self.sync_scrollbar_value();
                self.sync_indicators();
                self.ui.canvas.queue_draw();

                if vx.hypot(vy) < KINETIC_STOP_SPEED || (vx == 0.0 && vy == 0.0) {
                    *self.anim.borrow_mut() = ScrollAnim::None;
                    self.finish_interaction();
                    return false;
                }
                *self.anim.borrow_mut() = ScrollAnim::Kinetic {
                    vx,
                    vy,
                    last_t: now,
                };
                // Fetch base previews for pages entering the viewport.
                self.plan_jobs();
                true
            }
            ScrollAnim::Ease { target_x, target_y } => {
                let (cx, cy) = {
                    let core = self.core.borrow();
                    (core.scroll_x, core.scroll_y)
                };
                let factor = 1.0 - (-EASE_RATE * 0.016f32).exp();
                let nx = cx + (target_x - cx) * factor;
                let ny = cy + (target_y - cy) * factor;
                let done = (target_x - nx).abs() < 0.6 && (target_y - ny).abs() < 0.6;
                self.set_scroll_from_gesture(
                    if done { target_x } else { nx },
                    if done { target_y } else { ny },
                );
                if done {
                    *self.anim.borrow_mut() = ScrollAnim::None;
                    self.finish_interaction();
                    return false;
                }
                true
            }
        }
    }

    pub fn on_scrollbar_changed(self: &Rc<Self>, value: f64) {
        if self.syncing_scrollbar.get() {
            return;
        }
        {
            let mut core = self.core.borrow_mut();
            let Some(doc) = &core.doc else {
                return;
            };
            let (_, cy) = clamp_scroll(
                core.scroll_x,
                value as f32,
                &doc.layout,
                core.view_w,
                core.view_h,
            );
            if (cy - core.scroll_y).abs() < 0.01 {
                return;
            }
            core.scroll_y = cy;
            core.update_current_page();
            core.interacting = true;
        }
        self.stop_animation();
        self.sync_indicators();
        self.ui.canvas.queue_draw();
        self.plan_jobs();
        self.schedule_settle();
    }

    // ----- Sidebar / fullscreen / idle inhibit --------------------------------

    pub fn toggle_sidebar(&self) {
        let mut core = self.core.borrow_mut();
        if core.fullscreen {
            return;
        }
        core.sidebar_open = !core.sidebar_open;
        let open = core.sidebar_open && core.sidebar_populated;
        drop(core);
        self.apply_sidebar(open);
    }

    fn apply_sidebar(&self, open: bool) {
        self.ui.sidebar_revealer.set_reveal_child(open);
        self.ui.sidebar_sep.set_visible(open);
    }

    pub fn toggle_fullscreen(self: &Rc<Self>) {
        if self.ui.window.is_fullscreen() {
            self.ui.window.unfullscreen();
        } else {
            self.ui.window.fullscreen();
        }
    }

    pub fn exit_fullscreen(self: &Rc<Self>) {
        if self.ui.window.is_fullscreen() {
            self.ui.window.unfullscreen();
        }
    }

    pub fn on_fullscreen_changed(self: &Rc<Self>, is_fullscreen: bool) {
        {
            let mut core = self.core.borrow_mut();
            if core.fullscreen == is_fullscreen {
                return;
            }
            core.fullscreen = is_fullscreen;
            if is_fullscreen {
                core.flap_before_fullscreen = core.sidebar_open;
                core.sidebar_open = false;
            } else {
                core.sidebar_open = core.flap_before_fullscreen;
            }
        }
        if is_fullscreen {
            self.ui.header.set_visible(false);
            self.apply_sidebar(false);
            self.ui.status_bar.set_visible(false);
            self.ui.hud.set_reveal_child(true);
            self.schedule_hud_hide();
        } else {
            let open = self.core.borrow().sidebar_open;
            self.ui.header.set_visible(true);
            self.apply_sidebar(open);
            self.ui.status_bar.set_visible(true);
            self.hud_token.set(self.hud_token.get().wrapping_add(1));
            self.ui.hud.set_reveal_child(false);
        }
        self.ui.fullscreen_btn.set_icon_name(if is_fullscreen {
            "view-restore-symbolic"
        } else {
            "view-fullscreen-symbolic"
        });
    }

    pub fn show_hud(self: &Rc<Self>) {
        if !self.core.borrow().fullscreen {
            return;
        }
        self.ui.hud.set_reveal_child(true);
        self.schedule_hud_hide();
    }

    fn schedule_hud_hide(self: &Rc<Self>) {
        let token = self.hud_token.get().wrapping_add(1);
        self.hud_token.set(token);
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(HUD_HIDE_SECS, move || {
            let Some(viewer) = weak.upgrade() else {
                return;
            };
            if viewer.hud_token.get() == token && viewer.core.borrow().fullscreen {
                viewer.ui.hud.set_reveal_child(false);
            }
        });
    }

    fn inhibit_idle(self: &Rc<Self>) {
        if let Some(app) = self.ui.window.application() {
            if let Some(gtk_app) = app.downcast_ref::<gtk::Application>() {
                let _ = gtk_app.inhibit(
                    Some(&self.ui.window),
                    gtk::ApplicationInhibitFlags::IDLE,
                    Some("VeilPDF ders sunumu"),
                );
            }
        }
    }

    // ----- UI syncing --------------------------------------------------------

    pub fn sync_ui(&self) {
        let (has_doc, loading, title, page0, total, zoom, mode_name, book_map) = {
            let core = self.core.borrow();
            let has_doc = core.doc.is_some();
            let total = core.doc.as_ref().map(|d| d.meta.pages.len()).unwrap_or(0);
            let title = core
                .doc
                .as_ref()
                .and_then(|d| d.path.file_name())
                .or_else(|| core.pending_path.as_ref().and_then(|p| p.file_name()))
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "VeilPDF".to_string());
            let mode_name = core.zoom_mode_name();
            let book_map = core.doc.as_ref().and_then(|d| d.meta.book_map);
            (
                has_doc,
                core.loading,
                title,
                core.current_page,
                total,
                core.zoom,
                mode_name,
                book_map,
            )
        };
        let page = page0 + 1;
        let indicator = PageIndicator::new(
            page0,
            total,
            if has_doc { book_map } else { None },
            zoom,
            mode_name,
        );

        self.ui.loader_spinner.set_spinning(loading);
        self.ui.loader_spinner.set_visible(loading);
        self.ui.loader_overlay.set_visible(loading);
        if loading {
            self.ui
                .stack
                .set_transition_type(gtk::StackTransitionType::None);
        } else {
            self.ui
                .stack
                .set_transition_type(gtk::StackTransitionType::Crossfade);
        }
        self.ui
            .stack
            .set_visible_child_name(stack_page_for(has_doc, loading));
        self.ui.title_label.set_label(&title);
        self.ui
            .window
            .set_title(Some(&format!("{title} — VeilPDF")));

        for w in [
            self.ui.page_entry.upcast_ref::<gtk::Widget>(),
            self.ui.prev_page_btn.upcast_ref(),
            self.ui.next_page_btn.upcast_ref(),
            self.ui.zoom_in_btn.upcast_ref(),
            self.ui.zoom_out_btn.upcast_ref(),
            self.ui.zoom_menu_btn.upcast_ref(),
            self.ui.fullscreen_btn.upcast_ref(),
        ] {
            w.set_sensitive(has_doc);
        }
        self.ui.scrollbar.set_visible(has_doc);
        self.ui.page_box.set_visible(has_doc);
        self.ui.zoom_group.set_visible(has_doc);
        self.ui.sidebar_btn.set_visible(has_doc);

        self.syncing_ui.set(true);
        if self.ui.page_entry.text() != indicator.entry.as_str() {
            self.ui.page_entry.set_text(&indicator.entry);
        }
        self.ui.page_total_label.set_text(&indicator.total_label);
        self.ui
            .page_entry
            .set_placeholder_text(Some(indicator.placeholder));
        self.ui
            .page_entry
            .set_tooltip_text(Some(&indicator.tooltip));
        self.ui
            .zoom_label
            .set_text(&format!("{}%", zoom_percent(zoom)));
        self.syncing_ui.set(false);

        let status = if has_doc {
            indicator.status.clone()
        } else if loading {
            "Belge açılıyor…".to_string()
        } else {
            "PDF açmak için Aç düğmesini kullanın".to_string()
        };
        self.ui.status_label.set_label(&status);
        self.ui.hud_page_label.set_text(&indicator.hud);
        self.ui
            .hud_zoom_label
            .set_text(&format!("{}%", zoom_percent(zoom)));
        self.ui.hud_prev_btn.set_sensitive(has_doc && page > 1);
        self.ui
            .hud_next_btn
            .set_sensitive(has_doc && page < total.max(1));
        self.ui.hud_zoom_in_btn.set_sensitive(has_doc);
        self.ui.hud_zoom_out_btn.set_sensitive(has_doc);
        self.apply_sidebar(
            has_doc
                && self.core.borrow().sidebar_populated
                && !self.core.borrow().fullscreen
                && self.core.borrow().sidebar_open,
        );

        if has_doc {
            self.sync_indicators();
        } else {
            self.last_ui_page.set(None);
        }
    }

    fn sync_indicators(&self) {
        let (page0, total, zoom, mode_name, book_map) = {
            let core = self.core.borrow();
            let total = core.doc.as_ref().map(|d| d.meta.pages.len()).unwrap_or(0);
            (
                core.current_page,
                total,
                core.zoom,
                core.zoom_mode_name(),
                core.doc.as_ref().and_then(|d| d.meta.book_map),
            )
        };
        if total == 0 {
            return;
        }
        let indicator = PageIndicator::new(page0, total, book_map, zoom, mode_name);
        let page = page0 + 1;
        self.syncing_ui.set(true);
        if self.ui.page_entry.text() != indicator.entry.as_str() {
            self.ui.page_entry.set_text(&indicator.entry);
        }
        if self.ui.page_total_label.text() != indicator.total_label.as_str() {
            self.ui.page_total_label.set_text(&indicator.total_label);
        }
        self.ui
            .zoom_label
            .set_text(&format!("{}%", zoom_percent(zoom)));
        self.syncing_ui.set(false);
        self.ui.status_label.set_label(&indicator.status);
        self.ui.hud_page_label.set_text(&indicator.hud);
        self.ui
            .hud_zoom_label
            .set_text(&format!("{}%", zoom_percent(zoom)));
        self.ui.hud_prev_btn.set_sensitive(page > 1);
        self.ui.hud_next_btn.set_sensitive(page < total);
        self.ui.zoom_in_btn.set_sensitive(true);
        self.ui.zoom_out_btn.set_sensitive(true);

        if self.redraw_page.get() != Some(page) {
            self.ui.sidebar.set_current_page(page - 1);
            self.last_ui_page.set(Some(page - 1));
            self.redraw_page.set(Some(page));
        }
        self.ui.canvas.queue_draw();
    }

    pub fn sync_scrollbar_value(&self) {
        let core = self.core.borrow();
        let Some(doc) = &core.doc else {
            return;
        };
        let max_y = (doc.layout.content_height - core.view_h).max(0.0);
        self.syncing_scrollbar.set(true);
        self.ui.vadj.set_value(core.scroll_y.min(max_y) as f64);
        self.syncing_scrollbar.set(false);
    }

    pub fn sync_scrollbar(&self) {
        let (upper, page_size, value, visible) = {
            let core = self.core.borrow();
            match &core.doc {
                Some(doc) => (
                    doc.layout.content_height.max(core.view_h) as f64,
                    core.view_h as f64,
                    (core.scroll_y as f64)
                        .min((doc.layout.content_height - core.view_h).max(0.0) as f64),
                    doc.layout.content_height > core.view_h + 1.0,
                ),
                None => (1.0, 1.0, 0.0, false),
            }
        };
        self.syncing_scrollbar.set(true);
        let page_inc = (page_size * 0.9).max(1.0);
        self.ui
            .vadj
            .configure(value, 0.0, upper, 48.0, page_inc, page_size);
        self.syncing_scrollbar.set(false);
        self.ui
            .scrollbar
            .set_visible(visible && self.core.borrow().doc.is_some());
    }

    // ----- Painting ----------------------------------------------------------

    pub fn paint_canvas(&self, snapshot: &gtk::Snapshot, width: i32, height: i32) {
        let w = width as f32;
        let h = height as f32;
        let dark = adw::StyleManager::default().is_dark();
        let bg = if dark {
            gdk::RGBA::new(0.086, 0.086, 0.098, 1.0)
        } else {
            gdk::RGBA::new(0.835, 0.839, 0.855, 1.0)
        };
        snapshot.append_color(&bg, &graphene::Rect::new(0.0, 0.0, w, h));

        let core = self.core.borrow();
        let Some(doc) = &core.doc else {
            return;
        };
        let layout = &doc.layout;
        let dpr = core.dpr.max(0.1);
        let scale = core.render_scale();
        let scale_q = (scale * 1000.0).round() as u32;
        let vx0 = core.scroll_x;
        let vy0 = core.scroll_y;
        let vx1 = vx0 + w;
        let vy1 = vy0 + h;

        let page_shadow_soft = gdk::RGBA::new(0.0, 0.0, 0.0, if dark { 0.35 } else { 0.13 });
        let page_shadow_tight = gdk::RGBA::new(0.0, 0.0, 0.0, if dark { 0.30 } else { 0.10 });
        let paper = gdk::RGBA::new(1.0, 1.0, 1.0, 1.0);
        let placeholder = gdk::RGBA::new(0.94, 0.94, 0.95, 1.0);
        let placeholder_dark = gdk::RGBA::new(0.80, 0.80, 0.83, 1.0);

        for p in &layout.pages {
            if p.x >= vx1 || p.x + p.width <= vx0 || p.y >= vy1 || p.y + p.height <= vy0 {
                continue;
            }
            // Snap page and tile bounds to the device pixel grid; otherwise
            // fractional scroll offsets make GTK resample 1:1 tiles with
            // bilinear filtering and text looks soft.
            let (sx, sy, pw, ph) = snapped_page_bounds(p.x, p.y, p.width, p.height, vx0, vy0, dpr);

            if pw <= 0.0 || ph <= 0.0 {
                continue;
            }

            // Soft two-layer drop shadow, like Okular's elevated pages.
            snapshot.append_color(
                &page_shadow_soft,
                &graphene::Rect::new(sx - 2.0, sy + 3.0, pw + 4.0, ph + 4.0),
            );
            snapshot.append_color(
                &page_shadow_tight,
                &graphene::Rect::new(sx, sy + 1.0, pw, ph + 2.0),
            );

            let page_rect = graphene::Rect::new(sx, sy, pw, ph);
            let base_key = RenderKey::Base { page: p.page };

            // Collect the sharp tiles covering the visible slice of this page.
            let mut tiles: Vec<(RenderKey, TileRect)> = Vec::new();
            if let Some(info) = doc.meta.pages.get(p.page) {
                let page_px = page_px_size(info, scale);
                let ix0 = (vx0 - p.x).max(0.0) * dpr;
                let iy0 = (vy0 - p.y).max(0.0) * dpr;
                let ix1 = (vx1 - p.x).min(p.width) * dpr;
                let iy1 = (vy1 - p.y).min(p.height) * dpr;
                if ix1 > ix0 && iy1 > iy0 {
                    for (col, row) in visible_tiles(page_px, TILE_PX, (ix0, iy0, ix1, iy1), 0.0) {
                        if let Some(rect) = tile_rect(page_px, TILE_PX, col, row) {
                            tiles.push((
                                RenderKey::Tile {
                                    page: p.page,
                                    col,
                                    row,
                                    scale_q,
                                },
                                rect,
                            ));
                        }
                    }
                }
            }
            let all_tiled = !tiles.is_empty()
                && tiles
                    .iter()
                    .all(|(key, _)| core.tile_cache.peek(key).is_some());

            // Skip the base preview when sharp tiles already cover the page:
            // with Cairo every texture draw downloads a temporary surface.
            if !all_tiled {
                if let Some(base) = core.base_cache.peek(&base_key) {
                    snapshot.append_texture(base, &page_rect);
                } else {
                    snapshot.append_color(&paper, &page_rect);
                    // Subtle "loading" skeleton line so an empty page never looks broken.
                    let line = graphene::Rect::new(
                        sx + pw * 0.12,
                        sy + ph * 0.12,
                        pw * 0.5,
                        (ph * 0.015).max(2.0),
                    );
                    let line_color = if dark {
                        placeholder_dark.clone()
                    } else {
                        placeholder.clone()
                    };
                    snapshot.append_color(&line_color, &line);
                }
            }

            // Crisp tiles at the current zoom, on top of the base preview.
            for (key, rect) in tiles {
                let Some(tex) = core.tile_cache.peek(&key) else {
                    continue;
                };
                let (dx, dy, dw, dh) = snapped_tile_bounds(sx, sy, rect, dpr);
                snapshot.append_texture(tex, &graphene::Rect::new(dx, dy, dw, dh));
            }
        }
    }
}

/// Snaps a CSS-pixel coordinate to the device pixel grid so 1:1 textures are
/// not softened by bilinear filtering at fractional offsets.
fn snap_device_px(v: f32, dpr: f32) -> f32 {
    let dpr = dpr.max(0.1);
    (v * dpr).round() / dpr
}

/// Returns the page rectangle in viewport CSS pixels, with both edges snapped
/// to whole device pixels.
pub(crate) fn snapped_page_bounds(
    page_x: f32,
    page_y: f32,
    page_w: f32,
    page_h: f32,
    scroll_x: f32,
    scroll_y: f32,
    dpr: f32,
) -> (f32, f32, f32, f32) {
    let dpr = dpr.max(0.1);
    let x0 = snap_device_px(page_x - scroll_x, dpr);
    let y0 = snap_device_px(page_y - scroll_y, dpr);
    let x1 = snap_device_px(page_x + page_w - scroll_x, dpr);
    let y1 = snap_device_px(page_y + page_h - scroll_y, dpr);
    (x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// Places a rendered tile relative to the snapped page origin. Because the
/// page origin sits on the device grid and tile offsets are whole pixels, all
/// tiles land on exact device pixels and stay contiguous.
pub(crate) fn snapped_tile_bounds(
    page_x: f32,
    page_y: f32,
    tile: TileRect,
    dpr: f32,
) -> (f32, f32, f32, f32) {
    let dpr = dpr.max(0.1);
    (
        page_x + tile.x as f32 / dpr,
        page_y + tile.y as f32 / dpr,
        tile.width as f32 / dpr,
        tile.height as f32 / dpr,
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PageInfo, PT_TO_PX};

    fn meta() -> DocumentMeta {
        DocumentMeta {
            pages: (0..4)
                .map(|_| PageInfo {
                    width_pt: 595.0,
                    height_pt: 842.0,
                })
                .collect(),
            outline: vec![],
            title: None,
            book_map: None,
        }
    }

    fn viewport_at(_layout: &Layout, scroll_y: f32, w: f32, h: f32) -> Viewport {
        Viewport {
            width: w,
            height: h,
            scroll_x: 0.0,
            scroll_y,
        }
    }

    #[test]
    fn stack_page_never_shows_welcome_while_loading_or_open() {
        assert_eq!(stack_page_for(false, true), "viewer");
        assert_eq!(stack_page_for(false, false), "welcome");
        assert_eq!(stack_page_for(true, false), "viewer");
        assert_eq!(stack_page_for(true, true), "viewer");
    }

    #[test]
    fn page_indicator_without_book_map_uses_pdf_numbers() {
        let ind = PageIndicator::new(1, 10, None, 1.0, "Genişliğe sığdır");
        assert_eq!(ind.entry, "2");
        assert_eq!(ind.total_label, "/ 10");
        assert_eq!(ind.status, "Sayfa 2 / 10 · %100 Genişliğe sığdır");
        assert_eq!(ind.hud, "2 / 10");
        assert_eq!(ind.placeholder, "1");
        assert_eq!(ind.tooltip, "Sayfa numarası (Enter ile git)");
        assert_eq!(PageIndicator::target_page(5, 10, None), Some(4));
        assert_eq!(PageIndicator::target_page(1, 10, None), Some(0));
        assert_eq!(PageIndicator::target_page(0, 10, None), Some(0));
        assert_eq!(PageIndicator::target_page(99, 10, None), Some(9));
        assert_eq!(PageIndicator::target_page(5, 0, None), None);
    }

    #[test]
    fn page_indicator_with_book_map_shows_and_accepts_book_pages() {
        let map = BookMap::new(-9); // PDF 61 is printed page 52.
        let ind = PageIndicator::new(60, 100, Some(map), 1.5, "Özel");
        assert_eq!(ind.entry, "52");
        assert_eq!(ind.total_label, "/ 91");
        assert_eq!(ind.status, "Kitap 52 · PDF 61 / 100 · %150 Özel");
        assert_eq!(ind.hud, "Kitap 52 / 91");
        assert_eq!(ind.placeholder, "–");
        assert_eq!(ind.tooltip, "Kitap sayfası numarası (Enter ile git)");
        assert_eq!(PageIndicator::target_page(52, 100, Some(map)), Some(60));
        assert_eq!(PageIndicator::target_page(1, 100, Some(map)), Some(9));
        assert_eq!(PageIndicator::target_page(99, 100, Some(map)), Some(99));
        assert_eq!(PageIndicator::target_page(500, 100, Some(map)), Some(99));
        assert_eq!(PageIndicator::target_page(0, 100, Some(map)), Some(0));
        assert_eq!(PageIndicator::target_page(52, 0, Some(map)), None);

        // Unnumbered front matter leaves the numeric entry empty.
        let front = PageIndicator::new(2, 100, Some(map), 1.0, "Genişliğe sığdır");
        assert_eq!(front.entry, "");
        assert_eq!(front.status, "PDF 3 / 100 · %100 Genişliğe sığdır");
        assert_eq!(front.hud, "3 / 100");
        assert_eq!(front.total_label, "/ 91");
    }

    #[test]
    fn plan_orders_visible_base_neighbor_base_tiles_and_skips_cached() {
        let meta = meta();
        let layout = build_layout(&meta.pages, 1.0, 1000.0, 800.0);
        let vp = viewport_at(&layout, 0.0, 1000.0, 800.0);
        let scale = layout.zoom * PT_TO_PX * 1.0;
        let scale_q = (scale * 1000.0).round() as u32;

        let jobs = plan_jobs(&meta, &layout, vp, 1.0, false, &[3, 0], |_| false);
        // First job must be the base preview for page 0.
        assert_eq!(jobs[0], RenderJob::Base { page: 0 });
        // Page 1 is adjacent and gets a base preview before tiles.
        let neighbor_pos = jobs
            .iter()
            .position(|j| *j == RenderJob::Base { page: 1 })
            .expect("neighbor base prefetch missing");
        let first_tile_pos = jobs
            .iter()
            .position(|j| matches!(j, RenderJob::Tile { .. }))
            .expect("tiles missing");
        assert!(
            neighbor_pos < first_tile_pos,
            "neighbor base should precede tiles: {jobs:?}"
        );
        // Tiles must only target visible page 0 and use the current scale.
        let tiles: Vec<_> = jobs
            .iter()
            .filter_map(|j| match j {
                RenderJob::Tile {
                    page,
                    scale_q: sq,
                    scale: s,
                    tile_px,
                    ..
                } => Some((*page, *sq, *s, *tile_px)),
                _ => None,
            })
            .collect();
        assert!(!tiles.is_empty());
        assert!(tiles.iter().all(|(p, sq, s, px)| *p == 0
            && *sq == scale_q
            && (*s - scale).abs() < 1e-6
            && *px == TILE_PX));
        // Thumbnails are requested last, in requested order.
        let tail: Vec<_> = jobs.iter().rev().take(2).cloned().collect();
        assert!(tail.contains(&RenderJob::Thumb {
            page: 3,
            width: THUMB_WIDTH_PX
        }));
        assert!(tail.contains(&RenderJob::Thumb {
            page: 0,
            width: THUMB_WIDTH_PX
        }));

        // Cached base and tiles are not requested again.
        let jobs2 = plan_jobs(&meta, &layout, vp, 1.0, false, &[], |key| match key {
            RenderKey::Base { page } => *page == 0,
            RenderKey::Tile { .. } => true,
            RenderKey::Thumb { .. } => false,
        });
        assert!(!jobs2.contains(&RenderJob::Base { page: 0 }));
        assert!(jobs2.iter().all(|j| !matches!(j, RenderJob::Tile { .. })));
        assert!(jobs2.contains(&RenderJob::Base { page: 1 }));
    }

    #[test]
    fn plan_skips_tiles_while_interacting_but_keeps_bases() {
        let meta = meta();
        let layout = build_layout(&meta.pages, 1.0, 1000.0, 800.0);
        let vp = viewport_at(&layout, 0.0, 1000.0, 800.0);
        let jobs = plan_jobs(&meta, &layout, vp, 1.0, true, &[1], |_| false);
        assert!(jobs.iter().all(|j| !matches!(j, RenderJob::Tile { .. })));
        assert!(jobs.contains(&RenderJob::Base { page: 0 }));
        assert!(jobs.contains(&RenderJob::Base { page: 1 }));
        assert!(jobs.contains(&RenderJob::Thumb {
            page: 1,
            width: THUMB_WIDTH_PX
        }));
    }

    #[test]
    fn plan_tiles_are_center_first_and_cover_visible_region() {
        let meta = meta();
        let (vw, vh) = (1000.0, 800.0);
        let layout = build_layout(&meta.pages, 4.0, vw, vh);
        let scroll_y = 1400.0;
        let vp = viewport_at(&layout, scroll_y, vw, vh);
        let jobs = plan_jobs(&meta, &layout, vp, 1.0, false, &[], |_| false);
        let tiles: Vec<(usize, u32, u32)> = jobs
            .iter()
            .filter_map(|j| match j {
                RenderJob::Tile { page, col, row, .. } => Some((*page, *col, *row)),
                _ => None,
            })
            .collect();
        assert!(
            tiles.len() >= 4,
            "expected several visible tiles at 400%: {tiles:?}"
        );
        // Every tile belongs to a page visible in the viewport.
        for (page, _, _) in &tiles {
            let p = layout.pages[*page];
            assert!(p.y < scroll_y + vh && p.y + p.height > scroll_y);
        }
        // The very first tile should be close to the viewport center, not a page corner.
        let (page, col, row) = tiles[0];
        let p = layout.pages[page];
        let scale = layout.zoom * PT_TO_PX;
        let info = &meta.pages[page];
        let (pw, _) = page_px_size(info, scale);
        let rect = tile_rect((pw, page_px_size(info, scale).1), TILE_PX, col, row).unwrap();
        let tcx = p.x + (rect.x as f32 + rect.width as f32 * 0.5) / 1.0;
        let tcy = p.y + (rect.y as f32 + rect.height as f32 * 0.5) / 1.0;
        let vcx = vw * 0.5;
        let vcy = scroll_y + vh * 0.5;
        let first_dist = (tcx - vcx).hypot(tcy - vcy);
        for (pg, c, r) in &tiles[1..] {
            let pp = layout.pages[*pg];
            let ppx = page_px_size(&meta.pages[*pg], scale);
            let rr = tile_rect(ppx, TILE_PX, *c, *r).unwrap();
            let d = (pp.x + rr.x as f32 + rr.width as f32 * 0.5 - vcx)
                .hypot(pp.y + rr.y as f32 + rr.height as f32 * 0.5 - vcy);
            assert!(
                first_dist <= d + 0.01,
                "first tile is not the closest to center"
            );
        }
        // Page 1 becomes visible when scrolling down, so its base is prefetched.
        assert!(jobs.contains(&RenderJob::Base { page: 1 }));
    }

    #[test]
    fn textures_are_drawn_on_the_device_pixel_grid() {
        // Fractional scroll offsets must not leak into texture placement.
        let (x, y, w, h) = snapped_page_bounds(16.0, 16.0, 737.3, 1039.5, 0.0, 123.4, 1.0);
        assert_eq!((x, y, w, h), (16.0, -107.0, 737.0, 1039.0));
        assert!(x.fract() == 0.0 && y.fract() == 0.0 && w.fract() == 0.0 && h.fract() == 0.0);

        // At DPR 2 snapped bounds still land on whole device pixels.
        let (x, y, w, h) = snapped_page_bounds(10.3, 5.2, 100.2, 50.0, 0.4, 1.1, 2.0);
        for v in [x, y, w, h] {
            assert!(
                (v * 2.0).fract().abs() < 1e-4,
                "{v} is not on a device pixel"
            );
        }

        // Adjacent tiles remain seamlessly contiguous after snapping.
        let page = snapped_page_bounds(16.0, 16.0, 1168.0, 1650.0, 0.0, 7.3, 1.0);
        let left = snapped_tile_bounds(
            page.0,
            page.1,
            crate::tiles::TileRect {
                x: 0,
                y: 0,
                width: 512,
                height: 512,
            },
            1.0,
        );
        let right = snapped_tile_bounds(
            page.0,
            page.1,
            crate::tiles::TileRect {
                x: 512,
                y: 0,
                width: 512,
                height: 512,
            },
            1.0,
        );
        assert_eq!(left.0 + left.2, right.0);
        assert_eq!(left.1, right.1);
        assert!(left.0.fract() == 0.0 && left.1.fract() == 0.0);
    }

    #[test]
    fn plan_handles_empty_documents_and_invalid_thumbs() {
        let empty_meta = DocumentMeta::default();
        let layout = build_layout(&[], 1.0, 1000.0, 800.0);
        let vp = Viewport {
            width: 1000.0,
            height: 800.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        assert!(plan_jobs(&empty_meta, &layout, vp, 1.0, false, &[0, 5], |_| false).is_empty());

        let meta = meta();
        let layout = build_layout(&meta.pages, 1.0, 1000.0, 800.0);
        let jobs = plan_jobs(&meta, &layout, vp, 1.0, false, &[99, 2], |_| false);
        assert!(jobs.contains(&RenderJob::Thumb {
            page: 2,
            width: THUMB_WIDTH_PX
        }));
        assert!(!jobs
            .iter()
            .any(|j| matches!(j, RenderJob::Thumb { page: 99, .. })));
    }
}
