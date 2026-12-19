//! "Set as default PDF reader" support.
//!
//! When VeilPDF is launched from a build directory (or another location where
//! its desktop entry isn't installed system-wide), the action installs a
//! per-user desktop entry and icons under `~/.local/share`, then registers
//! itself as the default handler for `application/pdf` via `xdg-mime`
//! (falling back to `gio mime`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const APP_ID: &str = "io.github.veilzon.VeilPdf";
pub const DESKTOP_ID: &str = "io.github.veilzon.VeilPdf.desktop";
pub const PDF_MIME: &str = "application/pdf";
pub const XPDF_MIME: &str = "application/x-pdf";

const ICON_SVG: &str = include_str!("../data/icons/io.github.veilzon.VeilPdf.svg");
const ICON_SYMBOLIC_SVG: &str =
    include_str!("../data/icons/io.github.veilzon.VeilPdf-symbolic.svg");
const ICON_16: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-16.png");
const ICON_32: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-32.png");
const ICON_48: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-48.png");
const ICON_64: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-64.png");
const ICON_128: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-128.png");
const ICON_256: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-256.png");
const ICON_512: &[u8] = include_bytes!("../data/icons/io.github.veilzon.VeilPdf-512.png");

/// Quotes a path for the `Exec=` key according to the Desktop Entry spec.
pub fn quote_exec(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Desktop entry used when VeilPDF is launched from an arbitrary build path.
pub fn desktop_entry_content(exec_path: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=VeilPDF\n\
         GenericName=PDF Reader\n\
         GenericName[tr]=PDF Okuyucu\n\
         Comment=Fast, touch-friendly PDF reader for smartboards\n\
         Comment[tr]=Akıllı tahtalar için hızlı ve dokunmatik dostu PDF okuyucu\n\
         Exec={} %U\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Office;Viewer;\n\
         MimeType={PDF_MIME};{XPDF_MIME};\n\
         StartupNotify=true\n\
         StartupWMClass={APP_ID}\n\
         Keywords=PDF;reader;viewer;okuyucu;\n",
        quote_exec(exec_path)
    )
}

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp/veilpdf-data"))
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(data_home());
    if let Some(raw) = std::env::var_os("XDG_DATA_DIRS") {
        for part in std::env::split_paths(&raw) {
            if !part.as_os_str().is_empty() {
                dirs.push(part);
            }
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/share"));
        dirs.push(PathBuf::from("/usr/share"));
    }
    dirs
}

/// True if a system-wide (or user) installation already provides the desktop
/// entry and the 256px icon.
fn desktop_entry_installed() -> bool {
    data_dirs().iter().any(|dir| {
        dir.join("applications").join(DESKTOP_ID).is_file()
            && (dir
                .join("icons/hicolor/256x256/apps")
                .join(format!("{APP_ID}.png"))
                .is_file()
                || dir
                    .join("icons/hicolor/scalable/apps")
                    .join(format!("{APP_ID}.svg"))
                    .is_file())
    })
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Klasör oluşturulamadı ({}): {e}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("Dosya yazılamadı ({}): {e}", path.display()))
}

/// Writes the bundled icons into the per-user hicolor theme when their content
/// differs from what is already installed. Returns true when something changed.
fn write_icons_to(base: &Path) -> Result<bool, String> {
    let icons = base.join("icons/hicolor");
    let mut files: Vec<(PathBuf, &[u8])> = vec![
        (
            icons.join("scalable/apps").join(format!("{APP_ID}.svg")),
            ICON_SVG.as_bytes(),
        ),
        (
            icons
                .join("symbolic/apps")
                .join(format!("{APP_ID}-symbolic.svg")),
            ICON_SYMBOLIC_SVG.as_bytes(),
        ),
    ];
    for (size, bytes) in [
        (16, ICON_16),
        (32, ICON_32),
        (48, ICON_48),
        (64, ICON_64),
        (128, ICON_128),
        (256, ICON_256),
        (512, ICON_512),
    ] {
        files.push((
            icons
                .join(format!("{size}x{size}/apps"))
                .join(format!("{APP_ID}.png")),
            bytes,
        ));
    }

    let mut changed = false;
    for (path, bytes) in files {
        let same = std::fs::read(&path)
            .map(|existing| existing == bytes)
            .unwrap_or(false);
        if !same {
            write_file(&path, bytes)?;
            changed = true;
        }
    }
    if changed {
        // Best-effort icon cache refresh; harmless if the tool is missing.
        let _ = Command::new("gtk-update-icon-cache")
            .args(["-q", "-t", "-f"])
            .arg(&icons)
            .status();
        // KDE Plasma caches application icons in ksycoca; rebuild it in the
        // background so the menu/panel pick up a changed icon without logout.
        if !cfg!(test) {
            if let Ok(mut child) = Command::new("kbuildsycoca6")
                .arg("--noincremental")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let _ = std::thread::Builder::new()
                    .name("veilpdf-sycoca".to_string())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
        }
    }
    Ok(changed)
}

/// Ensures the user-local application icon matches the running VeilPDF build.
/// This also replaces icons left behind by older versions when running from a
/// development checkout or after an in-app update.
pub fn sync_user_icons() {
    let _ = write_icons_to(&data_home());
}

/// Installs a per-user desktop entry and icons if VeilPDF is not installed
/// system-wide. Returns `Ok(())` when a desktop entry is available.
pub fn ensure_desktop_entry() -> Result<(), String> {
    if desktop_entry_installed() {
        return Ok(());
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("Çalıştırılabilir dosya yolu bulunamadı: {e}"))?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let base = data_home();

    let entry = desktop_entry_content(&exe);
    write_file(
        &base.join("applications").join(DESKTOP_ID),
        entry.as_bytes(),
    )?;
    write_icons_to(&base)?;
    Ok(())
}

