//! The look of the app, kept in one place so every screen matches the Mac
//! client: macOS system colours and text sizes, its button kinds (prominent,
//! bordered, borderless), grouped-form sections, sheets, and SF-Symbol-like
//! icons from Lucide.
//!
//! Screens build from these helpers rather than styling widgets by hand.

use iced::border::{self, Border};
use iced::theme::{palette, Mode, Palette};
use iced::widget::{
    button, center, column, container, mouse_area, opaque, pick_list, row, rule, scrollable, space,
    stack, text, text_input, toggler, Button, Column, Container, Text,
};
use iced::{Background, Color, Element, Fill, Font, Length, Padding, Shadow, Theme, Vector};

pub use lucide_icons::Icon;

/// The Lucide icon font, loaded at start-up (see `main.rs`).
pub const ICON_FONT_BYTES: &[u8] = lucide_icons::LUCIDE_FONT_BYTES;
pub const ICON_FONT: Font = Font::with_name("lucide");

// Text sizes: macOS's text styles, in points (= logical pixels).
pub const LARGE_TITLE: f32 = 26.0;
pub const TITLE: f32 = 22.0;
pub const TITLE2: f32 = 17.0;
pub const TITLE3: f32 = 15.0;
pub const BODY: f32 = 13.0;
pub const CALLOUT: f32 = 12.0;
pub const SUBHEADLINE: f32 = 11.0;
pub const CAPTION: f32 = 10.5;

// Spacing used throughout.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_S: f32 = 8.0;
pub const SPACE_M: f32 = 12.0;
pub const SPACE_L: f32 = 20.0;
pub const SPACE_XL: f32 = 32.0;

/// Corner radius of buttons, fields and selected rows.
const CONTROL_RADIUS: f32 = 6.0;
/// Corner radius of grouped-form boxes and overlays.
const GROUP_RADIUS: f32 = 10.0;

/// The app's theme for the system's light or dark mode.
pub fn theme(mode: Mode) -> Theme {
    let dark = mode == Mode::Dark;
    let palette = if dark {
        Palette {
            background: rgb(0x1E1E1E),
            text: Color::from_rgba(1.0, 1.0, 1.0, 0.88),
            primary: rgb(0x0A84FF),
            success: rgb(0x32D74B),
            warning: rgb(0xFF9F0A),
            danger: rgb(0xFF453A),
        }
    } else {
        Palette {
            background: Color::WHITE,
            text: Color::from_rgba(0.0, 0.0, 0.0, 0.86),
            primary: rgb(0x007AFF),
            success: rgb(0x28CD41),
            warning: rgb(0xFF9500),
            danger: rgb(0xFF3B30),
        }
    };
    let name = if dark { "Halo Dark" } else { "Halo Light" };
    Theme::custom_with_fn(name, palette, palette::Extended::generate)
}

const fn rgb(hex: u32) -> Color {
    Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn dark(theme: &Theme) -> bool {
    theme.extended_palette().is_dark
}

/// Black in light mode, white in dark mode, at `alpha`: macOS's fills and
/// separators are this ink over whatever is behind.
fn ink(theme: &Theme, alpha: f32) -> Color {
    if dark(theme) {
        Color::from_rgba(1.0, 1.0, 1.0, alpha)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, alpha)
    }
}

pub fn accent(theme: &Theme) -> Color {
    theme.palette().primary
}

/// Secondary label colour.
pub fn secondary(theme: &Theme) -> Color {
    ink(theme, if dark(theme) { 0.55 } else { 0.5 })
}

/// Tertiary label colour (placeholders, disabled text).
pub fn tertiary(theme: &Theme) -> Color {
    ink(theme, 0.26)
}

pub fn separator(theme: &Theme) -> Color {
    ink(theme, if dark(theme) { 0.14 } else { 0.1 })
}

fn sidebar_color(theme: &Theme) -> Color {
    if dark(theme) {
        rgb(0x282828)
    } else {
        rgb(0xF2F2F2)
    }
}

/// The colour of bars (tab bar, footers): macOS's `.bar` material, flattened.
fn bar_color(theme: &Theme) -> Color {
    if dark(theme) {
        rgb(0x2A2A2A)
    } else {
        rgb(0xF6F6F6)
    }
}

