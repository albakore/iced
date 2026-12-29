//! Draw and edit text.
use crate::core::text::editor::{
    self, Action, Cursor, Direction, Edit, Motion, Position, Selection,
};
use crate::core::text::highlighter::{self, Highlighter};
use crate::core::text::{LineHeight, Wrapping};
use crate::core::{Em, Font, Pixels, Point, Rectangle, Size};
use crate::text;

use cosmic_text::Edit as _;

use std::borrow::Cow;
use std::fmt;
use std::sync::{self, Arc, RwLock};

/// A multi-line text editor.
#[derive(Debug, PartialEq)]
pub struct Editor(Option<Arc<Internal>>);

struct Internal {
    editor: cosmic_text::Editor<'static>,
    selection: RwLock<Option<Selection>>,
    font: Font,
    bounds: Size,
    topmost_line_changed: Option<usize>,
    version: text::Version,
    letter_spacing: Em,
    /// pyzed: the editor changed since `update` last ran (it has to run again).
    changed: bool,
}

impl Editor {
    /// Creates a new empty [`Editor`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the buffer of the [`Editor`].
    pub fn buffer(&self) -> &cosmic_text::Buffer {
        buffer_from_editor(&self.internal().editor)
    }

    /// Creates a [`Weak`] reference to the [`Editor`].
    ///
    /// This is useful to avoid cloning the [`Editor`] when
    /// referential guarantees are unnecessary. For instance,
    /// when creating a rendering tree.
    pub fn downgrade(&self) -> Weak {
        let editor = self.internal();

        Weak {
            raw: Arc::downgrade(editor),
            bounds: editor.bounds,
        }
    }

    fn internal(&self) -> &Arc<Internal> {
        self.0
            .as_ref()
            .expect("Editor should always be initialized")
    }

    fn with_internal_mut<T>(
        &mut self,
        f: impl FnOnce(&mut Internal) -> T,
    ) -> T {
        let editor =
            self.0.take().expect("Editor should always be initialized");

        // TODO: Handle multiple strong references somehow
        let mut internal = Arc::try_unwrap(editor)
            .expect("Editor cannot have multiple strong references");

        // Clear cursor cache
        let _ = internal
            .selection
            .write()
            .expect("Write to cursor cache")
            .take();

        internal.changed = true;

        let result = f(&mut internal);

        self.0 = Some(Arc::new(internal));

        result
    }
}

impl editor::Editor for Editor {
    type Font = Font;

    fn with_text(text: &str) -> Self {
        let mut buffer = cosmic_text::Buffer::new_empty(cosmic_text::Metrics {
            font_size: 1.0,
            line_height: 1.0,
        });

        let mut font_system =
            text::font_system().write().expect("Write font system");

        // pyzed: nothing is shaped yet; `update` sets the font, the size and the bounds (the
        // lines were shaped twice, the first time with a font they never use).
        buffer.set_size(font_system.raw(), None, Some(0.0));

        buffer.set_text(
            font_system.raw(),
            text,
            &cosmic_text::Attrs::new(),
            cosmic_text::Shaping::Advanced,
            None,
        );

        Editor(Some(Arc::new(Internal {
            editor: cosmic_text::Editor::new(buffer),
            version: font_system.version(),
            ..Default::default()
        })))
    }

