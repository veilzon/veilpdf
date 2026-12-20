use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gtk::glib;

use veilpdf::engine::{resolve_pdfium_path, RenderJob, Renderer, THUMB_WIDTH_PX};
use veilpdf::tiles::{page_px_size, tile_count, TILE_PX};

fn print_help() {
    println!(
        "VeilPDF {version} — Hızlı, dokunmatik dostu PDF okuyucu\n\n\
         Kullanım:\n  \
           veilpdf [PDF dosyası...]        PDF'yi (veya PDF'siz karşılama ekranını) aç\n  \
           veilpdf --self-test <PDF...>    Başsız render motoru testi ve ölçümü\n  \
           veilpdf --gui-smoke <PDF>       Pencereyi açıp kısa süre sonra çıkan GUI testi\n  \
           veilpdf --version               Sürümü yazdır\n  \
           veilpdf --help                  Bu yardımı yazdır\n\n\
         Kısayollar: Ctrl+O aç, Ctrl++/Ctrl+- zoom, Ctrl+0 genişliğe sığdır, Ctrl+1 %100,\n\
         PageDown/PageUp sayfa, F5/F11 tam ekran, Esc çık.",
        version = env!("CARGO_PKG_VERSION")
    );
}

fn self_test(paths: &[PathBuf]) -> i32 {
    let Some(lib) = resolve_pdfium_path() else {
        eprintln!(
            "[self-test] HATA: libpdfium.so bulunamadı (VEILPDF_PDFIUM_PATH veya vendor/pdfium)."
        );
        return 1;
    };
    let mut renderer = match Renderer::new(&lib) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[self-test] HATA: {e}");
            return 1;
        }
    };

    let mut failed = false;
    for path in paths {
        if let Err(e) = self_test_one(&mut renderer, path) {
            eprintln!("[self-test] HATA ({}): {e}", path.display());
            failed = true;
        }
    }
    if failed {
        1
    } else {
        println!("[self-test] TÜM TESTLER GEÇTİ");
        0
    }
}

fn self_test_one(renderer: &mut Renderer, path: &Path) -> Result<(), String> {
    let opened = Instant::now();
    let meta = renderer.open(path)?;
    let open_ms = opened.elapsed().as_secs_f64() * 1000.0;
    let pages = meta.pages.len();
    if pages == 0 {
        return Err("Belgede sayfa yok".to_string());
    }

    let started = Instant::now();
    let base = renderer.render(&RenderJob::Base { page: 0 })?;
    let base_ms = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let thumb = renderer.render(&RenderJob::Thumb {
        page: 0,
        width: THUMB_WIDTH_PX,
    })?;
    let thumb_ms = started.elapsed().as_secs_f64() * 1000.0;

    let scale = 2.0f32;
    let px = page_px_size(&meta.pages[0], scale);
    let (cols, rows) = tile_count(px, TILE_PX);
    let scale_q = (scale * 1000.0).round() as u32;
    let mut jobs = Vec::with_capacity((cols * rows) as usize);
    for row in 0..rows {
        for col in 0..cols {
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
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    let mut max_bytes = 0usize;
    let mut slowest_tile_ms = 0.0f64;
    let mut last_tile_at = Instant::now();
    let mut validate_error: Option<String> = None;
    let started = Instant::now();
    let batch_results = renderer.render_tile_batch(&jobs, |tile| {
        let now = Instant::now();
        slowest_tile_ms = slowest_tile_ms.max((now - last_tile_at).as_secs_f64() * 1000.0);
        last_tile_at = now;
        max_w = max_w.max(tile.width);
        max_h = max_h.max(tile.height);
        max_bytes = max_bytes.max(tile.byte_len());
        if tile.width > TILE_PX || tile.height > TILE_PX {
            validate_error = Some(format!(
                "Döşeme boyut sınırı aşıldı: {}x{} > {TILE_PX}",
                tile.width, tile.height
            ));
        } else if tile.byte_len() != (tile.width * tile.height * 4) as usize {
            validate_error = Some("Döşeme tampon boyutu tutarsız".to_string());
        }
    });
    if let Some(err) = validate_error {
        return Err(err);
    }
    for result in batch_results {
        result?;
    }
    let total_tile_ms = started.elapsed().as_secs_f64() * 1000.0;
    let tile_count = cols * rows;

    println!(
        "[self-test] {} | {pages} sayfa | açılış {:.1} ms | base {}x{} {:.1} ms | thumb {}x{} {:.1} ms | {tile_count} tile ({}x{}) toplam {:.1} ms, en yavaş {:.1} ms | max_tile {}x{} ({} KiB)",
        path.display(),
        open_ms,
        base.width,
        base.height,
        base_ms,
        thumb.width,
        thumb.height,
        thumb_ms,
        cols,
        rows,
        total_tile_ms,
        slowest_tile_ms,
        max_w,
        max_h,
        max_bytes / 1024
    );
    let book_map = renderer.scan_book_map();
    match book_map {
        Some(map) => println!(
            "[self-test] kitap sayfası eşlemesi: basılı sayfa = PDF {:+} (son basılı sayfa {})",
            map.offset,
            map.book_total(pages)
        ),
        None => println!("[self-test] kitap sayfası eşlemesi: yok"),
    }
    Ok(())
}

/// On X11 (Pardus/ETAP), software Cairo rendering avoids slow GL probing and
/// keeps RSS far lower than GTK's GL renderer. Explicit user settings win.
fn choose_render_backend(
    gsk_renderer_set: bool,
    wayland_display_set: bool,
) -> Option<&'static str> {
    if !gsk_renderer_set && !wayland_display_set {
        Some("cairo")
    } else {
        None
    }
}

fn configure_render_backend() {
    let gsk_set = std::env::var_os("GSK_RENDERER").is_some();
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if let Some(renderer) = choose_render_backend(gsk_set, wayland) {
        std::env::set_var("GSK_RENDERER", renderer);
        veilpdf::perf::mark("render_backend.cairo");
    }
}

fn main() -> glib::ExitCode {
    veilpdf::perf::init();
    veilpdf::perf::mark("main.start");
    configure_render_backend();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut gui_smoke = false;
    let mut do_self_test = false;

    for arg in &args {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--help" | "-h" => {
                print_help();
                return glib::ExitCode::SUCCESS;
            }
            "--version" | "-V" => {
                println!("veilpdf {}", env!("CARGO_PKG_VERSION"));
                return glib::ExitCode::SUCCESS;
            }
            "--self-test" => do_self_test = true,
            "--gui-smoke" => gui_smoke = true,
            _ if text.starts_with("--") => {
                eprintln!("Bilinmeyen seçenek: {text}");
                eprintln!("Yardım için: veilpdf --help");
                return glib::ExitCode::FAILURE;
            }
            _ => files.push(PathBuf::from(arg)),
        }
    }

    if do_self_test {
        if files.is_empty() {
            eprintln!("Kullanım: veilpdf --self-test <pdf>...");
            return glib::ExitCode::FAILURE;
        }
        let code = self_test(&files);
        return glib::ExitCode::from(code as u8);
    }

    veilpdf::app::run(files, gui_smoke)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_defaults_to_cairo_unless_user_chose_a_renderer() {
        assert_eq!(choose_render_backend(false, false), Some("cairo"));
        assert_eq!(choose_render_backend(true, false), None);
        assert_eq!(choose_render_backend(false, true), None);
        assert_eq!(choose_render_backend(true, true), None);
    }
}
