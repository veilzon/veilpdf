//! Persistent reading positions (page-local anchor + zoom) per document.

use std::path::{Path, PathBuf};

use crate::model::{
    build_layout, clamp_scroll, clamp_zoom, compute_fit_zoom, page_at_viewport_center,
    restore_scroll, DocumentMeta, Layout, ZoomAnchor, ZoomMode,
};

pub const MAX_POSITIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedPosition {
    pub page: usize,
    pub fx: f32,
    pub fy: f32,
    pub zoom: ZoomMode,
}

pub fn store_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("veilpdf").join("progress.txt"))
}

fn encode_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '\t' => out.push_str("%09"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            other => out.push(other),
        }
    }
    out
}

fn decode_path(encoded: &str) -> Option<PathBuf> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

fn parse_line(line: &str) -> Option<(PathBuf, SavedPosition)> {
    let mut parts = line.split('\t');
    let encoded_path = parts.next()?;
    let page = parts.next()?.parse::<usize>().ok()?;
    let fx = parts.next()?.parse::<f32>().ok()?;
    let fy = parts.next()?.parse::<f32>().ok()?;
    let zoom_tag = parts.next()?;
    let zoom_value = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !fx.is_finite()
        || !fy.is_finite()
        || !(0.0..=1.0).contains(&fx)
        || !(0.0..=1.0).contains(&fy)
    {
        return None;
    }
    let zoom = match zoom_tag {
        "w" => ZoomMode::FitWidth,
        "p" => ZoomMode::FitPage,
        "c" => {
            let raw = zoom_value.parse::<f32>().ok()?;
            if !raw.is_finite() {
                return None;
            }
            ZoomMode::Custom(clamp_zoom(raw))
        }
        _ => return None,
    };
    Some((
        decode_path(encoded_path)?,
        SavedPosition { page, fx, fy, zoom },
    ))
}

fn parse_all(text: &str) -> Vec<(PathBuf, SavedPosition)> {
    let mut entries: Vec<(PathBuf, SavedPosition)> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((path, position)) = parse_line(line) else {
            continue;
        };
        if let Some(index) = entries.iter().position(|(existing, _)| *existing == path) {
            entries.remove(index);
        }
        entries.push((path, position));
    }
    entries
}

pub fn parse_progress(text: &str, page_count: usize) -> Vec<(PathBuf, SavedPosition)> {
    parse_all(text)
        .into_iter()
        .filter(|(_, position)| position.page < page_count)
        .collect()
}

pub fn serialize_progress(entries: &[(PathBuf, SavedPosition)]) -> String {
    let mut out = String::new();
    for (path, position) in entries {
        let (tag, zoom_value) = match position.zoom {
            ZoomMode::FitWidth => ("w", 0.0f32),
            ZoomMode::FitPage => ("p", 0.0f32),
            ZoomMode::Custom(zoom) => ("c", zoom),
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            encode_path(path),
            position.page,
            position.fx,
            position.fy,
            tag,
            zoom_value
        ));
    }
    out
}

pub fn load_from(store: &Path, path: &Path, page_count: usize) -> Option<SavedPosition> {
    let text = std::fs::read_to_string(store).ok()?;
    parse_progress(&text, page_count)
        .into_iter()
        .find(|(stored, _)| stored == path)
        .map(|(_, position)| position)
}

