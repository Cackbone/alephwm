//! Where frames go and input comes from. Only the nested backend (a window in another
//! session) exists so far.

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::WinitGraphicsBackend;
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::winit::dpi::PhysicalPosition;
use std::time::Duration;

use aleph_config::Config;
use aleph_core::OutputIdentity;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::element::solid::SolidColorBuffer;
use smithay::backend::renderer::{ImportDma, ImportMemWl};
use smithay::desktop::layer_map_for_output;
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;

use crate::state::{Aleph, Screen};

pub enum Backend {
    Nested(Box<Nested>),
    Headless(Box<crate::headless::Headless>),
    Udev(Box<crate::udev::Udev>),
}

/// A screen to create: its name, where it is drawn at full size and where it sits in the
/// layout.
pub struct Placed {
    pub name: String,
    pub region: Rectangle<i32, Physical>,
    pub layout: aleph_core::Rect,
    pub scale: f64,
}

/// Space between screens drawn side by side, in frame pixels.
const GAP: i32 = 16;

/// The nested screens of the configuration side by side, tops aligned, a gap apart; and
/// the size of the frame holding them all at full size. `density` multiplies every
/// screen's scale: the host's scale for the window, so apps draw at the pixel density the
/// window is shown at.
pub fn place_screens(config: &Config, density: f64) -> (Vec<Placed>, Size<i32, Physical>) {
    let mut specs: Vec<(String, f64, f64, f64)> = config
        .nested
        .outputs
        .iter()
        .map(|o| (o.name.clone(), o.size[0] as f64, o.size[1] as f64, o.scale * density))
        .collect();
    if specs.is_empty() {
        specs.push(("nested-1".into(), 1280.0, 800.0, density));
    }
    let mut placed: Vec<Placed> = Vec::new();
    let (mut x, mut lx, mut height) = (0, 0.0, 0);
    for (name, w, h, scale) in specs {
        let pw = (w * scale).round() as i32;
        let ph = (h * scale).round() as i32;
        placed.push(Placed {
            name,
            region: Rectangle::new((x, 0).into(), (pw, ph).into()),
            layout: aleph_core::Rect::new(lx, 0.0, w, h),
            scale,
        });
        x += pw + GAP;
        lx += w;
        height = height.max(ph);
    }
    (placed, (x - GAP, height).into())
}

pub struct Nested {
    pub graphics: WinitGraphicsBackend<GlesRenderer>,
    pub damage: OutputDamageTracker,
    /// The frame holding all the screens.
    pub size: Size<i32, Physical>,
    /// The host's cursor as last set, to avoid setting it every frame.
    pub host_cursor: Option<String>,
}

impl Backend {
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Backend::Nested(n) => n.graphics.renderer(),
            Backend::Headless(h) => &mut h.renderer,
            Backend::Udev(u) => &mut u.renderer,
        }
    }

    pub fn request_redraw(&self) {
        match self {
            Backend::Nested(n) => n.graphics.window().request_redraw(),
            Backend::Headless(_) | Backend::Udev(_) => {}
        }
    }

    /// Moves the host's pointer too, where the host allows it.
    pub fn warp_host_cursor(&mut self, origin: Point<i32, Physical>, scale: f64, at: aleph_core::Point) {
        match self {
            Backend::Nested(n) => {
                let x = origin.x as f64 + at.x * scale;
                let y = origin.y as f64 + at.y * scale;
                let _ = n.graphics.window().set_cursor_position(PhysicalPosition::new(x, y).into());
            }
            Backend::Headless(_) | Backend::Udev(_) => {}
        }
    }

    /// Shows the cursor an app asked for (the host draws named cursors).
    pub fn set_cursor(&mut self, status: &CursorImageStatus) {
        match self {
            Backend::Nested(n) => {
                let want = match status {
                    CursorImageStatus::Hidden | CursorImageStatus::Surface(_) => "hidden".to_string(),
                    CursorImageStatus::Named(icon) => icon.name().to_string(),
                };
                if n.host_cursor.as_deref() == Some(want.as_str()) {
                    return;
                }
                let window = n.graphics.window();
                match status {
                    CursorImageStatus::Named(icon) => {
                        window.set_cursor_visible(true);
                        window.set_cursor((*icon).into());
                    }
                    _ => window.set_cursor_visible(false),
                }
                n.host_cursor = Some(want);
            }
            // on real screens the pointer is drawn with the frame
            Backend::Headless(_) | Backend::Udev(_) => {}
        }
    }
}

