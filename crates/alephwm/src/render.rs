//! What a screen shows, as render elements in the backend frame's physical pixels.

use aleph_core::VisibleKind;
use smithay::backend::renderer::element::solid::{SolidColorBuffer, SolidColorRenderElement};
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::utils::{CropRenderElement, RescaleRenderElement};
use smithay::backend::renderer::element::{AsRenderElements, Id, Kind, render_elements};
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::backend::renderer::gles::{GlesPixelProgram, GlesRenderer, Uniform, UniformName, UniformType};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::layer_map_for_output;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;

use crate::state::{Aleph, Screen, Win};
use aleph_core::World;

render_elements! {
    pub ScreenElement<=GlesRenderer>;
    Surface = CropRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>,
    Solid = CropRenderElement<SolidColorRenderElement>,
    Grid = PixelShaderElement,
    Cursor = smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement<GlesRenderer>,
    Closing = CropRenderElement<smithay::backend::renderer::element::texture::TextureRenderElement<smithay::backend::renderer::gles::GlesTexture>>,
    Blur = smithay::backend::renderer::gles::element::TextureShaderElement,
}

/// Blur behind a panel: the picture under it, drawn at a quarter size, sampled around
/// each point and cut to rounded corners.
const BLUR_SHADER: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;
uniform vec2 texel;
uniform vec2 size;
uniform float radius;

void main() {
    vec4 sum = vec4(0.0);
    float total = 0.0;
    for (int x = -3; x <= 3; x++) {
        for (int y = -3; y <= 3; y++) {
            float w = exp(-float(x * x + y * y) / 8.0);
            sum += texture2D(tex, v_coords + vec2(float(x), float(y)) * texel * 1.5) * w;
            total += w;
        }
    }
    vec4 color = vec4((sum / total).rgb, 1.0);
    // rounded corners
    vec2 p = v_coords * size;
    vec2 q = abs(p - size * 0.5) - (size * 0.5 - vec2(radius));
    float d = length(max(q, 0.0)) - radius;
    float inside = clamp(0.5 - d, 0.0, 1.0);
    gl_FragColor = color * alpha * inside;
}
"#;

struct BlurProgram(smithay::backend::renderer::gles::GlesTexProgram);

/// The blur shader, compiled once per renderer; `None` if it doesn't compile.
fn blur_program(renderer: &mut GlesRenderer) -> Option<smithay::backend::renderer::gles::GlesTexProgram> {
    if let Some(p) = renderer.egl_context().user_data().get::<BlurProgram>() {
        return Some(p.0.clone());
    }
    let uniforms = [
        UniformName::new("texel", UniformType::_2f),
        UniformName::new("size", UniformType::_2f),
        UniformName::new("radius", UniformType::_1f),
    ];
    let program = renderer
        .compile_custom_texture_shader(BLUR_SHADER, &uniforms)
        .inspect_err(|e| tracing::warn!("blur shader: {e}"))
        .ok()?;
    renderer.egl_context().user_data().insert_if_missing(|| BlurProgram(program.clone()));
    Some(program)
}

