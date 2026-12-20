//! Okular-style left sidebar: virtualized page thumbnails and document outline.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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

#[derive(Clone, Debug, PartialEq)]
struct OutlineRowData {
    title: String,
    depth: u32,
    page: Option<usize>,
    placeholder: bool,
}

fn outline_rows_for(meta: &DocumentMeta) -> Vec<OutlineRowData> {
    if meta.outline.is_empty() {
        return vec![OutlineRowData {
            title: "Bu belgede içindekiler yok.".to_string(),
            depth: 0,
            page: None,
            placeholder: true,
        }];
    }
    meta.outline
        .iter()
        .map(|entry| OutlineRowData {
            title: entry.title.clone(),
            depth: entry.depth,
            page: entry.page,
            placeholder: false,
        })
        .collect()
}

fn replace_strings(model: &gtk::StringList, values: &[String]) {
    let refs: Vec<&str> = values.iter().map(String::as_str).collect();
    model.splice(0, model.n_items(), &refs);
}

struct BoundThumb {
    row: gtk::Box,
    content: gtk::Box,
    picture: gtk::Picture,
    label: gtk::Label,
}

pub struct SidebarUi {
    pub root: gtk::Box,
    pub stack: gtk::Stack,
    thumb_model: RefCell<gtk::StringList>,
    outline_model: RefCell<gtk::StringList>,
    thumb_scroll: gtk::ScrolledWindow,
    thumb_adj: gtk::Adjustment,
    thumb_labels: Rc<RefCell<Vec<String>>>,
    thumb_bound: Rc<RefCell<HashMap<usize, BoundThumb>>>,
    outline_rows: Rc<RefCell<Vec<OutlineRowData>>>,
    current_pos: Rc<Cell<Option<usize>>>,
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

        let viewer: Rc<RefCell<Weak<Viewer>>> = Rc::new(RefCell::new(Weak::new()));
        let thumb_labels: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let thumb_bound: Rc<RefCell<HashMap<usize, BoundThumb>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let outline_rows: Rc<RefCell<Vec<OutlineRowData>>> = Rc::new(RefCell::new(Vec::new()));
        let current_pos: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

        // Virtualized pages tab: only visible rows (plus GTK's small pool) exist.
        let thumb_model = gtk::StringList::new(&[] as &[&str]);
        let thumb_factory = gtk::SignalListItemFactory::new();
        thumb_factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
            row.add_css_class("veilpdf-thumb-row");
            row.set_size_request(-1, THUMB_ROW_HEIGHT);

            let content = gtk::Box::new(gtk::Orientation::Vertical, 5);
            content.set_halign(gtk::Align::Center);
            content.set_valign(gtk::Align::Center);
            content.add_css_class("veilpdf-thumb-content");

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

            let label = gtk::Label::new(None);
            label.add_css_class("veilpdf-thumb-label");
            label.set_halign(gtk::Align::Center);