impl Aleph {
    /// Buffer formats the renderer takes, for shared-memory and GPU buffers.
    pub fn init_buffers(&mut self) {
        let formats = self.backend.renderer().shm_formats().collect::<Vec<_>>();
        self.shm_state.update_formats(formats);
        self.grid_program = crate::render::compile_grid(self.backend.renderer());
        let renderer = self.backend.renderer();
        let formats = renderer.dmabuf_formats();
        // telling clients which GPU renders lets them (Xwayland included) use it too
        let device = EGLDevice::device_for_display(renderer.egl_context().display())
            .ok()
            .and_then(|d| d.render_device_path().ok())
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| std::os::unix::fs::MetadataExt::rdev(&m));
        let feedback = device.and_then(|dev| DmabufFeedbackBuilder::new(dev, formats.clone()).build().ok());
        self.dmabuf_global = Some(match feedback {
            Some(feedback) => self.dmabuf_state.create_global_with_default_feedback::<Aleph>(&self.dh, &feedback),
            None => self.dmabuf_state.create_global::<Aleph>(&self.dh, formats),
        });
    }

    /// Creates the screens: Wayland outputs for clients and outputs of the World.
    pub fn add_screens(&mut self, placed: Vec<Placed>) {
        for p in placed {
            let output = Output::new(
                p.name.clone(),
                PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "AlephWM".into(),
                    model: "virtual".into(),
                    serial_number: p.name.clone(),
                },
            );
            let mode = Mode { size: p.region.size, refresh: 60_000 };
            output.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                Some(Scale::Fractional(p.scale)),
                Some((p.layout.x as i32, p.layout.y as i32).into()),
            );
            output.set_preferred(mode);
            let global = output.create_global::<Aleph>(&self.dh);
            let identity = OutputIdentity {
                connector: p.name.clone(),
                make: "AlephWM".into(),
                model: "virtual".into(),
                serial: p.name.clone(),
            };
            let id = self.world.output_connected(identity.clone(), p.layout, p.scale);
            self.screens.push(Screen {
                id,
                identity,
                output,
                global: Some(global),
                natural: p.region,
                region: p.region,
                scale: p.scale,
                draw: p.scale,
                layout: p.layout,
                background: SolidColorBuffer::default(),
                grid: None,
                closing: Vec::new(),
            });
        }
        self.apply_effects();
    }

    /// Fits the screens into a frame of this size: shrunk together when it is smaller than
    /// they are (never enlarged), and centred.
    pub fn fit_screens(&mut self, frame: Size<i32, Physical>) {
        let w = self.screens.iter().map(|s| s.natural.loc.x + s.natural.size.w).max().unwrap_or(1).max(1) as f64;
        let h = self.screens.iter().map(|s| s.natural.loc.y + s.natural.size.h).max().unwrap_or(1).max(1) as f64;
        let f = (frame.w as f64 / w).min(frame.h as f64 / h).clamp(0.05, 1.0);
        let (ox, oy) = ((frame.w as f64 - w * f) / 2.0, (frame.h as f64 - h * f) / 2.0);
        for s in &mut self.screens {
            let n = s.natural;
            let x0 = (ox + n.loc.x as f64 * f).round() as i32;
            let y0 = (oy + n.loc.y as f64 * f).round() as i32;
            let x1 = (ox + (n.loc.x + n.size.w) as f64 * f).round() as i32;
            let y1 = (oy + (n.loc.y + n.size.h) as f64 * f).round() as i32;
            s.region = Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into());
            s.draw = s.scale * f;
        }
        self.redraw = true;
    }

    /// Frame callbacks for what was just shown.
    pub fn send_frames(&mut self) {
        let shown: Vec<_> = self.screens.iter().filter(|s| s.plugged()).map(|s| (s.id, s.output.clone())).collect();
        for (id, output) in shown {
            self.send_frames_on(id, &output);
        }
    }

    /// Frame callbacks for what one screen just showed.
    pub fn send_frames_on(&mut self, id: aleph_core::OutputId, output: &Output) {
        let time = self.start.elapsed();
        let throttle = Some(Duration::from_secs(1));
        {
            let output = output.clone();
            for v in self.world.visible_windows(id) {
                if let Some(win) = self.win(v.window) {
                    win.window.send_frame(&output, time, throttle, |_, _| Some(output.clone()));
                }
            }
            for layer in layer_map_for_output(&output).layers() {
                layer.send_frame(&output, time, throttle, |_, _| Some(output.clone()));
            }
            if let CursorImageStatus::Surface(surface) = &self.cursor {
                smithay::desktop::utils::send_frames_surface_tree(surface, &output, time, throttle, |_, _| {
                    Some(output.clone())
                });
            }
        }
    }

    /// Acts as if a screen were unplugged.
    pub fn unplug(&mut self, name: &str) -> Result<(), String> {
        let screen =
            self.screens.iter_mut().find(|s| s.identity.connector == name).ok_or(format!("no output {name}"))?;
        let Some(global) = screen.global.take() else { return Err(format!("{name} is already unplugged")) };
        self.dh.remove_global::<Aleph>(global);
        let (id, output) = (screen.id, screen.output.clone());
        let layers: Vec<_> = layer_map_for_output(&output).layers().cloned().collect();
        for layer in layers {
            layer.layer_surface().send_close();
            layer_map_for_output(&output).unmap_layer(&layer);
        }
        self.world.output_disconnected(id);
        self.apply_effects();
        self.redraw = true;
        Ok(())
    }

    /// Plugs back a screen unplugged with [`Aleph::unplug`].
    pub fn plug(&mut self, name: &str) -> Result<(), String> {
        let i = self.screens.iter().position(|s| s.identity.connector == name).ok_or(format!("no output {name}"))?;
        if self.screens[i].plugged() {
            return Err(format!("{name} is already plugged in"));
        }
        let global = self.screens[i].output.create_global::<Aleph>(&self.dh);
        let (identity, layout, scale) =
            (self.screens[i].identity.clone(), self.screens[i].layout, self.screens[i].scale);
        let id = self.world.output_connected(identity, layout, scale);
        let screen = &mut self.screens[i];
        screen.global = Some(global);
        screen.id = id;
        self.apply_effects();
        self.redraw = true;
        Ok(())
    }
}
