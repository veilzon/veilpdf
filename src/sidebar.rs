//! Okular-style left sidebar: page thumbnails and document outline.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{glib, pango};

use crate::book_pages::BookMap;
use crate::model::DocumentMeta;
use crate::viewer::Viewer;

const THUMB_ROW_HEIGHT: i32 = 214;
const MAX_THUMB_ROWS: usize = 2000;

/// Label under a thumbnail: the printed book page number when the document has
/// a book map, or the 1-based PDF page number otherwise.
fn thumbnail_label(page0: usize, book_map: Option<BookMap>) -> String {
    match book_map {
        Some(map) => {
            let book = map.book_page_for_pdf(page0);
            if book > 0 {
                book.to_string()
            } else {
                "–".to_string()
            }
        }
        None => (page0 + 1).to_string(),
    }
}

struct ThumbRow {
    row: gtk::ListBoxRow,
    picture: gtk::Picture,
    label: gtk::Label,
    content: gtk::Box,
}

pub struct SidebarUi {
    pub root: gtk::Box,
    pub stack: gtk::Stack,
    thumb_list: gtk::ListBox,
    outline_list: gtk::ListBox,
    thumb_scroll: gtk::ScrolledWindow,
    thumb_adj: gtk::Adjustment,
    rows: RefCell<Vec<ThumbRow>>,
    outline_pages: Rc<RefCell<Vec<Option<usize>>>>,
    viewer: Rc<RefCell<Weak<Viewer>>>,
    last_current: Cell<Option<usize>>,
}

impl SidebarUi {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("veilpdf-sidebar");
        root.set_size_request(252, -1);

