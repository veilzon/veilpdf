//! VeilPDF GTK/libadwaita application: window, Okular-style layout, welcome
//! screen, actions, drag & drop, keyboard shortcuts and fullscreen HUD.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::canvas::DocumentCanvas;
use crate::default_reader::{self, APP_ID};
use crate::engine;
use crate::model::ZoomMode;
use crate::recent;
use crate::sidebar::SidebarUi;
use crate::updater::{self, UpdateInfo};
use crate::viewer::{UiHandles, Viewer};

type ViewerSlot = Rc<RefCell<Weak<Viewer>>>;

struct DefaultUi {
    btn_label: gtk::Label,
    hint: gtk::Label,
}

struct AppState {
    smoke: bool,
    viewer: RefCell<Option<Rc<Viewer>>>,
    window: RefCell<Option<gtk::ApplicationWindow>>,
    toast_overlay: RefCell<Option<adw::ToastOverlay>>,
    default_ui: RefCell<Option<DefaultUi>>,
    update_checking: Cell<bool>,
    update_busy: Cell<bool>,
    update_progress: RefCell<Option<adw::MessageDialog>>,
}

impl AppState {
    fn new(smoke: bool) -> Self {
        Self {
            smoke,
            viewer: RefCell::new(None),
            window: RefCell::new(None),
            toast_overlay: RefCell::new(None),
            default_ui: RefCell::new(None),
            update_checking: Cell::new(false),
            update_busy: Cell::new(false),
            update_progress: RefCell::new(None),
        }
    }
}

fn viewer_upgrade(slot: &ViewerSlot) -> Option<Rc<Viewer>> {
    slot.borrow().upgrade()
}

fn show_toast(state: &AppState, message: &str) {
    if let Some(viewer) = state.viewer.borrow().as_ref() {
        viewer.toast(message);
        return;
    }
    if let Some(overlay) = state.toast_overlay.borrow().as_ref() {
        let toast = adw::Toast::new(message);
        toast.set_timeout(3);
        overlay.add_toast(toast);
    }
}

fn refresh_default_ui(state: &AppState) {
    let is_default = default_reader::is_default();
    let ui = state.default_ui.borrow();
    let Some(ui) = ui.as_ref() else {
        return;
    };
    if is_default {
        ui.btn_label.set_label("VeilPDF varsayılan PDF okuyucu");
        ui.hint
            .set_label("PDF dosyalarına çift tıkladığında artık VeilPDF açılacak.");
    } else {
        ui.btn_label.set_label("Varsayılan PDF okuyucu yap");
        ui.hint.set_label(
            "PDF dosyaları varsayılan olarak VeilPDF ile açılsın. Bu işlem yalnızca senin kullanıcın için geçerlidir.",
        );
    }
}

fn apply_default_reader(state: &Rc<AppState>) {
    match default_reader::set_as_default() {
        Ok(()) => {
            refresh_default_ui(state);
            show_toast(state, "VeilPDF varsayılan PDF okuyucu olarak ayarlandı.");
        }
        Err(err) => {
            show_toast(state, &err);
        }
    }
}