/// The blur under a panel at `rect` (frame pixels), made from `below` (the elements under
/// it, top first).
fn blur_behind(
    renderer: &mut GlesRenderer,
    below: &[ScreenElement],
    rect: Rectangle<i32, Physical>,
    radius: f64,
) -> Option<ScreenElement> {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::element::texture::{TextureBuffer, TextureRenderElement};
    use smithay::backend::renderer::element::{Element, RenderElement};
    use smithay::backend::renderer::gles::GlesTexture;
    use smithay::backend::renderer::gles::element::TextureShaderElement;
    use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer};
    use smithay::utils::Transform;

    const DOWN: f64 = 4.0;
    let program = blur_program(renderer)?;
    let (w, h) =
        (((rect.size.w as f64 / DOWN).ceil() as i32).max(1), ((rect.size.h as f64 / DOWN).ceil() as i32).max(1));
    let size: Size<i32, Physical> = Size::from((w, h));
    let mut texture: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, size.to_logical(1).to_buffer(1, Transform::Normal)).ok()?;
    {
        let mut fb = renderer.bind(&mut texture).ok()?;
        let mut frame = renderer.render(&mut fb, size, Transform::Normal).ok()?;
        frame.clear([0.0, 0.0, 0.0, 1.0].into(), &[Rectangle::from_size(size)]).ok()?;
        for e in below.iter().rev() {
            let geo = e.geometry(Scale::from(1.0));
            if geo.intersection(rect).is_none() {
                continue;
            }
            let x = ((geo.loc.x - rect.loc.x) as f64 / DOWN).floor() as i32;
            let y = ((geo.loc.y - rect.loc.y) as f64 / DOWN).floor() as i32;
            let dst = Rectangle::new(
                Point::from((x, y)),
                Size::from((((geo.size.w as f64) / DOWN).ceil() as i32, ((geo.size.h as f64) / DOWN).ceil() as i32)),
            );
            let damage = [Rectangle::from_size(dst.size)];
            if e.draw(&mut frame, e.src(), dst, &damage, &[], None).is_err() {
                return None;
            }
        }
        let _ = frame.finish().ok()?;
    }
    let buffer = TextureBuffer::from_texture(renderer, texture, 1, Transform::Normal, None);
    // the whole small texture, stretched over the panel
    let inner = TextureRenderElement::from_texture_buffer(
        rect.loc.to_f64(),
        &buffer,
        None,
        Some(Rectangle::from_size(Size::<f64, Logical>::from((w as f64, h as f64)))),
        Some(Size::<i32, Logical>::from((rect.size.w, rect.size.h))),
        Kind::Unspecified,
    );
    let uniforms = vec![
        Uniform::new("texel", [1.0 / w as f32, 1.0 / h as f32]),
        Uniform::new("size", [rect.size.w as f32, rect.size.h as f32]),
        Uniform::new("radius", radius as f32),
    ];
    Some(ScreenElement::Blur(TextureShaderElement::new(inner, program, uniforms)))
}

/// The empty canvas.
const CANVAS: [f32; 4] = [0.09, 0.09, 0.11, 1.0];
/// A locked screen, around (or instead of) the lock surface.
const LOCKED: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// A screen that is unplugged.
const UNPLUGGED: [f32; 4] = [0.13, 0.13, 0.15, 1.0];
/// The frame around and between screens (a window holding several).
pub const BACKDROP: [f32; 4] = [0.22, 0.22, 0.25, 1.0];
/// Canvas units between the grid's dots at the closest; further apart when zoomed out.
const GRID_SPACING: f64 = 40.0;

/// Dots on the canvas, moving with it, so panning and zooming show on an empty desktop.
const GRID_SHADER: &str = r#"
precision highp float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
// canvas point at the area's top-left, modulo `spacing`
uniform vec2 origin;
// canvas units per pixel
uniform float step;
// canvas units between dots
uniform float spacing;

void main() {
    vec2 canvas = origin + v_coords * size * step;
    vec2 cell = canvas / spacing;
    vec2 off = (cell - floor(cell + 0.5)) * spacing / step;
    float dot = 1.0 - smoothstep(0.9, 1.7, length(off));
    vec3 color = mix(vec3(0.09, 0.09, 0.11), vec3(0.27, 0.27, 0.32), dot);
    vec4 c = vec4(color, 1.0) * alpha;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        c = vec4(0.0, 0.2, 0.0, 0.2) + c * 0.8;
#endif
    gl_FragColor = c;
}
"#;

/// The grid's shader; `None` (a plain canvas) if it doesn't compile.
pub fn compile_grid(renderer: &mut GlesRenderer) -> Option<GlesPixelProgram> {
    let uniforms = [
        UniformName::new("origin", UniformType::_2f),
        UniformName::new("step", UniformType::_1f),
        UniformName::new("spacing", UniformType::_1f),
    ];
    renderer
        .compile_custom_pixel_shader(GRID_SHADER, &uniforms)
        .inspect_err(|e| tracing::warn!("canvas grid shader: {e}"))
        .ok()
}

type Surf = WaylandSurfaceRenderElement<GlesRenderer>;

