//! Tile geometry shared by the scheduler (UI thread) and the renderer (worker).

use crate::model::PageInfo;

/// Edge length of one square render tile, in device pixels.
pub const TILE_PX: u32 = 512;

/// Extra area around the viewport for which tiles are queued eagerly.
pub const TILE_MARGIN_PX: f32 = 256.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Full page size in device pixels for the given scale (pixels per PDF point).
pub fn page_px_size(page: &PageInfo, scale: f32) -> (u32, u32) {
    let w = (page.width_pt.max(0.01) * scale.max(0.0001)).ceil();
    let h = (page.height_pt.max(0.01) * scale.max(0.0001)).ceil();
    (w.max(1.0) as u32, h.max(1.0) as u32)
}

/// Number of tile columns and rows for a page of the given pixel size.
pub fn tile_count(page_px: (u32, u32), tile_px: u32) -> (u32, u32) {
    let t = tile_px.max(1);
    (page_px.0.div_ceil(t), page_px.1.div_ceil(t))
}

/// Pixel rectangle of the tile at `(col, row)`, or `None` if out of bounds.
/// Edge tiles are clipped to the page.
pub fn tile_rect(page_px: (u32, u32), tile_px: u32, col: u32, row: u32) -> Option<TileRect> {
    let t = tile_px.max(1);
    let x = col.checked_mul(t)?;
    let y = row.checked_mul(t)?;
    if x >= page_px.0 || y >= page_px.1 {
        return None;
    }
    let width = t.min(page_px.0 - x);
    let height = t.min(page_px.1 - y);
    Some(TileRect {
        x,
        y,
        width,
        height,
    })
}

/// Tile coordinates intersecting `visible` (x0, y0, x1, y1 in page pixels),
/// optionally expanded by `margin_px`, clamped to the page. Sorted in reading
/// order (top-to-bottom, left-to-right).
pub fn visible_tiles(
    page_px: (u32, u32),
    tile_px: u32,
    visible: (f32, f32, f32, f32),
    margin_px: f32,
) -> Vec<(u32, u32)> {
    let (pw, ph) = (page_px.0 as f32, page_px.1 as f32);
    if pw <= 0.0 || ph <= 0.0 {
        return Vec::new();
    }
    let margin = margin_px.max(0.0);
    let x0 = (visible.0 - margin).clamp(0.0, pw);
    let y0 = (visible.1 - margin).clamp(0.0, ph);
    let x1 = (visible.2 + margin).clamp(0.0, pw);
    let y1 = (visible.3 + margin).clamp(0.0, ph);
    if x1 <= x0 || y1 <= y0 {
        return Vec::new();
    }

    let t = tile_px.max(1) as f32;
    let (cols, rows) = tile_count(page_px, tile_px);
    let col_start = (x0 / t).floor() as u32;
    let col_end = (((x1 - f32::EPSILON) / t).floor() as u32).min(cols - 1);
    let row_start = (y0 / t).floor() as u32;
    let row_end = (((y1 - f32::EPSILON) / t).floor() as u32).min(rows - 1);

    let mut out = Vec::new();
    for row in row_start..=row_end {
        for col in col_start..=col_end {
            out.push((col, row));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a4() -> PageInfo {
        PageInfo {
            width_pt: 595.0,
            height_pt: 842.0,
        }
    }

    #[test]
    fn page_pixel_size_rounds_up() {
        let (w, h) = page_px_size(&a4(), 1.5);
        assert_eq!(w, (595.0f32 * 1.5).ceil() as u32);
        assert_eq!(h, (842.0f32 * 1.5).ceil() as u32);
        assert_eq!(page_px_size(&a4(), 0.0), (1, 1));
    }

    #[test]
    fn tile_count_and_edges() {
        assert_eq!(tile_count((1024, 1025), 512), (2, 3));
        assert_eq!(tile_count((1, 1), 512), (1, 1));
        let r = tile_rect((1024, 1025), 512, 1, 2).unwrap();
        assert_eq!(
            r,
            TileRect {
                x: 512,
                y: 1024,
                width: 512,
                height: 1
            }
        );
        assert!(tile_rect((1024, 1025), 512, 2, 0).is_none());
        assert!(tile_rect((1024, 1025), 512, 0, 3).is_none());
    }

    #[test]
    fn last_tile_is_clipped_on_both_axes() {
        let r = tile_rect((1200, 700), 512, 2, 1).unwrap();
        assert_eq!(
            r,
            TileRect {
                x: 1024,
                y: 512,
                width: 176,
                height: 188
            }
        );
    }

    #[test]
    fn visible_tiles_cover_rect_without_exceeding_page() {
        let coords = visible_tiles((1200, 700), 512, (500.0, 50.0, 950.0, 600.0), 0.0);
        assert_eq!(coords, vec![(0, 0), (1, 0), (0, 1), (1, 1)]);
    }

    #[test]
    fn visible_tiles_margin_clamps_to_page() {
        let coords = visible_tiles((1024, 1024), 512, (0.0, 0.0, 100.0, 100.0), 256.0);
        assert_eq!(coords, vec![(0, 0)]);
        let coords = visible_tiles((1024, 1024), 512, (500.0, 500.0, 600.0, 600.0), 256.0);
        assert_eq!(coords, vec![(0, 0), (1, 0), (0, 1), (1, 1)]);
    }

    #[test]
    fn empty_or_outside_visible_rect_yields_no_tiles() {
        assert!(visible_tiles((1024, 1024), 512, (2000.0, 0.0, 2100.0, 100.0), 0.0).is_empty());
        assert!(visible_tiles((1024, 1024), 512, (100.0, 100.0, 100.0, 200.0), 0.0).is_empty());
    }
}
