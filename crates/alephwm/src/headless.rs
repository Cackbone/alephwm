//! Running with no display at all: frames are drawn offscreen, and can be saved as PNG.
//! Input comes from IPC debug requests.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aleph_config::Config;
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, ExportMem, Offscreen};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Physical, Rectangle, Size, Transform};

use crate::backend::{Backend, place_screens};
use crate::render::SceneRef;
use crate::state::Aleph;

pub struct Headless {
    pub renderer: GlesRenderer,
    pub size: Size<i32, Physical>,
    target: GlesTexture,
    damage: OutputDamageTracker,
}

const FRAME: Duration = Duration::from_millis(16);

pub fn run(config: Arc<Config>, config_path: PathBuf) -> anyhow::Result<()> {
    let mut event_loop: EventLoop<'static, Aleph> = EventLoop::try_new()?;
    let display: Display<Aleph> = Display::new()?;
    let (placed, total) = place_screens(&config, 1.0);

    let device = EGLDevice::enumerate()?
        .find(|d| d.render_device_path().is_ok_and(|p| p.to_string_lossy().contains("renderD")))
        .ok_or_else(|| anyhow::anyhow!("no GPU render node"))?;
    // SAFETY: the device outlives the display, which the renderer keeps.
    let egl = unsafe { EGLDisplay::new(device)? };
    let context = EGLContext::new(&egl)?;
    // SAFETY: the context is current only on this thread.
    let mut renderer = unsafe { GlesRenderer::new(context)? };
    let target = renderer.create_buffer(Fourcc::Abgr8888, total.to_logical(1).to_buffer(1, Transform::Normal))?;
    let damage = OutputDamageTracker::new(total, 1.0, Transform::Normal);
    let backend = Backend::Headless(Box::new(Headless { renderer, size: total, target, damage }));

    let mut state =
        Aleph::new(display, event_loop.handle(), event_loop.get_signal(), config, config_path, true, backend)?;
    state.init_buffers();
    state.add_screens(placed);

    event_loop
        .handle()
        .insert_source(Timer::from_duration(FRAME), |_, _, state| {
            if state.redraw || state.world.is_animating() {
                state.headless_render();
            }
            TimeoutAction::ToDuration(FRAME)
        })
        .map_err(|e| anyhow::anyhow!("frame timer: {e}"))?;

    state.start_session();
    tracing::info!(socket = ?state.socket_name, "running headless");
    println!("WAYLAND_DISPLAY={}", state.socket_name.to_string_lossy());
    event_loop.run(None, &mut state, |state| state.idle())?;
    state.stop_session();
    Ok(())
}

impl Aleph {
    fn headless_render(&mut self) {
        self.world.advance(self.start.elapsed());
        self.apply_effects();
        self.prepare_frame();
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let Backend::Headless(h) = &mut self.backend else { return };
        if let Ok(mut fb) = h.renderer.bind(&mut h.target) {
            let mut elements = Vec::new();
            for i in 0..scene.screens.len() {
                elements.extend(scene.elements(&mut h.renderer, i));
            }
            if let Err(e) = h.damage.render_output(&mut h.renderer, &mut fb, 0, &elements, crate::render::BACKDROP) {
                tracing::warn!("render: {e:?}");
            }
        }
        self.redraw = false;
        self.send_frames();
    }

    /// Draws everything into a new image and saves it as PNG.
    pub fn screenshot(&mut self, path: &Path) -> Result<(), String> {
        self.world.advance(self.start.elapsed());
        self.prepare_frame();
        let size = match &self.backend {
            Backend::Headless(h) => h.size,
            Backend::Nested(n) => n.size,
            Backend::Udev(_) => return Err("on real screens, use a screenshot tool (grim)".into()),
        };
        let scene =
            SceneRef { world: &self.world, windows: &self.windows, screens: &self.screens, cursor: &self.cursor };
        let renderer = self.backend.renderer();
        let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
        let mut texture: GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, buffer_size).map_err(|e| e.to_string())?;
        let pixels = {
            let mut fb = renderer.bind(&mut texture).map_err(|e| e.to_string())?;
            let mut elements = Vec::new();
            for i in 0..scene.screens.len() {
                elements.extend(scene.elements(renderer, i));
            }
            let mut damage = OutputDamageTracker::new(size, 1.0, Transform::Normal);
            damage
                .render_output(renderer, &mut fb, 0, &elements, crate::render::BACKDROP)
                .map_err(|e| format!("{e:?}"))?;
            let mapping = renderer
                .copy_framebuffer(&fb, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)
                .map_err(|e| e.to_string())?;
            renderer.map_texture(&mapping).map_err(|e| e.to_string())?.to_vec()
        };
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size.w as u32, size.h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&pixels).map_err(|e| e.to_string())?;
        Ok(())
    }
}