impl Aleph {
    /// Updates border and background buffers before drawing (they need `&mut`).
    pub fn prepare_frame(&mut self) {
        self.frame_prepared = true;
        let now = self.world.now();
        for s in &mut self.screens {
            s.closing.retain(|c| c.progress(now) < 1.0);
        }
        let locked = self.world.is_locked();
        if locked {
            self.lock.drawn = true;
        }
        let deco = self.config().decorations.clone();
        let focused = self.world.focused();
        for i in 0..self.screens.len() {
            let screen = &mut self.screens[i];
            let color = if locked {
                LOCKED
            } else if screen.plugged() {
                CANVAS
            } else {
                UNPLUGGED
            };
            screen.background.update(screen.region.size.to_logical(1), color);
            let (id, s) = (screen.id, screen.draw);
            if let (Some(program), Some(vp)) = (&self.grid_program, self.world.viewport(id)) {
                let step = 1.0 / (s * vp.view.zoom);
                let mut spacing = GRID_SPACING;
                while spacing / step < 14.0 {
                    spacing *= 4.0;
                }
                let origin = vp.to_canvas(aleph_core::Point::new(0.0, 0.0));
                let key = [
                    origin.x.rem_euclid(spacing) as f32,
                    origin.y.rem_euclid(spacing) as f32,
                    step as f32,
                    spacing as f32,
                ];
                let r = screen.region;
                let area = Rectangle::<i32, Logical>::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into());
                let opaque = Some(vec![Rectangle::from_size(area.size)]);
                let uniforms = || {
                    vec![
                        Uniform::new("origin", (key[0], key[1])),
                        Uniform::new("step", key[2]),
                        Uniform::new("spacing", key[3]),
                    ]
                };
                match &mut screen.grid {
                    Some((e, last)) => {
                        e.resize(area, opaque);
                        if *last != key {
                            e.update_uniforms(uniforms());
                            *last = key;
                        }
                    }
                    None => {
                        let e =
                            PixelShaderElement::new(program.clone(), area, opaque, 1.0, uniforms(), Kind::Unspecified);
                        screen.grid = Some((e, key));
                    }
                }
            }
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
        self.elements_for(renderer, index, false)
    }

