use crate::Primitive;
use crate::core::renderer::Quad;
use crate::core::{
    Background, Color, Gradient, Rectangle, Size, Transformation, Vector,
};
use crate::graphics::{Image, Text};
use crate::text;

#[derive(Debug)]
pub struct Engine {
    text_pipeline: text::Pipeline,

    #[cfg(feature = "image")]
    pub(crate) raster_pipeline: crate::raster::Pipeline,
    #[cfg(feature = "svg")]
    pub(crate) vector_pipeline: crate::vector::Pipeline,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            text_pipeline: text::Pipeline::new(),
            #[cfg(feature = "image")]
            raster_pipeline: crate::raster::Pipeline::new(),
            #[cfg(feature = "svg")]
            vector_pipeline: crate::vector::Pipeline::new(),
        }
    }

    pub fn draw_quad(
        &mut self,
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        let physical_bounds = quad.bounds * transformation;

        // The shadow paints beyond the quad bounds
        let visible_bounds = if quad.shadow.color.a > 0.0 {
            physical_bounds.expand(
                (quad.shadow.offset.x.abs().max(quad.shadow.offset.y.abs())
                    + quad.shadow.blur_radius)
                    * transformation.scale_factor(),
            )
        } else {
            physical_bounds
        };

        if !clip_bounds.intersects(&visible_bounds) {
            return;
        }

        let within = physical_bounds.is_within(&clip_bounds);
        if !within || !visible_bounds.is_within(&clip_bounds) {
            adjust_clip_mask(clip_mask, clip_bounds);
        }
        let mask: &tiny_skia::Mask = clip_mask;
        let clip_mask = (!within).then_some(mask);

        let transform = into_transform(transformation);

        let sides = [
            quad.border.top,
            quad.border.right,
            quad.border.bottom,
            quad.border.left,
        ];
        let has_border_overrides = sides
            .iter()
            .any(|side| side.color.is_some() || side.width.is_some());

        let (border_colors, border_widths, uniform_border) =
            if has_border_overrides {
                let border_colors =
                    sides.map(|side| side.color.unwrap_or(quad.border.color));
                let resolved_widths = sides.map(|side| {
                    side.width.unwrap_or(quad.border.width).max(0.0)
                });
                let border_widths = if resolved_widths
                    .iter()
                    .all(|width| *width == resolved_widths[0])
                {
                    let width = resolved_widths[0]
                        .min(quad.bounds.width / 2.0)
                        .min(quad.bounds.height / 2.0);

                    [width; 4]
                } else {
                    let mut widths = resolved_widths;
                    let horizontal = widths[1] + widths[3];
                    if horizontal > quad.bounds.width {
                        let factor = quad.bounds.width / horizontal;
                        widths[1] *= factor;
                        widths[3] *= factor;
                    }

                    let vertical = widths[0] + widths[2];
                    if vertical > quad.bounds.height {
                        let factor = quad.bounds.height / vertical;
                        widths[0] *= factor;
                        widths[2] *= factor;
                    }

                    widths
                };

                let uniform = border_colors
                    .iter()
                    .all(|color| *color == border_colors[0])
                    && border_widths
                        .iter()
                        .all(|width| *width == border_widths[0]);

                (border_colors, border_widths, uniform)
            } else {
                // Keep the common case on the original uniform rendering path.
                let border_width = quad
                    .border
                    .width
                    .max(0.0)
                    .min(quad.bounds.width / 2.0)
                    .min(quad.bounds.height / 2.0);

                ([quad.border.color; 4], [border_width; 4], true)
            };
        let border_width = border_widths[0];
        let border_color = border_colors[0];

        let mut fill_border_radius = <[f32; 4]>::from(quad.border.radius);

        for radius in &mut fill_border_radius {
            *radius = (*radius)
                .min(quad.bounds.width / 2.0)
                .min(quad.bounds.height / 2.0);
        }

        let path = rounded_rectangle(quad.bounds, fill_border_radius);

        let shadow = quad.shadow;

        if shadow.color.a > 0.0 {
            let shadow_bounds = Rectangle {
                x: quad.bounds.x + shadow.offset.x - shadow.blur_radius,
                y: quad.bounds.y + shadow.offset.y - shadow.blur_radius,
                width: quad.bounds.width + shadow.blur_radius * 2.0,
                height: quad.bounds.height + shadow.blur_radius * 2.0,
            } * transformation;

            let radii = fill_border_radius
                .into_iter()
                .map(|radius| radius * transformation.scale_factor())
                .collect::<Vec<_>>();
            // pyzed: only the part of the shadow inside the clip bounds (the damaged region of
            // the frame) is computed; a dialog's shadow was computed whole, pixel by pixel, on
            // every frame a hover changed anything in front of it.
            let (x, y) = (shadow_bounds.x as u32, shadow_bounds.y as u32);
            let (right, bottom) = (
                x + shadow_bounds.width as u32,
                y + shadow_bounds.height as u32,
            );
            let (x, y, right, bottom) = (
                x.max(clip_bounds.x.max(0.0).floor() as u32),
                y.max(clip_bounds.y.max(0.0).floor() as u32),
                right
                    .min((clip_bounds.x + clip_bounds.width).max(0.0).ceil()
                        as u32),
                bottom
                    .min((clip_bounds.y + clip_bounds.height).max(0.0).ceil()
                        as u32),
            );
            let (width, height) =
                (right.saturating_sub(x), bottom.saturating_sub(y));
            let half_width = physical_bounds.width / 2.0;
            let half_height = physical_bounds.height / 2.0;

            let colors = (y..y + height)
                .flat_map(|y| (x..x + width).map(move |x| (x as f32, y as f32)))
                .filter_map(|(x, y)| {
                    tiny_skia::Size::from_wh(half_width, half_height).map(
                        |size| {
                            let shadow_distance = rounded_box_sdf(
                                Vector::new(
                                    x - physical_bounds.position().x
                                        - (shadow.offset.x
                                            * transformation.scale_factor())
                                        - half_width,
                                    y - physical_bounds.position().y
                                        - (shadow.offset.y
                                            * transformation.scale_factor())
                                        - half_height,
                                ),
                                size,
                                &radii,
                            )
                            .max(0.0);
                            let shadow_alpha = 1.0
                                - smoothstep(
                                    -shadow.blur_radius
                                        * transformation.scale_factor(),
                                    shadow.blur_radius
                                        * transformation.scale_factor(),
                                    shadow_distance,
                                );

                            let mut color = into_color(shadow.color);
                            color.apply_opacity(shadow_alpha);

                            color.to_color_u8().premultiply()
                        },
                    )
                })
                .collect();

            // pyzed: clip the shadow too, or redrawing a damaged region darkens the rest of the shadowed box.
            let shadow_clip =
                (!shadow_bounds.is_within(&clip_bounds)).then_some(mask);
            if let Some(pixmap) = tiny_skia::IntSize::from_wh(width, height)
                .and_then(|size| {
                    tiny_skia::Pixmap::from_vec(
                        bytemuck::cast_vec(colors),
                        size,
                    )
                })
            {
                pixels.draw_pixmap(
                    x as i32,
                    y as i32,
                    pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::default(),
                    shadow_clip,
                );
            }
        }

        // pyzed: a solid quad with square corners is a rectangle: tiny-skia fills its inside
        // as whole spans and only anti-aliases its edges, much faster than filling a path (the
        // backgrounds of a whole panel are redrawn on every step of a scroll). The clip mask is
        // a rectangle too (see `adjust_clip_mask`), so the quad is cut to it instead.
        let square = fill_border_radius.iter().all(|radius| *radius <= 0.0);
        let sliced = Sliced::new(
            physical_bounds,
            fill_border_radius
                .map(|radius| radius * transformation.scale_factor()),
            border_width * transformation.scale_factor(),
            clip_bounds,
        );

        if matches!(background, Background::Color(color) if color.a <= 0.0) {
            // Only a border or a shadow
        } else if let (true, Background::Color(color)) = (square, background) {
            fill_rectangle(
                physical_bounds,
                into_color(*color),
                snap_to_pixels(clip_bounds),
                pixels,
            );
        } else if let (Some(sliced), Background::Color(color)) =
            (&sliced, background)
        {
            sliced.fill(into_color(*color), pixels, mask);
        } else {
            self.fill_quad_path(
                quad, background, &path, transform, pixels, clip_mask,
            );
        }

        if uniform_border && border_width > 0.0 {
            // Border path is offset by half the border width
            let border_bounds = Rectangle {
                x: quad.bounds.x + border_width / 2.0,
                y: quad.bounds.y + border_width / 2.0,
                width: quad.bounds.width - border_width,
                height: quad.bounds.height - border_width,
            };

            // Make sure the border radius is correct
            let mut border_radius = <[f32; 4]>::from(quad.border.radius);
            let mut is_simple_border = true;

            for radius in &mut border_radius {
                *radius = if *radius == 0.0 {
                    // Path should handle this fine
                    0.0
                } else if *radius > border_width / 2.0 {
                    *radius - border_width / 2.0
                } else {
                    is_simple_border = false;
                    0.0
                }
                .min(border_bounds.width / 2.0)
                .min(border_bounds.height / 2.0);
            }

            // Stroking a path works well in this case
            if let (true, Some(sliced)) = (is_simple_border, &sliced)
                && sliced.border >= 1.0
            {
                sliced.stroke(into_color(border_color), pixels, mask);
            } else if is_simple_border {
                let border_path =
                    rounded_rectangle(border_bounds, border_radius);

                pixels.stroke_path(
                    &border_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            border_color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    clip_mask,
                );
            } else {
                // Draw corners that have too small border radii as having no border radius,
                // but mask them with the rounded rectangle with the correct border radius.
                let mut temp_pixmap = tiny_skia::Pixmap::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let mut quad_mask = tiny_skia::Mask::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let zero_bounds = Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: quad.bounds.width,
                    height: quad.bounds.height,
                };
                let path = rounded_rectangle(zero_bounds, fill_border_radius);

                quad_mask.fill_path(
                    &path,
                    tiny_skia::FillRule::EvenOdd,
                    true,
                    transform,
                );
                let path_bounds = Rectangle {
                    x: border_width / 2.0,
                    y: border_width / 2.0,
                    width: quad.bounds.width - border_width,
                    height: quad.bounds.height - border_width,
                };

                let border_radius_path =
                    rounded_rectangle(path_bounds, border_radius);

                temp_pixmap.stroke_path(
                    &border_radius_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            border_color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    Some(&quad_mask),
                );

                pixels.draw_pixmap(
                    quad.bounds.x as i32,
                    quad.bounds.y as i32,
                    temp_pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    transform,
                    clip_mask,
                );
            }
        }

        if !uniform_border && border_widths.into_iter().any(|width| width > 0.0)
        {
            draw_asymmetric_border(
                quad.bounds,
                physical_bounds,
                fill_border_radius,
                border_widths,
                border_colors,
                transform,
                pixels,
                clip_mask,
            );
        }
    }

    /// The fill of a quad as a path: rounded corners or a gradient.
    fn fill_quad_path(
        &mut self,
        quad: &Quad,
        background: &Background,
        path: &tiny_skia::Path,
        transform: tiny_skia::Transform,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        pixels.fill_path(
            path,
            &tiny_skia::Paint {
                shader: match background {
                    Background::Color(color) => {
                        tiny_skia::Shader::SolidColor(into_color(*color))
                    }
                    Background::Gradient(Gradient::Linear(linear)) => {
                        let (start, end) =
                            linear.angle.to_distance(&quad.bounds);

                        let stops: Vec<tiny_skia::GradientStop> = linear
                            .stops
                            .into_iter()
                            .flatten()
                            .map(|stop| {
                                tiny_skia::GradientStop::new(
                                    stop.offset,
                                    tiny_skia::Color::from_rgba(
                                        stop.color.b,
                                        stop.color.g,
                                        stop.color.r,
                                        stop.color.a,
                                    )
                                    .expect("Create color"),
                                )
                            })
                            .collect();

                        tiny_skia::LinearGradient::new(
                            tiny_skia::Point {
                                x: start.x,
                                y: start.y,
                            },
                            tiny_skia::Point { x: end.x, y: end.y },
                            if stops.is_empty() {
                                vec![tiny_skia::GradientStop::new(
                                    0.0,
                                    tiny_skia::Color::BLACK,
                                )]
                            } else {
                                stops
                            },
                            tiny_skia::SpreadMode::Pad,
                            tiny_skia::Transform::identity(),
                        )
                        .expect("Create linear gradient")
                    }
                },
                anti_alias: true,
                ..tiny_skia::Paint::default()
            },
            tiny_skia::FillRule::EvenOdd,
            transform,
            clip_mask,
        );
    }

    pub fn draw_text(
        &mut self,
        text: &Text,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
    ) {
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, paragraph.min_bounds)
                        * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                self.text_pipeline.draw_paragraph(
                    paragraph,
                    *position,
                    *color,
                    pixels,
                    clip_bounds,
                    transformation,
                );
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, editor.bounds) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                self.text_pipeline.draw_editor(
                    editor,
                    *position,
                    *color,
                    pixels,
                    clip_bounds,
                    transformation,
                );
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                letter_spacing,
                clip_bounds: local_clip_bounds,
            } => {
                let physical_bounds = *local_clip_bounds * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                self.text_pipeline.draw_cached(
                    content,
                    *bounds,
                    *color,
                    *size,
                    *line_height,
                    *font,
                    *align_x,
                    *align_y,
                    *shaping,
                    *letter_spacing,
                    pixels,
                    clip_bounds,
                    transformation,
                );
            }
            Text::Raw {
                raw,
                transformation: local_transformation,
            } => {
                let Some(buffer) = raw.buffer.upgrade() else {
                    return;
                };

                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(raw.clip_bounds * transformation))
                else {
                    return;
                };

                let (width, height) = buffer.size();

                let physical_bounds = Rectangle::new(
                    raw.position,
                    Size::new(
                        width.unwrap_or(clip_bounds.width),
                        height.unwrap_or(clip_bounds.height),
                    ),
                ) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                self.text_pipeline.draw_raw(
                    &buffer,
                    raw.position,
                    raw.color,
                    pixels,
                    clip_bounds,
                    transformation,
                );
            }
        }
    }

    pub fn draw_primitive(
        &mut self,
        primitive: &Primitive,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        match primitive {
            Primitive::Fill { path, paint, rule } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x(),
                        y: bounds.y(),
                        width: bounds.width(),
                        height: bounds.height(),
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = masked(clip_mask, physical_bounds, clip_bounds);

                pixels.fill_path(
                    path,
                    paint,
                    *rule,
                    into_transform(transformation),
                    clip_mask,
                );
            }
            Primitive::Rectangles { rectangles, color } => {
                let color = color.premultiply().to_color_u8();

                if color.alpha() == 0 {
                    return;
                }

                let (width, height) = (pixels.width(), pixels.height());
                let (left, top, right, bottom) =
                    mask_rect(clip_bounds, width, height);
                let data: &mut [[u8; 4]] =
                    bytemuck::cast_slice_mut(pixels.data_mut());

                for rectangle in rectangles {
                    let bounds = *rectangle * transformation;

                    if !clip_bounds.intersects(&bounds) {
                        continue;
                    }

                    let (x0, y0, x1, y1) = mask_rect(bounds, width, height);
                    let (x0, x1) = (x0.max(left), x1.min(right));

                    if x0 >= x1 {
                        continue;
                    }

                    for y in y0.max(top)..y1.min(bottom) {
                        let row = (y * width) as usize;

                        blend(
                            &mut data[row + x0 as usize..row + x1 as usize],
                            color,
                            256,
                        );
                    }
                }
            }
            Primitive::Stroke {
                path,
                paint,
                stroke,
            } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x() - stroke.width / 2.0,
                        y: bounds.y() - stroke.width / 2.0,
                        width: bounds.width() + stroke.width,
                        height: bounds.height() + stroke.width,
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = masked(clip_mask, physical_bounds, clip_bounds);

                pixels.stroke_path(
                    path,
                    paint,
                    stroke,
                    into_transform(transformation),
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_image(
        &mut self,
        image: &Image,
        _transformation: Transformation,
        _pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut tiny_skia::Mask,
        _clip_bounds: Rectangle,
    ) {
        match image {
            #[cfg(feature = "image")]
            Image::Raster { image, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask =
                    masked(_clip_mask, physical_bounds, _clip_bounds);

                let center = physical_bounds.center();
                let radians = f32::from(image.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    *bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(feature = "svg")]
            Image::Vector { svg, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask =
                    masked(_clip_mask, physical_bounds, _clip_bounds);

                let center = physical_bounds.center();
                let radians = f32::from(svg.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.vector_pipeline.draw(
                    &svg.handle,
                    svg.color,
                    svg.current_color,
                    *bounds,
                    svg.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(not(feature = "image"))]
            Image::Raster { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
            #[cfg(not(feature = "svg"))]
            Image::Vector { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
        }
    }

    pub fn trim(&mut self) {
        self.text_pipeline.trim_cache();

        #[cfg(feature = "image")]
        self.raster_pipeline.trim_cache();

        #[cfg(feature = "svg")]
        self.vector_pipeline.trim_cache();
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

fn into_transform(transformation: Transformation) -> tiny_skia::Transform {
    let translation = transformation.translation();

    tiny_skia::Transform {
        sx: transformation.scale_factor(),
        kx: 0.0,
        ky: 0.0,
        sy: transformation.scale_factor(),
        tx: translation.x,
        ty: translation.y,
    }
}

fn draw_asymmetric_border(
    bounds: Rectangle,
    physical_bounds: Rectangle,
    outer_radius: [f32; 4],
    widths: [f32; 4],
    colors: [Color; 4],
    transform: tiny_skia::Transform,
    pixels: &mut tiny_skia::PixmapMut<'_>,
    clip_mask: Option<&tiny_skia::Mask>,
) {
    let first_side = widths
        .iter()
        .position(|width| *width > 0.0)
        .expect("Draw a non-empty asymmetric border");

    if outer_radius.iter().all(|radius| *radius == 0.0) {
        for side in 0..4 {
            if widths[side] == 0.0 {
                continue;
            }

            pixels.fill_path(
                &border_side_path(bounds, widths, side),
                &tiny_skia::Paint {
                    shader: tiny_skia::Shader::SolidColor(into_color(
                        colors[side],
                    )),
                    anti_alias: true,
                    ..tiny_skia::Paint::default()
                },
                tiny_skia::FillRule::Winding,
                transform,
                clip_mask,
            );
        }

        return;
    }

    if widths.iter().enumerate().all(|(side, width)| {
        *width == 0.0 || colors[side] == colors[first_side]
    }) {
        pixels.fill_path(
            &asymmetric_border_path(bounds, outer_radius, widths),
            &tiny_skia::Paint {
                shader: tiny_skia::Shader::SolidColor(into_color(
                    colors[first_side],
                )),
                anti_alias: true,
                ..tiny_skia::Paint::default()
            },
            tiny_skia::FillRule::EvenOdd,
            transform,
            clip_mask,
        );

        return;
    }

    // Render only the transformed quad bounds. Allocating masks at the size of
    // the entire destination surface made every asymmetric border temporarily
    // consume a full render target.
    let x = (physical_bounds.x.floor() - 1.0)
        .max(0.0)
        .min(pixels.width() as f32) as u32;
    let y = (physical_bounds.y.floor() - 1.0)
        .max(0.0)
        .min(pixels.height() as f32) as u32;
    let right = (physical_bounds.x + physical_bounds.width).ceil() + 1.0;
    let bottom = (physical_bounds.y + physical_bounds.height).ceil() + 1.0;
    let right = right.max(0.0).min(pixels.width() as f32) as u32;
    let bottom = bottom.max(0.0).min(pixels.height() as f32) as u32;

    if x >= right || y >= bottom {
        return;
    }

    let width = right - x;
    let height = bottom - y;
    let transform = tiny_skia::Transform {
        tx: transform.tx - x as f32,
        ty: transform.ty - y as f32,
        ..transform
    };
    let mut ring_mask =
        tiny_skia::Mask::new(width, height).expect("Create border mask");
    ring_mask.fill_path(
        &asymmetric_border_path(bounds, outer_radius, widths),
        tiny_skia::FillRule::EvenOdd,
        true,
        transform,
    );

    let mut border =
        tiny_skia::Pixmap::new(width, height).expect("Create border pixmap");
    for side in 0..4 {
        if widths[side] == 0.0 {
            continue;
        }

        border.fill_path(
            &border_side_path(bounds, widths, side),
            &tiny_skia::Paint {
                shader: tiny_skia::Shader::SolidColor(into_color(colors[side])),
                anti_alias: true,
                ..tiny_skia::Paint::default()
            },
            tiny_skia::FillRule::Winding,
            transform,
            Some(&ring_mask),
        );
    }

    pixels.draw_pixmap(
        x as i32,
        y as i32,
        border.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::identity(),
        clip_mask,
    );
}

fn asymmetric_border_path(
    bounds: Rectangle,
    outer_radius: [f32; 4],
    widths: [f32; 4],
) -> tiny_skia::Path {
    let outer_path = rounded_rectangle(bounds, outer_radius);
    let [top, right, bottom, left] = widths;
    let inner_bounds = Rectangle {
        x: bounds.x + left,
        y: bounds.y + top,
        width: bounds.width - left - right,
        height: bounds.height - top - bottom,
    };

    if inner_bounds.width <= 0.0 || inner_bounds.height <= 0.0 {
        return outer_path;
    }

    let [top_left, top_right, bottom_right, bottom_left] = outer_radius;
    let inner_radius = [
        ((top_left - left).max(0.0), (top_left - top).max(0.0)),
        ((top_right - right).max(0.0), (top_right - top).max(0.0)),
        (
            (bottom_right - right).max(0.0),
            (bottom_right - bottom).max(0.0),
        ),
        (
            (bottom_left - left).max(0.0),
            (bottom_left - bottom).max(0.0),
        ),
    ];

    let mut builder = tiny_skia::PathBuilder::new();
    builder.push_path(&outer_path);
    builder
        .push_path(&rounded_rectangle_elliptical(inner_bounds, inner_radius));
    builder.finish().expect("Build asymmetric border")
}

fn border_side_path(
    bounds: Rectangle,
    widths: [f32; 4],
    side: usize,
) -> tiny_skia::Path {
    let [top, right, bottom, left] = widths;
    let x = bounds.x;
    let y = bounds.y;
    let far_x = bounds.x + bounds.width;
    let far_y = bounds.y + bounds.height;
    let points = match side {
        0 => [
            (x, y),
            (far_x, y),
            (far_x - right, y + top),
            (x + left, y + top),
        ],
        1 => [
            (far_x, y),
            (far_x, far_y),
            (far_x - right, far_y - bottom),
            (far_x - right, y + top),
        ],
        2 => [
            (far_x, far_y),
            (x, far_y),
            (x + left, far_y - bottom),
            (far_x - right, far_y - bottom),
        ],
        3 => [
            (x, far_y),
            (x, y),
            (x + left, y + top),
            (x + left, far_y - bottom),
        ],
        _ => unreachable!("Border side index"),
    };

    quadrilateral_path(points)
}

fn quadrilateral_path(points: [(f32, f32); 4]) -> tiny_skia::Path {
    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(points[0].0, points[0].1);
    for (x, y) in points.into_iter().skip(1) {
        builder.line_to(x, y);
    }
    builder.close();
    builder.finish().expect("Build border side")
}

/// pyzed: fills the part of `bounds` inside `clip`, both physical, over what is there.
///
/// It is most of what an interface draws: the backgrounds of the window, its panels and their
/// rows, one over the other. The whole pixels are filled, or blended, in a loop the compiler
/// vectorizes, without the stages of a pipeline.
fn fill_rectangle(
    bounds: Rectangle,
    color: tiny_skia::Color,
    clip: Rectangle,
    pixels: &mut tiny_skia::PixmapMut<'_>,
) {
    let color = color.premultiply().to_color_u8();

    if color.alpha() == 0 {
        return;
    }

    let (width, height) = (pixels.width() as usize, pixels.height() as usize);
    let surface = Rectangle {
        x: 0.0,
        y: 0.0,
        width: width as f32,
        height: height as f32,
    };
    let Some(visible) = bounds
        .intersection(&clip)
        .and_then(|visible| visible.intersection(&surface))
    else {
        return;
    };

    // The first and last pixels it touches on each axis and how much of them it covers, in 256
    // parts (nothing is negative here, so a cast rounds down)
    let span = |from: f32, length: f32, end: usize| {
        let to = ((from + length) * 256.0 + 0.5) as usize;
        let from = (from * 256.0 + 0.5) as usize;
        let first = from / 256;
        let last = (to.saturating_sub(1) / 256).min(end - 1).max(first);

        let (start, stop) = if first == last {
            (to.saturating_sub(from), 256)
        } else {
            (256 - from % 256, to - last * 256)
        };

        (first, last, start as u32, stop.min(256) as u32)
    };
    let (left, right, left_cover, right_cover) =
        span(visible.x, visible.width, width);
    let (top, bottom, top_cover, bottom_cover) =
        span(visible.y, visible.height, height);

    if left >= width || top >= height {
        return;
    }

    let data: &mut [[u8; 4]] = bytemuck::cast_slice_mut(pixels.data_mut());

    for y in top..=bottom {
        let row = &mut data[y * width + left..=y * width + right];
        let mut cover = if y == top { top_cover } else { 256 };
        if y == bottom {
            cover = cover * bottom_cover / 256;
        }

        let from = usize::from(left_cover < 256);
        let to = row.len() - usize::from(right_cover < 256 && row.len() > 1);

        if from == 1 {
            blend(&mut row[..1], color, cover * left_cover / 256);
        }
        if to < row.len() {
            blend(&mut row[to..], color, cover * right_cover / 256);
        }
        if from < to {
            blend(&mut row[from..to], color, cover);
        }
    }
}

/// pyzed: draws `color` over `pixels`, of which it covers `cover` parts of 256.
fn blend(
    pixels: &mut [[u8; 4]],
    color: tiny_skia::PremultipliedColorU8,
    cover: u32,
) {
    let source = [color.red(), color.green(), color.blue(), color.alpha()];

    if cover == 256 && color.is_opaque() {
        pixels.fill(source);
        return;
    }

    let source =
        source.map(|channel| (u32::from(channel) * cover / 256) as u16);
    let rest = 255 - source[3];

    for pixel in pixels {
        for (channel, source) in pixel.iter_mut().zip(source) {
            // Like tiny-skia's `div255`
            *channel =
                (source + ((u16::from(*channel) * rest + 255) >> 8)) as u8;
        }
    }
}

/// pyzed: a big quad cut in nine: its corners, drawn as paths, and the rectangles between them.
///
/// Filling or stroking the path of a whole panel, card or window goes through every one of its
/// rows, clipped ones included; most of the time what is drawn again is a small part of it, away
/// from its corners. The cuts are on whole pixels, so the pieces meet without seams.
struct Sliced {
    bounds: Rectangle,
    radii: [f32; 4],
    border: f32,
    clip: Rectangle,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Sliced {
    /// The side of the smallest middle worth cutting a quad for.
    const MIN_MIDDLE: f32 = 32.0;

    /// Everything is physical. `None` for a quad that is better drawn whole.
    fn new(
        bounds: Rectangle,
        radii: [f32; 4],
        border: f32,
        clip: Rectangle,
    ) -> Option<Self> {
        let corner = radii.into_iter().fold(border, f32::max);
        let (left, top) =
            ((bounds.x + corner).ceil(), (bounds.y + corner).ceil());
        let (right, bottom) = (
            (bounds.x + bounds.width - corner).floor(),
            (bounds.y + bounds.height - corner).floor(),
        );

        (right - left >= Self::MIN_MIDDLE && bottom - top >= Self::MIN_MIDDLE)
            .then(|| Self {
                bounds,
                radii,
                border,
                clip: snap_to_pixels(clip),
                left,
                top,
                right,
                bottom,
            })
    }

    fn fill(
        &self,
        color: tiny_skia::Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        mask: &tiny_skia::Mask,
    ) {
        let (x0, y0) = (self.bounds.x, self.bounds.y);
        let (x1, y1) = (x0 + self.bounds.width, y0 + self.bounds.height);

        for (x, y, right, bottom) in [
            (self.left, y0, self.right, self.top),
            (x0, self.top, x1, self.bottom),
            (self.left, self.bottom, self.right, y1),
        ] {
            fill_rectangle(
                between(x, y, right, bottom),
                color,
                self.clip,
                pixels,
            );
        }

        self.corners(mask, |corner, clip_mask| {
            let mut path = tiny_skia::PathBuilder::new();
            corner.outline(0.0, &mut path);
            path.line_to(corner.cut.0, corner.cut.1);
            path.close();

            if let Some(path) = path.finish() {
                pixels.fill_path(
                    &path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(color),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    tiny_skia::FillRule::EvenOdd,
                    tiny_skia::Transform::identity(),
                    clip_mask,
                );
            }
        });
    }

    /// The border, inside the bounds.
    fn stroke(
        &self,
        color: tiny_skia::Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        mask: &tiny_skia::Mask,
    ) {
        let (x0, y0) = (self.bounds.x, self.bounds.y);
        let (x1, y1) = (x0 + self.bounds.width, y0 + self.bounds.height);

        for (x, y, right, bottom) in [
            (self.left, y0, self.right, y0 + self.border),
            (self.left, y1 - self.border, self.right, y1),
            (x0, self.top, x0 + self.border, self.bottom),
            (x1 - self.border, self.top, x1, self.bottom),
        ] {
            fill_rectangle(
                between(x, y, right, bottom),
                color,
                self.clip,
                pixels,
            );
        }

        self.corners(mask, |corner, clip_mask| {
            let mut path = tiny_skia::PathBuilder::new();
            corner.outline(self.border / 2.0, &mut path);

            if let Some(path) = path.finish() {
                pixels.stroke_path(
                    &path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(color),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: self.border,
                        ..tiny_skia::Stroke::default()
                    },
                    tiny_skia::Transform::identity(),
                    clip_mask,
                );
            }
        });
    }

    /// Calls `draw` with each corner inside the clip bounds and the mask it needs.
    fn corners(
        &self,
        mask: &tiny_skia::Mask,
        mut draw: impl FnMut(Corner, Option<&tiny_skia::Mask>),
    ) {
        let (x0, y0) = (self.bounds.x, self.bounds.y);
        let (x1, y1) = (x0 + self.bounds.width, y0 + self.bounds.height);
        let [top_left, top_right, bottom_right, bottom_left] = self.radii;

        for (tip, cut, radius) in [
            ((x0, y0), (self.left, self.top), top_left),
            ((x1, y0), (self.right, self.top), top_right),
            ((x1, y1), (self.right, self.bottom), bottom_right),
            ((x0, y1), (self.left, self.bottom), bottom_left),
        ] {
            let area = between(
                tip.0.min(cut.0),
                tip.1.min(cut.1),
                tip.0.max(cut.0),
                tip.1.max(cut.1),
            );

            if area.intersects(&self.clip) {
                draw(
                    Corner { tip, cut, radius },
                    (!area.is_within(&self.clip)).then_some(mask),
                );
            }
        }
    }
}

/// pyzed: a corner of a [`Sliced`] quad: where its sides meet, the opposite point of its area
/// and its radius.
struct Corner {
    tip: (f32, f32),
    cut: (f32, f32),
    radius: f32,
}

impl Corner {
    /// Adds the outline of the corner, `inset` pixels inside the quad, from the cut of one side
    /// to the cut of the other.
    fn outline(&self, inset: f32, path: &mut tiny_skia::PathBuilder) {
        let toward = |from: f32, to: f32| (to - from).signum();
        let (dx, dy) = (
            toward(self.tip.0, self.cut.0),
            toward(self.tip.1, self.cut.1),
        );
        let (x, y) = (self.tip.0 + dx * inset, self.tip.1 + dy * inset);
        let radius = (self.radius - inset).max(0.0);
        // Both ends of the arc, on the vertical side and on the horizontal one
        let (vertical, horizontal) =
            ((x, y + dy * radius), (x + dx * radius, y));
        // Arcs go clockwise
        let clockwise = dx == dy;
        let (start, from, to, end) = if clockwise {
            ((x, self.cut.1), vertical, horizontal, (self.cut.0, y))
        } else {
            ((self.cut.0, y), horizontal, vertical, (x, self.cut.1))
        };

        path.move_to(start.0, start.1);
        maybe_line_to(path, from.0, from.1);
        if radius > 0.0 {
            arc_to(path, from.0, from.1, to.0, to.1, radius);
        }
        maybe_line_to(path, end.0, end.1);
    }
}

fn between(left: f32, top: f32, right: f32, bottom: f32) -> Rectangle {
    Rectangle {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

pub(crate) fn rounded_rectangle(
    bounds: Rectangle,
    border_radius: [f32; 4],
) -> tiny_skia::Path {
    let [top_left, top_right, bottom_right, bottom_left] = border_radius;

    if top_left == 0.0
        && top_right == 0.0
        && bottom_right == 0.0
        && bottom_left == 0.0
    {
        return tiny_skia::PathBuilder::from_rect(
            tiny_skia::Rect::from_xywh(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            )
            .expect("Build quad rectangle"),
        );
    }

    if top_left == top_right
        && top_left == bottom_right
        && top_left == bottom_left
        && top_left == bounds.width / 2.0
        && top_left == bounds.height / 2.0
    {
        return tiny_skia::PathBuilder::from_circle(
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
            top_left,
        )
        .expect("Build circle path");
    }

    let mut builder = tiny_skia::PathBuilder::new();

    builder.move_to(bounds.x + top_left, bounds.y);
    builder.line_to(bounds.x + bounds.width - top_right, bounds.y);

    if top_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width - top_right,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y + top_right,
            top_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bounds.width,
        bounds.y + bounds.height - bottom_right,
    );

    if bottom_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width,
            bounds.y + bounds.height - bottom_right,
            bounds.x + bounds.width - bottom_right,
            bounds.y + bounds.height,
            bottom_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bottom_left,
        bounds.y + bounds.height,
    );

    if bottom_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bottom_left,
            bounds.y + bounds.height,
            bounds.x,
            bounds.y + bounds.height - bottom_left,
            bottom_left,
        );
    }

    maybe_line_to(&mut builder, bounds.x, bounds.y + top_left);

    if top_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x,
            bounds.y + top_left,
            bounds.x + top_left,
            bounds.y,
            top_left,
        );
    }

    // pyzed: the border of a square corner at the start had a notch
    builder.close();

    builder.finish().expect("Build rounded rectangle path")
}

fn rounded_rectangle_elliptical(
    bounds: Rectangle,
    border_radius: [(f32, f32); 4],
) -> tiny_skia::Path {
    let [top_left, top_right, bottom_right, bottom_left] = border_radius;
    let clamp = |(x, y): (f32, f32)| {
        (x.min(bounds.width / 2.0), y.min(bounds.height / 2.0))
    };
    let (tlx, tly) = clamp(top_left);
    let (trx, try_) = clamp(top_right);
    let (brx, bry) = clamp(bottom_right);
    let (blx, bly) = clamp(bottom_left);

    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(bounds.x + tlx, bounds.y);
    builder.line_to(bounds.x + bounds.width - trx, bounds.y);
    arc_to_ellipse(
        &mut builder,
        bounds.x + bounds.width - trx,
        bounds.y,
        bounds.x + bounds.width,
        bounds.y + try_,
        trx,
        try_,
    );
    builder.line_to(bounds.x + bounds.width, bounds.y + bounds.height - bry);
    arc_to_ellipse(
        &mut builder,
        bounds.x + bounds.width,
        bounds.y + bounds.height - bry,
        bounds.x + bounds.width - brx,
        bounds.y + bounds.height,
        brx,
        bry,
    );
    builder.line_to(bounds.x + blx, bounds.y + bounds.height);
    arc_to_ellipse(
        &mut builder,
        bounds.x + blx,
        bounds.y + bounds.height,
        bounds.x,
        bounds.y + bounds.height - bly,
        blx,
        bly,
    );
    builder.line_to(bounds.x, bounds.y + tly);
    arc_to_ellipse(
        &mut builder,
        bounds.x,
        bounds.y + tly,
        bounds.x + tlx,
        bounds.y,
        tlx,
        tly,
    );
    builder.close();
    builder.finish().expect("Build asymmetric inner border")
}

fn maybe_line_to(path: &mut tiny_skia::PathBuilder, x: f32, y: f32) {
    if path.last_point() != Some(tiny_skia::Point { x, y }) {
        path.line_to(x, y);
    }
}

fn arc_to(
    path: &mut tiny_skia::PathBuilder,
    x_from: f32,
    y_from: f32,
    x_to: f32,
    y_to: f32,
    radius: f32,
) {
    let svg_arc = kurbo::SvgArc {
        from: kurbo::Point::new(f64::from(x_from), f64::from(y_from)),
        to: kurbo::Point::new(f64::from(x_to), f64::from(y_to)),
        radii: kurbo::Vec2::new(f64::from(radius), f64::from(radius)),
        x_rotation: 0.0,
        large_arc: false,
        sweep: true,
    };

    match kurbo::Arc::from_svg_arc(&svg_arc) {
        Some(arc) => {
            arc.to_cubic_beziers(0.1, |p1, p2, p| {
                path.cubic_to(
                    p1.x as f32,
                    p1.y as f32,
                    p2.x as f32,
                    p2.y as f32,
                    p.x as f32,
                    p.y as f32,
                );
            });
        }
        None => {
            path.line_to(x_to, y_to);
        }
    }
}

fn arc_to_ellipse(
    path: &mut tiny_skia::PathBuilder,
    x_from: f32,
    y_from: f32,
    x_to: f32,
    y_to: f32,
    radius_x: f32,
    radius_y: f32,
) {
    if radius_x == 0.0 || radius_y == 0.0 {
        path.line_to(x_to, y_to);
        return;
    }

    let svg_arc = kurbo::SvgArc {
        from: kurbo::Point::new(f64::from(x_from), f64::from(y_from)),
        to: kurbo::Point::new(f64::from(x_to), f64::from(y_to)),
        radii: kurbo::Vec2::new(f64::from(radius_x), f64::from(radius_y)),
        x_rotation: 0.0,
        large_arc: false,
        sweep: true,
    };

    match kurbo::Arc::from_svg_arc(&svg_arc) {
        Some(arc) => arc.to_cubic_beziers(0.1, |p1, p2, p| {
            path.cubic_to(
                p1.x as f32,
                p1.y as f32,
                p2.x as f32,
                p2.y as f32,
                p.x as f32,
                p.y as f32,
            );
        }),
        None => path.line_to(x_to, y_to),
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let x = ((x - a) / (b - a)).clamp(0.0, 1.0);

    x * x * (3.0 - 2.0 * x)
}

fn rounded_box_sdf(
    to_center: Vector,
    size: tiny_skia::Size,
    radii: &[f32],
) -> f32 {
    let radius = match (to_center.x > 0.0, to_center.y > 0.0) {
        (true, true) => radii[2],
        (true, false) => radii[1],
        (false, true) => radii[3],
        (false, false) => radii[0],
    };

    let x = (to_center.x.abs() - size.width() + radius).max(0.0);
    let y = (to_center.y.abs() - size.height() + radius).max(0.0);

    (x.powf(2.0) + y.powf(2.0)).sqrt() - radius
}

/// pyzed: the clip mask of each thread is a single rectangle, so it is redrawn by clearing the
/// last rectangle and filling the new one (nothing at all when it is the same) instead of
/// clearing the whole mask and filling a path: text and quads in scrollables ask for it a
/// thousand times a frame.
pub fn adjust_clip_mask(clip_mask: &mut tiny_skia::Mask, bounds: Rectangle) {
    let (width, height) = (clip_mask.width(), clip_mask.height());
    let new = mask_rect(bounds, width, height);
    let key = (clip_mask.data().as_ptr() as usize, width, height);

    let last = CLIP_MASK.with(|last| last.replace(Some((key, new))));

    match last {
        Some((last_key, old)) if last_key == key => {
            if old == new {
                return;
            }

            fill_mask_rect(clip_mask, old, 0);
        }
        _ => clip_mask.clear(),
    }

    fill_mask_rect(clip_mask, new, 255);
}

/// pyzed: the clip mask for something drawn over `physical_bounds`, `None` when it is all
/// inside `clip_bounds`; the mask is only redrawn when something needs it.
fn masked(
    clip_mask: &mut tiny_skia::Mask,
    physical_bounds: Rectangle,
    clip_bounds: Rectangle,
) -> Option<&tiny_skia::Mask> {
    if physical_bounds.is_within(&clip_bounds) {
        return None;
    }

    adjust_clip_mask(clip_mask, clip_bounds);
    Some(clip_mask)
}

/// pyzed: forgets the rectangle of the clip mask (a new mask may take the place of the old one).
pub fn forget_clip_mask() {
    CLIP_MASK.with(|last| last.set(None));
}

type MaskRect = (u32, u32, u32, u32);

/// pyzed: `bounds` with its edges on the pixels the clip mask covers for it.
pub fn snap_to_pixels(bounds: Rectangle) -> Rectangle {
    let (x0, y0) = (bounds.x.round(), bounds.y.round());
    let (x1, y1) = (
        (bounds.x + bounds.width).round(),
        (bounds.y + bounds.height).round(),
    );

    Rectangle {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
    }
}

thread_local! {
    static CLIP_MASK: std::cell::Cell<Option<((usize, u32, u32), MaskRect)>> =
        const { std::cell::Cell::new(None) };
}

/// The pixels a non anti-aliased fill of `bounds` covers (their centers are inside).
fn mask_rect(bounds: Rectangle, width: u32, height: u32) -> MaskRect {
    let clamp = |v: f32, max: u32| (v.round().max(0.0) as u32).min(max);

    (
        clamp(bounds.x, width),
        clamp(bounds.y, height),
        clamp(bounds.x + bounds.width, width),
        clamp(bounds.y + bounds.height, height),
    )
}

fn fill_mask_rect(
    clip_mask: &mut tiny_skia::Mask,
    (x0, y0, x1, y1): MaskRect,
    value: u8,
) {
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let stride = clip_mask.width() as usize;
    let data = clip_mask.data_mut();

    for y in y0 as usize..y1 as usize {
        data[y * stride + x0 as usize..y * stride + x1 as usize].fill(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::Point;
    use crate::graphics::text::{self, Raw};

    use std::borrow::Cow;
    use std::ops::Range;
    use std::sync::Arc;

    const WIDTH: u32 = 180;
    const HEIGHT: u32 = 60;
    const CLIP_EDGE: u32 = 48;

    /// `quad` over white, only inside `clip`.
    fn draw_quad(
        quad: &Quad,
        clip: Rectangle,
        scale: f32,
    ) -> tiny_skia::Pixmap {
        let mut pixels = tiny_skia::Pixmap::new(300, 240).unwrap();
        pixels.fill(tiny_skia::Color::WHITE);
        let mut mask = tiny_skia::Mask::new(300, 240).unwrap();
        forget_clip_mask();

        Engine::new().draw_quad(
            quad,
            &Background::Color(Color::from_rgba(0.2, 0.4, 0.6, 0.5)),
            Transformation::scale(scale),
            &mut pixels.as_mut(),
            &mut mask,
            clip,
        );

        pixels
    }

    #[cfg(feature = "geometry")]
    #[test]
    fn the_rectangles_of_a_canvas_are_drawn_like_their_paths() {
        use crate::geometry::Frame;
        use crate::graphics::geometry::frame::Backend as _;

        let window = Rectangle::with_size(Size::new(120.0, 80.0));
        let color = Color::from_rgba(0.2, 0.5, 0.9, 0.6);
        let mut frame = Frame::new(window);
        frame.translate(Vector::new(3.0, 2.0));
        let mut paths = Vec::new();

        for i in 0..60 {
            let (x, y) = ((i % 10) as f32 * 11.3, (i / 10) as f32 * 12.7);
            frame.fill_rectangle(Point::new(x, y), Size::new(5.2, 1.7), color);
            paths.push(Primitive::Fill {
                path: tiny_skia::PathBuilder::from_rect(
                    tiny_skia::Rect::from_xywh(x + 3.0, y + 2.0, 5.2, 1.7)
                        .unwrap(),
                ),
                paint: tiny_skia::Paint {
                    shader: tiny_skia::Shader::SolidColor(into_color(color)),
                    anti_alias: false,
                    ..tiny_skia::Paint::default()
                },
                rule: tiny_skia::FillRule::Winding,
            });
        }

        let crate::geometry::Geometry::Live { primitives, .. } =
            frame.into_geometry()
        else {
            unreachable!();
        };
        assert_eq!(primitives.len(), 1);

        let draw = |primitives: &[Primitive], clip: Rectangle| {
            let mut pixels = tiny_skia::Pixmap::new(120, 80).unwrap();
            pixels.fill(tiny_skia::Color::from_rgba8(250, 120, 30, 255));
            let mut mask = tiny_skia::Mask::new(120, 80).unwrap();
            forget_clip_mask();
            let mut engine = Engine::new();

            for primitive in primitives {
                engine.draw_primitive(
                    primitive,
                    Transformation::scale(1.25),
                    &mut pixels.as_mut(),
                    &mut mask,
                    clip,
                );
            }

            pixels
        };

        for clip in [window, between(17.0, 9.0, 60.0, 41.0)] {
            let ours = draw(&primitives, clip);
            let theirs = draw(&paths, clip);
            assert!(
                ours.data()
                    .iter()
                    .zip(theirs.data())
                    .all(|(a, b)| a.abs_diff(*b) <= 1)
            );
        }
    }

    #[test]
    fn a_rectangle_covers_its_edges_in_proportion() {
        let clip = Rectangle::with_size(Size::new(12.0, 12.0));
        let alpha = |bounds: Rectangle| {
            let mut pixels = tiny_skia::Pixmap::new(12, 12).unwrap();
            fill_rectangle(
                bounds,
                tiny_skia::Color::BLACK,
                clip,
                &mut pixels.as_mut(),
            );
            move |x: usize, y: usize| pixels.pixels()[y * 12 + x].alpha()
        };

        let whole = alpha(between(2.0, 3.0, 5.0, 6.0));
        assert_eq!([whole(1, 3), whole(2, 3), whole(4, 5)], [0, 255, 255]);
        assert_eq!([whole(5, 5), whole(4, 6)], [0, 0]);

        let half = alpha(between(2.5, 3.0, 5.25, 6.0));
        assert_eq!([half(2, 3), half(3, 3), half(5, 3)], [127, 255, 63]);

        let line = alpha(between(2.25, 3.0, 2.75, 9.5));
        assert_eq!([line(2, 3), line(3, 3), line(2, 9)], [127, 0, 63]);

        // Out of the surface, whole or in part
        let beyond = alpha(between(-4.0, -4.0, 40.0, 1.0));
        assert_eq!([beyond(0, 0), beyond(11, 0), beyond(0, 1)], [255, 255, 0]);
        let _ = alpha(between(40.0, 40.0, 50.0, 50.0));
        let _ = alpha(between(12.0, 2.0, 20.0, 5.0));
    }

    #[test]
    fn a_translucent_rectangle_blends_like_tiny_skia() {
        let color = tiny_skia::Color::from_rgba(0.2, 0.5, 0.9, 0.3).unwrap();
        let area = between(3.0, 2.0, 35.0, 9.0);
        let mut ours = tiny_skia::Pixmap::new(40, 12).unwrap();
        ours.fill(tiny_skia::Color::from_rgba8(250, 120, 30, 255));
        let mut theirs = ours.clone();

        fill_rectangle(area, color, area, &mut ours.as_mut());
        theirs.fill_rect(
            tiny_skia::Rect::from_ltrb(3.0, 2.0, 35.0, 9.0).unwrap(),
            &tiny_skia::Paint {
                shader: tiny_skia::Shader::SolidColor(color),
                ..tiny_skia::Paint::default()
            },
            tiny_skia::Transform::identity(),
            None,
        );

        assert!(
            ours.data()
                .iter()
                .zip(theirs.data())
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
    }

    #[test]
    fn a_big_quad_is_drawn_in_pieces_like_a_whole_one() {
        let window = Rectangle::with_size(Size::new(300.0, 240.0));

        for (position, radius, width, scale) in [
            (20.0, [12.0; 4], 1.0, 1.0),
            (20.0, [0.0, 4.0, 9.0, 16.0], 3.0, 1.0),
            (20.0, [0.0; 4], 2.0, 1.0),
            (13.3, [10.0; 4], 1.0, 1.0),
            (10.0, [8.0; 4], 1.0, 1.5),
        ] {
            let quad = Quad {
                bounds: Rectangle::new(
                    Point::new(position, position),
                    Size::new(160.0, 120.0),
                ),
                border: crate::core::Border {
                    color: Color::from_rgba(0.8, 0.1, 0.1, 0.6),
                    width,
                    radius: crate::core::border::Radius {
                        top_left: radius[0],
                        top_right: radius[1],
                        bottom_right: radius[2],
                        bottom_left: radius[3],
                    },
                    ..crate::core::Border::default()
                },
                ..Quad::default()
            };

            let whole = {
                let mut pixels = tiny_skia::Pixmap::new(300, 240).unwrap();
                pixels.fill(tiny_skia::Color::WHITE);
                let transform = tiny_skia::Transform::from_scale(scale, scale);
                let paint = |color| tiny_skia::Paint {
                    shader: tiny_skia::Shader::SolidColor(into_color(color)),
                    anti_alias: true,
                    ..tiny_skia::Paint::default()
                };
                pixels.fill_path(
                    &rounded_rectangle(quad.bounds, radius),
                    &paint(Color::from_rgba(0.2, 0.4, 0.6, 0.5)),
                    tiny_skia::FillRule::EvenOdd,
                    transform,
                    None,
                );
                pixels.stroke_path(
                    &rounded_rectangle(
                        quad.bounds.shrink(width / 2.0),
                        radius.map(|radius| (radius - width / 2.0).max(0.0)),
                    ),
                    &paint(quad.border.color),
                    &tiny_skia::Stroke {
                        width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    None,
                );
                pixels
            };

            let pieces = draw_quad(&quad, window, scale);
            let farthest = whole
                .data()
                .iter()
                .zip(pieces.data())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(farthest <= 12, "{radius:?} at {position}: {farthest}");

            // A part of it is the same as in the whole
            let clip =
                Rectangle::new(Point::new(25.0, 15.0), Size::new(150.0, 18.0));
            let part = draw_quad(&quad, clip, scale);
            for (i, (pixel, all)) in
                part.pixels().iter().zip(pieces.pixels()).enumerate()
            {
                let (x, y) = ((i % 300) as f32, (i / 300) as f32);
                if clip.contains(Point::new(x, y)) {
                    assert_eq!(pixel, all, "{radius:?} at {x}, {y}");
                } else {
                    assert_eq!(pixel.red(), 255, "outside, at {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn raw_text_respects_clip_bounds_and_keeps_inner_ink() {
        let pixels = draw_raw_text(
            (Some(WIDTH as f32), Some(HEIGHT as f32)),
            Rectangle::new(
                Point::ORIGIN,
                Size::new(CLIP_EDGE as f32, HEIGHT as f32),
            ),
            canvas_bounds(),
        );

        assert!(has_alpha(&pixels, 0..CLIP_EDGE));
        assert!(!has_alpha(&pixels, CLIP_EDGE..WIDTH));
    }

    #[test]
    fn raw_text_intersects_layer_clip_bounds() {
        let pixels = draw_raw_text(
            (Some(WIDTH as f32), Some(HEIGHT as f32)),
            canvas_bounds(),
            Rectangle::new(
                Point::ORIGIN,
                Size::new(CLIP_EDGE as f32, HEIGHT as f32),
            ),
        );

        assert!(has_alpha(&pixels, 0..CLIP_EDGE));
        assert!(!has_alpha(&pixels, CLIP_EDGE..WIDTH));
    }

    #[test]
    fn raw_text_without_a_complete_size_is_masked() {
        for size in [
            (None, None),
            (Some(WIDTH as f32), None),
            (None, Some(HEIGHT as f32)),
        ] {
            let pixels = draw_raw_text(
                size,
                Rectangle::new(
                    Point::ORIGIN,
                    Size::new(CLIP_EDGE as f32, HEIGHT as f32),
                ),
                canvas_bounds(),
            );

            assert!(has_alpha(&pixels, 0..CLIP_EDGE));
            assert!(!has_alpha(&pixels, CLIP_EDGE..WIDTH));
        }
    }

    fn draw_raw_text(
        size: (Option<f32>, Option<f32>),
        raw_clip_bounds: Rectangle,
        layer_clip_bounds: Rectangle,
    ) -> tiny_skia::Pixmap {
        let buffer = {
            let mut font_system =
                text::font_system().write().expect("Write font system");

            font_system.load_font(Cow::Borrowed(
                include_bytes!("../../graphics/fonts/FiraSans-Regular.ttf")
                    .as_slice(),
            ));

            let mut buffer = cosmic_text::Buffer::new(
                font_system.raw(),
                cosmic_text::Metrics::new(32.0, 40.0),
            );

            buffer.set_size(font_system.raw(), size.0, size.1);
            buffer.set_wrap(font_system.raw(), cosmic_text::Wrap::None);
            buffer.set_text(
                font_system.raw(),
                "MMMMMMMM",
                &cosmic_text::Attrs::new()
                    .family(cosmic_text::Family::Name("Fira Sans")),
                cosmic_text::Shaping::Advanced,
                None,
            );
            buffer.shape_until_scroll(font_system.raw(), false);

            Arc::new(buffer)
        };

        let text = Text::Raw {
            raw: Raw {
                buffer: Arc::downgrade(&buffer),
                position: Point::ORIGIN,
                color: Color::WHITE,
                clip_bounds: raw_clip_bounds,
            },
            transformation: Transformation::IDENTITY,
        };

        let mut pixels =
            tiny_skia::Pixmap::new(WIDTH, HEIGHT).expect("Create pixel map");

        Engine::new().draw_text(
            &text,
            Transformation::IDENTITY,
            &mut pixels.as_mut(),
            layer_clip_bounds,
        );

        pixels
    }

    fn canvas_bounds() -> Rectangle {
        Rectangle::new(Point::ORIGIN, Size::new(WIDTH as f32, HEIGHT as f32))
    }

    fn has_alpha(pixels: &tiny_skia::Pixmap, x_range: Range<u32>) -> bool {
        (0..HEIGHT).any(|y| {
            x_range.clone().any(|x| {
                let alpha = ((y * WIDTH + x) * 4 + 3) as usize;

                pixels.data()[alpha] > 0
            })
        })
    }

    use crate::core::border::Side;
    use crate::core::{Border, Shadow};

    fn draw_border(border: Border) -> tiny_skia::Pixmap {
        let mut engine = Engine::new();
        let mut pixmap = tiny_skia::Pixmap::new(32, 32).expect("Create pixmap");
        pixmap.fill(tiny_skia::Color::BLACK);
        let mut mask = tiny_skia::Mask::new(32, 32).expect("Create clip mask");
        let quad = Quad {
            bounds: Rectangle {
                x: 4.0,
                y: 4.0,
                width: 24.0,
                height: 24.0,
            },
            border,
            shadow: Shadow::default(),
            snap: false,
        };

        engine.draw_quad(
            &quad,
            &Background::Color(Color::WHITE),
            Transformation::IDENTITY,
            &mut pixmap.as_mut(),
            &mut mask,
            Rectangle {
                x: 0.0,
                y: 0.0,
                width: 32.0,
                height: 32.0,
            },
        );

        pixmap
    }

    fn pixel(color: Color) -> Option<tiny_skia::PremultipliedColorU8> {
        Some(into_color(color).to_color_u8().premultiply())
    }

    #[test]
    fn asymmetric_border_uses_each_side_and_allows_a_disabled_edge() {
        let pixmap = draw_border(
            Border::default()
                .rounded(5)
                .width(3)
                .top(Side::default().color(Color::from_rgb(1.0, 0.0, 0.0)))
                .right(Side::default().color(Color::from_rgb(0.0, 1.0, 0.0)))
                .bottom(Side::default().width(0))
                .left(
                    Side::default()
                        .color(Color::from_rgb(0.0, 0.0, 1.0))
                        .width(5),
                ),
        );

        assert_ne!(pixmap.pixel(16, 4), pixmap.pixel(27, 16));
        assert_eq!(pixmap.pixel(16, 27), pixmap.pixel(16, 16));
    }

    #[test]
    fn resolved_uniform_border_uses_the_resolved_side_color() {
        let base = Color::from_rgb(1.0, 0.0, 0.0);
        let resolved = Color::from_rgb(0.0, 1.0, 0.0);
        let side = Side::default().color(resolved);
        let pixmap = draw_border(
            Border::default()
                .color(base)
                .width(3)
                .top(side)
                .right(side)
                .bottom(side)
                .left(side),
        );

        assert_eq!(pixmap.pixel(16, 5), pixel(resolved));
        assert_ne!(pixmap.pixel(16, 5), pixel(base));
    }

    #[test]
    fn zero_radius_one_sided_border_only_paints_the_enabled_side() {
        let color = Color::from_rgb(1.0, 0.0, 0.0);
        let pixmap = draw_border(
            Border::default()
                .color(color)
                .bottom(Side::default().width(3)),
        );

        assert_eq!(pixmap.pixel(16, 26), pixel(color));
        assert_eq!(pixmap.pixel(16, 5), pixel(Color::WHITE));
        assert_eq!(pixmap.pixel(5, 16), pixel(Color::WHITE));
    }

    #[test]
    fn zero_radius_multicolor_border_skips_zero_width_sides() {
        let red = Color::from_rgb(1.0, 0.0, 0.0);
        let green = Color::from_rgb(0.0, 1.0, 0.0);
        let blue = Color::from_rgb(0.0, 0.0, 1.0);
        let pixmap = draw_border(
            Border::default()
                .width(3)
                .top(Side::default().color(red))
                .right(Side::default().color(green))
                .bottom(Side::default().width(0))
                .left(Side::default().color(blue)),
        );

        assert_eq!(pixmap.pixel(16, 5), pixel(red));
        assert_eq!(pixmap.pixel(26, 16), pixel(green));
        assert_eq!(pixmap.pixel(5, 16), pixel(blue));
        assert_eq!(pixmap.pixel(16, 26), pixel(Color::WHITE));
    }

    #[test]
    fn rounded_same_color_border_preserves_asymmetric_widths() {
        let color = Color::from_rgb(0.0, 0.0, 1.0);
        let pixmap = draw_border(
            Border::default()
                .color(color)
                .rounded(6)
                .width(2)
                .right(Side::default().width(5))
                .bottom(Side::default().width(0))
                .left(Side::default().width(4)),
        );

        assert_eq!(pixmap.pixel(16, 5), pixel(color));
        assert_eq!(pixmap.pixel(25, 16), pixel(color));
        assert_eq!(pixmap.pixel(6, 16), pixel(color));
        assert_eq!(pixmap.pixel(16, 26), pixel(Color::WHITE));
    }
}
