//! Clickable PDF link annotations and QR-code targets.

use crate::model::{Layout, PageInfo};

/// Maximum distance, in PDF points, from the tapped point to each edge of the
/// crop rendered for QR detection. Sized to fit a ~145 pt QR even when tapped
/// near one corner.
pub const QR_SCAN_HALF_PT: f32 = 160.0;
/// Pixels per PDF point used for the temporary QR scan bitmap.
pub const QR_SCAN_SCALE: f32 = 2.5;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PdfPoint {
    pub x: f32,
    pub y: f32,
}

/// Rectangle in top-left-origin PDF points (page local).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinkRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl LinkRect {
    /// Converts PDFium's bottom-left-origin annotation rectangle to top-left
    /// PDF points. The two Y values are ordered defensively because PDFium
    /// bindings historically named the fields inconsistently.
    pub fn from_pdf_user_rect(
        page_height_pt: f32,
        left: f32,
        y_edge_a: f32,
        right: f32,
        y_edge_b: f32,
    ) -> Self {
        let x0 = left.min(right);
        let x1 = left.max(right);
        let y_low = y_edge_a.min(y_edge_b);
        let y_high = y_edge_a.max(y_edge_b);
        Self {
            x0,
            y0: page_height_pt - y_high,
            x1,
            y1: page_height_pt - y_low,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageLink {
    pub url: String,
    pub rect: LinkRect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QrCode {
    pub url: String,
    /// Four corners in top-left-origin PDF points, clockwise from top-left.
    pub quad: [PdfPoint; 4],
}

impl QrCode {
    pub fn contains(&self, point: PdfPoint) -> bool {
        // A QR quad is convex. A point is inside (or on an edge) when all
        // cross products against the directed edges have the same sign.
        let mut positive = false;
        let mut negative = false;
        for i in 0..4 {
            let a = self.quad[i];
            let b = self.quad[(i + 1) % 4];
            let cross = (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x);
            if cross > 1e-3 {
                positive = true;
            } else if cross < -1e-3 {
                negative = true;
            }
            if positive && negative {
                return false;
            }
        }
        true
    }

    pub fn center(&self) -> PdfPoint {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        for p in &self.quad {
            x += p.x;
            y += p.y;
        }
        PdfPoint {
            x: x / 4.0,
            y: y / 4.0,
        }
    }
}

/// Returns a safe URL for an external browser, or `None` for anything that is
/// not an `http`, `https` or `mailto` URI.
pub fn sanitize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let colon = trimmed.find(':')?;
    let scheme = &trimmed[..colon];
    let rest = &trimmed[colon + 1..];
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let after_slashes = rest.strip_prefix("//")?;
        let host_end = after_slashes
            .find(|c| matches!(c, '/' | '?' | '#'))
            .unwrap_or(after_slashes.len());
        let host = &after_slashes[..host_end];
        if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
            return None;
        }
    } else if scheme.eq_ignore_ascii_case("mailto") {
        if rest.trim().is_empty() {
            return None;
        }
    } else {
        return None;
    }
    Some(trimmed.to_string())
}

/// Locates the page and top-left-origin PDF point under a canvas CSS point.
pub fn locate_page_point(
    layout: &Layout,
    pages: &[PageInfo],
    scroll_x: f32,
    scroll_y: f32,
    canvas_x: f32,
    canvas_y: f32,
) -> Option<(usize, PdfPoint)> {
    let content_x = scroll_x + canvas_x;
    let content_y = scroll_y + canvas_y;
    for p in &layout.pages {
        if content_x < p.x
            || content_x > p.x + p.width
            || content_y < p.y
            || content_y > p.y + p.height
        {
            continue;
        }
        let info = pages.get(p.page)?;
        let fx = ((content_x - p.x) / p.width.max(1.0)).clamp(0.0, 1.0);
        let fy = ((content_y - p.y) / p.height.max(1.0)).clamp(0.0, 1.0);
        return Some((
            p.page,
            PdfPoint {
                x: fx * info.width_pt,
                y: fy * info.height_pt,
            },
        ));
    }
    None
}