fn install_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_data(
        r#"
        /* Window + real GtkWindow titlebar */
        window.veilpdf-window { background-color: @window_bg_color; color: @window_fg_color; }
        headerbar.veilpdf-header {
            background-color: @headerbar_bg_color;
            background-image: none;
            color: @headerbar_fg_color;
            box-shadow: none;
            border-bottom: 1px solid alpha(currentColor, 0.08);
            min-height: 50px;
            padding: 4px 10px;
        }
        headerbar.veilpdf-header windowcontrols { margin: 0 2px; }

        /* Header controls */
        .veilpdf-title { font-weight: 700; font-size: 1.02rem; opacity: 0.92; }
        .veilpdf-tool-btn {
            min-height: 34px; min-width: 34px; padding: 0;
            border-radius: 999px; border: none; background: transparent; box-shadow: none;
        }
        .veilpdf-tool-btn:hover { background-color: alpha(currentColor, 0.08); }
        .veilpdf-tool-btn:active, .veilpdf-tool-btn:checked { background-color: alpha(currentColor, 0.14); }
        .veilpdf-open-btn {
            min-height: 36px; padding: 0 14px 0 12px; border-radius: 999px;
            background-color: alpha(@accent_bg_color, 0.14); color: @accent_color;
            border: none; box-shadow: none; font-weight: 600;
        }
        .veilpdf-open-btn:hover { background-color: alpha(@accent_bg_color, 0.22); }
        .veilpdf-open-btn:active { background-color: alpha(@accent_bg_color, 0.30); }

        .veilpdf-pill { background-color: alpha(currentColor, 0.055); border-radius: 999px; padding: 3px; }
        .veilpdf-pill button {
            min-height: 32px; min-width: 32px; padding: 0; border-radius: 999px;
            border: none; background: transparent; box-shadow: none;
        }
        .veilpdf-pill button:hover { background-color: alpha(currentColor, 0.08); }
        .veilpdf-pill button:active, .veilpdf-pill button:checked { background-color: alpha(currentColor, 0.14); }
        .veilpdf-pill menubutton > button { background: transparent; border: none; box-shadow: none; }
        .veilpdf-page-entry {
            min-width: 40px; min-height: 32px; padding: 0 4px; border-radius: 999px;
            border: none; box-shadow: none; background-color: alpha(currentColor, 0.075);
            font-weight: 700; font-size: 0.95rem; color: @window_fg_color;
        }
        .veilpdf-page-entry:focus { background-color: @view_bg_color; box-shadow: inset 0 0 0 2px alpha(@accent_color, 0.45); }
        .veilpdf-page-total { font-weight: 600; opacity: 0.58; min-width: 30px; font-size: 0.9rem; }
        .veilpdf-zoom-label { font-weight: 700; min-width: 42px; font-size: 0.9rem; }
        .veilpdf-zoom-popover { padding: 8px; }
        .veilpdf-popover-btn { min-height: 36px; padding: 4px 10px; border-radius: 10px; font-weight: 600; }

        /* Sidebar */
        .veilpdf-sidebar { background-color: @window_bg_color; }
        .veilpdf-tabs { background-color: alpha(currentColor, 0.055); border-radius: 13px; padding: 3px; }
        .veilpdf-tabs button {
            min-height: 32px; padding: 2px 8px; border-radius: 10px;
            border: none; box-shadow: none; background: transparent;
            font-weight: 600; font-size: 0.9rem; opacity: 0.68;
        }
        .veilpdf-tabs button:hover { background-color: alpha(currentColor, 0.06); opacity: 1; }
        .veilpdf-tabs button:checked {
            background-color: @card_bg_color; color: @card_fg_color; opacity: 1;
            box-shadow: 0 1px 3px alpha(black, 0.14);
        }
        .veilpdf-thumb-row { padding: 0; border-radius: 14px; margin: 2px 8px 4px 8px; background: transparent; }
        .veilpdf-thumb-row:hover { background-color: alpha(currentColor, 0.04); }
        .veilpdf-thumb-content { padding: 10px 14px 6px 14px; border-radius: 14px; }
        .veilpdf-thumb-frame {
            background-color: alpha(currentColor, 0.07); border-radius: 10px;
            box-shadow: inset 0 0 0 1px alpha(currentColor, 0.04);
        }
        .veilpdf-thumb-label { font-size: 0.8rem; font-weight: 700; opacity: 0.62; }
        .veilpdf-outline-row { min-height: 42px; border-radius: 10px; margin: 1px 8px; }
        .veilpdf-outline-row:hover { background-color: alpha(currentColor, 0.06); }

        /* Status bar + scrollbar */
        .veilpdf-statusbar { background-color: @window_bg_color; border-top: 1px solid alpha(currentColor, 0.07); min-height: 26px; }
        .veilpdf-status-label { font-size: 0.8rem; opacity: 0.58; font-weight: 500; }
        .veilpdf-scrollbar { background: transparent; border: none; min-width: 10px; }
        .veilpdf-scrollbar trough { background: transparent; border: none; min-width: 8px; }
        .veilpdf-scrollbar slider {
            min-width: 6px; min-height: 44px; border-radius: 999px;
            background-color: alpha(currentColor, 0.26); margin: 2px;
        }
        .veilpdf-scrollbar:hover slider { background-color: alpha(currentColor, 0.46); }

        /* Fullscreen HUD */
        .veilpdf-hud {
            background-color: alpha(#0F1118, 0.92); color: white; border-radius: 999px;
            padding: 6px 8px; border: 1px solid alpha(white, 0.10);
            box-shadow: 0 8px 26px alpha(black, 0.30);
        }
        .veilpdf-hud button { color: white; min-height: 40px; min-width: 40px; border-radius: 999px; padding: 4px; }
        .veilpdf-hud button:hover { background-color: alpha(white, 0.16); }
        .veilpdf-hud label { color: white; font-weight: 700; }
        .veilpdf-hud-page { min-width: 68px; }
        .veilpdf-hud-zoom { min-width: 46px; }
        .veilpdf-hud-sep { background-color: alpha(white, 0.20); min-width: 1px; margin: 8px 3px; }

        /* Loading overlay */
        .veilpdf-loading {
            padding: 18px 24px; border-radius: 18px;
            background-color: @popover_bg_color; color: @popover_fg_color;
            border: 1px solid alpha(currentColor, 0.08); box-shadow: 0 8px 26px alpha(black, 0.16);
            font-weight: 600;
        }

        /* Welcome screen */
        .veilpdf-welcome { background-color: @window_bg_color; }
        .veilpdf-welcome-title { font-weight: 800; }
        .veilpdf-welcome-subtitle { font-size: 1.02rem; opacity: 0.62; }
        .veilpdf-welcome-open {
            min-height: 50px; min-width: 250px; font-size: 1.03rem; font-weight: 700;
            border-radius: 999px; padding: 0 28px;
            box-shadow: 0 6px 18px alpha(@accent_bg_color, 0.28);
        }
        .veilpdf-welcome-default {
            min-height: 40px; border-radius: 999px; padding: 0 18px; font-weight: 600;
            background-color: alpha(currentColor, 0.05); border: 1px solid alpha(currentColor, 0.08);
            box-shadow: none;
        }
        .veilpdf-welcome-default:hover { background-color: alpha(currentColor, 0.09); }
        .veilpdf-welcome-hint { font-size: 0.82rem; opacity: 0.55; }
        .veilpdf-recent-btn {
            padding: 10px 14px; border-radius: 14px; min-height: 48px; min-width: 380px;
            background-color: alpha(currentColor, 0.04); border: 1px solid alpha(currentColor, 0.06);
            box-shadow: none;
        }
        .veilpdf-recent-btn:hover { background-color: alpha(currentColor, 0.08); border-color: alpha(currentColor, 0.10); }
        .veilpdf-recents-title { font-weight: 700; font-size: 0.78rem; opacity: 0.55; }
        "#,
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    // Current-thumbnail highlight must win over any theme row background.
    let highlight = gtk::CssProvider::new();
    highlight.load_from_data(
        r#"
        .veilpdf-thumb-content.veilpdf-current {
            background-color: alpha(@accent_bg_color, 0.16);
            box-shadow: inset 0 0 0 1.5px alpha(@accent_color, 0.45);
            border-radius: 14px;
        }
        .veilpdf-thumb-content.veilpdf-current .veilpdf-thumb-label {
            color: @accent_color;
            opacity: 1;
        }
        "#,
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &highlight,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let btn = gtk::Button::new();
    btn.set_icon_name(icon);
    btn.set_tooltip_text(Some(tooltip));
    btn.add_css_class("flat");
    btn.add_css_class("veilpdf-tool-btn");
    btn
}

fn open_file_dialog<F: Fn(PathBuf) + 'static>(parent: &impl IsA<gtk::Window>, on_file: F) {
    let chooser = gtk::FileChooserNative::new(
        Some("PDF Aç"),
        Some(parent),
        gtk::FileChooserAction::Open,
        Some("Aç"),
        Some("İptal"),
    );
    chooser.set_modal(true);

    let pdf_filter = gtk::FileFilter::new();
    pdf_filter.set_name(Some("PDF belgeleri"));
    pdf_filter.add_mime_type("application/pdf");
    pdf_filter.add_mime_type("application/x-pdf");
    pdf_filter.add_suffix("pdf");
    pdf_filter.add_suffix("PDF");
    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some("Tüm dosyalar"));
    all_filter.add_pattern("*");
    chooser.add_filter(&pdf_filter);
    chooser.add_filter(&all_filter);
    chooser.set_filter(&pdf_filter);

    let on_file = Rc::new(on_file);
    chooser.connect_response(move |chooser, response| {
        if response == gtk::ResponseType::Accept {
            if let Some(path) = chooser.file().and_then(|f| f.path()) {
                on_file(path);
            }
        }
        chooser.destroy();
    });
    chooser.show();
}

