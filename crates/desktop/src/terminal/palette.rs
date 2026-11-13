//! Terminal colors: the 256-color palette, with the foreground and background taken
//! from the app's theme so the terminal matches light and dark mode.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
use iced::Color;

/// The 16 ANSI colors (Tango).
const ANSI: [(u8, u8, u8); 16] = [
    (0x2e, 0x34, 0x36),
    (0xcc, 0x00, 0x00),
    (0x4e, 0x9a, 0x06),
    (0xc4, 0xa0, 0x00),
    (0x34, 0x65, 0xa4),
    (0x75, 0x50, 0x7b),
    (0x06, 0x98, 0x9a),
    (0xd3, 0xd7, 0xcf),
    (0x55, 0x57, 0x53),
    (0xef, 0x29, 0x29),
    (0x8a, 0xe2, 0x34),
    (0xfc, 0xe9, 0x4f),
    (0x72, 0x9f, 0xcf),
    (0xad, 0x7f, 0xa8),
    (0x34, 0xe2, 0xe2),
    (0xee, 0xee, 0xec),
];

/// One of the 256 indexed colors: the ANSI 16, the 6×6×6 cube, then 24 grays.
/// Anything past 255 (the named foreground and background) is a light gray.
pub fn rgb(index: usize) -> Rgb {
    let (r, g, b) = match index {
        0..=15 => ANSI[index],
        16..=231 => {
            let i = index - 16;
            let level = |x: usize| if x == 0 { 0 } else { (55 + x * 40) as u8 };
            (level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        232..=255 => {
            let v = (8 + (index - 232) * 10) as u8;
            (v, v, v)
        }
        _ => (0xd3, 0xd7, 0xcf),
    };
    Rgb { r, g, b }
}

fn color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.r, rgb.g, rgb.b)
}

fn dim(c: Color) -> Color {
    Color {
        r: c.r * 0.66,
        g: c.g * 0.66,
        b: c.b * 0.66,
        a: c.a,
    }
}

pub struct Palette {
    pub fg: Color,
    pub bg: Color,
}

impl Palette {
    pub fn from_theme(theme: &iced::Theme) -> Self {
        let p = theme.palette();
        Self {
            fg: p.text,
            bg: p.background,
        }
    }

    /// A cell color, after any overrides the remote program set (OSC 4, 10, 11).
    pub fn resolve(&self, c: AnsiColor, overrides: &Colors) -> Color {
        match c {
            AnsiColor::Spec(rgb) => color(rgb),
            AnsiColor::Indexed(i) => {
                color(overrides[usize::from(i)].unwrap_or_else(|| rgb(usize::from(i))))
            }
            AnsiColor::Named(n) => {
                if let Some(rgb) = overrides[n] {
                    return color(rgb);
                }
                let i = n as usize;
                match n {
                    NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => {
                        self.fg
                    }
                    NamedColor::Background => self.bg,
                    NamedColor::DimForeground => dim(self.fg),
                    _ if i < 16 => color(rgb(i)),
                    _ => dim(color(rgb(i - NamedColor::DimBlack as usize))),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cube_and_grays_follow_xterm() {
        assert_eq!(rgb(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            rgb(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(rgb(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(rgb(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            rgb(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }

    #[test]
    fn dim_colors_are_darker_ansi_colors() {
        let p = Palette {
            fg: Color::WHITE,
            bg: Color::BLACK,
        };
        let overrides = Colors::default();
        let red = p.resolve(AnsiColor::Named(NamedColor::Red), &overrides);
        let dim_red = p.resolve(AnsiColor::Named(NamedColor::DimRed), &overrides);
        assert!(dim_red.r < red.r);
        assert_eq!(
            p.resolve(AnsiColor::Named(NamedColor::Background), &overrides),
            Color::BLACK
        );
    }
}
