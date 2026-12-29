use crate::core::svg::{self, Data, Handle};
use crate::core::{Color, Rectangle, Size};

use resvg::usvg;
use rustc_hash::{FxHashMap, FxHashSet};
use tiny_skia::Transform;

use std::cell::RefCell;
use std::collections::hash_map;
use std::fs;
use std::panic;
use std::sync::Arc;

#[derive(Debug)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(Cache::default()),
        }
    }

    pub fn viewport_dimensions(&self, handle: &Handle) -> Size<u32> {
        self.cache
            .borrow_mut()
            .viewport_dimensions(handle)
            .unwrap_or(Size::new(0, 0))
    }

    pub fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        current_color: Option<Color>,
        bounds: Rectangle,
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: Transform,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        if let Some(image) = self.cache.borrow_mut().draw(
            handle,
            color,
            current_color,
            Size::new(
                (bounds.width * transform.sx) as u32,
                (bounds.height * transform.sy) as u32,
            ),
        ) {
            pixels.draw_pixmap(
                (bounds.x * transform.sx) as i32,
                (bounds.y * transform.sy) as i32,
                image,
                &tiny_skia::PixmapPaint {
                    opacity,
                    ..tiny_skia::PixmapPaint::default()
                },
                Transform::default(),
                clip_mask,
            );
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

#[derive(Default)]
struct Cache {
    trees: FxHashMap<Key, Option<resvg::usvg::Tree>>,
    tree_hits: FxHashSet<Key>,
    rasters: FxHashMap<RasterKey, tiny_skia::Pixmap>,
    raster_hits: FxHashSet<RasterKey>,
    fontdb: Option<Arc<usvg::fontdb::Database>>,
}

/// Key for identifying SVGs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    id: u64,
    current_color: ColorKey,
}

impl Key {
    pub fn new(id: u64, color: Option<Color>) -> Self {
        Self {
            id,
            current_color: color.map(Color::into_rgba8),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    id: u64,
    color: ColorKey,
    current_color: ColorKey,
    size: Size<u32>,
}

type ColorKey = Option<[u8; 4]>;

impl Cache {
    fn load(
        &mut self,
        handle: &Handle,
        current_color: Option<Color>,
    ) -> Option<&usvg::Tree> {
        let id = handle.id();

        // TODO: Reuse `cosmic-text` font database
        if self.fontdb.is_none() {
            let fontdb = iced_graphics::text::font_system()
                .write()
                .map_or(usvg::fontdb::Database::new(), |mut font_system| {
                    font_system.raw().db().clone()
                });

            self.fontdb = Some(Arc::new(fontdb));
        }

        let options = usvg::Options {
            fontdb: self
                .fontdb
                .as_ref()
                .expect("fontdb must be initialized")
                .clone(),
            style_sheet: current_color.map(svg::color_style_sheet),
            image_href_resolver: image_resolver(handle.data()),
            ..usvg::Options::default()
        };

        let key = Key::new(id, current_color);
        if let hash_map::Entry::Vacant(entry) = self.trees.entry(key) {
            let svg = match handle.data() {
                Data::Path(path) => {
                    fs::read_to_string(path).ok().and_then(|contents| {
                        usvg::Tree::from_str(&contents, &options).ok()
                    })
                }
                Data::Bytes(bytes) => {
                    usvg::Tree::from_data(bytes, &options).ok()
                }
            };

            let _ = entry.insert(svg);
        }

        let _ = self.tree_hits.insert(key);
        self.trees.get(&key).unwrap().as_ref()
    }

    fn viewport_dimensions(&mut self, handle: &Handle) -> Option<Size<u32>> {
        let tree = self.load(handle, None)?;
        let size = tree.size();

        Some(Size::new(size.width() as u32, size.height() as u32))
    }

    fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        current_color: Option<Color>,
        size: Size<u32>,
    ) -> Option<tiny_skia::PixmapRef<'_>> {
        if size.width == 0 || size.height == 0 {
            return None;
        }

        let key = RasterKey {
            id: handle.id(),
            color: color.map(Color::into_rgba8),
            current_color: current_color.map(Color::into_rgba8),
            size,
        };

        #[allow(clippy::map_entry)]
        if !self.rasters.contains_key(&key) {
            let tree = self.load(handle, current_color)?;

            let mut image = tiny_skia::Pixmap::new(size.width, size.height)?;

            let tree_size = tree.size().to_int_size();

            let target_size = if size.width > size.height {
                tree_size.scale_to_width(size.width)
            } else {
                tree_size.scale_to_height(size.height)
            };

            let transform = if let Some(target_size) = target_size {
                let tree_size = tree_size.to_size();
                let target_size = target_size.to_size();

                tiny_skia::Transform::from_scale(
                    target_size.width() / tree_size.width(),
                    target_size.height() / tree_size.height(),
                )
            } else {
                tiny_skia::Transform::default()
            };

            // SVG rendering can panic on malformed or complex vectors.
            // We catch panics to prevent crashes and continue gracefully.
            let render = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                resvg::render(tree, transform, &mut image.as_mut());
            }));

            if let Err(error) = render {
                log::warn!("SVG rendering for {handle:?} panicked: {error:?}");
            }

            if let Some([r, g, b, a]) = key.color {
                // Apply color filter
                // pyzed: keep the color's own alpha too (a translucent tint, a fading icon).
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    let alpha = ((*pixel >> 24) * u32::from(a) + 127) / 255;
                    *pixel = bytemuck::cast(
                        tiny_skia::ColorU8::from_rgba(b, g, r, alpha as u8)
                            .premultiply(),
                    );
                }
            } else {
                // Swap R and B channels for `softbuffer` presentation
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    *pixel = *pixel & 0xFF00_FF00
                        | ((0x0000_00FF & *pixel) << 16)
                        | ((0x00FF_0000 & *pixel) >> 16);
                }
            }

            let _ = self.rasters.insert(key, image);
        }

        let _ = self.raster_hits.insert(key);
        self.rasters.get(&key).map(tiny_skia::Pixmap::as_ref)
    }

    fn trim(&mut self) {
        self.trees.retain(|key, _| self.tree_hits.contains(key));
        self.rasters.retain(|key, _| self.raster_hits.contains(key));

        self.tree_hits.clear();
        self.raster_hits.clear();
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("tree_hits", &self.tree_hits)
            .field("rasters", &self.rasters)
            .field("raster_hits", &self.raster_hits)
            .finish_non_exhaustive()
    }
}

