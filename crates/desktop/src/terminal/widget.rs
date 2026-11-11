//! The iced widget that draws a [`Terminal`] and turns input into [`Action`]s.

use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use iced::advanced::clipboard::Kind;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _, Text};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::alignment::Vertical;
use iced::keyboard::key::Named;
use iced::keyboard::{self, Key, Modifiers};
use iced::{mouse, Border, Color, Element, Event, Font, Length, Pixels, Rectangle, Size, Theme};

use super::input;
use super::palette::Palette;
use super::Terminal;

/// Space between the widget's edge and the grid.
const PAD: f32 = 6.0;

/// What the user did in the terminal.
#[derive(Debug, Clone)]
pub enum Action {
    /// Bytes for the remote shell.
    Input(Vec<u8>),
    /// The widget has room for a different grid; `cell` is a cell's size in pixels.
    Resize {
        cols: u16,
        rows: u16,
        cell: (f32, f32),
    },
    /// Scroll the scrollback; positive is up.
    Scroll(i32),
    /// Start (`start`) or extend a mouse selection.
    Select {
        point: Point,
        side: Side,
        start: bool,
    },
}

pub struct TerminalView<'a, Message> {
    terminal: &'a Terminal,
    font_size: f32,
    /// The session is over: no cursor, since nothing typed goes anywhere.
    ended: bool,
    on_action: Box<dyn Fn(Action) -> Message + 'a>,
}

impl<'a, Message> TerminalView<'a, Message> {
    pub fn new(terminal: &'a Terminal, on_action: impl Fn(Action) -> Message + 'a) -> Self {
        Self {
            terminal,
            font_size: 14.0,
            ended: false,
            on_action: Box::new(on_action),
        }
    }

    pub fn ended(mut self, ended: bool) -> Self {
        self.ended = ended;
        self
    }
}

struct State {
    focused: bool,
    /// Cell width and height, measured from the font at the first layout.
    cell: Option<(f32, f32)>,
    /// The last grid size asked for, so a resize is published once.
    reported: Option<(u16, u16)>,
    dragging: bool,
    /// Wheel movement not yet worth a whole line.
    scroll_rest: f32,
    modifiers: Modifiers,
}

fn font(flags: Flags) -> Font {
    let mut f = Font::MONOSPACE;
    if flags.contains(Flags::BOLD) {
        f.weight = iced::font::Weight::Bold;
    }
    if flags.contains(Flags::ITALIC) {
        f.style = iced::font::Style::Italic;
    }
    f
}

/// A row of neighbouring cells drawn as one string.
struct Run {
    text: String,
    x: f32,
    y: f32,
    color: Color,
    font: Font,
    line: i32,
    next_col: usize,
    ascii: bool,
}

impl<'a, Message> TerminalView<'a, Message> {
    fn grid_size(&self, bounds: Rectangle, cell: (f32, f32)) -> (u16, u16) {
        let cols = ((bounds.width - 2.0 * PAD) / cell.0).floor().max(2.0);
        let rows = ((bounds.height - 2.0 * PAD) / cell.1).floor().max(1.0);
        (
            cols.min(f32::from(u16::MAX)) as u16,
            rows.min(f32::from(u16::MAX)) as u16,
        )
    }

    /// The grid cell under `position` (relative to the widget), and which half of it.
    fn grid_point(&self, position: iced::Point, cell: (f32, f32)) -> (Point, Side) {
        let (cols, rows) = self.terminal.size();
        let x = (position.x - PAD).max(0.0);
        let y = (position.y - PAD).max(0.0);
        let col = ((x / cell.0) as usize).min(usize::from(cols.max(1)) - 1);
        let row = ((y / cell.1) as usize).min(usize::from(rows.max(1)) - 1);
        let side = if x - col as f32 * cell.0 < cell.0 / 2.0 {
            Side::Left
        } else {
            Side::Right
        };
        let offset = self.terminal.term.grid().display_offset();
        let line = i32::try_from(row).unwrap_or(i32::MAX) - i32::try_from(offset).unwrap_or(0);
        (Point::new(Line(line), Column(col)), side)
    }

    fn publish(&self, shell: &mut Shell<'_, Message>, action: Action) {
        shell.publish((self.on_action)(action));
    }
}