pub fn hit_link<'a>(links: &'a [PageLink], point: PdfPoint) -> Option<&'a PageLink> {
    links
        .iter()
        .rev()
        .find(|link| link.rect.contains(point.x, point.y))
}

pub fn hit_qr<'a>(codes: &'a [QrCode], point: PdfPoint) -> Option<&'a QrCode> {
    codes.iter().rev().find(|code| code.contains(point))
}

/// Adds newly decoded QR targets to a page cache, replacing older detections
/// of the same code and ignoring duplicates.
pub fn merge_qr_codes(cache: &mut Vec<QrCode>, incoming: Vec<QrCode>) {
    for code in incoming {
        let mut replaced = false;
        for existing in cache.iter_mut() {
            if existing.url == code.url {
                let old = existing.center();
                let new = code.center();
                if (old.x - new.x).powi(2) + (old.y - new.y).powi(2) <= 25.0 {
                    *existing = code.clone();
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            cache.push(code);
        }
    }
}

fn spawn_detached(program: &str, args: &[&str]) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::Builder::new()
        .name("veilpdf-opener".to_string())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

/// Opens a sanitized external URL with `xdg-open`, falling back to `gio open`.
pub fn open_external_url(raw_url: &str) -> Result<(), String> {
    let Some(url) = sanitize_url(raw_url) else {
        return Err("Bu bağlantı türü desteklenmiyor.".to_string());
    };
    if spawn_detached("xdg-open", &[url.as_str()]).is_ok() {
        return Ok(());
    }
    if spawn_detached("gio", &["open", url.as_str()]).is_ok() {
        return Ok(());
    }
    Err("Bağlantıyı açacak sistem aracı bulunamadı (xdg-open / gio).".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{build_layout, PT_TO_PX};

    #[test]
    fn sanitize_url_accepts_only_http_https_and_mailto() {
        assert_eq!(
            sanitize_url("  https://www.eba.gov.tr/c?q=EBA15412\0 "),
            Some("https://www.eba.gov.tr/c?q=EBA15412".to_string())
        );
        assert_eq!(
            sanitize_url("HTTP://example.com/a b"),
            Some("HTTP://example.com/a b".to_string())
        );
        assert_eq!(
            sanitize_url("mailto:ogrenci@example.com"),
            Some("mailto:ogrenci@example.com".to_string())
        );
        for bad in [
            "",
            "   ",
            "example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hello",
            "ftp://example.com/a",
            "http://",
            "https:///path",
            "http:example.com",
            "mailto:",
            "https://example.com/\nmalicious",
            "https://example.com/\tevil",
        ] {
            assert_eq!(sanitize_url(bad), None, "{bad:?} should be rejected");
        }
    }

    #[test]
    fn link_rect_converts_pdf_coordinates_to_top_left_points() {
        let rect = LinkRect::from_pdf_user_rect(800.0, 50.0, 650.0, 200.0, 700.0);
        assert_eq!(
            rect,
            LinkRect {
                x0: 50.0,
                y0: 100.0,
                x1: 200.0,
                y1: 150.0
            }
        );
        // Reversed edge order is normalized too.
        let flipped = LinkRect::from_pdf_user_rect(800.0, 200.0, 700.0, 50.0, 650.0);
        assert_eq!(rect, flipped);
        assert!(rect.contains(50.0, 100.0));
        assert!(rect.contains(125.0, 125.0));
        assert!(rect.contains(200.0, 150.0));
        assert!(!rect.contains(49.9, 125.0));
        assert!(!rect.contains(125.0, 150.1));
        assert!((rect.width() - 150.0).abs() < 1e-4);
        assert!((rect.height() - 50.0).abs() < 1e-4);
    }

    #[test]
    fn hit_link_returns_containing_link_and_prefers_topmost() {
        let lower = PageLink {
            url: "https://lower.example".into(),
            rect: LinkRect {
                x0: 10.0,
                y0: 10.0,
                x1: 100.0,
                y1: 100.0,
            },
        };
        let upper = PageLink {
            url: "https://upper.example".into(),
            rect: LinkRect {
                x0: 40.0,
                y0: 40.0,
                x1: 60.0,
                y1: 60.0,
            },
        };
        let links = vec![lower.clone(), upper.clone()];
        assert_eq!(
            hit_link(&links, PdfPoint { x: 50.0, y: 50.0 }),
            Some(&upper)
        );
        assert_eq!(
            hit_link(&links, PdfPoint { x: 20.0, y: 20.0 }),
            Some(&lower)
        );
        assert!(hit_link(&links, PdfPoint { x: 5.0, y: 5.0 }).is_none());
    }

    #[test]
    fn qr_quad_contains_rotated_points_and_rejects_outside() {
        let diamond = QrCode {
            url: "https://example.com/qr".into(),
            quad: [
                PdfPoint { x: 50.0, y: 0.0 },
                PdfPoint { x: 100.0, y: 50.0 },
                PdfPoint { x: 50.0, y: 100.0 },
                PdfPoint { x: 0.0, y: 50.0 },
            ],
        };
        assert!(diamond.contains(PdfPoint { x: 50.0, y: 50.0 }));
        assert!(diamond.contains(PdfPoint { x: 48.0, y: 50.0 }));
        assert!(!diamond.contains(PdfPoint { x: 0.0, y: 0.0 }));
        assert!(!diamond.contains(PdfPoint { x: 53.0, y: 2.0 }));
        assert_eq!(diamond.center(), PdfPoint { x: 50.0, y: 50.0 });

        let codes = vec![diamond.clone()];
        assert_eq!(
            hit_qr(&codes, PdfPoint { x: 50.0, y: 50.0 }),
            Some(&diamond)
        );
        assert!(hit_qr(&codes, PdfPoint { x: 0.0, y: 0.0 }).is_none());
    }

    #[test]
    fn locate_page_point_maps_canvas_pixels_to_pdf_points() {
        let pages = vec![PageInfo {
            width_pt: 600.0,
            height_pt: 800.0,
        }];
        let layout = build_layout(&pages, 1.0, 1000.0, 900.0);
        let page = layout.pages[0];
        // Scroll so the page left/top edge is 100 CSS px from the viewport
        // and its top is 16 CSS px from the viewport top.
        let scroll_x = page.x - 100.0;
        let scroll_y = page.y - 16.0;
        let px = page.width * 0.25;
        let py = page.height * 0.5;
        let (found_page, pt) =
            locate_page_point(&layout, &pages, scroll_x, scroll_y, 100.0 + px, 16.0 + py).unwrap();
        assert_eq!(found_page, 0);
        assert!((pt.x - 150.0).abs() < 0.01, "{pt:?}");
        assert!((pt.y - 400.0).abs() < 0.01, "{pt:?}");
        // Outside the page (in the surrounding margin) there is no page hit.
        assert!(locate_page_point(&layout, &pages, scroll_x, scroll_y, 99.0, 16.0).is_none());
        assert!(locate_page_point(&layout, &pages, scroll_x, scroll_y, 101.0, 15.0).is_none());
        // At 100% a PDF point spans PT_TO_PX CSS pixels.
        assert!((page.width - 600.0 * PT_TO_PX).abs() < 0.01);
    }

    #[test]
    fn merge_qr_codes_replaces_same_target_and_keeps_distinct_ones() {
        let code = |url: &str, cx: f32| QrCode {
            url: url.into(),
            quad: [
                PdfPoint { x: cx, y: 0.0 },
                PdfPoint {
                    x: cx + 10.0,
                    y: 0.0,
                },
                PdfPoint {
                    x: cx + 10.0,
                    y: 10.0,
                },
                PdfPoint { x: cx, y: 10.0 },
            ],
        };
        let mut cache = vec![code("https://a.example", 100.0)];
        merge_qr_codes(
            &mut cache,
            vec![
                code("https://a.example", 100.4),
                code("https://a.example", 300.0),
                code("https://b.example", 100.0),
            ],
        );
        assert_eq!(cache.len(), 3);
        assert_eq!(cache[0].center().x, 105.4);
        assert_eq!(cache[1].url, "https://a.example");
        assert_eq!(cache[2].url, "https://b.example");
        // Re-merging exact same entries leaves the cache unchanged.
        let copy = cache.clone();
        merge_qr_codes(&mut cache, copy);
        assert_eq!(cache.len(), 3);
    }
}