    fn set_text(&mut self, text: &str) {
        self.with_internal_mut(|internal| {
            let attributes =
                text::to_attributes(internal.font, internal.letter_spacing);
            let buffer = buffer_mut_from_editor(&mut internal.editor);

            let mut lines: Vec<_> = cosmic_text::LineIter::new(text)
                .map(|(range, ending)| (&text[range], ending))
                .collect();

            // The last line has no ending
            if lines.last().is_none_or(|(_, ending)| {
                *ending != cosmic_text::LineEnding::None
            }) {
                lines.push(("", cosmic_text::LineEnding::None));
            }

            let is_same =
                |old: &cosmic_text::BufferLine,
                 new: &(&str, cosmic_text::LineEnding)| {
                    old.text() == new.0 && old.ending() == new.1
                };

            let start = buffer
                .lines
                .iter()
                .zip(&lines)
                .take_while(|(old, new)| is_same(old, new))
                .count();

            let end = buffer.lines[start..]
                .iter()
                .rev()
                .zip(lines[start..].iter().rev())
                .take_while(|(old, new)| is_same(old, new))
                .count();

            let changed = start..buffer.lines.len() - end;

            if !changed.is_empty() || start + end < lines.len() {
                let _ = buffer.lines.splice(
                    changed,
                    lines[start..lines.len() - end].iter().map(
                        |(line, ending)| {
                            cosmic_text::BufferLine::new(
                                *line,
                                *ending,
                                cosmic_text::AttrsList::new(&attributes),
                                cosmic_text::Shaping::Advanced,
                            )
                        },
                    ),
                );

                internal.topmost_line_changed = Some(
                    internal
                        .topmost_line_changed
                        .map_or(start, |line| line.min(start)),
                );
            }

            buffer.set_scroll(cosmic_text::Scroll::default());
            buffer.set_redraw(true);

            internal.editor.set_selection(cosmic_text::Selection::None);
            internal.editor.set_cursor(cosmic_text::Cursor::new(0, 0));
        });
    }

    fn is_empty(&self) -> bool {
        let buffer = self.buffer();

        buffer.lines.is_empty()
            || (buffer.lines.len() == 1 && buffer.lines[0].text().is_empty())
    }