fn build_zoom_controls(slot: &ViewerSlot) -> (gtk::MenuButton, gtk::Popover, gtk::Label) {
    let popover = gtk::Popover::new();
    let grid_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    grid_box.add_css_class("veilpdf-zoom-popover");

    let fit_width = gtk::Button::with_label("Genişliğe Sığdır");
    fit_width.add_css_class("flat");
    fit_width.add_css_class("veilpdf-popover-btn");
    {
        let slot = slot.clone();
        fit_width.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.set_zoom_mode(ZoomMode::FitWidth);
            }
        });
    }
    let fit_page = gtk::Button::with_label("Sayfaya Sığdır");
    fit_page.add_css_class("flat");
    fit_page.add_css_class("veilpdf-popover-btn");
    {
        let slot = slot.clone();
        fit_page.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.set_zoom_mode(ZoomMode::FitPage);
            }
        });
    }
    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.set_margin_top(4);
    sep.set_margin_bottom(4);
    grid_box.append(&fit_width);
    grid_box.append(&fit_page);
    grid_box.append(&sep);

    let grid = gtk::Grid::new();
    grid.set_column_spacing(4);
    grid.set_row_spacing(4);
    grid.set_column_homogeneous(true);
    let percents = [
        50.0f32, 75.0, 100.0, 125.0, 150.0, 200.0, 300.0, 400.0, 600.0, 800.0,
    ];
    for (i, pct) in percents.iter().enumerate() {
        let btn = gtk::Button::with_label(&format!("{}%", *pct as u32));
        btn.add_css_class("flat");
        btn.add_css_class("veilpdf-popover-btn");
        btn.set_hexpand(true);
        let pct = *pct;
        let slot = slot.clone();
        btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.set_zoom_percent(pct);
            }
        });
        grid.attach(&btn, (i % 2) as i32, (i / 2) as i32, 1, 1);
    }
    grid_box.append(&grid);
    popover.set_child(Some(&grid_box));

    let zoom_label = gtk::Label::new(Some("100%"));
    zoom_label.add_css_class("veilpdf-zoom-label");
    zoom_label.set_halign(gtk::Align::Center);
    let zoom_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    zoom_box.set_halign(gtk::Align::Center);
    zoom_box.append(&zoom_label);
    let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
    zoom_box.append(&arrow);

    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_popover(Some(&popover));
    menu_btn.set_child(Some(&zoom_box));
    menu_btn.add_css_class("flat");
    menu_btn.add_css_class("veilpdf-tool-btn");
    menu_btn.set_tooltip_text(Some("Zoom"));
    (menu_btn, popover, zoom_label)
}

fn build_hud(
    slot: &ViewerSlot,
) -> (
    gtk::Revealer,
    gtk::Box,
    gtk::Label,
    gtk::Label,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
) {
    let prev = icon_button("go-previous-symbolic", "Önceki sayfa");
    {
        let slot = slot.clone();
        prev.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.prev_page();
            }
        });
    }
    let page_label = gtk::Label::new(Some("1 / 1"));
    page_label.add_css_class("veilpdf-hud-page");
    page_label.set_halign(gtk::Align::Center);
    let next = icon_button("go-next-symbolic", "Sonraki sayfa");
    {
        let slot = slot.clone();
        next.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.next_page();
            }
        });
    }
    let sep1 = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep1.add_css_class("veilpdf-hud-sep");
    let zoom_out = icon_button("zoom-out-symbolic", "Uzaklaştır");
    {
        let slot = slot.clone();
        zoom_out.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.zoom_out();
            }
        });
    }
    let zoom_label = gtk::Label::new(Some("100%"));
    zoom_label.add_css_class("veilpdf-hud-zoom");
    zoom_label.set_halign(gtk::Align::Center);
    let zoom_in = icon_button("zoom-in-symbolic", "Yakınlaştır");
    {
        let slot = slot.clone();
        zoom_in.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.zoom_in();
            }
        });
    }
    let sep2 = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep2.add_css_class("veilpdf-hud-sep");
    let exit = icon_button("view-restore-symbolic", "Tam ekrandan çık (Esc)");
    {
        let slot = slot.clone();
        exit.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.exit_fullscreen();
            }
        });
    }

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("veilpdf-hud");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::Start);
    bar.set_margin_top(10);
    bar.append(&prev);
    bar.append(&page_label);
    bar.append(&next);
    bar.append(&sep1);
    bar.append(&zoom_out);
    bar.append(&zoom_label);
    bar.append(&zoom_in);
    bar.append(&sep2);
    bar.append(&exit);

    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(160);
    revealer.set_reveal_child(false);
    revealer.set_halign(gtk::Align::Fill);
    revealer.set_valign(gtk::Align::Start);
    revealer.set_child(Some(&bar));
    revealer.set_can_target(true);
    (
        revealer, bar, page_label, zoom_label, prev, next, zoom_out, zoom_in, exit,
    )
}