/// A raised surface: a sheet, a popover, an overlay card.
fn raised_color(theme: &Theme) -> Color {
    if dark(theme) {
        rgb(0x2C2C2E)
    } else {
        Color::WHITE
    }
}

/// The background of a remote session (Mac: white, or 12% white in dark mode).
pub fn session_background(theme: &Theme) -> Color {
    if dark(theme) {
        rgb(0x1F1F1F)
    } else {
        Color::WHITE
    }
}

/// Status colours for dots and labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Working,
    Attention,
    Problem,
    Idle,
}

pub fn tone_color(theme: &Theme, tone: Tone) -> Color {
    let p = theme.palette();
    match tone {
        Tone::Good => p.success,
        Tone::Working | Tone::Attention => p.warning,
        Tone::Problem => p.danger,
        Tone::Idle => ink(theme, 0.3),
    }
}

// ---------------------------------------------------------------------------
// Text and icons

/// A Lucide icon at `size`, in the surrounding text colour.
pub fn icon<'a>(icon: Icon, size: f32) -> Text<'a> {
    text(icon.unicode().to_string())
        .font(ICON_FONT)
        .size(size)
        .line_height(1.0)
}

/// An icon in the accent colour, as sidebar and hero icons are on the Mac.
pub fn tinted_icon<'a>(i: Icon, size: f32) -> Text<'a> {
    icon(i, size).style(|t: &Theme| text::Style {
        color: Some(accent(t)),
    })
}

pub fn bold() -> Font {
    Font {
        weight: iced::font::Weight::Semibold,
        ..Font::DEFAULT
    }
}

/// A big screen title (welcome, lock).
pub fn large_title<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    // Semibold, not Bold: some systems have no bold face for the default
    // family and fall back to a monospaced one.
    text(s).size(LARGE_TITLE).font(bold())
}

/// A sheet's or page's title.
pub fn title<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(TITLE2).font(bold())
}

pub fn headline<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(BODY).font(bold())
}

pub fn body<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(BODY)
}

/// Small grey text: addresses, explanations, origins.
pub fn caption<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(SUBHEADLINE).style(secondary_text)
}

/// Grey explanatory text at body size, under a form section.
pub fn footnote<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(CALLOUT).style(secondary_text)
}

pub fn error<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).size(CALLOUT).style(text::danger)
}

pub fn secondary_text(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(secondary(theme)),
    }
}

pub fn tone_text(tone: Tone) -> impl Fn(&Theme) -> text::Style {
    move |theme| text::Style {
        color: Some(match tone {
            Tone::Good | Tone::Working | Tone::Idle => secondary(theme),
            _ => tone_color(theme, tone),
        }),
    }
}

/// A small filled circle: connection and tab status.
pub fn dot<'a, M: 'a>(tone: Tone, size: f32) -> Element<'a, M> {
    container(space().width(size).height(size))
        .style(move |t: &Theme| container::Style {
            background: Some(tone_color(t, tone).into()),
            border: border::rounded(size / 2.0),
            ..container::Style::default()
        })
        .into()
}

