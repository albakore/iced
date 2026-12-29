//! Load and draw vector graphics.
use crate::{Color, Radians, Rectangle, Size};

use rustc_hash::FxHasher;
use std::borrow::Cow;
use std::hash::{Hash, Hasher as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// A raster image that can be drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Svg<H = Handle> {
    /// The handle of the [`Svg`].
    pub handle: H,

    /// The [`Color`] filter to be applied to the [`Svg`].
    ///
    /// If some [`Color`] is set, the whole [`Svg`] will be
    /// painted with it—ignoring any intrinsic colors.
    ///
    /// This can be useful for coloring icons programmatically
    /// (e.g. with a theme).
    pub color: Option<Color>,

    /// The default color used when the [`Svg`] references `currentColor`.
    ///
    /// Overrides the `color` field of the SVG.
    pub current_color: Option<Color>,

    /// The rotation to be applied to the image; on its center.
    pub rotation: Radians,

    /// The opacity of the [`Svg`].
    ///
    /// 0 means transparent. 1 means opaque.
    pub opacity: f32,
}

impl Svg<Handle> {
    /// Creates a new [`Svg`] with the given handle.
    pub fn new(handle: impl Into<Handle>) -> Self {
        Self {
            handle: handle.into(),
            color: None,
            current_color: None,
            rotation: Radians(0.0),
            opacity: 1.0,
        }
    }

    /// Sets the [`Color`] filter of the [`Svg`].
    pub fn color(mut self, color: impl Into<Color>) -> Self {
        self.color = Some(color.into());
        self
    }

    /// Sets the current renderer color of the [`Svg`].
    pub fn current_color(mut self, current_color: impl Into<Color>) -> Self {
        self.current_color = Some(current_color.into());
        self
    }

    /// Sets the rotation of the [`Svg`].
    pub fn rotation(mut self, rotation: impl Into<Radians>) -> Self {
        self.rotation = rotation.into();
        self
    }

    /// Sets the opacity of the [`Svg`].
    pub fn opacity(mut self, opacity: impl Into<f32>) -> Self {
        self.opacity = opacity.into();
        self
    }
}

impl From<&Handle> for Svg {
    fn from(handle: &Handle) -> Self {
        Svg::new(handle.clone())
    }
}

/// A handle of Svg data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handle {
    id: u64,
    data: Arc<Data>,
}

impl Handle {
    /// Creates an SVG [`Handle`] pointing to the vector image of the given
    /// path.
    pub fn from_path(path: impl Into<PathBuf>) -> Handle {
        Self::from_data(Data::Path(path.into()))
    }

    /// Creates an SVG [`Handle`] pointing to the vector image of the given
    /// path, tagged with a caller-supplied version.
    ///
    /// The version is folded into the id, so changing it produces a new
    /// identity even when the path is the same. This lets callers bust the
    /// renderer's cache when the file at `path` has been rewritten in place,
    /// for example by passing the file's modification time.
    pub fn from_path_with_version(
        path: impl Into<PathBuf>,
        version: u64,
    ) -> Handle {
        Self::from_data_with_version(Data::Path(path.into()), version)
    }

    /// Creates an SVG [`Handle`] from raw bytes containing either an SVG string
    /// or gzip compressed data.
    ///
    /// This is useful if you already have your SVG data in-memory, maybe
    /// because you downloaded or generated it procedurally.
    pub fn from_memory(bytes: impl Into<Cow<'static, [u8]>>) -> Handle {
        Self::from_data(Data::Bytes(bytes.into()))
    }

    fn from_data(data: Data) -> Handle {
        let mut hasher = FxHasher::default();
        data.hash(&mut hasher);

        Handle {
            id: hasher.finish(),
            data: Arc::new(data),
        }
    }

    fn from_data_with_version(data: Data, version: u64) -> Handle {
        let mut hasher = FxHasher::default();
        data.hash(&mut hasher);
        version.hash(&mut hasher);

        Handle {
            id: hasher.finish(),
            data: Arc::new(data),
        }
    }

    /// Returns the unique identifier of the [`Handle`].
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns a reference to the SVG [`Data`].
    pub fn data(&self) -> &Data {
        &self.data
    }
}

