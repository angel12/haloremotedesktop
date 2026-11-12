//! App keyboard shortcuts. Terminals and remote screens send almost every key
//! to the remote computer, so these use combinations that rarely matter there,
//! and the widgets pass them up instead of sending them.

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Ctrl+Page Down.
    NextTab,
    /// Ctrl+Page Up.
    PreviousTab,
    /// Ctrl+Shift+W.
    CloseTab,
    /// F11.
    FullScreen,
    /// Ctrl+Alt+I, the Mac's ⌥⌘I.
    ToggleInspector,
    /// Tab, to the next field.
    FocusNext,
    /// Shift+Tab, to the previous field.
    FocusPrevious,
}

pub fn shortcut(key: &Key, m: Modifiers) -> Option<Shortcut> {
    match key {
        Key::Named(Named::PageDown) if m.control() && !m.shift() && !m.alt() => {
            Some(Shortcut::NextTab)
        }
        Key::Named(Named::PageUp) if m.control() && !m.shift() && !m.alt() => {
            Some(Shortcut::PreviousTab)
        }
        Key::Named(Named::F11) if m.is_empty() => Some(Shortcut::FullScreen),
        Key::Character(c)
            if m.control() && m.alt() && !m.shift() && c.eq_ignore_ascii_case("i") =>
        {
            Some(Shortcut::ToggleInspector)
        }
        Key::Character(c)
            if m.control() && m.shift() && !m.alt() && c.eq_ignore_ascii_case("w") =>
        {
            Some(Shortcut::CloseTab)
        }
        _ => None,
    }
}

/// Tab and Shift+Tab, between fields. Kept out of [`shortcut`]: terminals and
/// remote screens send Tab to the remote computer, so this only applies when no
/// widget used the key.
pub fn focus_move(key: &Key, m: Modifiers) -> Option<Shortcut> {
    match key {
        Key::Named(Named::Tab) if m.is_empty() => Some(Shortcut::FocusNext),
        Key::Named(Named::Tab) if m == Modifiers::SHIFT => Some(Shortcut::FocusPrevious),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_need_their_exact_modifiers() {
        let page_down = Key::Named(Named::PageDown);
        assert_eq!(
            shortcut(&page_down, Modifiers::CTRL),
            Some(Shortcut::NextTab)
        );
        assert_eq!(
            shortcut(&page_down, Modifiers::empty()),
            None,
            "plain Page Down is the remote's"
        );
        assert_eq!(
            shortcut(
                &Key::Character("W".into()),
                Modifiers::CTRL | Modifiers::SHIFT
            ),
            Some(Shortcut::CloseTab)
        );
        assert_eq!(
            shortcut(&Key::Character("w".into()), Modifiers::CTRL),
            None,
            "Ctrl+W deletes a word"
        );
        assert_eq!(
            shortcut(&Key::Named(Named::F11), Modifiers::empty()),
            Some(Shortcut::FullScreen)
        );
    }

    #[test]
    fn tab_moves_focus_but_stays_out_of_widget_shortcuts() {
        let tab = Key::Named(Named::Tab);
        assert_eq!(
            shortcut(&tab, Modifiers::empty()),
            None,
            "Tab is the remote's"
        );
        assert_eq!(
            focus_move(&tab, Modifiers::empty()),
            Some(Shortcut::FocusNext)
        );
        assert_eq!(
            focus_move(&tab, Modifiers::SHIFT),
            Some(Shortcut::FocusPrevious)
        );
        assert_eq!(
            focus_move(&tab, Modifiers::CTRL),
            None,
            "Ctrl+Tab is not ours"
        );
    }
}
