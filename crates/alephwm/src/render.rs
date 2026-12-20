//! What a screen shows, as render elements in the backend frame's physical pixels.

use aleph_core::VisibleKind;
use smithay::backend::renderer::element::solid::{SolidColorBuffer, SolidColorRenderElement};
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::utils::{CropRenderElement, RescaleRenderElement};
use smithay::backend::renderer::element::{AsRenderElements, Kind, render_elements};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::layer_map_for_output;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::utils::{Physical, Point, Scale};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;

use crate::state::{Aleph, Screen, Win};
use aleph_core::World;

render_elements! {
    pub ScreenElement<=GlesRenderer>;
    Surface = CropRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>,
    Solid = CropRenderElement<SolidColorRenderElement>,
}

const CANVAS: [f32; 4] = [0.09, 0.09, 0.11, 1.0];
const UNPLUGGED: [f32; 4] = [0.03, 0.03, 0.03, 1.0];

type Surf = WaylandSurfaceRenderElement<GlesRenderer>;

impl Aleph {
    /// Updates border and background buffers before drawing (they need `&mut`).
    pub fn prepare_frame(&mut self) {
        let deco = self.config().decorations.clone();
        let focused = self.world.focused();
        for i in 0..self.screens.len() {
            let screen = &mut self.screens[i];
            let color = if screen.plugged() { CANVAS } else { UNPLUGGED };
            screen.background.update(screen.region.size.to_logical(1), color);
            let (id, s) = (screen.id, screen.scale);
            for v in self.world.visible_windows(id) {
                let Some(w) = self.world.window(v.window) else { continue };
                let bw = w.props.border_width.unwrap_or(deco.border_width);
                let urgent = w.urgent;
                let Some(win) = self.windows.iter_mut().find(|x| x.id == v.window) else { continue };
                if v.kind == VisibleKind::Fullscreen || bw <= 0.0 {
                    for b in &mut win.borders {
                        b.update((0, 0), [0.0; 4]);
                    }
                    continue;
                }
                let c = if urgent {
                    deco.border_color_urgent
                } else if Some(v.window) == focused {
                    deco.border_color_focused
                } else {
                    deco.border_color
                };
                let color = [c.r * c.a, c.g * c.a, c.b * c.a, c.a];
                for (b, r) in win.borders.iter_mut().zip(border_rects(v.rect, bw)) {
                    let size = ((r.w * s).round() as i32, (r.h * s).round() as i32);
                    b.update(size, color);
                }
            }
        }
    }
}

/// What drawing needs, borrowed apart from the backend that draws.
pub struct SceneRef<'a> {
    pub world: &'a World,
    pub windows: &'a [Win],
    pub screens: &'a [Screen],
    pub cursor: &'a CursorImageStatus,
}