    fn line(&self, index: usize) -> Option<editor::Line<'_>> {
        self.buffer().lines.get(index).map(|line| editor::Line {
            text: Cow::Borrowed(line.text()),
            ending: match line.ending() {
                cosmic_text::LineEnding::Lf => editor::LineEnding::Lf,
                cosmic_text::LineEnding::CrLf => editor::LineEnding::CrLf,
                cosmic_text::LineEnding::Cr => editor::LineEnding::Cr,
                cosmic_text::LineEnding::LfCr => editor::LineEnding::LfCr,
                cosmic_text::LineEnding::None => editor::LineEnding::None,
            },
        })
    }

    fn line_count(&self) -> usize {
        self.buffer().lines.len()
    }

    fn copy(&self) -> Option<String> {
        self.internal().editor.copy_selection()
    }

    fn selection(&self) -> editor::Selection {
        let internal = self.internal();

        if let Ok(Some(cursor)) = internal.selection.read().as_deref() {
            return cursor.clone();
        }

        let cursor = internal.editor.cursor();
        let buffer = buffer_from_editor(&internal.editor);

        let cursor = match internal.editor.selection_bounds() {
            Some((start, end)) => {
                let line_height = buffer.metrics().line_height;
                let selected_lines = end.line - start.line + 1;

                let visual_lines_offset =
                    visual_lines_offset(start.line, buffer);

                let regions = buffer
                    .lines
                    .iter()
                    .skip(start.line)
                    .take(selected_lines)
                    .enumerate()
                    .flat_map(|(i, line)| {
                        highlight_line(
                            line,
                            if i == 0 { start.index } else { 0 },
                            if i == selected_lines - 1 {
                                end.index
                            } else {
                                line.text().len()
                            },
                        )
                    })
                    .enumerate()
                    .flat_map(|(visual_line, segments)| {
                        let y = (visual_line as i32 + visual_lines_offset)
                            as f32
                            * line_height
                            - buffer.scroll().vertical;

                        segments.into_iter().filter_map(move |(x, width)| {
                            (width > 0.0).then_some(Rectangle {
                                x,
                                width,
                                y,
                                height: line_height,
                            })
                        })
                    })
                    .collect();

                Selection::Range(regions)
            }
            _ => {
                let line_height = buffer.metrics().line_height;

                let visual_lines_offset =
                    visual_lines_offset(cursor.line, buffer);

                let line = buffer
                    .lines
                    .get(cursor.line)
                    .expect("Cursor line should be present");

                let layout =
                    line.layout_opt().expect("Line layout should be cached");

                let mut lines = layout.iter().enumerate();

                let (visual_line, offset) = lines
                    .find_map(|(i, line)| {
                        let start = line
                            .glyphs
                            .first()
                            .map(|glyph| glyph.start)
                            .unwrap_or(0);
                        let end = line
                            .glyphs
                            .last()
                            .map(|glyph| glyph.end)
                            .unwrap_or(0);

                        let is_cursor_before_start = start > cursor.index;

                        let is_cursor_before_end = match cursor.affinity {
                            cosmic_text::Affinity::Before => {
                                cursor.index <= end
                            }
                            cosmic_text::Affinity::After => cursor.index < end,
                        };

                        if is_cursor_before_start {
                            // Sometimes, the glyph we are looking for is right
                            // between lines. This can happen when a line wraps
                            // on a space.
                            // In that case, we can assume the cursor is at the
                            // end of the previous line.
                            // i is guaranteed to be > 0 because `start` is always
                            // 0 for the first line, so there is no way for the
                            // cursor to be before it.
                            Some((i - 1, layout[i - 1].w))
                        } else if is_cursor_before_end {
                            Some((i, caret_x(line, cursor.index)))
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| {
                        let last = layout.len().saturating_sub(1);

                        (
                            last,
                            layout
                                .last()
                                .map(|line| caret_x(line, cursor.index))
                                .unwrap_or(0.0),
                        )
                    });

                Selection::Caret(Point::new(
                    offset,
                    (visual_lines_offset + visual_line as i32) as f32
                        * line_height
                        - buffer.scroll().vertical,
                ))
            }
        };

        *internal.selection.write().expect("Write to cursor cache") =
            Some(cursor.clone());

        cursor
    }

    fn cursor(&self) -> Cursor {
        let editor = &self.internal().editor;

        let position = {
            let cursor = editor.cursor();

            Position {
                line: cursor.line,
                column: cursor.index,
            }
        };

        let selection = match editor.selection() {
            cosmic_text::Selection::None => None,
            cosmic_text::Selection::Normal(cursor)
            | cosmic_text::Selection::Line(cursor)
            | cosmic_text::Selection::Word(cursor) => Some(Position {
                line: cursor.line,
                column: cursor.index,
            }),
        };

        Cursor {
            position,
            selection,
        }
    }

    fn perform(&mut self, action: Action) {
        let mut font_system =
            text::font_system().write().expect("Write font system");

        self.with_internal_mut(|internal| {
            let editor = &mut internal.editor;

            match action {
                // Motion events
                Action::Move(motion) => {
                    if let Some((start, end)) = editor.selection_bounds() {
                        editor.set_selection(cosmic_text::Selection::None);

                        match motion {
                            // These motions are performed as-is even when a selection
                            // is present
                            Motion::Home
                            | Motion::End
                            | Motion::DocumentStart
                            | Motion::DocumentEnd => {
                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(to_motion(
                                        motion,
                                    )),
                                );
                            }
                            // Other motions simply move the cursor to one end of the selection
                            _ => editor.set_cursor(match motion.direction() {
                                Direction::Left => start,
                                Direction::Right => end,
                            }),
                        }
                    } else {
                        editor.action(
                            font_system.raw(),
                            cosmic_text::Action::Motion(to_motion(motion)),
                        );
                    }
                }

                // Selection events
                Action::Select(motion) => {
                    let cursor = editor.cursor();

                    if editor.selection_bounds().is_none() {
                        editor.set_selection(cosmic_text::Selection::Normal(
                            cursor,
                        ));
                    }

                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Motion(to_motion(motion)),
                    );

                    // Deselect if selection matches cursor position
                    if let Some((start, end)) = editor.selection_bounds()
                        && start.line == end.line
                        && start.index == end.index
                    {
                        editor.set_selection(cosmic_text::Selection::None);
                    }
                }
                Action::SelectWord => {
                    let cursor = editor.cursor();

                    editor.set_selection(cosmic_text::Selection::Word(cursor));
                }
                Action::SelectLine => {
                    let cursor = editor.cursor();

                    editor.set_selection(cosmic_text::Selection::Line(cursor));
                }
                Action::SelectAll => {
                    let buffer = buffer_from_editor(editor);

                    if buffer.lines.len() > 1
                        || buffer
                            .lines
                            .first()
                            .is_some_and(|line| !line.text().is_empty())
                    {
                        let cursor = editor.cursor();

                        editor.set_selection(cosmic_text::Selection::Normal(
                            cosmic_text::Cursor {
                                line: 0,
                                index: 0,
                                ..cursor
                            },
                        ));

                        editor.action(
                            font_system.raw(),
                            cosmic_text::Action::Motion(
                                cosmic_text::Motion::BufferEnd,
                            ),
                        );
                    }
                }

                // Editing events
                Action::Edit(edit) => {
                    let topmost_line_before_edit = editor
                        .selection_bounds()
                        .map(|(start, _)| start)
                        .unwrap_or_else(|| editor.cursor())
                        .line;

                    match edit {
                        Edit::Insert(c) => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Insert(c),
                            );
                        }
                        Edit::Paste(text) => {
                            editor.insert_string(&text, None);
                        }
                        Edit::Indent => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Indent,
                            );
                        }
                        Edit::Unindent => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Unindent,
                            );
                        }
                        Edit::Enter => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Enter,
                            );
                        }
                        Edit::Backspace => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Backspace,
                            );
                        }
                        Edit::Delete => {
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Delete,
                            );
                        }
                    }

                    let cursor = editor.cursor();
                    let selection_start = editor
                        .selection_bounds()
                        .map(|(start, _)| start)
                        .unwrap_or(cursor);

                    internal.topmost_line_changed = Some(
                        selection_start.line.min(topmost_line_before_edit),
                    );
                }

                // Mouse events
                Action::Click(position) => {
                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Click {
                            x: position.x as i32,
                            y: position.y as i32,
                        },
                    );
                }
                Action::Drag(position) => {
                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Drag {
                            x: position.x as i32,
                            y: position.y as i32,
                        },
                    );

                    // Deselect if selection matches cursor position
                    if let Some((start, end)) = editor.selection_bounds()
                        && start.line == end.line
                        && start.index == end.index
                    {
                        editor.set_selection(cosmic_text::Selection::None);
                    }
                }
                Action::Scroll { lines } => {
                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Scroll {
                            pixels: lines as f32
                                * buffer_from_editor(editor)
                                    .metrics()
                                    .line_height,
                        },
                    );
                }
            }
        });
    }

    fn move_to(&mut self, cursor: Cursor) {
        self.with_internal_mut(|internal| {
            // TODO: Expose `Affinity`
            internal.editor.set_cursor(cosmic_text::Cursor {
                line: cursor.position.line,
                index: cursor.position.column,
                affinity: cosmic_text::Affinity::Before,
            });

            if let Some(selection) = cursor.selection {
                internal
                    .editor
                    .set_selection(cosmic_text::Selection::Normal(
                        cosmic_text::Cursor {
                            line: selection.line,
                            index: selection.column,
                            affinity: cosmic_text::Affinity::Before,
                        },
                    ));
            }
        });
    }

    fn bounds(&self) -> Size {
        self.internal().bounds
    }

    fn min_bounds(&self) -> Size {
        let internal = self.internal();

        let (bounds, _has_rtl) =
            text::measure(buffer_from_editor(&internal.editor));

        bounds
    }

    fn update(
        &mut self,
        new_bounds: Size,
        new_font: Font,
        new_size: Pixels,
        new_line_height: LineHeight,
        new_letter_spacing: Em,
        new_wrapping: Wrapping,
        new_highlighter: &mut impl Highlighter,
    ) {
        // pyzed: a layout that changes nothing keeps the editor as it is. Every change makes a
        // new one, so the renderer repainted the whole editor after any layout (a tooltip
        // showing up elsewhere, a hover).
        {
            let internal = self.internal();
            let buffer = buffer_from_editor(&internal.editor);
            let metrics = buffer.metrics();

            if !internal.changed
                && internal.topmost_line_changed.is_none()
                && new_bounds == internal.bounds
                && new_font == internal.font
                && new_letter_spacing == internal.letter_spacing
                && new_size.0 == metrics.font_size
                && new_line_height.to_absolute(new_size).0
                    == metrics.line_height
                && text::to_wrap(new_wrapping) == buffer.wrap()
                && buffer.tab_width() == text::tab_width()
                && text::font_system()
                    .read()
                    .expect("Read font system")
                    .version()
                    == internal.version
            {
                return;
            }
        }

        self.with_internal_mut(|internal| {
            internal.changed = false;

            let mut font_system =
                text::font_system().write().expect("Write font system");

            let buffer = buffer_mut_from_editor(&mut internal.editor);

            if font_system.version() != internal.version {
                log::trace!("Updating `FontSystem` of `Editor`...");

                for line in buffer.lines.iter_mut() {
                    line.reset();
                }

                internal.version = font_system.version();
                internal.topmost_line_changed = Some(0);
            }

            if new_font != internal.font
                || new_letter_spacing != internal.letter_spacing
            {
                if new_font != internal.font {
                    log::trace!("Updating font of `Editor`...");
                }
                if new_letter_spacing != internal.letter_spacing {
                    log::trace!("Updating letter spacing of `Editor`...");
                }

                for line in buffer.lines.iter_mut() {
                    let _ = line.set_attrs_list(cosmic_text::AttrsList::new(
                        &text::to_attributes(new_font, new_letter_spacing),
                    ));
                }

                internal.font = new_font;
                internal.letter_spacing = new_letter_spacing;
                internal.topmost_line_changed = Some(0);
            }

            let metrics = buffer.metrics();
            let new_line_height = new_line_height.to_absolute(new_size);

            if new_size.0 != metrics.font_size
                || new_line_height.0 != metrics.line_height
            {
                log::trace!("Updating `Metrics` of `Editor`...");

                buffer.set_metrics(
                    font_system.raw(),
                    cosmic_text::Metrics::new(new_size.0, new_line_height.0),
                );
            }

            let new_wrap = text::to_wrap(new_wrapping);

            if new_wrap != buffer.wrap() {
                log::trace!("Updating `Wrap` strategy of `Editor`...");

                buffer.set_wrap(font_system.raw(), new_wrap);
            }

            // pyzed: tab stops every `text::tab_width()` columns.
            buffer.set_tab_width(font_system.raw(), text::tab_width());

            if new_bounds != internal.bounds {
                log::trace!("Updating size of `Editor`...");

                // pyzed: the lines do not depend on the height, but the buffer would lay all of
                // them out again (an editor as tall as its text grows with each new line).
                let kept =
                    (new_bounds.width == internal.bounds.width).then(|| {
                        let scroll = buffer.scroll();
                        buffer.set_scroll(cosmic_text::Scroll::default());
                        (std::mem::take(&mut buffer.lines), scroll)
                    });

                buffer.set_size(
                    font_system.raw(),
                    Some(new_bounds.width),
                    Some(new_bounds.height),
                );

                if let Some((lines, scroll)) = kept {
                    buffer.lines = lines;
                    buffer.set_scroll(scroll);
                }

                internal.bounds = new_bounds;
            }

            if let Some(topmost_line_changed) =
                internal.topmost_line_changed.take()
            {
                log::trace!(
                    "Notifying highlighter of line \
                    change: {topmost_line_changed}"
                );

                new_highlighter.change_line(topmost_line_changed);
            }

            internal.editor.shape_as_needed(font_system.raw(), false);
        });
    }

    fn highlight<H: Highlighter>(
        &mut self,
        font: Self::Font,
        highlighter: &mut H,
        format_highlight: impl Fn(&H::Highlight) -> highlighter::Format<Self::Font>,
    ) {
        self.highlight_until(
            font,
            highlighter,
            format_highlight,
            f32::INFINITY,
        );
    }

    fn highlight_until<H: Highlighter>(
        &mut self,
        font: Self::Font,
        highlighter: &mut H,
        format_highlight: impl Fn(&H::Highlight) -> highlighter::Format<Self::Font>,
        bottom: f32,
    ) {
        let internal = self.internal();
        let buffer = buffer_from_editor(&internal.editor);

        let scroll = buffer.scroll();
        let mut window = (internal.bounds.height.min(bottom.max(0.0))
            / buffer.metrics().line_height)
            .ceil() as i32;

        let last_visible_line = buffer.lines[scroll.line..]
            .iter()
            .enumerate()
            .find_map(|(i, line)| {
                let visible_lines = line
                    .layout_opt()
                    .as_ref()
                    .expect("Line layout should be cached")
                    .len() as i32;

                if window > visible_lines {
                    window -= visible_lines;
                    None
                } else {
                    Some(scroll.line + i)
                }
            })
            .unwrap_or(buffer.lines.len().saturating_sub(1));

        let current_line = highlighter.current_line();

        if current_line > last_visible_line {
            return;
        }

        let editor =
            self.0.take().expect("Editor should always be initialized");

        let mut internal = Arc::try_unwrap(editor)
            .expect("Editor cannot have multiple strong references");

        let mut font_system =
            text::font_system().write().expect("Write font system");

        let attributes = text::to_attributes(font, internal.letter_spacing);

        for line in &mut buffer_mut_from_editor(&mut internal.editor).lines
            [current_line..=last_visible_line]
        {
            let mut list = cosmic_text::AttrsList::new(&attributes);

            for (range, highlight) in highlighter.highlight_line(line.text()) {
                let format = format_highlight(&highlight);

                if format.color.is_some() || format.font.is_some() {
                    list.add_span(
                        range,
                        &cosmic_text::Attrs {
                            color_opt: format.color.map(text::to_color),
                            ..if let Some(font) = format.font {
                                text::to_attributes(
                                    font,
                                    internal.letter_spacing,
                                )
                            } else {
                                attributes.clone()
                            }
                        },
                    );
                }
            }

            let _ = line.set_attrs_list(list);
        }

        internal.editor.shape_as_needed(font_system.raw(), false);

        self.0 = Some(Arc::new(internal));
    }
}

