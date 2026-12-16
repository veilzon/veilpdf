//! Custom canvas widget: paints cached page textures/tiles and translates
//! touch, mouse, wheel and pinch input into viewer navigation.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene};

use crate::viewer::Viewer;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct DocumentCanvas {
        pub viewer: RefCell<Weak<Viewer>>,
        pub tick_id: RefCell<Option<gtk::TickCallbackId>>,
        pub last_size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DocumentCanvas {
        const NAME: &'static str = "VeilPdfDocumentCanvas";
        type Type = super::DocumentCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for DocumentCanvas {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_focusable(true);
            obj.add_css_class("veilpdf-canvas");
        }
    }

    impl WidgetImpl for DocumentCanvas {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            if self.last_size.get() != (width, height) {
                self.last_size.set((width, height));
                let viewer = self.viewer.borrow().upgrade();
                if let Some(viewer) = viewer {
                    viewer.set_viewport(width, height);
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let viewer = self.viewer.borrow().upgrade();
            let Some(viewer) = viewer else {
                return;
            };
            let obj_ref: &super::DocumentCanvas = &obj;
            let w = WidgetExt::width(obj_ref);
            let h = WidgetExt::height(obj_ref);
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
            viewer.paint_canvas(snapshot, w, h);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct DocumentCanvas(ObjectSubclass<imp::DocumentCanvas>)
        @extends gtk::Widget,
        @implements gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for DocumentCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentCanvas {
    pub fn new() -> Self {
        let canvas: Self = glib::Object::new();
        canvas.setup_controllers();
        canvas
    }

    pub fn set_viewer(&self, viewer: Weak<Viewer>) {
        self.imp().viewer.replace(viewer);
    }

    fn viewer_upgrade(&self) -> Option<Rc<Viewer>> {
        self.imp().viewer.borrow().upgrade()
    }

    /// Schedules frame callbacks until the viewer reports the animation ended.
    pub fn ensure_tick(&self) {
        if self.imp().tick_id.borrow().is_some() {
            return;
        }
        let weak = self.downgrade();
        let id = self.add_tick_callback(move |_widget, _clock| {
            let Some(canvas) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let keep_going = match canvas.viewer_upgrade() {
                Some(viewer) => viewer.on_tick(),
                None => false,
            };
            if keep_going {
                glib::ControlFlow::Continue
            } else {
                canvas.imp().tick_id.replace(None);
                glib::ControlFlow::Break
            }
        });
        self.imp().tick_id.replace(Some(id));
    }

    fn setup_controllers(&self) {
        self.set_cursor_from_name(Some("grab"));

        let drag = gtk::GestureDrag::new();
        {
            let weak = self.downgrade();
            drag.connect_drag_begin(move |_, x, y| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_drag_begin(x, y);
                }
            });
        }
        {
            let weak = self.downgrade();
            drag.connect_drag_update(move |_, ox, oy| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_drag_update(ox, oy);
                }
            });
        }
        {
            let weak = self.downgrade();
            drag.connect_drag_end(move |_, ox, oy| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_drag_end(ox, oy);
                }
            });
        }
        self.add_controller(drag.clone());

        let pinch = gtk::GestureZoom::new();
        {
            let weak = self.downgrade();
            pinch.connect_begin(move |_, _seq| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_pinch_begin();
                }
            });
        }
        {
            let weak = self.downgrade();
            pinch.connect_scale_changed(move |gesture, scale| {
                let canvas_weak = weak.clone();
                let focal = gesture.bounding_box_center().unwrap_or_else(|| {
                    if let Some(canvas) = canvas_weak.upgrade() {
                        (
                            WidgetExt::width(&canvas) as f64 * 0.5,
                            WidgetExt::height(&canvas) as f64 * 0.5,
                        )
                    } else {
                        (0.0, 0.0)
                    }
                });
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_pinch_scale(scale, focal);
                }
            });
        }
        {
            let weak = self.downgrade();
            pinch.connect_end(move |_, _seq| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_pinch_end();
                }
            });
        }
        self.add_controller(pinch.clone());
        // Both gestures must already be attached to the same widget before grouping.
        pinch.group_with(&drag);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::HORIZONTAL,
        );
        {
            let weak = self.downgrade();
            scroll.connect_scroll(move |ctrl, dx, dy| {
                let ctrl_down = ctrl
                    .current_event_state()
                    .contains(gdk::ModifierType::CONTROL_MASK);
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_scroll(dx, dy, ctrl_down);
                }
                glib::Propagation::Stop
            });
        }
        self.add_controller(scroll);

        let motion = gtk::EventControllerMotion::new();
        {
            let weak = self.downgrade();
            motion.connect_motion(move |_, x, y| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_pointer_motion(x, y);
                }
            });
        }
        {
            let weak = self.downgrade();
            motion.connect_leave(move |_| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_pointer_leave();
                }
            });
        }
        self.add_controller(motion);

        let click = gtk::GestureClick::new();
        {
            let weak = self.downgrade();
            click.connect_pressed(move |_, _n, _x, _y| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_canvas_press();
                }
            });
        }
        {
            let weak = self.downgrade();
            click.connect_released(move |_, n, x, y| {
                if let Some(viewer) = weak.upgrade().and_then(|c| c.viewer_upgrade()) {
                    viewer.on_canvas_tap(x, y, n);
                }
            });
        }
        self.add_controller(click.clone());
        // A recognized drag cancels the click; a stationary tap/click still
        // reaches `on_canvas_tap` to activate links/QR or reveal the HUD.
        click.group_with(&drag);
    }
}