impl SceneRef<'_> {
    fn win(&self, id: aleph_core::WindowId) -> Option<&Win> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// Everything one screen shows, front to back.
    pub fn elements(&self, renderer: &mut GlesRenderer, index: usize) -> Vec<ScreenElement> {
        let screen = &self.screens[index];
        let region = screen.region;
        let s = screen.scale;
        let mut out: Vec<ScreenElement> = Vec::new();
        let crop_solid = |e: SolidColorRenderElement, out: &mut Vec<ScreenElement>| {
            if let Some(e) = CropRenderElement::from_element(e, Scale::from(1.0), region) {
                out.push(ScreenElement::Solid(e));
            }
        };
        if !screen.plugged() {
            crop_solid(solid(&screen.background, region.loc), &mut out);
            return out;
        }
        let at = |x: f64, y: f64| -> Point<i32, Physical> {
            Point::from((region.loc.x + (x * s).round() as i32, region.loc.y + (y * s).round() as i32))
        };
        let push_surfaces = |elems: Vec<Surf>, origin: Point<i32, Physical>, k: f64, out: &mut Vec<ScreenElement>| {
            for e in elems {
                let e = RescaleRenderElement::from_element(e, origin, k);
                if let Some(e) = CropRenderElement::from_element(e, Scale::from(1.0), region) {
                    out.push(ScreenElement::Surface(e));
                }
            }
        };

        // the pointer, when an app draws it
        if let CursorImageStatus::Surface(surface) = &self.cursor
            && let Some((o, p)) = self.world.pointer()
            && o == screen.id
        {
            let hotspot = with_states(surface, |states| {
                states.data_map.get::<CursorImageSurfaceData>().map(|d| d.lock().unwrap().hotspot).unwrap_or_default()
            });
            let origin = at(p.x - hotspot.x as f64, p.y - hotspot.y as f64);
            let elems: Vec<Surf> =
                render_elements_from_surface_tree(renderer, surface, origin, Scale::from(1.0), 1.0, Kind::Cursor);
            push_surfaces(elems, origin, s, &mut out);
        }

        let map = layer_map_for_output(&screen.output);
        let layers = |layer: Layer, renderer: &mut GlesRenderer, out: &mut Vec<ScreenElement>| {
            for l in map.layers_on(layer).rev() {
                let Some(geo) = map.layer_geometry(l) else { continue };
                let origin = at(geo.loc.x as f64, geo.loc.y as f64);
                let elems: Vec<Surf> = l.render_elements(renderer, origin, Scale::from(1.0), 1.0);
                push_surfaces(elems, origin, s, out);
            }
        };

        let visible = self.world.visible_windows(screen.id);
        let fullscreen = visible.iter().any(|v| v.kind == VisibleKind::Fullscreen);
        let windows = |renderer: &mut GlesRenderer, out: &mut Vec<ScreenElement>| {
            for v in visible.iter().rev() {
                let Some(win) = self.win(v.window) else { continue };
                let alpha = self.world.window(v.window).map_or(1.0, |w| w.props.opacity) as f32;
                let geo = win.window.geometry();
                let origin = at(v.rect.x - geo.loc.x as f64 * v.zoom, v.rect.y - geo.loc.y as f64 * v.zoom);
                let elems: Vec<Surf> = win.window.render_elements(renderer, origin, Scale::from(1.0), alpha);
                push_surfaces(elems, origin, s * v.zoom, out);
                if v.kind != VisibleKind::Fullscreen {
                    let bw = self
                        .world
                        .window(v.window)
                        .and_then(|w| w.props.border_width)
                        .unwrap_or(self.world.config().decorations.border_width);
                    if bw > 0.0 {
                        for (b, r) in win.borders.iter().zip(border_rects(v.rect, bw)) {
                            crop_solid(solid(b, at(r.x, r.y)), out);
                        }
                    }
                }
            }
        };

        layers(Layer::Overlay, renderer, &mut out);
        if fullscreen {
            windows(renderer, &mut out);
            layers(Layer::Top, renderer, &mut out);
        } else {
            layers(Layer::Top, renderer, &mut out);
            windows(renderer, &mut out);
        }
        layers(Layer::Bottom, renderer, &mut out);
        layers(Layer::Background, renderer, &mut out);
        crop_solid(solid(&screen.background, region.loc), &mut out);
        out
    }
}

fn solid(buffer: &SolidColorBuffer, loc: Point<i32, Physical>) -> SolidColorRenderElement {
    SolidColorRenderElement::from_buffer(buffer, loc, Scale::from(1.0), 1.0, Kind::Unspecified)
}

/// Top, bottom, left and right bars around a rectangle (screen coordinates).
fn border_rects(r: aleph_core::Rect, bw: f64) -> [aleph_core::Rect; 4] {
    use aleph_core::Rect;
    [
        Rect::new(r.x - bw, r.y - bw, r.w + 2.0 * bw, bw),
        Rect::new(r.x - bw, r.y + r.h, r.w + 2.0 * bw, bw),
        Rect::new(r.x - bw, r.y, bw, r.h),
        Rect::new(r.x + r.w, r.y, bw, r.h),
    ]
}
