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
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0,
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

use crate::book_pages::BookMap;
use crate::links::PageLink;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentMeta {
    pub pages: Vec<PageInfo>,
    pub outline: Vec<OutlineEntry>,
    pub title: Option<String>,
    /// URI link annotation rectangles per page (parallel to `pages`).
    pub links: Vec<Vec<PageLink>>,
    /// Printed-page offset detected from edge numbers, when it differs from PDF
    /// page numbering.
    pub book_map: Option<BookMap>,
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

/// Minimum share of pages that must share a width for `FitWidth` to treat it
/// as the document's reference width. This keeps a single wide cover/spread
/// from shrinking every normal page, while documents with a meaningful number
/// of differently sized pages still fit their widest page.
const DOMINANT_WIDTH_SHARE: f32 = 0.8;

/// Returns the mean width of the most common page width when it covers enough
/// pages to represent the document, or `None` for mixed-size documents.
fn dominant_page_width_pt(pages: &[PageInfo]) -> Option<f32> {
    let mut buckets: Vec<(i32, usize, f32)> = Vec::new();
    for raw in pages {
        let width = raw.sanitized().width_pt;
        let key = (width * 2.0).round() as i32; // 0.5 pt buckets
        if let Some(bucket) = buckets.iter_mut().find(|b| b.0 == key) {
            bucket.1 += 1;
            bucket.2 += width;
        } else {
            buckets.push((key, 1, width));
        }
    }
    let (_, count, sum) = *buckets.iter().max_by_key(|b| b.1)?;
    if count as f32 >= pages.len() as f32 * DOMINANT_WIDTH_SHARE {
        Some(sum / count as f32)
    } else {
        None
    }
}

pub fn compute_fit_zoom(mode: ZoomMode, pages: &[PageInfo], view_w: f32, view_h: f32) -> f32 {
    if pages.is_empty() {
        return match mode {
            ZoomMode::Custom(z) => clamp_zoom(z),
            _ => 1.0,
        };
    }

    // Fit modes use the largest page in the document so the zoom level stays
    // stable while scrolling through mixed portrait/landscape pages. FitWidth
    // prefers the dominant page width when there is one, so an isolated wide
    // cover or spread does not shrink every normal page.
    let mut max_w = 1.0f32;
    let mut max_h = 1.0f32;
    for raw in pages {
        let page = raw.sanitized();
        max_w = max_w.max(page.width_pt * PT_TO_PX);
        max_h = max_h.max(page.height_pt * PT_TO_PX);
    }
    let fit_w = dominant_page_width_pt(pages)
        .map(|w| w * PT_TO_PX)
        .unwrap_or(max_w);

    let avail_w = (view_w - 2.0 * SIDE_MARGIN).max(1.0);
    let avail_h = (view_h - TOP_MARGIN - BOTTOM_MARGIN).max(1.0);

    match mode {
        ZoomMode::FitWidth => clamp_zoom(avail_w / fit_w),
        ZoomMode::FitPage => clamp_zoom((avail_w / max_w).min(avail_h / max_h)),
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
        // Narrow pages are centered; pages wider than the viewport start at
        // the left margin so horizontal scrolling can reach both edges.
        let x = if width + 2.0 * SIDE_MARGIN > view_w {
            SIDE_MARGIN
        } else {
            (view_w - width) * 0.5
        };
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

pub fn clamp_scroll(
    scroll_x: f32,
    scroll_y: f32,
    layout: &Layout,
    view_w: f32,
    view_h: f32,
) -> (f32, f32) {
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

/// A point inside a specific page, used to keep the content under the fingers
/// (or under the viewport center) fixed while zooming.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomAnchor {
    pub page: usize,
    pub fx: f32,
    pub fy: f32,
}

/// Captures the page-local point at `(content_x, content_y)`. If that point is
/// in a gap or margin, falls back to the center of the page at the viewport
/// center so zooming never jumps to an unrelated page.
pub fn capture_anchor(
    layout: &Layout,
    content_x: f32,
    content_y: f32,
    _view_w: f32,
    viewport_h: f32,
    scroll_y: f32,
) -> Option<ZoomAnchor> {
    if layout.pages.is_empty() {
        return None;
    }
    if let Some(p) = layout.pages.iter().find(|p| {
        content_x >= p.x
            && content_x <= p.x + p.width
            && content_y >= p.y
            && content_y <= p.y + p.height
    }) {
        return Some(ZoomAnchor {
            page: p.page,
            fx: ((content_x - p.x) / p.width.max(1.0)).clamp(0.0, 1.0),
            fy: ((content_y - p.y) / p.height.max(1.0)).clamp(0.0, 1.0),
        });
    }
    let page = page_at_viewport_center(layout, scroll_y, viewport_h);
    let p = layout.pages.get(page)?;
    let cx = content_x.clamp(p.x, p.x + p.width);
    let cy = content_y.clamp(p.y, p.y + p.height);
    Some(ZoomAnchor {
        page,
        fx: ((cx - p.x) / p.width.max(1.0)).clamp(0.0, 1.0),
        fy: ((cy - p.y) / p.height.max(1.0)).clamp(0.0, 1.0),
    })
}

/// Returns the scroll offset that places the anchored content point at
/// `(focal_x, focal_y)` in the new layout, clamped to the document bounds.
pub fn restore_scroll(
    new_layout: &Layout,
    anchor: ZoomAnchor,
    focal_x: f32,
    focal_y: f32,
    view_w: f32,
    view_h: f32,
) -> (f32, f32) {
    let Some(p) = new_layout.pages.get(anchor.page) else {
        return (0.0, 0.0);
    };
    let cx = p.x + anchor.fx * p.width;
    let cy = p.y + anchor.fy * p.height;
    clamp_scroll(cx - focal_x, cy - focal_y, new_layout, view_w, view_h)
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
        let ps = vec![
            PageInfo {
                width_pt: 595.0,
                height_pt: 842.0,
            },
            PageInfo {
                width_pt: 595.0,
                height_pt: 842.0,
            },
        ];
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, 1000.0, 700.0);
        let expected = (1000.0 - 2.0 * SIDE_MARGIN) / (595.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
        let layout = build_layout(&ps, zoom, 1000.0, 700.0);
        assert!((layout.pages[0].width - (1000.0 - 2.0 * SIDE_MARGIN)).abs() < 0.01);
        assert!((layout.pages[0].x - SIDE_MARGIN).abs() < 0.01);
    }

    #[test]
    fn fit_width_uses_dominant_page_width_over_cover_outlier() {
        // Mirrors textbooks that contain one wide cover/spread among many
        // normal single pages: the cover must not shrink every other page.
        let mut ps = vec![
            PageInfo {
                width_pt: 552.756,
                height_pt: 779.528,
            };
            9
        ];
        ps.insert(
            0,
            PageInfo {
                width_pt: 1134.57,
                height_pt: 779.528,
            },
        );
        let (vw, vh) = (1366.0, 900.0);
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, vw, vh);
        let expected = (vw - 2.0 * SIDE_MARGIN) / (552.756 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5, "{zoom} vs {expected}");

        // A page with the dominant size fills the viewport minus margins.
        let layout = build_layout(&ps, zoom, vw, vh);
        let normal = layout.pages[1];
        assert!((normal.width - (vw - 2.0 * SIDE_MARGIN)).abs() < 0.01);
        assert!((normal.x - SIDE_MARGIN).abs() < 0.01);
        // The outlier cover is wider than the viewport and stays reachable.
        let cover = layout.pages[0];
        assert!(cover.width > vw);
        assert!((cover.x - SIDE_MARGIN).abs() < 0.01);
    }

    #[test]
    fn fit_width_falls_back_to_widest_without_dominant_size() {
        // Only 50% of pages are landscape (< 80% threshold): keep fitting the
        // widest page so mixed-orientation documents never overflow.
        let ps = vec![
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
            PageInfo {
                width_pt: 842.0,
                height_pt: 595.0,
            },
        ];
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, 1000.0, 700.0);
        let expected = (1000.0 - 2.0 * SIDE_MARGIN) / (842.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
    }

    #[test]
    fn fit_modes_use_the_widest_and_tallest_pages() {
        let ps = pages(); // includes a 842x595 landscape page
        let zoom = compute_fit_zoom(ZoomMode::FitWidth, &ps, 1000.0, 700.0);
        let expected = (1000.0 - 2.0 * SIDE_MARGIN) / (842.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
        // Every page fits within the horizontal margins, including the landscape one.
        let layout = build_layout(&ps, zoom, 1000.0, 700.0);
        for p in &layout.pages {
            assert!(p.x >= SIDE_MARGIN - 0.01 && p.x + p.width <= 1000.0 - SIDE_MARGIN + 0.01);
        }
        // Fit page fits the tallest (842pt) and widest (842pt) combination.
        let fitp = compute_fit_zoom(ZoomMode::FitPage, &ps, 1000.0, 700.0);
        assert!(595.0 * PT_TO_PX * fitp <= 1000.0 - 2.0 * SIDE_MARGIN + 0.01);
        assert!(842.0 * PT_TO_PX * fitp <= 700.0 - TOP_MARGIN - BOTTOM_MARGIN + 0.01);
    }

    #[test]
    fn fit_page_fits_both_axes() {
        let ps = pages();
        let (vw, vh) = (1000.0, 700.0);
        let zoom = compute_fit_zoom(ZoomMode::FitPage, &ps, vw, vh);
        for p in &ps {
            assert!(p.width_at(zoom) <= vw - 2.0 * SIDE_MARGIN + 0.01);
            assert!(p.height_at(zoom) <= vh - TOP_MARGIN - BOTTOM_MARGIN + 0.01);
        }
        // Tallest page (842pt) is height-limited in a landscape viewport.
        let expected = (vh - TOP_MARGIN - BOTTOM_MARGIN) / (842.0 * PT_TO_PX);
        assert!((zoom - expected).abs() < 1e-5);
    }

    #[test]
    fn fit_zoom_is_clamped_for_narrow_viewports_and_custom_modes() {
        let ps = vec![PageInfo {
            width_pt: 3000.0,
            height_pt: 4000.0,
        }];
        assert_eq!(
            compute_fit_zoom(ZoomMode::FitWidth, &ps, 800.0, 600.0),
            MIN_ZOOM
        );
        assert_eq!(
            compute_fit_zoom(ZoomMode::Custom(99.0), &ps, 800.0, 600.0),
            MAX_ZOOM
        );
        assert_eq!(
            compute_fit_zoom(ZoomMode::Custom(0.001), &ps, 800.0, 600.0),
            MIN_ZOOM
        );
        // No pages: custom zoom still works, fit falls back to 100%.
        assert_eq!(compute_fit_zoom(ZoomMode::FitWidth, &[], 800.0, 600.0), 1.0);
        assert_eq!(
            compute_fit_zoom(ZoomMode::Custom(2.0), &[], 800.0, 600.0),
            2.0
        );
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
        let expected_h = TOP_MARGIN
            + p0.height
            + PAGE_GAP
            + layout.pages[1].height
            + PAGE_GAP
            + layout.pages[2].height
            + BOTTOM_MARGIN;
        assert!((layout.content_height - expected_h).abs() < 0.01);
        assert!(layout.content_width >= 1200.0);
    }

    #[test]
    fn wide_zoom_left_aligns_page_and_keeps_both_edges_reachable() {
        let ps = vec![pages()[0]];
        let (vw, vh) = (1000.0, 700.0);
        let layout = build_layout(&ps, 3.0, vw, vh);
        let p = layout.pages[0];
        assert!(p.width > vw);
        assert!((p.x - SIDE_MARGIN).abs() < 0.01);
        let (mx, _) = max_scroll(&layout, vw, vh);
        assert!((mx - (p.width + 2.0 * SIDE_MARGIN - vw)).abs() < 0.01);
        // At the left end the left page margin is visible...
        let (sx0, _) = clamp_scroll(0.0, 0.0, &layout, vw, vh);
        assert!((p.x - sx0 - SIDE_MARGIN).abs() < 0.01);
        // ...and at the right end the right page margin is visible.
        let (sx1, _) = clamp_scroll(mx, 0.0, &layout, vw, vh);
        assert!((p.x + p.width - sx1 - (vw - SIDE_MARGIN)).abs() < 0.01);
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

    #[test]
    fn zoom_anchor_keeps_page_point_under_focal_point() {
        let ps = pages();
        let (vw, vh) = (1000.0, 800.0);
        let old = build_layout(&ps, 1.0, vw, vh);
        let scroll_y = old.pages[1].y - 20.0;
        let focal = (560.0, 250.0);
        let content = (focal.0, scroll_y + focal.1);
        let anchor = capture_anchor(&old, content.0, content.1, vw, vh, scroll_y).unwrap();
        assert_eq!(anchor.page, 1);

        let new_zoom = 2.0;
        let new_layout = build_layout(&ps, new_zoom, vw, vh);
        let (sx, sy) = restore_scroll(&new_layout, anchor, focal.0, focal.1, vw, vh);
        // The same page-local point must now sit under the focal point.
        let p = new_layout.pages[anchor.page];
        let restored_x = p.x + anchor.fx * p.width - sx;
        let restored_y = p.y + anchor.fy * p.height - sy;
        assert!(
            (restored_x - focal.0).abs() < 0.01,
            "{restored_x} vs {}",
            focal.0
        );
        assert!(
            (restored_y - focal.1).abs() < 0.01,
            "{restored_y} vs {}",
            focal.1
        );
        // And it must have stayed on the same page (not jumped to the top).
        assert!(sx.is_finite() && sy > 0.0);
    }

    #[test]
    fn anchor_in_gap_falls_back_to_visible_page_center() {
        let ps = pages();
        let layout = build_layout(&ps, 1.0, 1000.0, 800.0);
        // Viewport center lies on page 1; the anchor point itself is in a gap.
        let scroll_y = layout.pages[1].y - 300.0;
        let gap_y = layout.pages[0].y + layout.pages[0].height + PAGE_GAP * 0.5;
        let anchor = capture_anchor(&layout, 500.0, gap_y, 1000.0, 800.0, scroll_y).unwrap();
        assert_eq!(anchor.page, 1);
        assert!(anchor.fx > 0.0 && anchor.fx < 1.0);
    }

    #[test]
    fn restore_scroll_clamps_at_document_edges() {
        let ps = pages();
        let new_layout = build_layout(&ps, 1.0, 1000.0, 800.0);
        let anchor = ZoomAnchor {
            page: 0,
            fx: 0.5,
            fy: 0.1,
        };
        let (x, y) = restore_scroll(&new_layout, anchor, 0.0, 5000.0, 1000.0, 800.0);
        assert_eq!(y, 0.0);
        assert!(x >= 0.0);
    }
}
