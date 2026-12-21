//! The pointer drawn by the compositor itself (on real screens), from the XCursor theme
//! named by `XCURSOR_THEME` at the size `XCURSOR_SIZE`, when no app draws its own.

use std::collections::HashMap;
use std::io::Read;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::Transform;
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

pub struct Cursors {
    theme: CursorTheme,
    /// Logical size of the pointer.
    pub size: u32,
    images: HashMap<String, Option<Vec<Image>>>,
    buffers: HashMap<(String, usize), MemoryRenderBuffer>,
}

/// One frame of a pointer, ready to draw.
pub struct CursorFrame {
    pub buffer: MemoryRenderBuffer,
    /// The point of the image that is the pointer's position, in image pixels.
    pub hotspot: (i32, i32),
    /// The image's nominal size (its side at the theme's size), in pixels.
    pub image_size: i32,
    /// The image's width and height, in pixels.
    pub pixels: (i32, i32),
}

impl Cursors {
    pub fn load() -> Cursors {
        let name = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into());
        let size = std::env::var("XCURSOR_SIZE").ok().and_then(|s| s.parse().ok()).unwrap_or(24);
        Cursors { theme: CursorTheme::load(&name), size, images: HashMap::new(), buffers: HashMap::new() }
    }

    /// The pointer `name` (a cursor-shape name such as `default` or `text`) drawn at
    /// `pixels` per logical pixel, at `millis` into its animation. Falls back to `default`.
    pub fn frame(&mut self, name: &str, pixels: f64, millis: u32) -> Option<CursorFrame> {
        let name = if self.images_for(name).is_some() { name.to_string() } else { "default".to_string() };
        let wanted = (self.size as f64 * pixels).round() as u32;
        let images = self.images_for(&name)?;
        let nearest = images.iter().min_by_key(|i| (i.size as i64 - wanted as i64).abs())?;
        let set: Vec<(usize, &Image)> =
            images.iter().enumerate().filter(|(_, i)| i.width == nearest.width && i.height == nearest.height).collect();
        let total: u32 = set.iter().map(|(_, i)| i.delay).sum();
        let mut t = if total == 0 { 0 } else { millis % total };
        let (index, image) = set
            .iter()
            .find(|(_, i)| {
                if t < i.delay {
                    true
                } else {
                    t -= i.delay;
                    false
                }
            })
            .copied()
            .unwrap_or(set[0]);
        let (hotspot, image_size) = ((image.xhot as i32, image.yhot as i32), image.size as i32);
        let (w, h) = (image.width as i32, image.height as i32);
        let pixels = image.pixels_rgba.clone();
        let buffer = self
            .buffers
            .entry((name, index))
            .or_insert_with(|| {
                MemoryRenderBuffer::from_slice(&pixels, Fourcc::Abgr8888, (w, h), 1, Transform::Normal, None)
            })
            .clone();
        Some(CursorFrame { buffer, hotspot, image_size, pixels: (w, h) })
    }

    fn images_for(&mut self, name: &str) -> Option<&Vec<Image>> {
        let theme = &self.theme;
        self.images
            .entry(name.to_string())
            .or_insert_with(|| {
                let path = theme.load_icon(name)?;
                let mut data = Vec::new();
                std::fs::File::open(path).ok()?.read_to_end(&mut data).ok()?;
                parse_xcursor(&data).filter(|i| !i.is_empty())
            })
            .as_ref()
    }
}