impl Default for Editor {
    fn default() -> Self {
        Self(Some(Arc::new(Internal::default())))
    }
}

impl PartialEq for Internal {
    fn eq(&self, other: &Self) -> bool {
        self.font == other.font
            && self.bounds == other.bounds
            && buffer_from_editor(&self.editor).metrics()
                == buffer_from_editor(&other.editor).metrics()
    }
}

impl Default for Internal {
    fn default() -> Self {
        Self {
            editor: cosmic_text::Editor::new(cosmic_text::Buffer::new_empty(
                cosmic_text::Metrics {
                    font_size: 1.0,
                    line_height: 1.0,
                },
            )),
            selection: RwLock::new(None),
            font: Font::default(),
            bounds: Size::ZERO,
            topmost_line_changed: None,
            version: text::Version::default(),
            letter_spacing: Em::ZERO,
            changed: true,
        }
    }
}

impl fmt::Debug for Internal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Internal")
            .field("font", &self.font)
            .field("bounds", &self.bounds)
            .finish()
    }
}

/// A weak reference to an [`Editor`].
#[derive(Debug, Clone)]
pub struct Weak {
    raw: sync::Weak<Internal>,
    /// The bounds of the [`Editor`].
    pub bounds: Size,
}

impl Weak {
    /// Tries to update the reference into an [`Editor`].
    pub fn upgrade(&self) -> Option<Editor> {
        self.raw.upgrade().map(Some).map(Editor)
    }
}