/// A small capsule label ("View only", "default", a count).
pub fn pill<'a, M: 'a>(s: impl text::IntoFragment<'a>) -> Element<'a, M> {
    container(text(s).size(CAPTION).style(secondary_text))
        .padding([1, 6])
        .style(|t: &Theme| container::Style {
            background: Some(ink(t, 0.07).into()),
            border: border::rounded(999),
            ..container::Style::default()
        })
        .into()
}

// ---------------------------------------------------------------------------
// Buttons

fn shadowless(background: Option<Background>, text_color: Color, border: Border) -> button::Style {
    button::Style {
        background,
        text_color,
        border,
        shadow: Shadow::default(),
        snap: true,
    }
}

fn disabled(style: button::Style) -> button::Style {
    button::Style {
        background: style.background.map(|b| b.scale_alpha(0.5)),
        text_color: style.text_color.scale_alpha(0.4),
        ..style
    }
}

/// The default action: an accent-filled button (`.borderedProminent`).
pub fn prominent(theme: &Theme, status: button::Status) -> button::Style {
    let p = theme.extended_palette();
    let base = shadowless(
        Some(p.primary.base.color.into()),
        Color::WHITE,
        border::rounded(CONTROL_RADIUS),
    );
    match status {
        button::Status::Active => base,
        button::Status::Hovered => base.with_background(p.primary.strong.color),
        button::Status::Pressed => base.with_background(p.primary.strong.color.scale_alpha(0.85)),
        button::Status::Disabled => disabled(base),
    }
}

/// An ordinary push button (`.bordered`): a light raised control.
pub fn bordered(theme: &Theme, status: button::Status) -> button::Style {
    let fill = if dark(theme) {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::WHITE
    };
    let base = button::Style {
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if dark(theme) { 0.0 } else { 0.12 }),
            offset: Vector::new(0.0, 0.5),
            blur_radius: 1.0,
        },
        ..shadowless(
            Some(fill.into()),
            theme.palette().text,
            Border {
                color: ink(theme, if dark(theme) { 0.0 } else { 0.12 }),
                width: 0.5,
                radius: CONTROL_RADIUS.into(),
            },
        )
    };
    match status {
        button::Status::Active => base,
        button::Status::Hovered => base.with_background(if dark(theme) {
            Color::from_rgba(1.0, 1.0, 1.0, 0.2)
        } else {
            rgb(0xF7F7F7)
        }),
        button::Status::Pressed => base.with_background(ink(theme, 0.12)),
        button::Status::Disabled => disabled(base),
    }
}

/// A destructive push button: bordered, with red text.
pub fn destructive(theme: &Theme, status: button::Status) -> button::Style {
    let base = bordered(theme, status);
    let red = theme.palette().danger;
    button::Style {
        text_color: if status == button::Status::Disabled {
            red.scale_alpha(0.4)
        } else {
            red
        },
        ..base
    }
}

/// A destructive default action (confirming a delete): red-filled.
pub fn destructive_prominent(theme: &Theme, status: button::Status) -> button::Style {
    let red = theme.palette().danger;
    let base = shadowless(
        Some(red.into()),
        Color::WHITE,
        border::rounded(CONTROL_RADIUS),
    );
    match status {
        button::Status::Active => base,
        button::Status::Hovered | button::Status::Pressed => {
            base.with_background(red.scale_alpha(0.85))
        }
        button::Status::Disabled => disabled(base),
    }
}

/// A borderless button in the accent colour: inline actions in lists and forms.
pub fn link(theme: &Theme, status: button::Status) -> button::Style {
    let base = shadowless(None, accent(theme), Border::default());
    match status {
        button::Status::Active => base,
        button::Status::Hovered => base,
        button::Status::Pressed => button::Style {
            text_color: accent(theme).scale_alpha(0.6),
            ..base
        },
        button::Status::Disabled => disabled(base),
    }
}

/// A borderless icon button (toolbar, sidebar header, close boxes): no
/// chrome until hovered.
pub fn plain(theme: &Theme, status: button::Status) -> button::Style {
    let base = shadowless(None, secondary(theme), border::rounded(CONTROL_RADIUS));
    match status {
        button::Status::Active => base,
        button::Status::Hovered => button::Style {
            text_color: theme.palette().text,
            ..base.with_background(ink(theme, 0.07))
        },
        button::Status::Pressed => button::Style {
            text_color: theme.palette().text,
            ..base.with_background(ink(theme, 0.12))
        },
        button::Status::Disabled => disabled(base),
    }
}

/// A row in a list or the sidebar; `selected` draws the macOS selection.
pub fn list_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let fill = match (selected, status) {
            (true, _) => Some(ink(theme, if dark(theme) { 0.14 } else { 0.1 }).into()),
            (false, button::Status::Hovered) => Some(ink(theme, 0.04).into()),
            (false, button::Status::Pressed) => Some(ink(theme, 0.08).into()),
            _ => None,
        };
        shadowless(fill, theme.palette().text, border::rounded(CONTROL_RADIUS))
    }
}

