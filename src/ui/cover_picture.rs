use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::{Cell, RefCell};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CoverPicture {
        pub texture: RefCell<Option<gtk::gdk::Texture>>,
        pub min_width: Cell<i32>,
        pub nat_width: Cell<i32>,
        pub fixed_height: Cell<i32>,
        pub focus_y: Cell<f32>,
        pub corner_radius: Cell<f32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CoverPicture {
        const NAME: &'static str = "HoshiPlayCoverPicture";
        type Type = super::CoverPicture;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for CoverPicture {
        fn constructed(&self) {
            self.parent_constructed();
            self.min_width.set(220);
            self.nat_width.set(264);
            self.fixed_height.set(148);
            self.focus_y.set(0.28);
            self.corner_radius.set(0.0);
            self.obj().set_overflow(gtk::Overflow::Hidden);
        }
    }

    impl WidgetImpl for CoverPicture {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (self.min_width.get(), self.nat_width.get(), -1, -1),
                gtk::Orientation::Vertical => {
                    let h = self.fixed_height.get();
                    (h, h, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let w = widget.width() as f32;
            let h = widget.height() as f32;
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let Some(ref tex) = *self.texture.borrow() else {
                return;
            };
            let tw = tex.width() as f32;
            let th = tex.height() as f32;
            if tw <= 0.0 || th <= 0.0 {
                return;
            }

            let scale = (w / tw).max(h / th);
            let draw_w = tw * scale;
            let draw_h = th * scale;
            let dx = (w - draw_w) * 0.5;
            let dy = (h - draw_h) * self.focus_y.get().clamp(0.0, 1.0);

            snapshot.save();
            let bounds = gtk::graphene::Rect::new(0.0, 0.0, w, h);
            let radius = self.corner_radius.get();
            if radius > 0.0 {
                snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::from_rect(bounds, radius));
            } else {
                snapshot.push_clip(&bounds);
            }
            snapshot.translate(&gtk::graphene::Point::new(dx, dy));
            tex.snapshot(snapshot, draw_w as f64, draw_h as f64);
            snapshot.pop();
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct CoverPicture(ObjectSubclass<imp::CoverPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl CoverPicture {
    pub fn new(min_width: i32, nat_width: i32, height: i32) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        imp.min_width.set(min_width);
        imp.nat_width.set(nat_width);
        imp.fixed_height.set(height);
        obj
    }

    pub fn set_texture(&self, texture: Option<gtk::gdk::Texture>) {
        *self.imp().texture.borrow_mut() = texture;
        self.queue_draw();
    }

    pub fn set_corner_radius(&self, radius: f32) {
        self.imp().corner_radius.set(radius.max(0.0));
        self.queue_draw();
    }
}