impl PartialEq for Weak {
    fn eq(&self, other: &Self) -> bool {
        match (self.raw.upgrade(), other.raw.upgrade()) {
            (Some(p1), Some(p2)) => p1 == p2,
            _ => false,
        }
    }
}

/// pyzed: the selected parts of each visual line of `line` between the byte offsets `from` and
/// `to`, as `(x, width)` segments. Glyphs are placed by their own `x`, so right-to-left runs and
/// right-aligned lines (Arabic, Hebrew) are highlighted where they are drawn, in as many pieces as
/// a line mixing directions needs.
fn highlight_line(
    line: &cosmic_text::BufferLine,
    from: usize,
    to: usize,
) -> impl Iterator<Item = Vec<(f32, f32)>> + '_ {
    let layout = line.layout_opt().map(Vec::as_slice).unwrap_or_default();

    layout.iter().map(move |visual_line| {
        let mut spans: Vec<(f32, f32)> = visual_line
            .glyphs
            .iter()
            .filter(|glyph| glyph.start < to && glyph.end > from)
            .map(|glyph| (glyph.x, glyph.x + glyph.w))
            .collect();

        spans.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut segments: Vec<(f32, f32)> = Vec::new();

        for (left, right) in spans {
            match segments.last_mut() {
                Some((_, end)) if left <= *end + 0.5 => *end = end.max(right),
                _ => segments.push((left, right)),
            }
        }

        segments
            .into_iter()
            .map(|(left, right)| (left, right - left))
            .collect()
    })
}

