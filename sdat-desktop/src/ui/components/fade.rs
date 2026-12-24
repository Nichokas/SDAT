//! A container whose child fades out towards some of its edges, whatever is behind it.
use std::cell::Cell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};

/// How far the fade reaches in from each edge, as a part of the size.
#[derive(Debug, Clone, Copy, Default)]
pub struct Edges {
    pub start: f32,
    pub top: f32,
    pub bottom: f32,
}

mod imp {
    use adw::prelude::*;
    use adw::subclass::prelude::*;

    use super::{Cell, Edges, graphene, gsk};

    #[derive(Debug, Default)]
    pub struct Fade {
        pub edges: Cell<Edges>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Fade {
        const NAME: &'static str = "SdatFade";
        type Type = super::Fade;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for Fade {}
    impl BinImpl for Fade {}

    impl WidgetImpl for Fade {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let Edges { start, top, bottom } = self.edges.get();
            let rtl = widget.direction() == gtk::TextDirection::Rtl;
            let (from, to) = if rtl { (w, 0.0) } else { (0.0, w) };
            for (begin, end, near, far) in [((0.0, 0.0), (0.0, h), top, bottom), ((from, 0.0), (to, 0.0), start, 0.0)] {
                snapshot.push_mask(gsk::MaskMode::Alpha);
                snapshot.append_linear_gradient(
                    &bounds,
                    &graphene::Point::new(begin.0, begin.1),
                    &graphene::Point::new(end.0, end.1),
                    &super::stops(near, far),
                );
                snapshot.pop();
            }
            self.parent_snapshot(snapshot);
            snapshot.pop();
            snapshot.pop();
        }
    }
}

/// Opaque but for `near` of the way in and `far` of the way out, eased so that no line shows where a fade begins.
fn stops(near: f32, far: f32) -> Vec<gsk::ColorStop> {
    const STEPS: [f32; 6] = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0];
    let stop = |offset: f32, alpha: f32| gsk::ColorStop::new(offset, gdk::RGBA::new(0.0, 0.0, 0.0, alpha));
    let eased = |t: f32| t * t * (3.0 - 2.0 * t);
    let mut stops = Vec::new();
    if near > 0.0 {
        stops.extend(STEPS.map(|t| stop(near * t, eased(t))));
    } else {
        stops.push(stop(0.0, 1.0));
    }
    if far > 0.0 {
        stops.extend(STEPS.map(|t| stop(1.0 - far * (1.0 - t), eased(1.0 - t))));
    } else {
        stops.push(stop(1.0, 1.0));
    }
    stops
}

glib::wrapper! {
    pub struct Fade(ObjectSubclass<imp::Fade>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Fade {
    pub fn new(child: &impl IsA<gtk::Widget>, edges: Edges) -> Self {
        let fade: Self = glib::Object::new();
        fade.imp().edges.set(edges);
        fade.set_child(Some(child));
        fade
    }
}

#[cfg(test)]
mod tests {
    use super::stops;

    #[test]
    fn only_the_faded_ends_turn_transparent() {
        let ends = |near, far| {
            let stops = stops(near, far);
            assert!(stops.is_sorted_by(|a, b| a.offset() <= b.offset()), "GSK needs the stops in order");
            (stops[0].color().alpha(), stops[stops.len() - 1].color().alpha())
        };
        assert_eq!(ends(0.0, 0.0), (1.0, 1.0));
        assert_eq!(ends(0.3, 0.0), (0.0, 1.0));
        assert_eq!(ends(0.3, 0.6), (0.0, 0.0));
    }
}
