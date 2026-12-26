//! The terminal behind SSH tabs: alacritty_terminal's emulator, fed the session's
//! output, and an iced widget that draws it and turns keys into bytes.

mod input;
mod palette;
mod widget;

use std::sync::{Arc, Mutex, PoisonError};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

pub use widget::{Action, TerminalView};

/// Collects what the emulator asks of its host while it parses.
#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Something the host must do after output was parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Bytes for the remote side (answers to queries such as the cursor position).
    Reply(Vec<u8>),
    /// The window title; empty resets it.
    Title(String),
    Bell,
    /// OSC 52: the remote program put text on the clipboard.
    Copy(String),
}

pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    events: Listener,
    /// Cell width and height in logical pixels, from the last layout.
    cell: (f32, f32),
}

fn clamp_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        let events = Listener::default();
        let size = Size {
            cols: usize::from(cols.max(2)),
            lines: usize::from(rows.max(1)),
        };
        Self {
            term: Term::new(Config::default(), &size, events.clone()),
            parser: Processor::new(),
            events,
            cell: (8.0, 17.0),
        }
    }

    /// Columns and rows.
    pub fn size(&self) -> (u16, u16) {
        (
            clamp_u16(self.term.columns()),
            clamp_u16(self.term.screen_lines()),
        )
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell: (f32, f32)) {
        self.cell = cell;
        self.term.resize(Size {
            cols: usize::from(cols.max(2)),
            lines: usize::from(rows.max(1)),
        });
    }

    /// Parses output from the remote side.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.parser.advance(&mut self.term, bytes);
        let events =
            std::mem::take(&mut *self.events.0.lock().unwrap_or_else(PoisonError::into_inner));
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::PtyWrite(s) => Some(Effect::Reply(s.into_bytes())),
                Event::Title(t) => Some(Effect::Title(t)),
                Event::ResetTitle => Some(Effect::Title(String::new())),
                Event::Bell => Some(Effect::Bell),
                Event::ClipboardStore(_, s) => Some(Effect::Copy(s)),
                Event::ColorRequest(index, format) => {
                    let rgb = self.term.colors()[index].unwrap_or_else(|| palette::rgb(index));
                    Some(Effect::Reply(format(rgb).into_bytes()))
                }
                Event::TextAreaSizeRequest(format) => {
                    Some(Effect::Reply(format(self.window_size()).into_bytes()))
                }
                // ClipboardLoad is refused: a remote host doesn't get to read the
                // local clipboard.
                _ => None,
            })
            .collect()
    }

    fn window_size(&self) -> WindowSize {
        let (cols, rows) = self.size();
        WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width: self.cell.0 as u16,
            cell_height: self.cell.1 as u16,
        }
    }

    /// Scrolls the view through the scrollback; positive is up.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Starts (`start`) or extends a selection.
    pub fn select(&mut self, point: Point, side: Side, start: bool) {
        if start {
            self.term.selection = Some(Selection::new(SelectionType::Simple, point, side));
        } else if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// The visible text, one line per row, trailing spaces trimmed.
    #[cfg(test)]
    pub fn screen_text(&self) -> String {
        let mut lines = vec![String::new(); self.term.screen_lines()];
        for cell in self.term.grid().display_iter() {
            if let Ok(row) = usize::try_from(cell.point.line.0) {
                if let Some(line) = lines.get_mut(row) {
                    line.push(cell.c);
                }
            }
        }
        lines
            .iter()
            .map(|l| l.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_parsed_onto_the_screen() {
        let mut t = Terminal::new(20, 3);
        assert!(t.feed(b"hello\r\n\x1b[31mred\x1b[0m").is_empty());
        assert_eq!(t.screen_text(), "hello\nred");
    }

    #[test]
    fn a_cursor_position_query_is_answered() {
        let mut t = Terminal::new(20, 3);
        let effects = t.feed(b"ab\x1b[6n");
        assert_eq!(effects, vec![Effect::Reply(b"\x1b[1;3R".to_vec())]);
    }

    #[test]
    fn titles_and_bells_reach_the_host() {
        let mut t = Terminal::new(20, 3);
        let effects = t.feed(b"\x1b]0;build\x07\x07");
        assert_eq!(effects, vec![Effect::Title("build".into()), Effect::Bell]);
    }

    #[test]
    fn resizing_rewraps_to_the_new_width() {
        let mut t = Terminal::new(10, 3);
        t.feed(b"hello world");
        assert_eq!(t.screen_text(), "hello worl\nd");
        t.resize(40, 5, (8.0, 17.0));
        assert_eq!(t.size(), (40, 5));
        assert_eq!(t.screen_text(), "hello world");
    }
}