/// Loads the images an SVG links to; only those it is allowed to read.
fn image_resolver(data: &Data) -> usvg::ImageHrefResolver<'_> {
    let read = usvg::ImageHrefResolver::default_string_resolver();

    usvg::ImageHrefResolver {
        resolve_string: Box::new(move |href, options| {
            let path = svg::linked_image(data, href)?;

            read(path.to_str()?, options)
        }),
        ..usvg::ImageHrefResolver::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_svg_does_not_read_files_out_of_its_folder() {
        let root = std::env::temp_dir()
            .join(format!("iced-svg-images-{}", std::process::id()));
        let folder = root.join("art");

        fs::create_dir_all(&folder).unwrap();

        let pixel = tiny_skia::Pixmap::new(1, 1).unwrap().encode_png().unwrap();

        fs::write(root.join("secret.png"), &pixel).unwrap();
        fs::write(folder.join("own.png"), &pixel).unwrap();

        let drawing = |href: &str| {
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>\
                <image href='{href}' width='9' height='9'/></svg>"
            )
        };

        let has_image = |handle: Handle| {
            let mut cache = Cache::default();
            let tree = cache.load(&handle, None).expect("a valid SVG");

            tree.root().has_children()
        };

        let from_file = |href: &str| {
            let path = folder.join("drawing.svg");
            fs::write(&path, drawing(href)).unwrap();

            Handle::from_path(path)
        };

        let from_memory =
            |href: &str| Handle::from_memory(drawing(href).into_bytes());

        let secret = root.join("secret.png");
        let secret = secret.to_str().unwrap();

        assert!(has_image(from_file("own.png")));
        assert!(!has_image(from_file("../secret.png")));
        assert!(!has_image(from_file(secret)));
        assert!(!has_image(from_memory(secret)));

        assert!(has_image(from_memory(
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ\
            AAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
        )));

        fs::remove_dir_all(root).unwrap();
    }
}