fn present_window(app: &adw::Application, state: &Rc<AppState>, start_in_viewer: bool) {
    if let Some(window) = state.window.borrow().as_ref() {
        window.present();
        return;
    }
    crate::perf::mark("window.build.start");

    let slot: ViewerSlot = Rc::new(RefCell::new(Weak::new()));
    let pdfium_path = engine::resolve_pdfium_path()
        .unwrap_or_else(|| PathBuf::from("/usr/lib/veilpdf/libpdfium.so"));

    // ----- Window & header bar ------------------------------------------------
    // Use GtkApplicationWindow with the AdwHeaderBar installed as the real
    // GtkWindow titlebar. AdwApplicationWindow 1.2 hides an internal titlebar
    // and keeps the header inside content, which can make X11 window managers
    // draw a separate server-side titlebar on Pardus/Cinnamon.
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("VeilPDF")
        .default_width(1280)
        .default_height(800)
        .icon_name(APP_ID)
        .build();
    window.add_css_class("veilpdf-window");
    window.set_size_request(720, 480);

    let header = adw::HeaderBar::new();
    header.add_css_class("veilpdf-header");
    // Window controls only on the trailing edge; no stray close button at the start.
    header.set_decoration_layout(Some(":minimize,maximize,close"));
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);
    window.set_titlebar(Some(&header));

    let sidebar_btn = icon_button("view-list-symbolic", "Kenar çubuğunu göster/gizle");
    {
        let slot = slot.clone();
        sidebar_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.toggle_sidebar();
            }
        });
    }

    let open_btn = gtk::Button::new();
    open_btn.add_css_class("veilpdf-open-btn");
    open_btn.set_tooltip_text(Some("PDF Aç (Ctrl+O)"));
    let open_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    open_content.append(&gtk::Image::from_icon_name("document-open-symbolic"));
    let open_lbl = gtk::Label::new(Some("Aç"));
    open_content.append(&open_lbl);
    open_btn.set_child(Some(&open_content));
    {
        let slot = slot.clone();
        let win_weak = window.downgrade();
        open_btn.connect_clicked(move |_| {
            let Some(win) = win_weak.upgrade() else {
                return;
            };
            let slot2 = slot.clone();
            open_file_dialog(&win, move |path| {
                if let Some(v) = viewer_upgrade(&slot2) {
                    v.open_document(path);
                }
            });
        });
    }
    let start_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    start_box.append(&sidebar_btn);
    start_box.append(&open_btn);
    header.pack_start(&start_box);

    let title_label = gtk::Label::new(Some("VeilPDF"));
    title_label.add_css_class("veilpdf-title");
    title_label.set_ellipsize(pango::EllipsizeMode::Middle);
    title_label.set_max_width_chars(26);
    header.set_title_widget(Some(&title_label));

    let prev_page_btn = icon_button("go-previous-symbolic", "Önceki sayfa");
    let next_page_btn = icon_button("go-next-symbolic", "Sonraki sayfa");
    let page_entry = gtk::Entry::new();
    page_entry.add_css_class("veilpdf-page-entry");
    page_entry.set_width_chars(3);
    page_entry.set_max_width_chars(4);
    page_entry.set_max_length(5);
    gtk::prelude::EntryExt::set_alignment(&page_entry, 0.5);
    page_entry.set_placeholder_text(Some("1"));
    page_entry.set_tooltip_text(Some("Sayfa numarası (Enter ile git)"));
    let page_total_label = gtk::Label::new(Some("/ 0"));
    page_total_label.add_css_class("veilpdf-page-total");
    page_total_label.set_halign(gtk::Align::Start);

    {
        let slot = slot.clone();
        prev_page_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.prev_page();
            }
        });
    }
    {
        let slot = slot.clone();
        next_page_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.next_page();
            }
        });
    }
    {
        let slot = slot.clone();
        let win_weak = window.downgrade();
        page_entry.connect_activate(move |entry| {
            let parsed = entry.text().trim().parse::<i64>().ok();
            if let Some(v) = viewer_upgrade(&slot) {
                if let Some(n) = parsed {
                    v.go_to_page_number(n);
                } else {
                    v.sync_ui();
                }
            }
            if let Some(win) = win_weak.upgrade() {
                gtk::prelude::GtkWindowExt::set_focus(&win, None::<&gtk::Widget>);
            }
        });
    }
    let page_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    page_box.add_css_class("veilpdf-pill");
    page_box.set_valign(gtk::Align::Center);
    page_box.append(&prev_page_btn);
    page_box.append(&page_entry);
    page_box.append(&page_total_label);
    page_box.append(&next_page_btn);

    let (zoom_menu_btn, zoom_popover, zoom_label) = build_zoom_controls(&slot);
    let zoom_out_btn = icon_button("zoom-out-symbolic", "Uzaklaştır (Ctrl+-)");
    let zoom_in_btn = icon_button("zoom-in-symbolic", "Yakınlaştır (Ctrl++)");
    {
        let slot = slot.clone();
        zoom_out_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.zoom_out();
            }
        });
    }
    {
        let slot = slot.clone();
        zoom_in_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.zoom_in();
            }
        });
    }
    let zoom_group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    zoom_group.add_css_class("veilpdf-pill");
    zoom_group.set_valign(gtk::Align::Center);
    zoom_group.append(&zoom_out_btn);
    zoom_group.append(&zoom_menu_btn);
    zoom_group.append(&zoom_in_btn);

    let fullscreen_btn = icon_button("view-fullscreen-symbolic", "Tam ekran (F11)");
    {
        let slot = slot.clone();
        fullscreen_btn.connect_clicked(move |_| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.toggle_fullscreen();
            }
        });
    }

    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.add_css_class("flat");
    menu_btn.add_css_class("veilpdf-tool-btn");
    menu_btn.set_tooltip_text(Some("Menü"));
    let menu = gio::Menu::new();
    menu.append(
        Some("Varsayılan PDF okuyucu yap"),
        Some("app.default-reader"),
    );
    menu.append(Some("Güncellemeleri denetle"), Some("app.check-updates"));
    menu.append(Some("Klavye kısayolları"), Some("app.shortcuts"));
    menu.append(Some("VeilPDF Hakkında"), Some("app.about"));
    menu_btn.set_menu_model(Some(&menu));

    let end_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end_box.set_valign(gtk::Align::Center);
    end_box.append(&page_box);
    end_box.append(&zoom_group);
    end_box.append(&fullscreen_btn);
    end_box.append(&menu_btn);
    header.pack_end(&end_box);

    // ----- Sidebar, canvas, overlay, HUD, status bar --------------------------
    let sidebar = SidebarUi::new();
    let sidebar_root = sidebar.root.clone();

    let canvas = DocumentCanvas::new();
    let vadj = gtk::Adjustment::new(0.0, 0.0, 1000.0, 48.0, 600.0, 700.0);
    let scrollbar = gtk::Scrollbar::new(gtk::Orientation::Vertical, Some(&vadj));
    scrollbar.add_css_class("veilpdf-scrollbar");
    scrollbar.set_halign(gtk::Align::End);
    scrollbar.set_valign(gtk::Align::Fill);
    scrollbar.set_margin_end(2);
    scrollbar.set_margin_top(2);
    scrollbar.set_margin_bottom(2);
    scrollbar.set_visible(false);
    {
        let slot = slot.clone();
        vadj.connect_value_changed(move |adj| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.on_scrollbar_changed(adj.value());
            }
        });
    }

    let (
        hud_revealer,
        _hud_bar,
        hud_page_label,
        hud_zoom_label,
        hud_prev_btn,
        hud_next_btn,
        hud_zoom_out_btn,
        hud_zoom_in_btn,
        hud_exit_btn,
    ) = build_hud(&slot);
    let hud_zoom_out_btn = hud_zoom_out_btn;
    let hud_zoom_in_btn = hud_zoom_in_btn;
    let hud_exit_btn = hud_exit_btn;
    let _ = (&hud_zoom_out_btn, &hud_zoom_in_btn, &hud_exit_btn);

    let loader_spinner = gtk::Spinner::new();
    loader_spinner.set_visible(false);
    loader_spinner.set_tooltip_text(Some("Belge açılıyor…"));
    let loader_overlay = gtk::Box::new(gtk::Orientation::Vertical, 8);
    loader_overlay.add_css_class("veilpdf-loading");
    loader_overlay.set_halign(gtk::Align::Center);
    loader_overlay.set_valign(gtk::Align::Center);
    loader_overlay.set_can_target(false);
    loader_overlay.set_visible(false);
    loader_overlay.append(&loader_spinner);
    loader_overlay.append(&gtk::Label::new(Some("Belge açılıyor…")));

    let canvas_overlay = gtk::Overlay::new();
    canvas_overlay.set_child(Some(&canvas));
    canvas_overlay.add_overlay(&scrollbar);
    canvas_overlay.add_overlay(&hud_revealer);
    canvas_overlay.add_overlay(&loader_overlay);
    canvas_overlay.set_vexpand(true);
    canvas_overlay.set_hexpand(true);

    // Docked, collapsible sidebar (pushes the page area like Okular). A plain
    // revealer behaves predictably on GTK 4.8 / libadwaita 1.2 as well.
    let sidebar_revealer = gtk::Revealer::new();
    sidebar_revealer.set_transition_type(gtk::RevealerTransitionType::SlideRight);
    sidebar_revealer.set_transition_duration(180);
    sidebar_revealer.set_reveal_child(true);
    sidebar_revealer.set_hexpand(false);
    sidebar_revealer.set_halign(gtk::Align::Start);
    sidebar_revealer.set_child(Some(&sidebar_root));

    let sidebar_sep = gtk::Separator::new(gtk::Orientation::Vertical);
    sidebar_sep.set_visible(true);

    let viewer_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    viewer_row.set_vexpand(true);
    viewer_row.set_hexpand(true);
    viewer_row.append(&sidebar_revealer);
    viewer_row.append(&sidebar_sep);
    viewer_row.append(&canvas_overlay);

    let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    status_bar.add_css_class("veilpdf-statusbar");
    let status_label = gtk::Label::new(Some("PDF açmak için Aç düğmesini kullanın"));
    status_label.add_css_class("veilpdf-status-label");
    status_label.set_xalign(0.0);
    status_label.set_margin_start(14);
    status_label.set_margin_end(14);
    status_label.set_margin_top(4);
    status_label.set_margin_bottom(4);
    status_label.set_ellipsize(pango::EllipsizeMode::End);
    status_bar.append(&status_label);

    // ----- Welcome screen ------------------------------------------------------
    let logo_tex = gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!(
        "../data/icons/io.github.veilzon.VeilPdf-256.png"
    )))
    .ok();
    let logo = gtk::Picture::new();
    logo.set_content_fit(gtk::ContentFit::Contain);
    if let Some(tex) = &logo_tex {
        logo.set_paintable(Some(tex));
    }
    logo.set_size_request(132, 132);
    logo.set_halign(gtk::Align::Center);

    let welcome_title = gtk::Label::new(None);
    welcome_title.set_markup("<span size='24576' weight='ultrabold'>VeilPDF</span>");
    welcome_title.add_css_class("veilpdf-welcome-title");
    welcome_title.set_margin_top(2);
    let welcome_subtitle = gtk::Label::new(Some("Hızlı, dokunmatik dostu PDF okuyucu"));
    welcome_subtitle.add_css_class("veilpdf-welcome-subtitle");
    welcome_subtitle.set_margin_top(2);

    let welcome_open = gtk::Button::new();
    welcome_open.add_css_class("suggested-action");
    welcome_open.add_css_class("veilpdf-welcome-open");
    welcome_open.set_halign(gtk::Align::Center);
    welcome_open.set_margin_top(20);
    let wo_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    wo_box.set_halign(gtk::Align::Center);
    wo_box.append(&gtk::Image::from_icon_name("document-open-symbolic"));
    wo_box.append(&gtk::Label::new(Some("PDF Aç")));
    welcome_open.set_child(Some(&wo_box));
    {
        let slot = slot.clone();
        let win_weak = window.downgrade();
        welcome_open.connect_clicked(move |_| {
            let Some(win) = win_weak.upgrade() else {
                return;
            };
            let slot2 = slot.clone();
            open_file_dialog(&win, move |path| {
                if let Some(v) = viewer_upgrade(&slot2) {
                    v.open_document(path);
                }
            });
        });
    }

    let default_btn = gtk::Button::new();
    default_btn.add_css_class("veilpdf-welcome-default");
    default_btn.set_halign(gtk::Align::Center);
    default_btn.set_margin_top(10);
    let default_btn_label = gtk::Label::new(Some("Varsayılan PDF okuyucu yap"));
    let db_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    db_box.set_halign(gtk::Align::Center);
    db_box.append(&gtk::Image::from_icon_name("object-select-symbolic"));
    db_box.append(&default_btn_label);
    default_btn.set_child(Some(&db_box));
    let default_hint = gtk::Label::new(None);
    default_hint.add_css_class("veilpdf-welcome-hint");
    default_hint.set_wrap(true);
    default_hint.set_justify(gtk::Justification::Center);
    default_hint.set_max_width_chars(46);
    default_hint.set_halign(gtk::Align::Center);
    default_hint.set_margin_top(6);
    {
        let st = state.clone();
        default_btn.connect_clicked(move |_| apply_default_reader(&st));
    }
    *state.default_ui.borrow_mut() = Some(DefaultUi {
        btn_label: default_btn_label.clone(),
        hint: default_hint.clone(),
    });

    let content_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_col.set_halign(gtk::Align::Center);
    content_col.set_valign(gtk::Align::Center);
    content_col.set_margin_top(24);
    content_col.set_margin_bottom(24);
    content_col.set_margin_start(24);
    content_col.set_margin_end(24);
    content_col.append(&logo);
    content_col.append(&welcome_title);
    content_col.append(&welcome_subtitle);
    content_col.append(&welcome_open);
    content_col.append(&default_btn);
    content_col.append(&default_hint);

    // Recent files
    let recents = recent::load();
    if !recents.is_empty() {
        let recents_title = gtk::Label::new(Some("SON AÇILANLAR"));
        recents_title.add_css_class("veilpdf-recents-title");
        recents_title.set_halign(gtk::Align::Start);
        recents_title.set_margin_top(22);
        recents_title.set_margin_bottom(6);
        content_col.append(&recents_title);
        let recents_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        recents_box.set_halign(gtk::Align::Center);
        for path in recents {
            let filename = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let folder = path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let btn = gtk::Button::new();
            btn.add_css_class("veilpdf-recent-btn");
            btn.set_tooltip_text(Some(&path.to_string_lossy()));
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let icon = gtk::Image::from_icon_name("document-open-symbolic");
            icon.set_valign(gtk::Align::Center);
            row.append(&icon);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
            texts.set_hexpand(true);
            let name_lbl = gtk::Label::new(Some(&filename));
            name_lbl.set_xalign(0.0);
            name_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
            name_lbl.set_max_width_chars(40);
            let folder_lbl = gtk::Label::new(Some(&folder));
            folder_lbl.set_xalign(0.0);
            folder_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
            folder_lbl.set_max_width_chars(46);
            folder_lbl.add_css_class("dim-label");
            folder_lbl.add_css_class("caption");
            texts.append(&name_lbl);
            texts.append(&folder_lbl);
            row.append(&texts);
            btn.set_child(Some(&row));
            {
                let path = path.clone();
                let slot = slot.clone();
                btn.connect_clicked(move |_| {
                    if let Some(v) = viewer_upgrade(&slot) {
                        v.open_document(path.clone());
                    }
                });
            }
            recents_box.append(&btn);
        }
        content_col.append(&recents_box);
    }

    let welcome_center = gtk::Box::new(gtk::Orientation::Vertical, 0);
    welcome_center.set_halign(gtk::Align::Center);
    welcome_center.set_valign(gtk::Align::Center);
    welcome_center.set_vexpand(true);
    welcome_center.set_hexpand(true);
    welcome_center.append(&content_col);
    let welcome_scroll = gtk::ScrolledWindow::new();
    welcome_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    welcome_scroll.set_child(Some(&welcome_center));
    welcome_scroll.set_vexpand(true);
    welcome_scroll.set_hexpand(true);
    welcome_scroll.add_css_class("veilpdf-welcome");

    // ----- Stack & root ---------------------------------------------------------
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(140);
    stack.set_vexpand(true);
    stack.set_hexpand(true);
    stack.add_named(&welcome_scroll, Some("welcome"));
    stack.add_named(&viewer_row, Some("viewer"));
    stack.set_visible_child_name(if start_in_viewer { "viewer" } else { "welcome" });

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    body.set_hexpand(true);
    body.append(&stack);
    body.append(&status_bar);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&body));
    toast_overlay.set_vexpand(true);
    toast_overlay.set_hexpand(true);
    *state.toast_overlay.borrow_mut() = Some(toast_overlay.clone());

    // Window content is everything below the real GtkWindow titlebar.
    let root_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root_box.append(&toast_overlay);
    window.set_child(Some(&root_box));

    let ui = UiHandles {
        window: window.clone(),
        header,
        sidebar_btn: sidebar_btn.clone(),
        stack,
        loader_spinner,
        loader_overlay,
        canvas,
        sidebar_revealer,
        sidebar_sep,
        sidebar,
        status_bar,
        status_label,
        title_label,
        page_entry,
        page_total_label,
        page_box,
        prev_page_btn,
        next_page_btn,
        zoom_group,
        zoom_label,
        zoom_in_btn,
        zoom_out_btn,
        zoom_menu_btn,
        zoom_popover,
        fullscreen_btn,
        vadj,
        scrollbar,
        hud: hud_revealer,
        hud_page_label,
        hud_zoom_label,
        hud_prev_btn,
        hud_next_btn,
        hud_zoom_in_btn,
        hud_zoom_out_btn,
        hud_exit_btn,
        toast_overlay,
    };

    let viewer = Viewer::new(ui, pdfium_path);
    *slot.borrow_mut() = Rc::downgrade(&viewer);
    *state.viewer.borrow_mut() = Some(viewer.clone());
    *state.window.borrow_mut() = Some(window.clone());
    if start_in_viewer {
        viewer.core.borrow_mut().loading = true;
    }
    viewer.sync_ui();
    viewer.sync_scrollbar();

    // ----- Window-level signals -------------------------------------------------
    {
        let slot = slot.clone();
        window.connect_fullscreened_notify(move |win| {
            if let Some(v) = viewer_upgrade(&slot) {
                v.on_fullscreen_changed(win.is_fullscreen());
            }
        });
    }
    {
        let slot = slot.clone();
        let key = gtk::EventControllerKey::new();
        key.connect_key_pressed(move |_, keyval, _keycode, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK)
                || mods.contains(gdk::ModifierType::META_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let Some(v) = viewer_upgrade(&slot) else {
                return glib::Propagation::Proceed;
            };
            // Don't hijack keys while the user is typing in the page entry (or any other text widget).
            if let Some(focus) = gtk::prelude::GtkWindowExt::focus(&v.ui.window) {
                if focus.is::<gtk::Entry>() || focus.is::<gtk::Text>() {
                    return glib::Propagation::Proceed;
                }
            }
            let ch = keyval.to_unicode();
            if ctrl {
                match keyval {
                    gdk::Key::o | gdk::Key::O => {
                        let win_weak = v.ui.window.downgrade();
                        let slot2 = slot.clone();
                        if let Some(win) = win_weak.upgrade() {
                            open_file_dialog(&win, move |path| {
                                if let Some(v) = viewer_upgrade(&slot2) {
                                    v.open_document(path);
                                }
                            });
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                        v.zoom_in();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::minus | gdk::Key::underscore | gdk::Key::KP_Subtract => {
                        v.zoom_out();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::_0 | gdk::Key::KP_0 => {
                        v.set_zoom_mode(ZoomMode::FitWidth);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::_1 | gdk::Key::KP_1 => {
                        v.set_zoom_percent(100.0);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Home => {
                        v.jump_to_page(0);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::End => {
                        let last = v
                            .core
                            .borrow()
                            .doc
                            .as_ref()
                            .map(|d| d.meta.pages.len().saturating_sub(1))
                            .unwrap_or(0);
                        v.jump_to_page(last);
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            match keyval {
                gdk::Key::Escape => {
                    if v.ui.window.is_fullscreen() {
                        v.exit_fullscreen();
                        return glib::Propagation::Stop;
                    }
                    if v.ui.zoom_popover.is_visible() {
                        v.ui.zoom_popover.popdown();
                        return glib::Propagation::Stop;
                    }
                }
                gdk::Key::F5 | gdk::Key::F11 => {
                    v.toggle_fullscreen();
                    return glib::Propagation::Stop;
                }
                gdk::Key::Page_Down => {
                    if shift {
                        v.prev_page();
                    } else {
                        v.next_page();
                    }
                    return glib::Propagation::Stop;
                }
                gdk::Key::Page_Up => {
                    v.prev_page();
                    return glib::Propagation::Stop;
                }
                gdk::Key::Home => {
                    v.jump_to_page(0);
                    return glib::Propagation::Stop;
                }
                gdk::Key::End => {
                    let last = v
                        .core
                        .borrow()
                        .doc
                        .as_ref()
                        .map(|d| d.meta.pages.len().saturating_sub(1))
                        .unwrap_or(0);
                    v.jump_to_page(last);
                    return glib::Propagation::Stop;
                }
                gdk::Key::Right | gdk::Key::Down if ch != Some(' ') => {
                    if keyval == gdk::Key::Right {
                        v.next_page();
                    } else {
                        v.on_scroll(0.0, 1.0, false);
                    }
                    return glib::Propagation::Stop;
                }
                gdk::Key::Left | gdk::Key::Up => {
                    if keyval == gdk::Key::Left {
                        v.prev_page();
                    } else {
                        v.on_scroll(0.0, -1.0, false);
                    }
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
            if ch == Some(' ') {
                if shift {
                    v.prev_page();
                } else {
                    v.next_page();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key);
    }

    // Drag & drop a PDF onto the window.
    {
        let slot = slot.clone();
        let drop = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(move |_, value, _, _| {
            if let Ok(file) = value.get::<gio::File>() {
                if let Some(path) = file.path() {
                    if let Some(v) = viewer_upgrade(&slot) {
                        v.open_document(path);
                        return true;
                    }
                }
            }
            false
        });
        window.add_controller(drop);
    }

    crate::perf::mark("window.build.done");
    window.present();
    crate::perf::mark("window.presented");

    // The welcome screen's default-reader check spawns xdg-mime/gio; run it
    // after the window is on screen instead of delaying first paint.
    {
        let st = state.clone();
        let delay = if start_in_viewer { 500 } else { 60 };
        glib::timeout_add_local_once(Duration::from_millis(delay), move || {
            refresh_default_ui(&st);
        });
    }
    // Keep the automatic update check on every launch, but let first paint win.
    {
        let st = state.clone();
        glib::timeout_add_local_once(Duration::from_millis(900), move || {
            start_update_check(&st, false);
        });
    }

    if state.smoke {
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(2200), move || {
            eprintln!("GUI_SMOKE_OK");
            app.quit();
        });
    }
}

fn show_shortcuts(state: &Rc<AppState>) {
    let parent = state.window.borrow().clone();
    let body = "Ctrl+O — PDF aç\n\
                Ctrl++ / Ctrl+- — Yakınlaştır / Uzaklaştır\n\
                Ctrl+0 — Genişliğe sığdır\n\
                Ctrl+1 — %100\n\
                Ctrl+tekerlek — İmlecin olduğu yere yakınlaştır\n\
                Tekerlek / tek parmak sürükleme — Sayfayı kaydır\n\
                İki parmak — Yakınlaştır\n\
                PageDown / PageUp veya Boşluk — Sonraki / önceki sayfa\n\
                Ok tuşları — Kaydır / sayfa değiştir\n\
                Home / End — İlk / son sayfa\n\
                F5 veya F11 — Tam ekran\n\
                Esc — Tam ekrandan çık";
    let dialog = adw::MessageDialog::new(parent.as_ref(), Some("Klavye Kısayolları"), Some(body));
    dialog.add_response("ok", "Tamam");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.present();
}

fn show_about() {
    let about = adw::AboutWindow::new();
    about.set_application_icon(APP_ID);
    about.set_application_name("VeilPDF");
    about.set_developer_name("veilzon");
    about.set_developers(&["veilzon"]);
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_comments("Pardus 23 ve ETAP 23 akıllı tahtalar için Rust, PDFium ve libadwaita ile yazılmış hızlı, dokunmatik dostu PDF okuyucu.");
    about.set_website("https://github.com/veilzon/veilpdf");
    about.set_support_url("https://github.com/veilzon/veilpdf/issues");
    about.set_copyright("© 2026 veilzon");
    about.set_license_type(gtk::License::MitX11);
    about.present();
}

fn close_update_progress(state: &AppState) {
    if let Some(dialog) = state.update_progress.borrow_mut().take() {
        dialog.close();
    }
}

fn show_update_progress(state: &Rc<AppState>, body: &str) {
    close_update_progress(state);
    let parent = state.window.borrow().clone();
    let dialog =
        adw::MessageDialog::new(parent.as_ref(), Some("VeilPDF güncelleniyor"), Some(body));
    let spinner = gtk::Spinner::new();
    spinner.set_spinning(true);
    spinner.start();
    spinner.set_halign(gtk::Align::Center);
    spinner.set_margin_top(10);
    spinner.set_margin_bottom(10);
    dialog.set_extra_child(Some(&spinner));
    dialog.present();
    *state.update_progress.borrow_mut() = Some(dialog);
}

fn show_update_message(state: &Rc<AppState>, heading: &str, body: &str) {
    let parent = state.window.borrow().clone();
    let dialog = adw::MessageDialog::new(parent.as_ref(), Some(heading), Some(body));
    dialog.add_response("ok", "Tamam");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.present();
}

fn show_update_available(state: &Rc<AppState>, info: UpdateInfo) {
    let parent = state.window.borrow().clone();
    let body = format!(
        "VeilPDF {} kullanılabilir.\nŞu anki sürüm: v{}.\n\nGüncelleme GitHub'dan indirilip polkit yetkisiyle kurulsun mu?",
        info.version,
        env!("CARGO_PKG_VERSION")
    );
    let dialog = adw::MessageDialog::new(parent.as_ref(), Some("Güncelleme mevcut"), Some(&body));
    dialog.add_response("later", "Daha Sonra");
    dialog.add_response("update", "Güncelle");
    dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("update"));
    dialog.set_close_response("later");
    let state = state.clone();
    dialog.connect_response(None, move |dialog: &adw::MessageDialog, response: &str| {
        dialog.close();
        if response == "update" {
            begin_update_install(&state, info.clone());
        }
    });
    dialog.present();
}

fn start_update_check(state: &Rc<AppState>, manual: bool) {
    if state.smoke || updater::updates_disabled_by_env() {
        if manual && !state.smoke {
            show_toast(state, "Güncelleme denetimi devre dışı.");
        }
        return;
    }
    if state.update_checking.replace(true) {
        return;
    }
    let (tx, rx) = async_channel::bounded(1);
    let spawned = std::thread::Builder::new()
        .name("veilpdf-update-check".to_string())
        .spawn(move || {
            let result = updater::check_for_update(env!("CARGO_PKG_VERSION"));
            let _ = tx.send_blocking(result);
        });
    if let Err(error) = spawned {
        state.update_checking.set(false);
        if manual {
            show_toast(
                state,
                &format!("Güncelleme denetimi başlatılamadı: {error}"),
            );
        }
        return;
    }
    let state = state.clone();
    glib::spawn_future_local(async move {
        let result = rx
            .recv()
            .await
            .unwrap_or_else(|_| Err("Güncelleme denetimi yanıt vermedi.".to_string()));
        state.update_checking.set(false);
        match result {
            Ok(Some(info)) => show_update_available(&state, info),
            Ok(None) => {
                if manual {
                    show_toast(
                        &state,
                        &format!("VeilPDF güncel (v{}).", env!("CARGO_PKG_VERSION")),
                    );
                }
            }
            Err(message) => {
                if manual {
                    show_update_message(&state, "Güncelleme denetlenemedi", &message);
                } else {
                    eprintln!("[veilpdf] güncelleme denetimi başarısız: {message}");
                }
            }
        }
    });
}

fn begin_update_install(state: &Rc<AppState>, info: UpdateInfo) {
    if state.update_busy.replace(true) {
        return;
    }
    if !updater::auto_install_supported() {
        state.update_busy.set(false);
        show_update_message(
            state,
            "Otomatik kurulum kullanılamıyor",
            "Bu kopya paketlenmiş bir Pardus/Debian (.deb) kurulumu değil. Güncellemeyi GitHub sürümler sayfasından indirip kurabilirsiniz.",
        );
        return;
    }
    show_update_progress(state, "Güncelleme indiriliyor…");
    let (dl_tx, dl_rx) = async_channel::bounded(1);
    let info_download = info.clone();
    let spawned = std::thread::Builder::new()
        .name("veilpdf-update-download".to_string())
        .spawn(move || {
            let result = updater::download_update(&info_download);
            let _ = dl_tx.send_blocking(result);
        });
    if let Err(error) = spawned {
        close_update_progress(state);
        state.update_busy.set(false);
        show_update_message(
            state,
            "Güncelleme indirilemedi",
            &format!("İndirme işlemi başlatılamadı: {error}"),
        );
        return;
    }

    let state = state.clone();
    glib::spawn_future_local(async move {
        let downloaded = dl_rx
            .recv()
            .await
            .unwrap_or_else(|_| Err("İndirme işlemi yanıt vermedi.".to_string()));
        let deb = match downloaded {
            Ok(path) => path,
            Err(message) => {
                close_update_progress(&state);
                state.update_busy.set(false);
                show_update_message(&state, "Güncelleme indirilemedi", &message);
                return;
            }
        };
        if let Some(dialog) = state.update_progress.borrow().as_ref() {
            dialog.set_body("Kuruluyor… Polkit yetkisi istenebilir.");
        }
        let (install_tx, install_rx) = async_channel::bounded(1);
        let deb_install = deb.clone();
        let spawned = std::thread::Builder::new()
            .name("veilpdf-update-install".to_string())
            .spawn(move || {
                let result = updater::install_deb_via_pkexec(&deb_install);
                if let Some(dir) = deb_install.parent() {
                    let _ = std::fs::remove_dir_all(dir);
                } else {
                    let _ = std::fs::remove_file(&deb_install);
                }
                let _ = install_tx.send_blocking(result);
            });
        if let Err(error) = spawned {
            if let Some(dir) = deb.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
            close_update_progress(&state);
            state.update_busy.set(false);
            show_update_message(
                &state,
                "Güncelleme kurulamadı",
                &format!("Kurulum işlemi başlatılamadı: {error}"),
            );
            return;
        }
        let installed = install_rx
            .recv()
            .await
            .unwrap_or_else(|_| Err("Kurulum işlemi yanıt vermedi.".to_string()));
        close_update_progress(&state);
        state.update_busy.set(false);
        match installed {
            Ok(()) => show_update_message(
                &state,
                "Güncelleme kuruldu",
                &format!(
                    "VeilPDF {} kuruldu. Yeni sürümün etkinleşmesi için VeilPDF'i kapatıp yeniden açın.",
                    info.version
                ),
            ),
            Err(message) => show_update_message(&state, "Güncelleme kurulamadı", &message),
        }
    });
}

pub fn run(open_paths: Vec<PathBuf>, smoke: bool) -> glib::ExitCode {
    let state = Rc::new(AppState::new(smoke));

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    {
        let st = state.clone();
        let action = gio::SimpleAction::new("default-reader", None);
        action.connect_activate(move |_, _| apply_default_reader(&st));
        app.add_action(&action);
    }
    {
        let st = state.clone();
        let action = gio::SimpleAction::new("shortcuts", None);
        action.connect_activate(move |_, _| show_shortcuts(&st));
        app.add_action(&action);
    }
    {
        let action = gio::SimpleAction::new("about", None);
        action.connect_activate(move |_, _| show_about());
        app.add_action(&action);
    }
    {
        let st = state.clone();
        let action = gio::SimpleAction::new("check-updates", None);
        action.connect_activate(move |_, _| start_update_check(&st, true));
        app.add_action(&action);
    }

    app.connect_startup(|_| {
        crate::perf::mark("startup.begin");
        // Keep the user-local icon in sync with the running build before the
        // first icon lookup (window, taskbar, About dialog).
        default_reader::sync_user_icons();
        crate::perf::mark("startup.icons_done");
        // GTK (and its display/theme) is initialized at startup; install the
        // custom stylesheet here so gdk::Display::default() is available.
        install_css();
        gtk::Window::set_default_icon_name(APP_ID);
        crate::perf::mark("startup.done");
    });

    {
        let st = state.clone();
        app.connect_activate(move |app| {
            present_window(app, &st, false);
        });
    }
    {
        let st = state.clone();
        app.connect_open(move |app, files, _hint| {
            crate::perf::mark("app.connect_open");
            let path = files.iter().filter_map(|f| f.path()).next();
            present_window(app, &st, path.is_some());
            if let Some(path) = path {
                if let Some(viewer) = st.viewer.borrow().as_ref() {
                    viewer.open_document(path);
                }
            }
        });
    }

    let mut args: Vec<OsString> = vec![std::env::args_os()
        .next()
        .unwrap_or_else(|| OsString::from("veilpdf"))];
    args.extend(open_paths.into_iter().map(|p| p.into_os_string()));
    app.run_with_args_os(&args)
}
