//! Pure document metadata, zoom and continuous-scroll layout math.

/// CSS/logical pixels per PDF point at 100% zoom (96 DPI).
pub const PT_TO_PX: f32 = 96.0 / 72.0;
pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 10.0;
pub const PAGE_GAP: f32 = 12.0;
pub const SIDE_MARGIN: f32 = 16.0;
pub const TOP_MARGIN: f32 = 16.0;
pub const BOTTOM_MARGIN: f32 = 24.0;

/// Zoom steps matching Okular-style discrete zooming (1.0 == 100%).
pub const ZOOM_STEPS: &[f32] = &[
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0,
    10.0,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    pub width_pt: f32,
    pub height_pt: f32,
}

impl PageInfo {
    pub fn sanitized(self) -> Self {
        Self {
            width_pt: if self.width_pt.is_finite() && self.width_pt > 0.01 {
                self.width_pt
            } else {
                595.0
            },
            height_pt: if self.height_pt.is_finite() && self.height_pt > 0.01 {
                self.height_pt
            } else {
                842.0
            },
        }
    }

    pub fn width_at(&self, zoom: f32) -> f32 {
        self.width_pt * PT_TO_PX * zoom
    }

    pub fn height_at(&self, zoom: f32) -> f32 {
        self.height_pt * PT_TO_PX * zoom
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutlineEntry {
    pub title: String,
    pub page: Option<usize>,
    pub depth: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentMeta {
    pub pages: Vec<PageInfo>,
    pub outline: Vec<OutlineEntry>,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomMode {
    FitWidth,
    FitPage,
    Custom(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageBox {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub pages: Vec<PageBox>,
    pub content_width: f32,
    pub content_height: f32,
    pub zoom: f32,
}

pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

pub fn compute_fit_zoom(
    mode: ZoomMode,
    pages: &[PageInfo],
    current_page: usize,
    view_w: f32,
    view_h: f32,
) -> f32 {
    let fallback = 1.0;
    let Some(page) = pages
        .get(current_page)
        .or_else(|| pages.first())
        .map(|p| p.sanitized())
    else {
        return match mode {
            ZoomMode::Custom(z) => clamp_zoom(z),
            _ => fallback,
        };
    };

    let avail_w = (view_w - 2.0 * SIDE_MARGIN).max(1.0);
    let avail_h = (view_h - TOP_MARGIN - BOTTOM_MARGIN).max(1.0);
    let pw = page.width_pt * PT_TO_PX;
    let ph = page.height_pt * PT_TO_PX;

    match mode {
        ZoomMode::FitWidth => clamp_zoom(avail_w / pw),
        ZoomMode::FitPage => clamp_zoom((avail_w / pw).min(avail_h / ph)),
        ZoomMode::Custom(z) => clamp_zoom(z),
    }
}

pub fn build_layout(pages: &[PageInfo], zoom: f32, view_w: f32, view_h: f32) -> Layout {
    let zoom = clamp_zoom(zoom);
    let view_w = view_w.max(1.0);
    let view_h = view_h.max(1.0);

    let mut boxes = Vec::with_capacity(pages.len());
    let mut y = TOP_MARGIN;
    let mut max_width = 0.0f32;

    for (idx, raw) in pages.iter().enumerate() {
        let page = raw.sanitized();
        let width = page.width_at(zoom);
        let height = page.height_at(zoom);
        let x = (view_w - width) * 0.5;
        boxes.push(PageBox {
            page: idx,
            x,
            y,
            width,
            height,
        });
        max_width = max_width.max(width);
        y += height + PAGE_GAP;
    }

    let content_height = if boxes.is_empty() {
        0.0
    } else {
        (y - PAGE_GAP + BOTTOM_MARGIN).max(view_h)
    };
    let content_width = (max_width + 2.0 * SIDE_MARGIN).max(view_w);

    Layout {
        pages: boxes,
        content_width,
        content_height,
        zoom,
    }
}

/// The page containing the viewport center, or the closest page if the center
/// falls into a gap / margin.
pub fn page_at_viewport_center(layout: &Layout, scroll_y: f32, viewport_h: f32) -> usize {
    if layout.pages.is_empty() {
        return 0;
    }
    let center = scroll_y + viewport_h.max(1.0) * 0.5;
    for p in &layout.pages {
        if center >= p.y && center < p.y + p.height {
            return p.page;
        }
    }
    layout
        .pages
        .iter()
        .min_by(|a, b| {
            let da = (center - (a.y + a.height * 0.5)).abs();
            let db = (center - (b.y + b.height * 0.5)).abs();
            da.total_cmp(&db)
        })
        .map(|p| p.page)
        .unwrap_or(0)
}

/// Largest valid scroll offsets for the given layout and viewport.
pub fn max_scroll(layout: &Layout, view_w: f32, view_h: f32) -> (f32, f32) {
    (
        (layout.content_width - view_w.max(1.0)).max(0.0),
        (layout.content_height - view_h.max(1.0)).max(0.0),
    )
}

pub fn clamp_scroll(scroll_x: f32, scroll_y: f32, layout: &Layout, view_w: f32, view_h: f32) -> (f32, f32) {
    let (mx, my) = max_scroll(layout, view_w, view_h);
    (scroll_x.clamp(0.0, mx), scroll_y.clamp(0.0, my))
}

/// Scroll position that brings `page` to the top of the viewport (with a small
/// breathing margin), clamped to the document bounds.
pub fn scroll_for_page(layout: &Layout, page: usize, viewport_h: f32) -> f32 {
    let Some(p) = layout.pages.get(page) else {
        return 0.0;
    };
    let target = p.y - 8.0;
    let max_y = (layout.content_height - viewport_h.max(1.0)).max(0.0);
    target.clamp(0.0, max_y)
}

pub fn next_zoom_in(current: f32) -> f32 {
    ZOOM_STEPS
        .iter()
        .copied()
        .find(|z| *z > current * 1.005)
        .unwrap_or(MAX_ZOOM)
}

pub fn next_zoom_out(current: f32) -> f32 {
    ZOOM_STEPS
        .iter()
        .rev()
        .copied()
        .find(|z| *z < current / 1.005)
        .unwrap_or(MIN_ZOOM)
}

pub fn zoom_percent(zoom: f32) -> u32 {
    (zoom * 100.0).round().max(1.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<PageInfo> {
        vec![
            PageInfo {
                width_pt: 595.0,
                height_pt: 842.0,
            },
            PageInfo {
                width_pt: 842.0,
                height_pt: 595.0,
            },
            PageInfo {
                width_pt: 595.0,
                height_pt: 842.0,
            },
        ]
    }

    #[test]
    fn fit_width_fills_viewport_minus_margins() {
        let ps = pages();
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, 0, 1000.0, 700.0);
        let expected = (1000.0 - 2.0 * SIDE_MARGIN) / (595.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
        let layout = build_layout(&ps, zoom, 1000.0, 700.0);
        assert!((layout.pages[0].width - (1000.0 - 2.0 * SIDE_MARGIN)).abs() < 0.01);
        assert!((layout.pages[0].x - SIDE_MARGIN).abs() < 0.01);
    }

    #[test]
    fn fit_page_fits_both_axes() {
        let ps = pages();
        let (vw, vh) = (1000.0, 700.0);
        let zoom = compute_fit_zoom(ZoomMode::FitPage, &ps, 0, vw, vh);
        let p = ps[0];
        assert!(p.width_at(zoom) <= vw - 2.0 * SIDE_MARGIN + 0.01);
        assert!(p.height_at(zoom) <= vh - TOP_MARGIN - BOTTOM_MARGIN + 0.01);
        // Portrait in a landscape viewport is height-limited.
        let expected = (vh - TOP_MARGIN - BOTTOM_MARGIN) / (p.height_pt * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
    }

    #[test]
    fn fit_zoom_is_clamped_and_respects_current_page() {
        let ps = pages();
        // Landscape page on page 1 in a narrow viewport: based on that page's width.
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, 1, 800.0, 600.0);
        let expected = (800.0 - 32.0) / (842.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
        assert_eq!(
            compute_fit_zoom(ZoomMode::Custom(99.0), &ps, 0, 800.0, 600.0),
            MAX_ZOOM
        );
        assert_eq!(
            compute_fit_zoom(ZoomMode::Custom(0.001), &ps, 0, 800.0, 600.0),
            MIN_ZOOM
        );
        // No pages: custom zoom still works, fit falls back to 100%.
        assert_eq!(compute_fit_zoom(ZoomMode::FitWidth, &[], 0, 800.0, 600.0), 1.0);
        assert_eq!(compute_fit_zoom(ZoomMode::Custom(2.0), &[], 0, 800.0, 600.0), 2.0);
    }

    #[test]
    fn layout_stacks_pages_vertically_and_centers_them() {
        let ps = pages();
        let layout = build_layout(&ps, 1.0, 1200.0, 800.0);
        assert_eq!(layout.pages.len(), 3);
        assert_eq!(layout.pages[0].y, TOP_MARGIN);
        assert!(
            (layout.pages[1].y - (TOP_MARGIN + layout.pages[0].height + PAGE_GAP)).abs() < 0.01
        );
        // Portrait pages are centered horizontally.
        let p0 = layout.pages[0];
        assert!((p0.x - (1200.0 - p0.width) * 0.5).abs() < 0.01);
        let expected_h =
            TOP_MARGIN + p0.height + PAGE_GAP + layout.pages[1].height + PAGE_GAP + layout.pages[2].height + BOTTOM_MARGIN;
        assert!((layout.content_height - expected_h).abs() < 0.01);
        assert!(layout.content_width >= 1200.0);
    }

    #[test]
    fn wide_zoom_centers_page_and_allows_horizontal_scroll() {
        let ps = vec![pages()[0]];
        let layout = build_layout(&ps, 3.0, 1000.0, 700.0);
        let p = layout.pages[0];
        assert!(p.width > 1000.0);
        assert!(p.x < 0.0);
        assert!((p.x - (1000.0 - p.width) * 0.5).abs() < 0.01);
        let (mx, _) = max_scroll(&layout, 1000.0, 700.0);
        assert!((mx - (p.width + 2.0 * SIDE_MARGIN - 1000.0)).abs() < 0.01);
    }

    #[test]
    fn current_page_is_derived_from_viewport_center() {
        let ps = pages();
        let layout = build_layout(&ps, 1.0, 1000.0, 800.0);
        assert_eq!(page_at_viewport_center(&layout, 0.0, 800.0), 0);
        let p1_top = layout.pages[1].y;
        // Center of viewport lands inside page 2.
        assert_eq!(page_at_viewport_center(&layout, p1_top, 800.0), 1);
        let end_scroll = (layout.content_height - 800.0).max(0.0);
        assert_eq!(page_at_viewport_center(&layout, end_scroll, 800.0), 2);
        // Center inside a gap resolves to the closest page, never panicking.
        let gap_y = layout.pages[0].y + layout.pages[0].height + PAGE_GAP * 0.5 - 400.0;
        let page = page_at_viewport_center(&layout, gap_y, 800.0);
        assert!(page <= 1);
    }

    #[test]
    fn scroll_clamps_to_document_bounds() {
        let ps = pages();
        let layout = build_layout(&ps, 1.0, 1000.0, 800.0);
        let max_y = (layout.content_height - 800.0).max(0.0);
        let (x, y) = clamp_scroll(-50.0, max_y + 500.0, &layout, 1000.0, 800.0);
        assert_eq!(x, 0.0);
        assert!((y - max_y).abs() < 0.01);
    }

    #[test]
    fn scroll_for_page_moves_page_to_top_and_clamps() {
        let ps = pages();
        let layout = build_layout(&ps, 1.0, 1000.0, 800.0);
        let y = scroll_for_page(&layout, 1, 800.0);
        assert!((y - (layout.pages[1].y - 8.0)).abs() < 0.01);
        let last = scroll_for_page(&layout, 2, 800.0);
        let max_y = (layout.content_height - 800.0).max(0.0);
        assert!(last <= max_y + 0.01);
        assert_eq!(scroll_for_page(&layout, 99, 800.0), 0.0);
    }

    #[test]
    fn zoom_steps_go_to_next_stop() {
        assert_eq!(next_zoom_in(1.0), 1.25);
        assert_eq!(next_zoom_in(1.09), 1.25);
        assert_eq!(next_zoom_in(1.25), 1.5);
        assert_eq!(next_zoom_in(10.0), 10.0);
        assert_eq!(next_zoom_out(1.0), 0.9);
        assert_eq!(next_zoom_out(1.09), 1.0);
        assert_eq!(next_zoom_out(0.25), 0.25);
        assert_eq!(zoom_percent(1.094), 109);
    }
}