/// pyzed: the x of a caret before the byte offset `index` of a visual line: on the left of its
/// glyph in a left-to-right run, on the right in a right-to-left one, and after the last glyph
/// (on the side its run ends) at the end of the line.
fn caret_x(line: &cosmic_text::LayoutLine, index: usize) -> f32 {
    if let Some(glyph) = line
        .glyphs
        .iter()
        .find(|glyph| glyph.start <= index && index < glyph.end)
    {
        return if glyph.level.is_rtl() {
            glyph.x + glyph.w
        } else {
            glyph.x
        };
    }

    match line
        .glyphs
        .iter()
        .filter(|glyph| glyph.end <= index)
        .max_by_key(|glyph| glyph.end)
    {
        Some(glyph) if glyph.level.is_rtl() => glyph.x,
        Some(glyph) => glyph.x + glyph.w,
        None => line.glyphs.first().map(|glyph| glyph.x).unwrap_or(0.0),
    }
}

fn visual_lines_offset(line: usize, buffer: &cosmic_text::Buffer) -> i32 {
    let scroll = buffer.scroll();

    let start = scroll.line.min(line);
    let end = scroll.line.max(line);

    let visual_lines_offset: usize = buffer.lines[start..]
        .iter()
        .take(end - start)
        .map(|line| line.layout_opt().map(Vec::len).unwrap_or_default())
        .sum();

    visual_lines_offset as i32 * if scroll.line < line { 1 } else { -1 }
}