fn query_default(mime: &str) -> Option<String> {
    if let Ok(out) = Command::new("xdg-mime")
        .args(["query", "default", mime])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    if let Ok(out) = Command::new("gio").args(["mime", mime]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("default application:") {
                    let s = rest.trim().to_string();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

/// Checks whether `[Default Applications]` in a `mimeapps.list` file assigns
/// `mime` to `desktop_id`.
pub fn mimeapps_assigns(text: &str, mime: &str, desktop_id: &str) -> bool {
    let mut in_defaults = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_defaults = line == "[Default Applications]";
            continue;
        }
        if !in_defaults || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim() == mime {
                return value
                    .split(';')
                    .map(str::trim)
                    .any(|d| d == desktop_id || d.ends_with(&format!("/{desktop_id}")));
            }
        }
    }
    false
}

fn mimeapps_says_default() -> bool {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    let Some(config) = config else {
        return false;
    };
    for name in ["mimeapps.list", &format!("{APP_ID}-mimeapps.list")] {
        if let Ok(text) = std::fs::read_to_string(config.join(name)) {
            if mimeapps_assigns(&text, PDF_MIME, DESKTOP_ID) {
                return true;
            }
        }
    }
    false
}

pub fn is_default() -> bool {
    let queried = query_default(PDF_MIME)
        .map(|d| d == DESKTOP_ID || d.ends_with(&format!("/{DESKTOP_ID}")))
        .unwrap_or(false);
    queried || mimeapps_says_default()
}

fn set_mime_default(mime: &str) -> Result<(), String> {
    let xdg = Command::new("xdg-mime")
        .args(["default", DESKTOP_ID, mime])
        .status();
    match xdg {
        Ok(status) if status.success() => return Ok(()),
        _ => {}
    }
    let gio = Command::new("gio")
        .args(["mime", mime, DESKTOP_ID])
        .status();
    match gio {
        Ok(status) if status.success() => Ok(()),
        _ => Err("xdg-mime ve gio mime komutları başarısız oldu.".to_string()),
    }
}

/// Installs the desktop entry if needed and registers VeilPDF as the default
/// handler for PDF files.
pub fn set_as_default() -> Result<(), String> {
    ensure_desktop_entry()?;
    set_mime_default(PDF_MIME)?;
    // Best-effort for the legacy MIME type; the main type is what matters.
    let _ = set_mime_default(XPDF_MIME);
    if is_default() {
        Ok(())
    } else {
        Err(
            "Varsayılan PDF okuyucu ayarlanamadı. Sistem xdg-mime aracını engelliyor olabilir."
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_has_required_keys_and_exec() {
        let content = desktop_entry_content(Path::new("/usr/bin/veilpdf"));
        assert!(content.starts_with("[Desktop Entry]"));
        assert!(content.contains("Name=VeilPDF"));
        assert!(content.contains("Exec=\"/usr/bin/veilpdf\" %U"));
        assert!(content.contains("Icon=io.github.veilzon.VeilPdf"));
        assert!(content.contains("MimeType=application/pdf;application/x-pdf;"));
        assert!(content.contains("Terminal=false"));
    }

    #[test]
    fn mimeapps_parser_only_accepts_defaults_section() {
        let text = "\n[Added Associations]\napplication/pdf=org.gnome.Evince.desktop;\n\n[Default Applications]\napplication/pdf=io.github.veilzon.VeilPdf.desktop;\n";
        assert!(mimeapps_assigns(text, PDF_MIME, DESKTOP_ID));
        assert!(!mimeapps_assigns(text, XPDF_MIME, DESKTOP_ID));
        let only_added =
            "[Added Associations]\napplication/pdf=io.github.veilzon.VeilPdf.desktop;\n";
        assert!(!mimeapps_assigns(only_added, PDF_MIME, DESKTOP_ID));
        let other = "[Default Applications]\napplication/pdf=org.kde.okular.desktop;\n";
        assert!(!mimeapps_assigns(other, PDF_MIME, DESKTOP_ID));
    }

    #[test]
    fn sync_icons_replaces_stale_user_icons_only_when_changed() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("veilpdf-icons-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();

        assert!(write_icons_to(&base).unwrap());
        let icon = base
            .join("icons/hicolor/256x256/apps")
            .join(format!("{APP_ID}.png"));
        assert_eq!(std::fs::read(&icon).unwrap(), ICON_256);
        assert_eq!(
            std::fs::read(
                base.join("icons/hicolor/scalable/apps")
                    .join(format!("{APP_ID}.svg"))
            )
            .unwrap(),
            ICON_SVG.as_bytes()
        );
        // The 16px toolbar/icon size is bundled too.
        assert!(base
            .join("icons/hicolor/16x16/apps")
            .join(format!("{APP_ID}.png"))
            .is_file());
        // Second run is a no-op.
        assert!(!write_icons_to(&base).unwrap());

        // An old icon left by a previous version is overwritten.
        std::fs::write(&icon, b"old logo bytes").unwrap();
        assert!(write_icons_to(&base).unwrap());
        assert_eq!(std::fs::read(&icon).unwrap(), ICON_256);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn exec_quoting_escapes_special_characters() {
        assert_eq!(
            quote_exec(Path::new("/opt/My Apps/veil$pdf\"x")),
            "\"/opt/My Apps/veil\\$pdf\\\"x\""
        );
    }
}