/// A tab in the session tab bar (Mac: accent at 18% when selected).
pub fn tab(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let fill = match (selected, status) {
            (true, _) => Some(accent(theme).scale_alpha(0.18).into()),
            (false, button::Status::Hovered) => Some(ink(theme, 0.05).into()),
            _ => None,
        };
        shadowless(fill, theme.palette().text, border::rounded(CONTROL_RADIUS))
    }
}

/// A segment of a segmented control.
pub fn segment(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let base = if selected {
            bordered(theme, status)
        } else {
            shadowless(
                None,
                theme.palette().text,
                border::rounded(CONTROL_RADIUS - 1.0),
            )
        };
        match (selected, status) {
            (false, button::Status::Hovered) => base.with_background(ink(theme, 0.05)),
            _ => base,
        }
    }
}

/// A text button: `label` in a push button's padding.
pub fn push<'a, M: Clone + 'a>(label: impl text::IntoFragment<'a>) -> Button<'a, M> {
    button(text(label).size(BODY)).padding([3, 12])
}

/// The default (Return) action of a form or sheet.
pub fn primary_button<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    on_press: Option<M>,
) -> Button<'a, M> {
    push(label).style(prominent).on_press_maybe(on_press)
}

pub fn secondary_button<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    on_press: Option<M>,
) -> Button<'a, M> {
    push(label).style(bordered).on_press_maybe(on_press)
}

pub fn destructive_button<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    on_press: Option<M>,
) -> Button<'a, M> {
    push(label).style(destructive).on_press_maybe(on_press)
}

/// An inline accent-coloured action, such as "Reset to inherited".
pub fn link_button<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    on_press: Option<M>,
) -> Button<'a, M> {
    button(text(label).size(CALLOUT))
        .padding(0)
        .style(link)
        .on_press_maybe(on_press)
}

/// A borderless icon button, as in a toolbar.
pub fn icon_button<'a, M: Clone + 'a>(i: Icon, on_press: Option<M>) -> Button<'a, M> {
    button(icon(i, 15.0))
        .padding([5, 7])
        .style(plain)
        .on_press_maybe(on_press)
}

/// A push button with an icon before its label.
pub fn icon_label<'a, M: 'a>(i: Icon, label: impl text::IntoFragment<'a>) -> Element<'a, M> {
    row![icon(i, BODY), text(label).size(BODY)]
        .spacing(6)
        .align_y(iced::Center)
        .into()
}

/// The Cancel and default buttons of a form, right-aligned with the default
/// last, as macOS places them.
pub fn dialog_buttons<'a, M: Clone + 'a>(
    cancel: Option<(&'a str, M)>,
    default: Button<'a, M>,
) -> Element<'a, M> {
    let mut r = row![space::horizontal()]
        .spacing(SPACE_S)
        .align_y(iced::Center);
    if let Some((label, message)) = cancel {
        r = r.push(secondary_button(label, Some(message)));
    }
    r.push(default).into()
}

// ---------------------------------------------------------------------------
// Inputs

/// A text field with macOS's rounded border and accent focus ring.
pub fn field_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    let fill = if dark(theme) {
        Color::from_rgba(1.0, 1.0, 1.0, 0.06)
    } else {
        Color::WHITE
    };
    text_input::Style {
        background: if status == text_input::Status::Disabled {
            ink(theme, 0.04).into()
        } else {
            fill.into()
        },
        border: Border {
            color: if focused {
                accent(theme).scale_alpha(0.7)
            } else {
                ink(theme, if dark(theme) { 0.16 } else { 0.18 })
            },
            width: if focused { 2.0 } else { 1.0 },
            radius: CONTROL_RADIUS.into(),
        },
        icon: secondary(theme),
        placeholder: tertiary(theme),
        value: theme.palette().text,
        selection: accent(theme).scale_alpha(0.3),
    }
}

/// The sidebar's search field: a grey capsule with no border.
pub fn search_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: ink(theme, 0.06).into(),
        border: Border {
            color: if matches!(status, text_input::Status::Focused { .. }) {
                accent(theme).scale_alpha(0.5)
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            radius: 999.0.into(),
        },
        ..field_style(theme, status)
    }
}

/// A form text field.
pub fn field<'a, M: Clone + 'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, M> {
    text_input(placeholder, value)
        .size(BODY)
        .padding([5, 8])
        .style(field_style)
}