fn to_motion(motion: Motion) -> cosmic_text::Motion {
    match motion {
        Motion::Left => cosmic_text::Motion::Left,
        Motion::Right => cosmic_text::Motion::Right,
        Motion::Up => cosmic_text::Motion::Up,
        Motion::Down => cosmic_text::Motion::Down,
        Motion::WordLeft => cosmic_text::Motion::LeftWord,
        Motion::WordRight => cosmic_text::Motion::RightWord,
        Motion::Home => cosmic_text::Motion::Home,
        Motion::End => cosmic_text::Motion::End,
        Motion::PageUp => cosmic_text::Motion::PageUp,
        Motion::PageDown => cosmic_text::Motion::PageDown,
        Motion::DocumentStart => cosmic_text::Motion::BufferStart,
        Motion::DocumentEnd => cosmic_text::Motion::BufferEnd,
    }
}

fn buffer_from_editor<'a, 'b>(
    editor: &'a impl cosmic_text::Edit<'b>,
) -> &'a cosmic_text::Buffer
where
    'b: 'a,
{
    match editor.buffer_ref() {
        cosmic_text::BufferRef::Owned(buffer) => buffer,
        cosmic_text::BufferRef::Borrowed(buffer) => buffer,
        cosmic_text::BufferRef::Arc(buffer) => buffer,
    }
}