pub fn save_to(store: &Path, path: &Path, pos: &SavedPosition) -> std::io::Result<()> {
    let parent = store.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let mut entries = std::fs::read_to_string(store)
        .map(|text| parse_all(&text))
        .unwrap_or_default();
    entries.retain(|(existing, _)| existing != path);
    entries.insert(0, (path.to_path_buf(), *pos));
    entries.truncate(MAX_POSITIONS);
    let text = serialize_progress(&entries);

    let file_name = store
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "progress.txt".to_string());
    let tmp = store.with_file_name(format!("{file_name}.tmp.{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Err(error) = std::fs::rename(&tmp, store) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

pub fn load_for(path: &Path, page_count: usize) -> Option<SavedPosition> {
    let store = store_path()?;
    load_from(&store, path, page_count)
}

pub fn save_for(path: &Path, pos: &SavedPosition) {
    if let Some(store) = store_path() {
        let _ = save_to(&store, path, pos);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InitialView {
    pub zoom_mode: ZoomMode,
    pub zoom: f32,
    pub layout: Layout,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub current_page: usize,
}

pub fn initial_view(
    meta: &DocumentMeta,
    view_w: f32,
    view_h: f32,
    saved: Option<&SavedPosition>,
) -> InitialView {
    let view_w = view_w.max(1.0);
    let view_h = view_h.max(1.0);
    let mut zoom_mode = ZoomMode::FitWidth;
    let mut anchor: Option<ZoomAnchor> = None;

    if let Some(saved) = saved {
        let valid_zoom = match saved.zoom {
            ZoomMode::Custom(zoom) => zoom.is_finite(),
            ZoomMode::FitWidth | ZoomMode::FitPage => true,
        };
        let valid = saved.page < meta.pages.len()
            && saved.fx.is_finite()
            && (0.0..=1.0).contains(&saved.fx)
            && saved.fy.is_finite()
            && (0.0..=1.0).contains(&saved.fy)
            && valid_zoom;
        if valid {
            zoom_mode = match saved.zoom {
                ZoomMode::Custom(zoom) => ZoomMode::Custom(clamp_zoom(zoom)),
                other => other,
            };
            anchor = Some(ZoomAnchor {
                page: saved.page,
                fx: saved.fx,
                fy: saved.fy,
            });
        }
    }

    let zoom = compute_fit_zoom(zoom_mode, &meta.pages, view_w, view_h);
    let layout = build_layout(&meta.pages, zoom, view_w, view_h);
    let (mut scroll_x, mut scroll_y) = (0.0f32, 0.0f32);
    if let Some(anchor) = anchor {
        let (x, y) = restore_scroll(&layout, anchor, view_w * 0.5, view_h * 0.5, view_w, view_h);
        (scroll_x, scroll_y) = clamp_scroll(x, y, &layout, view_w, view_h);
    }
    let current_page = if meta.pages.is_empty() {
        0
    } else {
        page_at_viewport_center(&layout, scroll_y, view_h)
    };
    InitialView {
        zoom_mode,
        zoom,
        layout,
        scroll_x,
        scroll_y,
        current_page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        build_layout, compute_fit_zoom, page_at_viewport_center, DocumentMeta, PageInfo, ZoomMode,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "veilpdf-progress-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("progress.txt")
    }

    fn sample_pos(page: usize, fx: f32, fy: f32, zoom: ZoomMode) -> SavedPosition {
        SavedPosition { page, fx, fy, zoom }
    }

    #[test]
    fn serialize_and_parse_roundtrip_with_special_path_characters() {
        let path = PathBuf::from("/tmp/a % b\tc\nd\\e.pdf");
        let pos = sample_pos(12, 0.25, 0.75, ZoomMode::Custom(2.5));
        let text = serialize_progress(&[(path.clone(), pos)]);
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("%09") && text.contains("%0A") && text.contains("%25"));
        let parsed = parse_progress(&text, 100);
        assert_eq!(parsed, vec![(path, pos)]);
    }

    #[test]
    fn parse_roundtrips_all_zoom_modes_and_ignores_corrupt_lines() {
        let entries = vec![
            (
                PathBuf::from("/a.pdf"),
                sample_pos(0, 0.0, 1.0, ZoomMode::FitWidth),
            ),
            (
                PathBuf::from("/b.pdf"),
                sample_pos(3, 0.5, 0.5, ZoomMode::FitPage),
            ),
            (
                PathBuf::from("/c.pdf"),
                sample_pos(2, 0.1, 0.9, ZoomMode::Custom(1.75)),
            ),
        ];
        let text = serialize_progress(&entries);
        assert_eq!(parse_progress(&text, 10), entries);

        let corrupt = "\n/notabs.pdf\n/missing.pdf\t1\t0.5\t0.5\tw\n\
/badpage.pdf\tx\t0.5\t0.5\tw\t0\n\
/badfx.pdf\t0\tNaN\t0.5\tw\t0\n\
/range.pdf\t0\t1.5\t0.5\tw\t0\n\
/badtag.pdf\t0\t0.5\t0.5\tz\t0\n\
/badcustom.pdf\t0\t0.5\t0.5\tc\tNaN\n\
/ok.pdf\t5\t0.25\t0.75\tp\t0\n";
        let parsed = parse_progress(corrupt, 10);
        assert_eq!(
            parsed,
            vec![(
                PathBuf::from("/ok.pdf"),
                sample_pos(5, 0.25, 0.75, ZoomMode::FitPage)
            )]
        );
        assert!(parse_progress(&text, 2).iter().all(|(_, p)| p.page < 2));
        assert!(parse_progress(&text, 2)
            .iter()
            .all(|(p, _)| p != Path::new("/b.pdf")));
    }

    #[test]
    fn duplicate_paths_keep_the_last_record() {
        let text = "/a.pdf\t0\t0.1\t0.2\tw\t0\n\
/b.pdf\t1\t0.3\t0.4\tc\t1.5\n\
/a.pdf\t4\t0.8\t0.9\tp\t0\n";
        let parsed = parse_progress(text, 10);
        assert_eq!(parsed.len(), 2);
        let (_, a) = parsed
            .iter()
            .find(|(p, _)| p == Path::new("/a.pdf"))
            .unwrap();
        assert_eq!(*a, sample_pos(4, 0.8, 0.9, ZoomMode::FitPage));
    }

    fn meta_with_pages(count: usize) -> DocumentMeta {
        DocumentMeta {
            pages: (0..count)
                .map(|_| PageInfo {
                    width_pt: 595.0,
                    height_pt: 842.0,
                })
                .collect(),
            outline: vec![],
            title: None,
            links: vec![],
            book_map: None,
        }
    }

    #[test]
    fn initial_view_without_saved_position_starts_fit_width_at_top() {
        let meta = meta_with_pages(4);
        let (vw, vh) = (1000.0, 800.0);
        let view = initial_view(&meta, vw, vh, None);
        assert_eq!(view.zoom_mode, ZoomMode::FitWidth);
        assert!(
            (view.zoom - compute_fit_zoom(ZoomMode::FitWidth, &meta.pages, vw, vh)).abs() < 1e-6
        );
        assert_eq!(view.layout, build_layout(&meta.pages, view.zoom, vw, vh));
        assert_eq!((view.scroll_x, view.scroll_y), (0.0, 0.0));
        assert_eq!(view.current_page, 0);
    }

    #[test]
    fn initial_view_restores_custom_zoom_anchor_and_current_page() {
        let meta = meta_with_pages(8);
        let (vw, vh) = (1000.0, 800.0);
        let saved = sample_pos(3, 0.6, 0.75, ZoomMode::Custom(2.0));
        let view = initial_view(&meta, vw, vh, Some(&saved));
        assert_eq!(view.zoom_mode, ZoomMode::Custom(2.0));
        assert!((view.zoom - 2.0).abs() < 1e-6);
        let page = view.layout.pages[3];
        let screen_x = page.x + 0.6 * page.width - view.scroll_x;
        let screen_y = page.y + 0.75 * page.height - view.scroll_y;
        assert!((screen_x - vw * 0.5).abs() < 0.05, "{screen_x}");
        assert!((screen_y - vh * 0.5).abs() < 0.05, "{screen_y}");
        assert_eq!(
            view.current_page,
            page_at_viewport_center(&view.layout, view.scroll_y, vh)
        );
    }

    #[test]
    fn initial_view_restores_fit_page_and_ignores_invalid_saved_positions() {
        let meta = meta_with_pages(4);
        let (vw, vh) = (1000.0, 800.0);
        let fit_page = sample_pos(1, 0.5, 0.5, ZoomMode::FitPage);
        let view = initial_view(&meta, vw, vh, Some(&fit_page));
        assert_eq!(view.zoom_mode, ZoomMode::FitPage);
        let expected = compute_fit_zoom(ZoomMode::FitPage, &meta.pages, vw, vh);
        assert!((view.zoom - expected).abs() < 1e-6);
        assert_eq!(view.current_page, 1);

        let bad_page = sample_pos(99, 0.5, 0.5, ZoomMode::Custom(3.0));
        let fallback = initial_view(&meta, vw, vh, Some(&bad_page));
        assert_eq!(fallback.zoom_mode, ZoomMode::FitWidth);
        assert_eq!((fallback.scroll_x, fallback.scroll_y), (0.0, 0.0));

        let bad_fx = sample_pos(1, f32::NAN, 0.5, ZoomMode::Custom(3.0));
        let fallback = initial_view(&meta, vw, vh, Some(&bad_fx));
        assert_eq!(fallback.zoom_mode, ZoomMode::FitWidth);
        assert_eq!((fallback.scroll_x, fallback.scroll_y), (0.0, 0.0));
    }

    #[test]
    fn save_load_update_and_cap_entries_atomically() {
        let store = temp_store("io");
        assert_eq!(load_from(&store, Path::new("/a.pdf"), 10), None);

        for i in 0..(MAX_POSITIONS + 5) {
            let path = PathBuf::from(format!("/doc-{i}.pdf"));
            save_to(
                &store,
                &path,
                &sample_pos(i, 0.2, 0.4, ZoomMode::Custom(1.25)),
            )
            .unwrap();
        }
        let text = std::fs::read_to_string(&store).unwrap();
        let all = parse_progress(&text, 1000);
        assert_eq!(all.len(), MAX_POSITIONS);
        assert_eq!(
            all[0].0,
            PathBuf::from(format!("/doc-{}.pdf", MAX_POSITIONS + 4))
        );

        let updated_path = PathBuf::from("/doc-10.pdf");
        save_to(
            &store,
            &updated_path,
            &sample_pos(7, 0.1, 0.2, ZoomMode::FitWidth),
        )
        .unwrap();
        assert_eq!(
            load_from(&store, &updated_path, 100),
            Some(sample_pos(7, 0.1, 0.2, ZoomMode::FitWidth))
        );
        let leftover_tmp = std::fs::read_dir(store.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".tmp."));
        assert!(!leftover_tmp, "temporary file was left behind");
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }
}