/// A pop-up button.
pub fn menu_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let b = bordered(
        theme,
        match status {
            pick_list::Status::Hovered | pick_list::Status::Opened { is_hovered: true } => {
                button::Status::Hovered
            }
            _ => button::Status::Active,
        },
    );
    pick_list::Style {
        text_color: theme.palette().text,
        placeholder_color: secondary(theme),
        handle_color: secondary(theme),
        background: b.background.unwrap_or(Color::TRANSPARENT.into()),
        border: b.border,
    }
}

/// A pop-up menu that looks like a borderless toolbar button.
pub fn toolbar_menu_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let hovered = matches!(
        status,
        pick_list::Status::Hovered | pick_list::Status::Opened { .. }
    );
    pick_list::Style {
        text_color: theme.palette().text,
        placeholder_color: theme.palette().text,
        handle_color: secondary(theme),
        background: if hovered {
            ink(theme, 0.07).into()
        } else {
            Color::TRANSPARENT.into()
        },
        border: border::rounded(CONTROL_RADIUS),
    }
}

/// A switch, as macOS draws a Toggle in a grouped form.
pub fn switch_style(theme: &Theme, status: toggler::Status) -> toggler::Style {
    let on = matches!(
        status,
        toggler::Status::Active { is_toggled: true }
            | toggler::Status::Hovered { is_toggled: true }
    );
    let disabled = matches!(status, toggler::Status::Disabled { .. });
    let track = if on { accent(theme) } else { ink(theme, 0.12) };
    toggler::Style {
        background: if disabled {
            track.scale_alpha(0.5)
        } else {
            track
        }
        .into(),
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: Color::WHITE.into(),
        foreground_border_width: 0.5,
        foreground_border_color: Color::from_rgba(0.0, 0.0, 0.0, 0.1),
        text_color: None,
        border_radius: None,
        padding_ratio: 0.1,
    }
}

pub fn switch<'a, M: 'a>(on: bool) -> toggler::Toggler<'a, M> {
    toggler(on).size(18).style(switch_style)
}

// ---------------------------------------------------------------------------
// Containers and layout

pub fn sidebar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(sidebar_color(theme).into()),
        text_color: Some(theme.palette().text),
        ..container::Style::default()
    }
}

/// A bar: the tab bar, footers, the notice strip.
pub fn bar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(bar_color(theme).into()),
        ..container::Style::default()
    }
}

pub fn session_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(session_background(theme).into()),
        ..container::Style::default()
    }
}

/// A floating card: status overlays, notices, prompts (macOS's
/// `.regularMaterial` in a rounded rectangle).
pub fn card_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(raised_color(theme).scale_alpha(0.97).into()),
        text_color: Some(theme.palette().text),
        border: Border {
            color: ink(theme, 0.1),
            width: 0.5,
            radius: GROUP_RADIUS.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 16.0,
        },
        snap: true,
    }
}

/// A grouped-form box.
pub fn group_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(ink(theme, if dark(theme) { 0.05 } else { 0.03 }).into()),
        border: Border {
            color: ink(theme, if dark(theme) { 0.08 } else { 0.06 }),
            width: 1.0,
            radius: GROUP_RADIUS.into(),
        },
        ..container::Style::default()
    }
}

/// A monospaced code box (recovery keys, fingerprints).
pub fn code_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(ink(theme, 0.05).into()),
        border: border::rounded(CONTROL_RADIUS),
        ..container::Style::default()
    }
}

pub fn separator_rule(theme: &Theme) -> rule::Style {
    rule::Style {
        color: separator(theme),
        ..rule::default(theme)
    }
}

pub fn hr<'a, M: 'a>() -> Element<'a, M> {
    rule::horizontal(1).style(separator_rule).into()
}

pub fn vr<'a, M: 'a>() -> Element<'a, M> {
    rule::vertical(1).style(separator_rule).into()
}

/// Thin overlay scrollbars, like macOS's.
pub fn thin_scrollbar() -> scrollable::Scrollbar {
    scrollable::Scrollbar::new()
        .width(6)
        .scroller_width(6)
        .margin(2)
}

