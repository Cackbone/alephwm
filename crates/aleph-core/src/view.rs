//! Views: which part of a canvas a screen shows, and the animation between two views.

use std::time::Duration;

use crate::geom::{Insets, Point, Rect, Size};

/// The canvas point at the centre of the screen, and the zoom (screen pixels per canvas
/// pixel). Position and zoom always change together, as one value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub center: Point,
    pub zoom: f64,
}

/// A view applied to a screen of a given logical size.
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub view: View,
    pub size: Size,
    pub insets: Insets,
}

impl View {
    pub const fn new(center: Point, zoom: f64) -> View {
        View { center, zoom }
    }

    pub fn approx_eq(&self, o: &View) -> bool {
        self.center.distance2(o.center) < 0.25 && (self.zoom / o.zoom - 1.0).abs() < 1e-6
    }
}

impl Viewport {
    pub fn new(view: View, size: Size, insets: Insets) -> Viewport {
        Viewport { view, size, insets }
    }

    /// Canvas point shown at screen point `p` (relative to the screen's top-left corner).
    pub fn to_canvas(&self, p: Point) -> Point {
        Point::new(
            self.view.center.x + (p.x - self.size.w / 2.0) / self.view.zoom,
            self.view.center.y + (p.y - self.size.h / 2.0) / self.view.zoom,
        )
    }

    /// Screen point where canvas point `p` is shown.
    pub fn to_screen(&self, p: Point) -> Point {
        Point::new(
            (p.x - self.view.center.x) * self.view.zoom + self.size.w / 2.0,
            (p.y - self.view.center.y) * self.view.zoom + self.size.h / 2.0,
        )
    }

    pub fn rect_to_screen(&self, r: &Rect) -> Rect {
        let o = self.to_screen(r.origin());
        Rect::new(o.x, o.y, r.w * self.view.zoom, r.h * self.view.zoom)
    }

    pub fn rect_to_canvas(&self, r: &Rect) -> Rect {
        let o = self.to_canvas(r.origin());
        Rect::new(o.x, o.y, r.w / self.view.zoom, r.h / self.view.zoom)
    }

    /// The whole screen, in screen coordinates.
    pub fn screen_rect(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.w, self.size.h)
    }

    /// The part of the screen left for windows, in screen coordinates.
    pub fn usable_screen(&self) -> Rect {
        let i = self.insets;
        Rect::new(i.left, i.top, (self.size.w - i.left - i.right).max(1.0), (self.size.h - i.top - i.bottom).max(1.0))
    }

    /// The part of the canvas visible on the whole screen.
    pub fn visible_canvas(&self) -> Rect {
        self.rect_to_canvas(&self.screen_rect())
    }

    /// The part of the canvas visible in the usable area.
    pub fn usable_canvas(&self) -> Rect {
        self.rect_to_canvas(&self.usable_screen())
    }

    /// The view, at the same zoom, that shows canvas point `p` at the centre of the usable
    /// area.
    pub fn centered_on(&self, p: Point) -> View {
        self.centered_on_zoom(p, self.view.zoom)
    }

    /// The view, at zoom `zoom`, that shows canvas point `p` at the centre of the usable
    /// area.
    pub fn centered_on_zoom(&self, p: Point, zoom: f64) -> View {
        let u = self.usable_screen().center();
        View::new(Point::new(p.x - (u.x - self.size.w / 2.0) / zoom, p.y - (u.y - self.size.h / 2.0) / zoom), zoom)
    }

    /// The view at zoom `zoom` keeping the canvas point under screen point `anchor` in place.
    pub fn zoomed_at(&self, anchor: Point, zoom: f64) -> View {
        let c = self.to_canvas(anchor);
        View::new(
            Point::new(c.x - (anchor.x - self.size.w / 2.0) / zoom, c.y - (anchor.y - self.size.h / 2.0) / zoom),
            zoom,
        )
    }

    /// The smallest pan, at the same zoom, that shows canvas rect `r` whole inside the
    /// usable area with `margin` screen pixels around it. A rect too big to fit is centred
    /// on that axis.
    pub fn reveal(&self, r: &Rect, margin: f64) -> View {
        let z = self.view.zoom;
        let u = self.usable_canvas();
        let m = margin / z;
        let axis = |lo: f64, hi: f64, ulo: f64, uhi: f64| -> f64 {
            if hi - lo + 2.0 * m >= uhi - ulo {
                (lo + hi) / 2.0 - (ulo + uhi) / 2.0
            } else if lo - m < ulo {
                lo - m - ulo
            } else if hi + m > uhi {
                hi + m - uhi
            } else {
                0.0
            }
        };
        let dx = axis(r.x, r.right(), u.x, u.right());
        let dy = axis(r.y, r.bottom(), u.y, u.bottom());
        View::new(Point::new(self.view.center.x + dx, self.view.center.y + dy), z)
    }

    /// The view that frames canvas rect `r` inside the usable area, with `padding` screen
    /// pixels around it, at a zoom no higher than `max_zoom`.
    pub fn framing(&self, r: &Rect, padding: f64, max_zoom: f64, min_zoom: f64) -> View {
        let u = self.usable_screen();
        let zx = (u.w - padding).max(1.0) / r.w.max(1.0);
        let zy = (u.h - padding).max(1.0) / r.h.max(1.0);
        let zoom = zx.min(zy).min(max_zoom).max(min_zoom);
        self.centered_on_zoom(r.center(), zoom)
    }

    /// At zoom 1, moves the view by less than a pixel so canvas pixels land on whole
    /// physical pixels and text stays sharp.
    pub fn pixel_aligned(&self, scale: f64) -> View {
        if (self.view.zoom - 1.0).abs() > 1e-9 || scale <= 0.0 {
            return self.view;
        }
        let align = |c: f64, half: f64| half - ((half - c) * scale).round() / scale;
        View::new(
            Point::new(align(self.view.center.x, self.size.w / 2.0), align(self.view.center.y, self.size.h / 2.0)),
            self.view.zoom,
        )
    }
}