        let pages_btn = gtk::ToggleButton::with_label("Sayfalar");
        let outline_btn = gtk::ToggleButton::with_label("İçindekiler");
        outline_btn.set_group(Some(&pages_btn));
        pages_btn.set_active(true);
        pages_btn.set_hexpand(true);
        outline_btn.set_hexpand(true);

        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tabs.add_css_class("veilpdf-tabs");
        tabs.set_homogeneous(true);
        tabs.set_margin_top(12);
        tabs.set_margin_bottom(10);
        tabs.set_margin_start(12);
        tabs.set_margin_end(12);
        tabs.append(&pages_btn);
        tabs.append(&outline_btn);
        root.append(&tabs);

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::None);
        root.append(&stack);

        // Pages tab
        let thumb_list = gtk::ListBox::new();
        thumb_list.set_selection_mode(gtk::SelectionMode::None);
        thumb_list.add_css_class("veilpdf-thumb-list");
        thumb_list.set_valign(gtk::Align::Start);

        let thumb_scroll = gtk::ScrolledWindow::new();
        thumb_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        thumb_scroll.set_vexpand(true);
        thumb_scroll.set_hexpand(true);
        thumb_scroll.set_child(Some(&thumb_list));
        let thumb_adj = thumb_scroll.vadjustment();

        // Outline tab
        let outline_list = gtk::ListBox::new();
        outline_list.set_selection_mode(gtk::SelectionMode::None);
        outline_list.add_css_class("veilpdf-outline-list");
        outline_list.set_valign(gtk::Align::Start);

        let outline_scroll = gtk::ScrolledWindow::new();
        outline_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        outline_scroll.set_vexpand(true);
        outline_scroll.set_hexpand(true);
        outline_scroll.set_child(Some(&outline_list));

        stack.add_named(&thumb_scroll, Some("pages"));
        stack.add_named(&outline_scroll, Some("outline"));
        stack.set_visible_child_name("pages");

        {
            let stack = stack.clone();
            pages_btn.connect_toggled(move |btn| {
                if btn.is_active() {
                    stack.set_visible_child_name("pages");
                }
            });
        }
        {
            let stack = stack.clone();
            outline_btn.connect_toggled(move |btn| {
                if btn.is_active() {
                    stack.set_visible_child_name("outline");
                }
            });
        }

        let viewer: Rc<RefCell<Weak<Viewer>>> = Rc::new(RefCell::new(Weak::new()));

        {
            let viewer = viewer.clone();
            thumb_list.connect_row_activated(move |_, row| {
                if let Some(v) = viewer.borrow().upgrade() {
                    v.jump_to_page(row.index().max(0) as usize);
                }
            });
        }

        let outline_pages: Rc<RefCell<Vec<Option<usize>>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let viewer = viewer.clone();
            let pages = outline_pages.clone();
            outline_list.connect_row_activated(move |_, row| {
                let page = pages
                    .borrow()
                    .get(row.index().max(0) as usize)
                    .copied()
                    .flatten();
                if let (Some(page), Some(v)) = (page, viewer.borrow().upgrade()) {
                    v.jump_to_page(page);
                }
            });
        }

        {
            let viewer = viewer.clone();
            thumb_adj.connect_value_changed(move |_| {
                if let Some(v) = viewer.borrow().upgrade() {
                    v.refresh_thumb_requests();
                }
            });
        }

        // Reset to pages tab whenever a new document is populated.
        let pages_btn_reset = pages_btn.clone();
        let _ = pages_btn_reset;

        Self {
            root,
            stack,
            thumb_list,
            outline_list,
            thumb_scroll,
            thumb_adj,
            rows: RefCell::new(Vec::new()),
            outline_pages,
            viewer,
            last_current: Cell::new(None),
        }
    }

    fn clear_list(list: &gtk::ListBox) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
    }

    pub fn clear(&self) {
        Self::clear_list(&self.thumb_list);
        Self::clear_list(&self.outline_list);
        self.rows.borrow_mut().clear();
        self.outline_pages.borrow_mut().clear();
        self.last_current.set(None);
        self.viewer.replace(Weak::new());
    }

    pub fn populate(&self, meta: &DocumentMeta, viewer: &Weak<Viewer>) {
        Self::clear_list(&self.thumb_list);
        Self::clear_list(&self.outline_list);
        let mut rows = Vec::new();
        let row_count = meta.pages.len().min(MAX_THUMB_ROWS);

        for i in 0..row_count {
            let row = gtk::ListBoxRow::new();
            row.set_activatable(true);
            row.set_size_request(-1, THUMB_ROW_HEIGHT);
            row.add_css_class("veilpdf-thumb-row");

            let vbox = gtk::Box::new(gtk::Orientation::Vertical, 5);
            vbox.set_halign(gtk::Align::Center);
            vbox.set_valign(gtk::Align::Center);
            vbox.add_css_class("veilpdf-thumb-content");

            let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
            frame.set_size_request(132, 168);
            frame.set_halign(gtk::Align::Center);
            frame.add_css_class("veilpdf-thumb-frame");
            frame.set_overflow(gtk::Overflow::Hidden);

            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Contain);
            picture.set_hexpand(true);
            picture.set_vexpand(true);
            frame.append(&picture);

            let label = gtk::Label::new(Some(&thumbnail_label(i, meta.book_map)));
            label.add_css_class("veilpdf-thumb-label");
            label.set_halign(gtk::Align::Center);

            vbox.append(&frame);
            vbox.append(&label);
            row.set_child(Some(&vbox));
            self.thumb_list.append(&row);

            rows.push(ThumbRow {
                row,
                picture,
                label,
                content: vbox,
            });
        }

        self.rows.replace(rows);
        self.last_current.set(None);

        self.outline_pages.borrow_mut().clear();
        if meta.outline.is_empty() {
            let row = gtk::ListBoxRow::new();
            row.set_activatable(false);
            row.set_selectable(false);
            let label = gtk::Label::new(Some("Bu belgede içindekiler yok."));
            label.add_css_class("dim-label");
            label.set_wrap(true);
            label.set_xalign(0.0);
            label.set_margin_top(14);
            label.set_margin_bottom(14);
            label.set_margin_start(14);
            label.set_margin_end(14);
            row.set_child(Some(&label));
            self.outline_list.append(&row);
        } else {
            for entry in &meta.outline {
                let row = gtk::ListBoxRow::new();
                row.set_activatable(entry.page.is_some());
                row.set_selectable(false);
                row.add_css_class("veilpdf-outline-row");
                let label = gtk::Label::new(Some(&entry.title));
                label.set_xalign(0.0);
                label.set_wrap(true);
                label.set_wrap_mode(pango::WrapMode::WordChar);
                label.set_margin_top(10);
                label.set_margin_bottom(10);
                label.set_margin_start(14 + (entry.depth.min(8) as i32) * 16);
                label.set_margin_end(12);
                row.set_child(Some(&label));
                self.outline_list.append(&row);
                self.outline_pages.borrow_mut().push(entry.page);
            }
        }
        *self.viewer.borrow_mut() = viewer.clone();
        self.thumb_adj.set_value(0.0);
    }

    pub fn set_thumbnail(&self, page: usize, texture: &gtk::gdk::Texture) {
        if let Some(row) = self.rows.borrow().get(page) {
            row.picture.set_paintable(Some(texture));
        }
    }

    /// Drops the texture held by a row so evicted thumbnails are really freed.
    pub fn clear_thumbnail(&self, page: usize) {
        if let Some(row) = self.rows.borrow().get(page) {
            row.picture.set_paintable(None::<&gtk::gdk::Texture>);
        }
    }

    /// Updates the page number labels after a deferred book-map scan arrives.
    pub fn update_page_labels(&self, meta: &DocumentMeta) {
        for (index, row) in self.rows.borrow().iter().enumerate() {
            row.label.set_text(&thumbnail_label(index, meta.book_map));
        }
    }

    pub fn set_current_page(&self, page: usize) {
        if self.last_current.get() == Some(page) {
            return;
        }
        let rows = self.rows.borrow();
        if rows.is_empty() || page >= rows.len() {
            return;
        }
        if let Some(prev) = self.last_current.get().and_then(|p| rows.get(p)) {
            prev.row.remove_css_class("veilpdf-current");
            prev.content.remove_css_class("veilpdf-current");
        }
        rows[page].row.add_css_class("veilpdf-current");
        rows[page].content.add_css_class("veilpdf-current");
        drop(rows);
        self.last_current.set(Some(page));

        // Keep the current thumbnail visible, like Okular's linked sidebar.
        let page_size = self.thumb_adj.page_size();
        if page_size > 1.0 {
            let top = page as f64 * THUMB_ROW_HEIGHT as f64;
            let bottom = top + THUMB_ROW_HEIGHT as f64;
            let value = self.thumb_adj.value();
            if top < value {
                self.thumb_adj.set_value(top);
            } else if bottom > value + page_size {
                self.thumb_adj
                    .set_value((bottom - page_size + 8.0).max(0.0));
            }
        }
    }

    pub fn visible_thumb_range(&self) -> Vec<usize> {
        let count = self.rows.borrow().len();
        if count == 0 {
            return Vec::new();
        }
        let page_size = self.thumb_adj.page_size();
        if page_size <= 1.0 {
            return (0..count.min(8)).collect();
        }
        let value = self.thumb_adj.value();
        let row_h = THUMB_ROW_HEIGHT as f64;
        let first = ((value / row_h).floor() as isize - 1).max(0) as usize;
        let last = ((((value + page_size) / row_h).ceil() as isize) + 1)
            .clamp(0, count as isize - 1) as usize;
        (first..=last.min(count - 1)).collect()
    }

    pub fn thumb_scroll_widget(&self) -> &gtk::ScrolledWindow {
        &self.thumb_scroll
    }
}

// Keep glib imported for future signal use without warnings in minimal builds.
#[allow(dead_code)]
fn _unused(_: glib::ExitCode) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_labels_follow_book_map_when_present() {
        assert_eq!(thumbnail_label(0, None), "1");
        assert_eq!(thumbnail_label(6, None), "7");
        let map = BookMap::new(-3);
        assert_eq!(thumbnail_label(0, Some(map)), "–");
        assert_eq!(thumbnail_label(2, Some(map)), "–");
        assert_eq!(thumbnail_label(3, Some(map)), "1");
        assert_eq!(thumbnail_label(6, Some(map)), "4");
    }
}
