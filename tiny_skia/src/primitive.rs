use crate::core::Rectangle;

#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    /// A path filled with some paint.
    Fill {
        /// The path to fill.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The fill rule to follow.
        rule: tiny_skia::FillRule,
    },
    /// A path stroked with some paint.
    Stroke {
        /// The path to stroke.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The stroke settings.
        stroke: tiny_skia::Stroke,
    },
    /// pyzed: Rectangles filled one after the other with one color, without anti-aliasing: the
    /// dots of a grid are tens of thousands, and a path for each one is slow to go through.
    Rectangles {
        /// The rectangles to fill.
        rectangles: Vec<Rectangle>,
        /// The color to use.
        color: tiny_skia::Color,
    },
}

impl Primitive {
    /// Returns the visible bounds of the [`Primitive`].
    pub fn visible_bounds(&self) -> Rectangle {
        let bounds = match self {
            Primitive::Fill { path, .. } => path.bounds(),
            Primitive::Stroke { path, .. } => path.bounds(),
            Primitive::Rectangles { rectangles, .. } => {
                return rectangles
                    .iter()
                    .copied()
                    .reduce(|a, b| a.union(&b))
                    .unwrap_or_default();
            }
        };

        Rectangle {
            x: bounds.x(),
            y: bounds.y(),
            width: bounds.width(),
            height: bounds.height(),
        }
    }
}