            content.append(&frame);
            content.append(&label);
            row.append(&content);
            item.set_child(Some(&row));
        });
        {
            let thumb_labels = thumb_labels.clone();
            let thumb_bound = thumb_bound.clone();
            let current_pos = current_pos.clone();
            let viewer = viewer.clone();
            thumb_factory.connect_bind(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let pos = item.position() as usize;
                let Some(child) = item.child() else {
                    return;
                };
                let Ok(row) = child.downcast::<gtk::Box>() else {
                    return;
                };
                let Some(content_w) = row.first_child() else {
                    return;
                };
                let Ok(content) = content_w.downcast::<gtk::Box>() else {
                    return;
                };
                let Some(frame_w) = content.first_child() else {
                    return;
                };
                let Ok(frame) = frame_w.downcast::<gtk::Box>() else {
                    return;
                };
                let Some(picture_w) = frame.first_child() else {
                    return;
                };
                let Ok(picture) = picture_w.downcast::<gtk::Picture>() else {
                    return;
                };
                let Some(label_w) = frame.next_sibling() else {
                    return;
                };
                let Ok(label) = label_w.downcast::<gtk::Label>() else {
                    return;
                };
                let text = thumb_labels.borrow().get(pos).cloned().unwrap_or_default();
                label.set_text(&text);
                if current_pos.get() == Some(pos) {
                    row.add_css_class("veilpdf-current");
                    content.add_css_class("veilpdf-current");
                } else {
                    row.remove_css_class("veilpdf-current");
                    content.remove_css_class("veilpdf-current");
                }
                let cached = viewer
                    .borrow()
                    .upgrade()
                    .and_then(|v| v.cached_thumbnail(pos));
                match cached {
                    Some(texture) => picture.set_paintable(Some(&texture)),
                    None => picture.set_paintable(None::<&gtk::gdk::Texture>),
                }
                item.set_activatable(true);
                thumb_bound.borrow_mut().insert(
                    pos,
                    BoundThumb {
                        row,
                        content,
                        picture,
                        label,
                    },
                );
            });
        }
        {
            let thumb_bound = thumb_bound.clone();
            thumb_factory.connect_unbind(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let Some(child) = item.child() else {
                    return;
                };
                let Ok(row) = child.downcast::<gtk::Box>() else {
                    return;
                };
                let mut map = thumb_bound.borrow_mut();
                let key = map
                    .iter()
                    .find_map(|(pos, bound)| (bound.row == row).then_some(*pos));
                if let Some(key) = key {
                    if let Some(bound) = map.remove(&key) {
                        bound.picture.set_paintable(None::<&gtk::gdk::Texture>);
                    }
                }
            });
        }
        let thumb_view = gtk::ListView::new(
            Some(gtk::NoSelection::new(Some(thumb_model.clone()))),
            Some(thumb_factory),
        );
        thumb_view.add_css_class("veilpdf-thumb-list");
        thumb_view.set_hexpand(true);
        thumb_view.set_vexpand(true);
        thumb_view.set_single_click_activate(true);
        {
            let viewer = viewer.clone();
            thumb_view.connect_activate(move |_, position| {
                if let Some(v) = viewer.borrow().upgrade() {
                    v.jump_to_page(position as usize);
                }
            });
        }

        let thumb_scroll = gtk::ScrolledWindow::new();
        thumb_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        thumb_scroll.set_vexpand(true);
        thumb_scroll.set_hexpand(true);
        thumb_scroll.set_child(Some(&thumb_view));
        let thumb_adj = thumb_scroll.vadjustment();
        {
            let viewer = viewer.clone();
            thumb_adj.connect_value_changed(move |_| {
                if let Some(v) = viewer.borrow().upgrade() {
                    v.refresh_thumb_requests();
                }
            });
        }

        // Virtualized outline tab.
        let outline_model = gtk::StringList::new(&[] as &[&str]);
        let outline_factory = gtk::SignalListItemFactory::new();
        outline_factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("veilpdf-outline-row");
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            row.append(&label);
            item.set_child(Some(&row));
        });
        {
            let outline_rows = outline_rows.clone();
            outline_factory.connect_bind(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let pos = item.position() as usize;
                let Some(child) = item.child() else {
                    return;
                };
                let Ok(row) = child.downcast::<gtk::Box>() else {
                    return;
                };
                let Some(label_w) = row.first_child() else {
                    return;
                };
                let Ok(label) = label_w.downcast::<gtk::Label>() else {
                    return;
                };
                let data = outline_rows.borrow().get(pos).cloned();
                let Some(data) = data else {
                    item.set_activatable(false);
                    return;
                };
                label.set_text(&data.title);
                item.set_activatable(data.page.is_some());
                if data.placeholder {
                    label.add_css_class("dim-label");
                    label.set_margin_start(14);
                    label.set_margin_end(14);
                    label.set_margin_top(14);
                    label.set_margin_bottom(14);
                } else {
                    label.remove_css_class("dim-label");
                    label.set_margin_start(14 + (data.depth.min(8) as i32) * 16);
                    label.set_margin_end(12);
                    label.set_margin_top(10);
                    label.set_margin_bottom(10);
                }
            });
        }
        let outline_view = gtk::ListView::new(
            Some(gtk::NoSelection::new(Some(outline_model.clone()))),
            Some(outline_factory),
        );
        outline_view.add_css_class("veilpdf-outline-list");
        outline_view.set_hexpand(true);
        outline_view.set_vexpand(true);
        outline_view.set_single_click_activate(true);
        {
            let viewer = viewer.clone();
            let outline_rows = outline_rows.clone();
            outline_view.connect_activate(move |_, position| {
                let page = outline_rows
                    .borrow()
                    .get(position as usize)
                    .and_then(|row| row.page);
                if let (Some(page), Some(v)) = (page, viewer.borrow().upgrade()) {
                    v.jump_to_page(page);
                }
            });
        }
        let outline_scroll = gtk::ScrolledWindow::new();
        outline_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        outline_scroll.set_vexpand(true);
        outline_scroll.set_hexpand(true);
        outline_scroll.set_child(Some(&outline_view));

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

        Self {
            root,
            stack,
            thumb_model: RefCell::new(thumb_model),
            outline_model: RefCell::new(outline_model),
            thumb_scroll,
            thumb_adj,
            thumb_labels,
            thumb_bound,
            outline_rows,
            current_pos,
            viewer,
            last_current: Cell::new(None),
        }
    }

    pub fn clear(&self) {
        for bound in self.thumb_bound.borrow().values() {
            bound.picture.set_paintable(None::<&gtk::gdk::Texture>);
            bound.label.set_text("");
        }
        self.thumb_bound.borrow_mut().clear();
        self.thumb_labels.borrow_mut().clear();
        self.outline_rows.borrow_mut().clear();
        replace_strings(&self.thumb_model.borrow(), &[]);
        replace_strings(&self.outline_model.borrow(), &[]);
        self.current_pos.set(None);
        self.last_current.set(None);
        self.viewer.replace(Weak::new());
    }

    pub fn populate(&self, meta: &DocumentMeta, viewer: &Weak<Viewer>) {
        *self.viewer.borrow_mut() = viewer.clone();
        for bound in self.thumb_bound.borrow().values() {
            bound.picture.set_paintable(None::<&gtk::gdk::Texture>);
            bound.label.set_text("");
        }
        self.thumb_bound.borrow_mut().clear();
        self.last_current.set(None);
        self.current_pos.set(None);

        let row_count = meta.pages.len().min(MAX_THUMB_ROWS);
        let labels: Vec<String> = (0..row_count)
            .map(|i| thumbnail_label(i, meta.book_map))
            .collect();
        *self.thumb_labels.borrow_mut() = labels.clone();
        replace_strings(&self.thumb_model.borrow(), &labels);

        let rows = outline_rows_for(meta);
        let outline_count = rows.len();
        *self.outline_rows.borrow_mut() = rows;
        let blanks = vec![String::new(); outline_count];
        replace_strings(&self.outline_model.borrow(), &blanks);
        self.thumb_adj.set_value(0.0);
    }

    pub fn set_thumbnail(&self, page: usize, texture: &gtk::gdk::Texture) {
        if let Some(bound) = self.thumb_bound.borrow().get(&page) {
            bound.picture.set_paintable(Some(texture));
        }
    }

    /// Drops the texture held by a bound row so evicted thumbnails are really freed.
    pub fn clear_thumbnail(&self, page: usize) {
        if let Some(bound) = self.thumb_bound.borrow().get(&page) {
            bound.picture.set_paintable(None::<&gtk::gdk::Texture>);
        }
    }

    /// Updates the page number labels after a deferred book-map scan arrives.
    pub fn update_page_labels(&self, meta: &DocumentMeta) {
        let count = self.thumb_model.borrow().n_items() as usize;
        let labels: Vec<String> = (0..count)
            .map(|i| thumbnail_label(i, meta.book_map))
            .collect();
        *self.thumb_labels.borrow_mut() = labels;
        let labels = self.thumb_labels.borrow();
        for (pos, bound) in self.thumb_bound.borrow().iter() {
            bound
                .label
                .set_text(labels.get(*pos).map(String::as_str).unwrap_or(""));
        }
    }

    pub fn set_current_page(&self, page: usize) {
        let count = self.thumb_model.borrow().n_items() as usize;
        if count == 0 || page >= count {
            return;
        }
        if self.last_current.get() == Some(page) {
            return;
        }
        self.current_pos.set(Some(page));
        if let Some(prev) = self.last_current.get() {
            if let Some(bound) = self.thumb_bound.borrow().get(&prev) {
                bound.row.remove_css_class("veilpdf-current");
                bound.content.remove_css_class("veilpdf-current");
            }
        }
        if let Some(bound) = self.thumb_bound.borrow().get(&page) {
            bound.row.add_css_class("veilpdf-current");
            bound.content.add_css_class("veilpdf-current");
        }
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
        let count = self.thumb_model.borrow().n_items() as usize;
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
    use crate::model::OutlineEntry;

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

    #[test]
    fn outline_rows_use_placeholder_when_empty_and_preserve_entries() {
        let mut meta = DocumentMeta::default();
        let rows = outline_rows_for(&meta);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].placeholder);
        assert_eq!(rows[0].page, None);

        meta.outline = vec![
            OutlineEntry {
                title: "Bölüm".to_string(),
                page: Some(2),
                depth: 1,
            },
            OutlineEntry {
                title: "Adsız".to_string(),
                page: None,
                depth: 0,
            },
        ];
        let rows = outline_rows_for(&meta);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].placeholder);
        assert_eq!(rows[0].title, "Bölüm");
        assert_eq!(rows[0].page, Some(2));
        assert_eq!(rows[0].depth, 1);
        assert_eq!(rows[1].page, None);
    }
}
