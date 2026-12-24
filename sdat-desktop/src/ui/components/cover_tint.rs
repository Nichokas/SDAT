//! Colours a part of the window from a cover: the sidebar from the playing track, a page from its album.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use crate::model::Cover;
use crate::ui::dsl::add_css;
use crate::{api, imgutil};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tone([f64; 3]);

impl Tone {
    fn css(self) -> String {
        let [r, g, b] = self.0.map(|c| (c * 255.0).round() as u8);
        format!("rgb({r},{g},{b})")
    }
}

/// The two main colours of a cover.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Colors {
    primary: Tone,
    secondary: Tone,
}

const HUES: usize = 12;

/// The pixels of one part of the colour wheel, summed by how colourful they are.
#[derive(Clone, Copy, Default)]
struct Band {
    area: f64,
    weight: f64,
    sum: [f64; 3],
}

impl Colors {
    /// The same choice as on the phones: hues rank by area, so a small bright sun does not colour a purple cover.
    fn of(pixels: impl Iterator<Item = [f64; 3]>) -> Self {
        let mut bands = [Band::default(); HUES];
        let mut total = [0.0; 3];
        for [r, g, b] in pixels {
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let chroma = max - min;
            for (sum, c) in total.iter_mut().zip([r, g, b]) {
                *sum += c;
            }
            if chroma < 0.12 {
                continue;
            }
            let sixth = if max <= r {
                ((g - b) / chroma).rem_euclid(6.0)
            } else if max <= g {
                (b - r) / chroma + 2.0
            } else {
                (r - g) / chroma + 4.0
            };
            let band = &mut bands[(sixth * 2.0) as usize % HUES];
            band.area += 1.0;
            band.weight += chroma;
            for (sum, c) in band.sum.iter_mut().zip([r, g, b]) {
                *sum += c * chroma;
            }
        }
        // Half of each neighbour counts too: a gradient spreads one colour over several bands.
        // Orange and yellow turn brown on a dark ground, so they lead only where there is little else.
        let score = |i: usize| {
            let area = bands[i].area + f64::midpoint(bands[(i + HUES - 1) % HUES].area, bands[(i + 1) % HUES].area);
            if i == 1 || i == 2 { area / 2.0 } else { area }
        };
        let mut ranked: Vec<usize> = (0..HUES).filter(|&i| bands[i].area > 0.0).collect();
        ranked.sort_by(|&a, &b| score(b).total_cmp(&score(a)));
        let Some(&first) = ranked.first() else {
            // A black, white or grey cover gives its average, at a brightness that still shows.
            let brightest = total.iter().copied().fold(0.001, f64::max);
            let lifted = |level: f64| Tone(total.map(|c| c / brightest * level));
            return Colors { primary: lifted(0.42), secondary: lifted(0.3) };
        };
        let apart = |i: usize| i.abs_diff(first).min(HUES - i.abs_diff(first)) >= 2;
        let second = ranked.iter().copied().find(|&i| apart(i)).or_else(|| ranked.get(1).copied()).unwrap_or(first);
        let tone = |i: usize| Tone(bands[i].sum.map(|c| c / bands[i].weight));
        Colors { primary: tone(first), secondary: tone(second) }
    }

    fn of_texture(texture: &gdk::Texture) -> Self {
        /// Samples per side: enough to rank the hues.
        const SIDE: usize = 64;
        let mut downloader = gdk::TextureDownloader::new(texture);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (bytes, stride) = downloader.download_bytes();
        let (width, height) = (texture.width() as usize, texture.height() as usize);
        Self::of((0..SIDE * SIDE).map(|i| {
            let at = (i / SIDE * height / SIDE) * stride + (i % SIDE * width / SIDE) * 4;
            [0, 1, 2].map(|c| f64::from(bytes[at + c]) / 255.0)
        }))
    }
}

/// The colours of a widget with the `cover-tint` class. It loses them when this is dropped.
pub struct Tint {
    widget: glib::WeakRef<gtk::Widget>,
    provider: gtk::CssProvider,
    request: Cell<u64>,
}

