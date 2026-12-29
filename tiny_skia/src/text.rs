use crate::core::alignment;
use crate::core::text::{Alignment, Shaping};
use crate::core::{
    Color, Em, Font, Pixels, Point, Rectangle, Size, Transformation,
};
use crate::graphics::text::cache::{self, Cache};
use crate::graphics::text::editor;
use crate::graphics::text::font_system;
use crate::graphics::text::paragraph;

use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map;

#[derive(Debug)]
pub struct Pipeline {
    glyph_cache: GlyphCache,
    /// pyzed: kept, so its buffers are not allocated again for each text of each frame.
    swash: cosmic_text::SwashCache,
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Pipeline {
            glyph_cache: GlyphCache::new(),
            swash: cosmic_text::SwashCache::new(),
            cache: RefCell::new(Cache::new()),
        }
    }

    // TODO: Shared engine
    #[allow(dead_code)]
    pub fn load_font(&mut self, bytes: Cow<'static, [u8]>) {
        font_system()
            .write()
            .expect("Write font system")
            .load_font(bytes);

        self.cache = RefCell::new(Cache::new());
    }

    pub fn draw_paragraph(
        &mut self,
        paragraph: &paragraph::Weak,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let Some(paragraph) = paragraph.upgrade() else {
            return;
        };

        let mut font_system = font_system().write().expect("Write font system");

        draw(
            font_system.raw(),
            &mut self.glyph_cache,
            &mut self.swash,
            paragraph.buffer(),
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_editor(
        &mut self,
        editor: &editor::Weak,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let Some(editor) = editor.upgrade() else {
            return;
        };

        let mut font_system = font_system().write().expect("Write font system");

        draw(
            font_system.raw(),
            &mut self.glyph_cache,
            &mut self.swash,
            editor.buffer(),
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_cached(
        &mut self,
        content: &str,
        bounds: Rectangle,
        color: Color,
        size: Pixels,
        line_height: Pixels,
        font: Font,
        align_x: Alignment,
        align_y: alignment::Vertical,
        shaping: Shaping,
        letter_spacing: Em,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let line_height = f32::from(line_height);

        let mut font_system = font_system().write().expect("Write font system");
        let version = font_system.version();
        let font_system = font_system.raw();

        let key = cache::Key {
            bounds: bounds.size(),
            content,
            font,
            size: size.into(),
            line_height,
            shaping,
            align_x,
            letter_spacing,
        };

        let (_, entry) =
            self.cache.get_mut().allocate(font_system, key, version);

        let width = entry.min_bounds.width;
        let height = entry.min_bounds.height;

        let x = match align_x {
            Alignment::Default | Alignment::Left | Alignment::Justified => {
                bounds.x
            }
            Alignment::Center => bounds.x - width / 2.0,
            Alignment::Right => bounds.x - width,
        };

        let y = match align_y {
            alignment::Vertical::Top => bounds.y,
            alignment::Vertical::Center => bounds.y - height / 2.0,
            alignment::Vertical::Bottom => bounds.y - height,
        };

        draw(
            font_system,
            &mut self.glyph_cache,
            &mut self.swash,
            &entry.buffer,
            Point::new(x, y),
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_raw(
        &mut self,
        buffer: &cosmic_text::Buffer,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let mut font_system = font_system().write().expect("Write font system");

        draw(
            font_system.raw(),
            &mut self.glyph_cache,
            &mut self.swash,
            buffer,
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn trim_cache(&mut self) {
        self.cache.get_mut().trim();
        self.glyph_cache.trim();
    }
}

fn draw(
    font_system: &mut cosmic_text::FontSystem,
    glyph_cache: &mut GlyphCache,
    swash: &mut cosmic_text::SwashCache,
    buffer: &cosmic_text::Buffer,
    position: Point,
    color: Color,
    pixels: &mut tiny_skia::PixmapMut<'_>,
    clip_bounds: Rectangle,
    transformation: Transformation,
) {
    let position = position * transformation;
    let scale = transformation.scale_factor();

    // pyzed: only the lines and glyphs inside the clip bounds (and the pixel map) are drawn; a
    // text editor inside a scrollable holds the whole document.
    let visible = crate::engine::snap_to_pixels(clip_bounds)
        .intersection(&Rectangle::new(
            Point::ORIGIN,
            Size::new(pixels.width() as f32, pixels.height() as f32),
        ))
        .unwrap_or(Rectangle::new(Point::ORIGIN, Size::ZERO));
    let (top, bottom) = (visible.y, visible.y + visible.height);
    let (left, right) = (visible.x, visible.x + visible.width);

    for run in buffer.layout_runs() {
        let run_top = position.y + run.line_top * scale;

        if run_top >= bottom {
            break;
        }

        if run_top + run.line_height * scale <= top {
            continue;
        }

        for glyph in run.glyphs {
            let physical_glyph = glyph.physical(
                (position.x, position.y),
                transformation.scale_factor(),
            );

            // Glyphs are a few pixels wider than their advance at most (italics, ligatures).
            let glyph_x = physical_glyph.x as f32;
            let slack = run.line_height * scale;

            if glyph_x - slack >= right
                || glyph_x + glyph.w * scale + slack <= left
            {
                continue;
            }

            if let Some((buffer, placement)) = glyph_cache.allocate(
                physical_glyph.cache_key,
                glyph.color_opt.map(from_color).unwrap_or(color),
                font_system,
                swash,
            ) {
                let opacity = color.a
                    * glyph
                        .color_opt
                        .map(|c| c.a() as f32 / 255.0)
                        .unwrap_or(1.0);

                let x = physical_glyph.x + placement.left;
                let y = physical_glyph.y - placement.top
                    + (run.line_y * transformation.scale_factor()).round()
                        as i32;

                blit(
                    pixels,
                    (x, y),
                    buffer,
                    placement.width as usize,
                    opacity,
                    visible,
                );
            }
        }
    }
}

/// pyzed: draws the premultiplied pixels of a glyph at `(x, y)`, the part inside `visible` (on
/// whole pixels, inside `target`).
///
/// A window has thousands of glyphs of some 8 by 12 pixels: setting up a pipeline and filling a
/// path for each one took longer than its pixels.
fn blit(
    target: &mut tiny_skia::PixmapMut<'_>,
    (x, y): (i32, i32),
    glyph: &[[u8; 4]],
    width: usize,
    opacity: f32,
    visible: Rectangle,
) {
    let stride = target.width() as usize;
    let height = glyph.len() / width;
    // The first and last columns or rows of the glyph that are visible
    let range = |at: i32, length: usize, from: f32, visible: f32| {
        let first = (from as i32).saturating_sub(at).max(0) as usize;
        let last = ((from + visible) as i32).saturating_sub(at).max(0) as usize;
        first..last.min(length)
    };
    let columns = range(x, width, visible.x, visible.width);
    let rows = range(y, height, visible.y, visible.height);

    if columns.is_empty() || rows.is_empty() {
        return;
    }

    let opacity = (opacity.clamp(0.0, 1.0) * 255.0).round() as u16;
    // Like tiny-skia's
    let div255 = |value: u16| (value + 255) >> 8;
    let target: &mut [[u8; 4]] = bytemuck::cast_slice_mut(target.data_mut());
    let left = (x + columns.start as i32) as usize;

    for row in rows {
        let from = (y + row as i32) as usize * stride + left;
        let source = &glyph[row * width..][columns.clone()];

        for (pixel, source) in target[from..].iter_mut().zip(source) {
            if source[3] == 0 {
                continue;
            }

            let source = if opacity == 255 {
                source.map(u16::from)
            } else {
                source.map(|channel| div255(u16::from(channel) * opacity))
            };
            let rest = 255 - source[3];

            for (channel, source) in pixel.iter_mut().zip(source) {
                *channel = (source + div255(u16::from(*channel) * rest)) as u8;
            }
        }
    }
}

fn from_color(color: cosmic_text::Color) -> Color {
    let [r, g, b, a] = color.as_rgba();

    Color::from_rgba8(r, g, b, a as f32 / 255.0)
}

#[derive(Debug, Clone, Default)]
struct GlyphCache {
    entries: FxHashMap<
        (cosmic_text::CacheKey, [u8; 3]),
        (Vec<u32>, cosmic_text::Placement),
    >,
    recently_used: FxHashSet<(cosmic_text::CacheKey, [u8; 3])>,
    trim_count: usize,
}

impl GlyphCache {
    const TRIM_INTERVAL: usize = 300;
    const CAPACITY_LIMIT: usize = 16 * 1024;

    fn new() -> Self {
        GlyphCache::default()
    }

    fn allocate(
        &mut self,
        cache_key: cosmic_text::CacheKey,
        color: Color,
        font_system: &mut cosmic_text::FontSystem,
        swash: &mut cosmic_text::SwashCache,
    ) -> Option<(&[[u8; 4]], cosmic_text::Placement)> {
        let [r, g, b, _a] = color.into_rgba8();
        let key = (cache_key, [r, g, b]);

        if let hash_map::Entry::Vacant(entry) = self.entries.entry(key) {
            // TODO: Outline support
            let image = swash.get_image_uncached(font_system, cache_key)?;

            let glyph_size = image.placement.width as usize
                * image.placement.height as usize;

            if glyph_size == 0 {
                return None;
            }

            let mut buffer = vec![0u32; glyph_size];

            match image.content {
                cosmic_text::SwashContent::Mask => {
                    let mut i = 0;

                    // TODO: Blend alpha

                    for _y in 0..image.placement.height {
                        for _x in 0..image.placement.width {
                            buffer[i] = bytemuck::cast(
                                tiny_skia::ColorU8::from_rgba(
                                    b,
                                    g,
                                    r,
                                    image.data[i],
                                )
                                .premultiply(),
                            );

                            i += 1;
                        }
                    }
                }
                cosmic_text::SwashContent::Color => {
                    let mut i = 0;

                    for _y in 0..image.placement.height {
                        for _x in 0..image.placement.width {
                            // TODO: Blend alpha
                            buffer[i >> 2] = bytemuck::cast(
                                tiny_skia::ColorU8::from_rgba(
                                    image.data[i + 2],
                                    image.data[i + 1],
                                    image.data[i],
                                    image.data[i + 3],
                                )
                                .premultiply(),
                            );

                            i += 4;
                        }
                    }
                }
                cosmic_text::SwashContent::SubpixelMask => {
                    // TODO
                }
            }

            let _ = entry.insert((buffer, image.placement));
        }

        let _ = self.recently_used.insert(key);

        self.entries.get(&key).map(|(buffer, placement)| {
            (bytemuck::cast_slice(buffer.as_slice()), *placement)
        })
    }

    pub fn trim(&mut self) {
        if self.trim_count > Self::TRIM_INTERVAL
            || self.recently_used.len() >= Self::CAPACITY_LIMIT
        {
            self.entries
                .retain(|key, _| self.recently_used.contains(key));

            self.recently_used.clear();

            self.entries.shrink_to(Self::CAPACITY_LIMIT);
            self.recently_used.shrink_to(Self::CAPACITY_LIMIT);

            self.trim_count = 0;
        } else {
            self.trim_count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glyph_is_drawn_like_a_pixmap_inside_the_visible_pixels() {
        let glyph: Vec<[u8; 4]> = (0..35)
            .map(|i| {
                let alpha = (i * 9 % 256) as u8;
                [alpha / 3, alpha / 2, alpha, alpha]
            })
            .collect();
        let mut background = tiny_skia::Pixmap::new(20, 16).unwrap();
        background.fill(tiny_skia::Color::from_rgba8(240, 90, 10, 255));
        let visible = Rectangle {
            x: 2.0,
            y: 3.0,
            width: 15.0,
            height: 10.0,
        };

        for (x, y) in [(5, 4), (0, 0), (14, 9), (-3, 5), (30, 30), (-20, -20)] {
            for opacity in [1.0, 0.4] {
                let mut ours = background.clone();
                blit(&mut ours.as_mut(), (x, y), &glyph, 5, opacity, visible);

                // Away from the edges, where tiny-skia draws a column too many
                let mut theirs = tiny_skia::Pixmap::new(80, 80).unwrap();
                theirs.fill(tiny_skia::Color::from_rgba8(240, 90, 10, 255));
                theirs.draw_pixmap(
                    x + 30,
                    y + 30,
                    tiny_skia::PixmapRef::from_bytes(
                        bytemuck::cast_slice(&glyph),
                        5,
                        7,
                    )
                    .unwrap(),
                    &tiny_skia::PixmapPaint {
                        opacity,
                        ..tiny_skia::PixmapPaint::default()
                    },
                    tiny_skia::Transform::identity(),
                    None,
                );

                for (i, pixel) in ours.pixels().iter().enumerate() {
                    let (px, py) = (i % 20, i / 20);
                    let inside =
                        visible.contains(Point::new(px as f32, py as f32));
                    let expected = if inside {
                        theirs.pixels()[(py + 30) * 80 + px + 30]
                    } else {
                        background.pixels()[i]
                    };
                    let near = |a: u8, b: u8| a.abs_diff(b) <= 2;
                    assert!(
                        near(pixel.red(), expected.red())
                            && near(pixel.green(), expected.green())
                            && near(pixel.blue(), expected.blue()),
                        "{pixel:?} is not {expected:?} at {px}, {py}"
                    );
                }
            }
        }
    }
}