/// A view moving from one place to another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewAnim {
    pub from: View,
    pub to: View,
    pub start: Duration,
    pub duration: Duration,
}

impl ViewAnim {
    /// The view shown at time `now`.
    pub fn at(&self, now: Duration) -> View {
        let t = self.progress(now);
        let e = 1.0 - (1.0 - t).powi(3);
        let lerp = |a: f64, b: f64| a + (b - a) * e;
        View::new(
            Point::new(lerp(self.from.center.x, self.to.center.x), lerp(self.from.center.y, self.to.center.y)),
            self.from.zoom * (self.to.zoom / self.from.zoom).powf(e),
        )
    }

    pub fn progress(&self, now: Duration) -> f64 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_sub(self.start).as_secs_f64() / self.duration.as_secs_f64()).clamp(0.0, 1.0)
    }

    pub fn done(&self, now: Duration) -> bool {
        self.progress(now) >= 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(view: View) -> Viewport {
        Viewport::new(view, Size::new(1000.0, 800.0), Insets { top: 50.0, ..Insets::default() })
    }

    #[test]
    fn screen_and_canvas_round_trip() {
        let v = vp(View::new(Point::new(100.0, -40.0), 0.5));
        let p = Point::new(123.0, 456.0);
        let back = v.to_screen(v.to_canvas(p));
        assert!((back.x - p.x).abs() < 1e-9 && (back.y - p.y).abs() < 1e-9);
    }

    #[test]
    fn centring_uses_the_usable_area() {
        let v = vp(View::new(Point::new(0.0, 0.0), 1.0));
        let target = Point::new(500.0, 500.0);
        let centred = vp(v.centered_on(target));
        let s = centred.to_screen(target);
        assert_eq!((s.x, s.y), (500.0, 425.0));
    }

    #[test]
    fn zooming_keeps_the_anchor_in_place() {
        let v = vp(View::new(Point::new(10.0, 20.0), 1.0));
        let anchor = Point::new(200.0, 300.0);
        let before = v.to_canvas(anchor);
        let after = vp(v.zoomed_at(anchor, 2.0)).to_canvas(anchor);
        assert!(before.distance2(after) < 1e-12);
    }

    #[test]
    fn reveal_moves_as_little_as_possible() {
        let v = vp(View::new(Point::new(0.0, 0.0), 1.0));
        // usable canvas: x -500..500, y -350..400
        let r = Rect::new(480.0, 0.0, 100.0, 100.0);
        let moved = v.reveal(&r, 20.0);
        assert_eq!(moved.center, Point::new(100.0, 0.0));
        assert_eq!(v.reveal(&Rect::new(0.0, 0.0, 10.0, 10.0), 20.0).center, Point::new(0.0, 0.0));
    }
}