impl Tint {
    #[expect(deprecated, reason = "GTK has no non-deprecated per-widget style provider; mirrors dsl::css_with")]
    pub fn new(widget: &impl IsA<gtk::Widget>) -> Rc<Self> {
        add_css(include_str!("cover_tint.css"));
        let provider = gtk::CssProvider::new();
        widget.style_context().add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        Rc::new(Tint { widget: widget.upcast_ref().downgrade(), provider, request: Cell::new(0) })
    }

    /// Takes the colours of `cover`. The previous ones stay until it loads.
    pub fn show(self: &Rc<Self>, cover: &Cover) {
        let request = self.request.get() + 1;
        self.request.set(request);
        let (tint, url) = (Rc::downgrade(self), cover.static_.clone());
        glib::spawn_future_local(async move {
            let colors = match imgutil::fetch(&url).await {
                Some(texture) => api::run(move || Ok::<_, anyhow::Error>(Colors::of_texture(&texture))).await.ok(),
                None => None,
            };
            if let Some(tint) = tint.upgrade().filter(|t| t.request.get() == request) {
                tint.set(colors);
            }
        });
    }

    pub fn clear(&self) {
        self.request.set(self.request.get() + 1);
        self.set(None);
    }

    fn set(&self, colors: Option<Colors>) {
        let Some(widget) = self.widget.upgrade() else { return };
        if let Some(Colors { primary, secondary }) = colors {
            self.provider.load_from_string(&format!(".cover-tint {{ --cover-primary: {}; --cover-secondary: {}; }}", primary.css(), secondary.css()));
            widget.add_css_class("cover-tint");
        } else {
            widget.remove_css_class("cover-tint");
        }
    }
}

impl Drop for Tint {
    #[expect(deprecated, reason = "see Tint::new")]
    fn drop(&mut self) {
        if let Some(widget) = self.widget.upgrade() {
            widget.remove_css_class("cover-tint");
            widget.style_context().remove_provider(&self.provider);
        }
    }
}

/// Colours the page's surroundings, header bar included, from `cover` while the page shows.
pub fn tint_page(page: &impl IsA<gtk::Widget>, cover: Cover) {
    let tint: Rc<RefCell<Option<Rc<Tint>>>> = Rc::default();
    let shown = Rc::clone(&tint);
    page.connect_map(move |page| {
        let Some(surroundings) = page.ancestor(adw::ToolbarView::static_type()) else { return };
        let tint = Tint::new(&surroundings);
        tint.show(&cover);
        shown.replace(Some(tint));
    });
    page.connect_unmap(move |_| drop(tint.take()));
}

#[cfg(test)]
mod tests {
    use super::*;

    const PURPLE: [f64; 3] = [0.35, 0.2, 0.5];
    const SUN: [f64; 3] = [1.0, 0.8, 0.4];

    fn cover(parts: &[([f64; 3], usize)]) -> Colors {
        Colors::of(parts.iter().flat_map(|&(color, n)| std::iter::repeat_n(color, n)))
    }

    #[test]
    fn the_largest_colour_leads_over_a_small_vivid_one() {
        let colors = cover(&[(PURPLE, 70), (SUN, 30)]);
        assert_eq!(colors.primary.css(), "rgb(89,51,128)");
        assert_eq!(colors.secondary.css(), "rgb(255,204,102)");
    }

    #[test]
    fn a_grey_cover_has_no_hue_and_a_black_one_still_shows() {
        let Tone([r, g, b]) = cover(&[([0.1; 3], 50), ([0.9; 3], 50)]).primary;
        assert!((r - g).abs() < 1e-9 && (g - b).abs() < 1e-9);
        let Tone([r, g, b]) = cover(&[([0.04, 0.043, 0.063], 100)]).primary;
        assert!((b - 0.42).abs() < 1e-9 && b > r && b > g);
        assert_eq!(cover(&[([0.0; 3], 100)]).primary.css(), "rgb(0,0,0)");
    }
}