fn measure<R: text::Renderer<Font = Font>>(font_size: f32) -> (f32, f32) {
    let sample = "MMMMMMMMMM";
    let paragraph = R::Paragraph::with_text(Text {
        content: sample,
        bounds: Size::INFINITE,
        size: Pixels(font_size),
        line_height: text::LineHeight::Relative(1.0),
        font: Font::MONOSPACE,
        align_x: text::Alignment::Left,
        align_y: Vertical::Top,
        shaping: text::Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    let width = paragraph.min_bounds().width / sample.len() as f32;
    (width.max(1.0), (font_size * 1.3).ceil())
}

impl<'a, Message, R> Widget<Message, Theme, R> for TerminalView<'a, Message>
where
    R: text::Renderer<Font = Font>,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            focused: true,
            cell: None,
            reported: None,
            dragging: false,
            scroll_rest: 0.0,
            modifiers: Modifiers::empty(),
        })
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &R, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        if state.cell.is_none() {
            state.cell = Some(measure::<R>(self.font_size));
        }
        layout::Node::new(limits.width(Length::Fill).height(Length::Fill).max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &R,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let Some(cell) = state.cell else {
            return;
        };
        let bounds = layout.bounds();

        let size = self.grid_size(bounds, cell);
        if size != self.terminal.size() && state.reported != Some(size) {
            state.reported = Some(size);
            self.publish(
                shell,
                Action::Resize {
                    cols: size.0,
                    rows: size.1,
                    cell,
                },
            );
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(position) = cursor.position_in(bounds) {
                    state.focused = true;
                    state.dragging = true;
                    let (point, side) = self.grid_point(position, cell);
                    self.publish(
                        shell,
                        Action::Select {
                            point,
                            side,
                            start: true,
                        },
                    );
                    shell.capture_event();
                } else {
                    state.focused = false;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(position) = cursor.position() {
                    let relative = iced::Point::new(position.x - bounds.x, position.y - bounds.y);
                    let (point, side) = self.grid_point(relative, cell);
                    self.publish(
                        shell,
                        Action::Select {
                            point,
                            side,
                            start: false,
                        },
                    );
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging = false;
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * 3.0,
                    mouse::ScrollDelta::Pixels { y, .. } => y / cell.1,
                } + state.scroll_rest;
                let whole = lines.trunc();
                state.scroll_rest = lines - whole;
                let n = whole as i32;
                if n != 0 {
                    let mode = self.terminal.mode();
                    if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                        // Full-screen programs (less, vim) get arrow keys instead.
                        let key = if n > 0 {
                            Named::ArrowUp
                        } else {
                            Named::ArrowDown
                        };
                        let one = input::encode(&Key::Named(key), Modifiers::empty(), None, mode)
                            .unwrap_or_default();
                        self.publish(shell, Action::Input(one.repeat(n.unsigned_abs() as usize)));
                    } else {
                        self.publish(shell, Action::Scroll(n));
                    }
                }
                shell.capture_event();
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => state.modifiers = *m,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) if state.focused && crate::shortcuts::shortcut(key, *modifiers).is_none() => {
                let m = *modifiers;
                let character =
                    |c: &str| matches!(key, Key::Character(k) if k.eq_ignore_ascii_case(c));
                let rows = i32::from(self.terminal.size().1);
                if m.control() && m.shift() && character("c") {
                    if let Some(selected) = self.terminal.selection_text() {
                        clipboard.write(Kind::Standard, selected);
                    }
                } else if (m.control() && m.shift() && character("v"))
                    || (m.shift() && matches!(key, Key::Named(Named::Insert)))
                {
                    if let Some(pasted) = clipboard.read(Kind::Standard) {
                        let bytes = input::paste(&pasted, self.terminal.mode());
                        self.publish(shell, Action::Input(bytes));
                    }
                } else if m.shift() && matches!(key, Key::Named(Named::PageUp)) {
                    self.publish(shell, Action::Scroll(rows - 1));
                } else if m.shift() && matches!(key, Key::Named(Named::PageDown)) {
                    self.publish(shell, Action::Scroll(1 - rows));
                } else if let Some(bytes) =
                    input::encode(key, m, text.as_deref(), self.terminal.mode())
                {
                    self.publish(shell, Action::Input(bytes));
                } else {
                    return;
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let Some((cw, ch)) = state.cell else {
            return;
        };
        let bounds = layout.bounds();
        let palette = Palette::from_theme(theme);
        renderer.fill_quad(
            Quad {
                bounds,
                ..Quad::default()
            },
            palette.bg,
        );

        let content = self.terminal.term.renderable_content();
        let offset = i32::try_from(content.display_offset).unwrap_or(0);
        let colors = content.colors;
        let cursor = content.cursor;
        let selection = content.selection;
        let show_cursor = cursor.shape != CursorShape::Hidden && offset == 0 && !self.ended;
        let origin_x = bounds.x + PAD;
        let origin_y = bounds.y + PAD;
        let font_size = self.font_size;

        let flush = |renderer: &mut R, run: Run| {
            renderer.fill_text(
                Text {
                    content: run.text,
                    bounds: Size::new(bounds.width, ch),
                    size: Pixels(font_size),
                    line_height: text::LineHeight::Absolute(Pixels(ch)),
                    font: run.font,
                    align_x: text::Alignment::Left,
                    align_y: Vertical::Top,
                    shaping: if run.ascii {
                        text::Shaping::Basic
                    } else {
                        text::Shaping::Advanced
                    },
                    wrapping: text::Wrapping::None,
                },
                iced::Point::new(run.x, run.y),
                run.color,
                bounds,
            );
        };

        let mut run: Option<Run> = None;
        for item in content.display_iter {
            let point = item.point;
            let cell = item.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let row = point.line.0 + offset;
            let col = point.column.0;
            let x = origin_x + col as f32 * cw;
            let y = origin_y + row as f32 * ch;
            let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                2.0
            } else {
                1.0
            } * cw;

            let mut fg = palette.resolve(cell.fg, colors);
            let mut bg = palette.resolve(cell.bg, colors);
            if cell.flags.contains(Flags::DIM) {
                fg.a *= 0.66;
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if selection.is_some_and(|s| s.contains(point)) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let cell_rect = Rectangle::new(iced::Point::new(x, y), Size::new(width, ch));
            if bg != palette.bg {
                renderer.fill_quad(
                    Quad {
                        bounds: cell_rect,
                        ..Quad::default()
                    },
                    bg,
                );
            }
            if show_cursor && point == cursor.point {
                let (rect, filled) = match cursor.shape {
                    CursorShape::Beam => (
                        Rectangle {
                            width: 2.0,
                            ..cell_rect
                        },
                        true,
                    ),
                    CursorShape::Underline => (
                        Rectangle {
                            y: y + ch - 2.0,
                            height: 2.0,
                            ..cell_rect
                        },
                        true,
                    ),
                    CursorShape::HollowBlock => (cell_rect, false),
                    _ => (cell_rect, state.focused),
                };
                if filled {
                    renderer.fill_quad(
                        Quad {
                            bounds: rect,
                            ..Quad::default()
                        },
                        fg,
                    );
                    if rect == cell_rect {
                        fg = bg;
                    }
                } else {
                    renderer.fill_quad(
                        Quad {
                            bounds: rect,
                            border: Border {
                                color: fg,
                                width: 1.0,
                                radius: 0.0.into(),
                            },
                            ..Quad::default()
                        },
                        Color::TRANSPARENT,
                    );
                }
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(
                            iced::Point::new(x, y + ch - 2.0),
                            Size::new(width, 1.0),
                        ),
                        ..Quad::default()
                    },
                    fg,
                );
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(
                            iced::Point::new(x, y + ch / 2.0),
                            Size::new(width, 1.0),
                        ),
                        ..Quad::default()
                    },
                    fg,
                );
            }

            if cell.c == ' ' || cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let f = font(cell.flags);
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let continues = run.as_ref().is_some_and(|r| {
                !wide && r.line == point.line.0 && r.next_col == col && r.color == fg && r.font == f
            });
            if continues {
                if let Some(r) = run.as_mut() {
                    r.text.push(cell.c);
                    r.ascii &= cell.c.is_ascii();
                    r.next_col += 1;
                }
            } else {
                if let Some(done) = run.take() {
                    flush(renderer, done);
                }
                run = Some(Run {
                    text: cell.c.to_string(),
                    x,
                    y,
                    color: fg,
                    font: f,
                    line: point.line.0,
                    // A wide character always stands alone, so its own advance
                    // can't push the next cells out of their columns.
                    next_col: if wide { usize::MAX } else { col + 1 },
                    ascii: cell.c.is_ascii(),
                });
            }
        }
        if let Some(done) = run {
            flush(renderer, done);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &R,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a, Message, R> From<TerminalView<'a, Message>> for Element<'a, Message, Theme, R>
where
    Message: 'a,
    R: text::Renderer<Font = Font> + 'a,
{
    fn from(view: TerminalView<'a, Message>) -> Self {
        Element::new(view)
    }
}
