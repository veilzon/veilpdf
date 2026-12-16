//! Recently opened documents (max 6, stored in `~/.config/veilpdf/recent.txt`).

use std::path::{Path, PathBuf};

pub const MAX_RECENT: usize = 6;

fn store_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("veilpdf").join("recent.txt"))
}

/// Merges `path` to the front, removing duplicates and keeping at most `max` entries.
pub fn merge_recent(existing: &[PathBuf], path: &Path, max: usize) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(max);
    out.push(path.to_path_buf());
    for p in existing {
        if p != path && !out.contains(p) {
            out.push(p.clone());
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

pub fn parse_recent(text: &str, exists: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let p = PathBuf::from(line);
        if exists(&p) && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

pub fn load() -> Vec<PathBuf> {
    let Some(file) = store_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    parse_recent(&text, |p| p.is_file())
}

pub fn add(path: &Path) {
    let list = merge_recent(&load(), path, MAX_RECENT);
    let Some(file) = store_path() else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = list
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::write(file, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_moves_existing_to_front_and_caps() {
        let existing: Vec<PathBuf> = [
            "/a.pdf", "/b.pdf", "/c.pdf", "/d.pdf", "/e.pdf", "/f.pdf", "/g.pdf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let merged = merge_recent(&existing, Path::new("/c.pdf"), MAX_RECENT);
        assert_eq!(merged.len(), 6);
        assert_eq!(merged[0], PathBuf::from("/c.pdf"));
        assert!(!merged.contains(&PathBuf::from("/g.pdf")));
        assert_eq!(merged[1], PathBuf::from("/a.pdf"));
        assert_eq!(merged.iter().filter(|p| p.ends_with("c.pdf")).count(), 1);
    }

    #[test]
    fn parse_filters_missing_and_duplicates() {
        let parsed = parse_recent(
            "/exists/a.pdf\n\n/missing.pdf\n/exists/a.pdf\n/exists/b.pdf\n",
            |p| p == Path::new("/exists/a.pdf") || p == Path::new("/exists/b.pdf"),
        );
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/exists/a.pdf"),
                PathBuf::from("/exists/b.pdf")
            ]
        );
    }
}