impl<T> From<T> for Handle
where
    T: Into<PathBuf>,
{
    fn from(path: T) -> Handle {
        Handle::from_path(path.into())
    }
}

impl Hash for Handle {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// The data of a vectorial image.
#[derive(Clone, Hash, PartialEq, Eq)]
pub enum Data {
    /// File data
    Path(PathBuf),

    /// In-memory data
    ///
    /// Can contain an SVG string or a gzip compressed data.
    Bytes(Cow<'static, [u8]>),
}

impl std::fmt::Debug for Data {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Data::Path(path) => write!(f, "Path({path:?})"),
            Data::Bytes(_) => write!(f, "Bytes(...)"),
        }
    }
}

/// A [`Renderer`] that can render vector graphics.
///
/// [renderer]: crate::renderer
pub trait Renderer: crate::Renderer {
    /// Returns the default dimensions of an SVG for the given [`Handle`].
    fn measure_svg(&self, handle: &Handle) -> Size<u32>;

    /// Draws an SVG with the given [`Handle`], an optional [`Color`] filter, and inside the provided `bounds`.
    fn draw_svg(&mut self, svg: Svg, bounds: Rectangle, clip_bounds: Rectangle);
}

/// Gets the style sheet to apply to an SVG to override the `color` attribute.
pub fn color_style_sheet(color: Color) -> String {
    let color = color.into_rgba8();
    format!(
        "svg {{ color: rgba({}, {}, {}, {}); }}",
        color[0], color[1], color[2], color[3]
    )
}

/// Returns the file that an `<image>` of an SVG links to with `href`, if the
/// SVG is allowed to read it.
///
/// An SVG may come from anywhere, so it only reaches the files in its own
/// folder (or in a folder inside of it). An SVG loaded from memory has no
/// folder and, therefore, it can only use the images embedded in it
/// (`data:` URLs).
pub fn linked_image(data: &Data, href: &str) -> Option<PathBuf> {
    let Data::Path(svg) = data else {
        return None;
    };

    // No absolute paths, `..` nor Windows prefixes: just opening a path like
    // `\\server\share` sends the credentials of the user to the server.
    let href = Path::new(href);

    if !href.components().all(|component| {
        matches!(component, Component::Normal(_) | Component::CurDir)
    }) {
        return None;
    }

    let folder = match svg.parent() {
        Some(folder) if folder.as_os_str().is_empty() => Path::new("."),
        folder => folder?,
    };

    // A link of the file system can lead outside
    let folder = folder.canonicalize().ok()?;
    let image = folder.join(href).canonicalize().ok()?;

    (image.starts_with(&folder) && image.is_file()).then_some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    #[test]
    fn an_svg_only_links_to_images_of_its_folder() {
        let root = std::env::temp_dir()
            .join(format!("iced-linked-image-{}", std::process::id()));
        let folder = root.join("art");

        fs::create_dir_all(folder.join("parts")).unwrap();

        for file in ["secret.png", "art/a.png", "art/parts/b.png"] {
            fs::write(root.join(file), "").unwrap();
        }

        let svg = Data::Path(folder.join("drawing.svg"));
        let secret = root.join("secret.png");

        for href in ["a.png", "./a.png", "parts/b.png"] {
            assert!(linked_image(&svg, href).is_some(), "{href}");
        }

        for href in [
            "",
            "missing.png",
            "parts",
            "../secret.png",
            "parts/../../secret.png",
            "file:///etc/passwd",
            "/etc/passwd",
            secret.to_str().unwrap(),
        ] {
            assert_eq!(linked_image(&svg, href), None, "{href}");
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, folder.join("link.png"))
                .unwrap();

            assert_eq!(linked_image(&svg, "link.png"), None);
        }

        let bytes = Data::Bytes(Cow::Borrowed(b"<svg/>"));
        let image = folder.join("a.png");

        assert_eq!(linked_image(&bytes, "a.png"), None);
        assert_eq!(linked_image(&bytes, image.to_str().unwrap()), None);

        fs::remove_dir_all(root).unwrap();
    }
}