pub fn scroll<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> scrollable::Scrollable<'a, M> {
    scrollable(content)
        .direction(scrollable::Direction::Vertical(thin_scrollbar()))
        .style(scroll_style)
}

pub fn scroll_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let base = scrollable::default(theme, status);
    let rail = |_: scrollable::Rail| scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: ink(theme, 0.25).into(),
            border: border::rounded(3),
        },
    };
    scrollable::Style {
        vertical_rail: rail(base.vertical_rail),
        horizontal_rail: rail(base.horizontal_rail),
        ..base
    }
}

/// One row of a grouped form: a label on the left, its control on the right.
pub fn form_row<'a, M: 'a>(
    label: impl text::IntoFragment<'a>,
    control: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    row![
        text(label).size(BODY).width(Length::FillPortion(2)),
        container(control.into())
            .width(Length::FillPortion(3))
            .align_x(iced::Right),
    ]
    .spacing(SPACE_M)
    .align_y(iced::Center)
    .into()
}

/// A section of a grouped form: an optional small header, then its rows in
/// a rounded box with separators between them, then an optional footer.
pub fn section<'a, M: 'a>(
    header: Option<&'a str>,
    rows: Vec<Element<'a, M>>,
    footer: Option<Element<'a, M>>,
) -> Element<'a, M> {
    let mut boxed = Column::new();
    let n = rows.len();
    for (i, r) in rows.into_iter().enumerate() {
        boxed = boxed.push(container(r).padding([8, 12]).width(Fill));
        if i + 1 < n {
            boxed = boxed.push(container(hr()).padding([0, 12]));
        }
    }
    let mut c = Column::new().spacing(6);
    if let Some(h) = header {
        c = c.push(container(headline(h)).padding([0, 4]));
    }
    if n > 0 {
        c = c.push(container(boxed).style(group_style).width(Fill));
    }
    if let Some(f) = footer {
        c = c.push(container(f).padding([0, 4]));
    }
    c.into()
}

/// A full-window screen (welcome, lock, recovery key): content centred in a
/// column at most 520 wide, as on the Mac.
pub fn screen<'a, M: 'a>(content: Column<'a, M>) -> Element<'a, M> {
    center(content.spacing(SPACE_L).max_width(520))
        .padding(SPACE_XL)
        .into()
}

/// A content-unavailable placeholder: big grey icon, title, description.
pub fn unavailable<'a, M: 'a>(
    i: Icon,
    heading: impl text::IntoFragment<'a>,
    description: Option<&'a str>,
) -> Element<'a, M> {
    let mut c = column![
        icon(i, 40.0).style(|t: &Theme| text::Style {
            color: Some(tertiary(t)),
        }),
        text(heading).size(TITLE2).font(bold()),
    ]
    .spacing(SPACE_S)
    .align_x(iced::Center);
    if let Some(d) = description {
        c = c.push(footnote(d).align_x(iced::Center));
    }
    center(c.max_width(320)).padding(SPACE_L).into()
}

/// A sheet over `base`: dims the window and shows `content` in a raised card
/// with `title` at the top and `buttons` (see [`dialog_buttons`]) at the
/// bottom. Clicks outside the card do nothing, as on macOS.
pub fn sheet<'a, M: Clone + 'a>(
    base: impl Into<Element<'a, M>>,
    title_text: Option<String>,
    width: f32,
    content: impl Into<Element<'a, M>>,
    buttons: Option<Element<'a, M>>,
) -> Element<'a, M> {
    let mut card = Column::new().spacing(SPACE_M);
    if let Some(t) = title_text {
        card = card.push(title(t));
    }
    card = card.push(
        scroll(container(content.into()).padding(Padding::ZERO.right(10))).height(Length::Shrink),
    );
    if let Some(b) = buttons {
        card = card.push(b);
    }
    let card: Container<'a, M> = container(card)
        .padding(SPACE_L)
        .width(width)
        .max_height(720)
        .style(card_style);
    stack![
        base.into(),
        opaque(mouse_area(center(card).padding(SPACE_L).style(
            |_: &Theme| container::Style {
                background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.25).into()),
                ..container::Style::default()
            }
        ))),
    ]
    .into()
}