    /// The screen's elements; for a capture (`capture`), windows and layers whose rules
    /// say so are hidden: windows drawn as a dark block, layers left out.
    pub fn elements_for(&self, renderer: &mut GlesRenderer, index: usize, capture: bool) -> Vec<ScreenElement> {
        let screen = &self.screens[index];
        let region = screen.region;
        let s = screen.draw;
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

        if self.world.is_locked() {
            if let Some(surface) = crate::lock::lock_surface(&screen.output) {
                let origin = region.loc;
                let elems: Vec<Surf> = render_elements_from_surface_tree(
                    renderer,
                    &surface,
                    origin,
                    Scale::from(1.0),
                    1.0,
                    Kind::Unspecified,
                );
                push_surfaces(elems, origin, s, &mut out);
            }
            crop_solid(solid(&screen.background, region.loc), &mut out);
            return out;
        }

        let map = layer_map_for_output(&screen.output);
        // panels to blur behind: where in `out` (just under the panel), where, corner radius
        let mut blurs: Vec<(usize, Rectangle<i32, Physical>, f64)> = Vec::new();
        let layers = |layer: Layer,
                      renderer: &mut GlesRenderer,
                      out: &mut Vec<ScreenElement>,
                      blurs: &mut Vec<(usize, Rectangle<i32, Physical>, f64)>| {
            for l in map.layers_on(layer).rev() {
                let Some(geo) = map.layer_geometry(l) else { continue };
                let rule = self
                    .world
                    .config()
                    .layer_rules
                    .iter()
                    .filter(|r| r.namespace.matches(l.namespace()))
                    .fold((None, None), |(b, c), r| (r.blur.or(b), r.corner_radius.or(c)));
                if capture
                    && self
                        .world
                        .config()
                        .layer_rules
                        .iter()
                        .any(|r| r.hide_from_capture == Some(true) && r.namespace.matches(l.namespace()))
                {
                    continue;
                }
                let origin = at(geo.loc.x as f64, geo.loc.y as f64);
                let elems: Vec<Surf> = l.render_elements(renderer, origin, Scale::from(1.0), 1.0);
                push_surfaces(elems, origin, s, out);
                if rule.0 == Some(true) {
                    let size =
                        Size::from(((geo.size.w as f64 * s).round() as i32, (geo.size.h as f64 * s).round() as i32));
                    blurs.push((out.len(), Rectangle::new(origin, size), rule.1.unwrap_or(0.0) * s));
                }
            }
        };

        let visible = self.world.visible_windows(screen.id);
        let fullscreen = visible.iter().any(|v| v.kind == VisibleKind::Fullscreen);
        let windows = |renderer: &mut GlesRenderer, out: &mut Vec<ScreenElement>| {
            for v in visible.iter().rev() {
                let Some(win) = self.win(v.window) else { continue };
                let alpha = (self.world.window(v.window).map_or(1.0, |w| w.props.opacity) * v.alpha) as f32;
                let geo = win.window.geometry();
                let origin = at(v.rect.x - geo.loc.x as f64 * v.zoom, v.rect.y - geo.loc.y as f64 * v.zoom);
                if capture && self.world.window(v.window).is_some_and(|w| w.props.hide_from_capture) {
                    let size = Size::from(((v.rect.w * s).round() as i32, (v.rect.h * s).round() as i32));
                    let block = Rectangle::new(at(v.rect.x, v.rect.y), size);
                    let color = [0.05 * v.alpha as f32, 0.05 * v.alpha as f32, 0.07 * v.alpha as f32, v.alpha as f32];
                    let e = SolidColorRenderElement::new(
                        Id::new(),
                        block,
                        CommitCounter::default(),
                        color,
                        Kind::Unspecified,
                    );
                    crop_solid(e, out);
                } else {
                    let elems: Vec<Surf> = win.window.render_elements(renderer, origin, Scale::from(1.0), alpha);
                    push_surfaces(elems, origin, s * v.zoom, out);
                }
                if v.kind != VisibleKind::Fullscreen {
                    let bw = self
                        .world
                        .window(v.window)
                        .and_then(|w| w.props.border_width)
                        .unwrap_or(self.world.config().decorations.border_width);
                    if bw > 0.0 {
                        for (b, r) in win.borders.iter().zip(border_rects(v.rect, bw)) {
                            let e = SolidColorRenderElement::from_buffer(
                                b,
                                at(r.x, r.y),
                                Scale::from(1.0),
                                v.alpha as f32,
                                Kind::Unspecified,
                            );
                            crop_solid(e, out);
                        }
                    }
                }
            }
        };

        // windows that just closed, fading out above the others
        let closing = |out: &mut Vec<ScreenElement>| {
            let now = self.world.now();
            for c in screen.closing.iter().rev() {
                let e = 1.0 - (1.0 - c.progress(now)).powi(3);
                let k = 1.0 - 0.1 * e;
                let r = aleph_core::Rect::centered(c.rect.center(), aleph_core::Size::new(c.rect.w * k, c.rect.h * k));
                let loc = at(r.x, r.y).to_f64();
                let size = Size::from(((r.w * s).round() as i32, (r.h * s).round() as i32));
                let t = smithay::backend::renderer::element::texture::TextureRenderElement::from_texture_buffer(
                    loc,
                    &c.texture,
                    Some((1.0 - e) as f32),
                    None,
                    Some(size),
                    Kind::Unspecified,
                );
                if let Some(t) = CropRenderElement::from_element(t, Scale::from(1.0), region) {
                    out.push(ScreenElement::Closing(t));
                }
            }
        };
        layers(Layer::Overlay, renderer, &mut out, &mut blurs);
        if fullscreen {
            closing(&mut out);
            windows(renderer, &mut out);
            layers(Layer::Top, renderer, &mut out, &mut blurs);
        } else {
            layers(Layer::Top, renderer, &mut out, &mut blurs);
            closing(&mut out);
            windows(renderer, &mut out);
        }
        layers(Layer::Bottom, renderer, &mut out, &mut blurs);
        layers(Layer::Background, renderer, &mut out, &mut blurs);
        if let Some((grid, _)) = &screen.grid {
            out.push(ScreenElement::Grid(grid.clone()));
        }
        crop_solid(solid(&screen.background, region.loc), &mut out);
        // from the bottom-most panel up, so the indices stay right
        for (i, rect, radius) in blurs.into_iter().rev() {
            if let Some(e) = blur_behind(renderer, &out[i..], rect, radius) {
                out.insert(i, e);
            }
        }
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