fn buffer_mut_from_editor<'a, 'b>(
    editor: &'a mut impl cosmic_text::Edit<'b>,
) -> &'a mut cosmic_text::Buffer
where
    'b: 'a,
{
    match editor.buffer_ref_mut() {
        cosmic_text::BufferRef::Owned(buffer) => buffer,
        cosmic_text::BufferRef::Borrowed(buffer) => buffer,
        cosmic_text::BufferRef::Arc(_buffer) => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Editor, caret_x, highlight_line};
    use crate::core::text::editor::{self, Cursor, Editor as _};
    use crate::core::text::highlighter::PlainText;
    use crate::core::text::{LineHeight, Wrapping};
    use crate::core::{Em, Font, Pixels, Size};
    use crate::text;

    /// `content` shaped in a 300 px wide line.
    fn shaped(content: &str) -> cosmic_text::Buffer {
        let mut font_system =
            text::font_system().write().expect("Write font system");
        let mut buffer = cosmic_text::Buffer::new(
            font_system.raw(),
            cosmic_text::Metrics::new(16.0, 20.0),
        );
        buffer.set_size(font_system.raw(), Some(300.0), None);
        buffer.set_text(
            font_system.raw(),
            content,
            &cosmic_text::Attrs::new(),
            cosmic_text::Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(font_system.raw(), false);
        buffer
    }

    fn lines_of(editor: &Editor) -> Vec<String> {
        editor
            .buffer()
            .lines
            .iter()
            .map(|line| line.text().to_owned())
            .collect()
    }

    #[test]
    fn a_new_text_keeps_the_layout_of_the_lines_that_stay() {
        let update = |editor: &mut Editor| {
            editor.update(
                Size::new(400.0, 400.0),
                Font::MONOSPACE,
                Pixels(16.0),
                LineHeight::default(),
                Em::ZERO,
                Wrapping::None,
                &mut PlainText,
            );
        };
        let mut editor = Editor::with_text("one\ntwo\nthree\nfour\n");
        update(&mut editor);
        editor.move_to(Cursor {
            position: editor::Position { line: 3, column: 2 },
            selection: Some(editor::Position { line: 1, column: 0 }),
        });

        editor.set_text("one\n2\n2.5\nfour\n");

        assert_eq!(lines_of(&editor), ["one", "2", "2.5", "four", ""]);
        assert_eq!(editor.cursor().position.line, 0);
        assert_eq!(editor.cursor().selection, None);
        let laid_out: Vec<_> = editor
            .buffer()
            .lines
            .iter()
            .map(|line| line.layout_opt().is_some())
            .collect();
        assert_eq!(laid_out, [true, false, false, true, true]);

        update(&mut editor);
        let mut new = Editor::with_text("one\n2\n2.5\nfour\n");
        update(&mut new);
        assert_eq!(editor.min_bounds(), new.min_bounds());

        // A new height does not lay the lines out again, and shows as many as fit
        for height in [30.0, 400.0] {
            editor.update(
                Size::new(400.0, height),
                Font::MONOSPACE,
                Pixels(16.0),
                LineHeight::default(),
                Em::ZERO,
                Wrapping::None,
                &mut PlainText,
            );
            let shown = if height < 100.0 { 2 } else { 5 };
            assert_eq!(editor.buffer().layout_runs().count(), shown);
        }

        for text in ["", "one", "one\n", "a\none\n", "a\r\none"] {
            editor.set_text(text);
            assert_eq!(lines_of(&editor), lines_of(&Editor::with_text(text)));
        }
    }

    fn selected(content: &str, from: usize, to: usize) -> Vec<(f32, f32)> {
        let buffer = shaped(content);

        highlight_line(&buffer.lines[0], from, to)
            .flatten()
            .collect()
    }

    #[test]
    fn a_left_to_right_selection_starts_on_the_left() {
        let segments = selected("hello world", 0, 5);

        assert_eq!(segments.len(), 1);
        assert!(segments[0].0 < 1.0 && segments[0].1 > 10.0);
    }

    #[test]
    fn a_right_to_left_selection_is_where_its_letters_are() {
        // a Hebrew line is drawn on the right of the box: its first letters are its rightmost
        let first = selected("שלום עולם", 0, "של".len());
        let last = selected("שלום עולם", "שלום עו".len(), "שלום עולם".len());

        assert_eq!(first.len(), 1);
        assert!(first[0].0 > last[0].0 + last[0].1);
        assert!(first[0].0 + first[0].1 > 250.0);
    }

    #[test]
    fn a_caret_in_right_to_left_text_moves_left() {
        let buffer = shaped("שלום");
        let layout = &buffer.lines[0].layout_opt().unwrap()[0];
        let xs: Vec<f32> = (0..=4)
            .map(|i| {
                caret_x(
                    layout,
                    "שלום"
                        .char_indices()
                        .nth(i)
                        .map_or("שלום".len(), |(b, _)| b),
                )
            })
            .collect();

        assert!(xs.windows(2).all(|pair| pair[0] > pair[1]));
    }
}
