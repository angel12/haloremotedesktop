//! RemoteApp windows: the server's windowing orders ([MS-RDPERP] 2.2.1.3)
//! folded into the list of windows a client draws.
//!
//! [MS-RDPERP]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/

use std::collections::BTreeMap;

use ironrdp_pdu::window::{DesktopOrder, ShowState, WindowOrder, WindowOrderBody, WindowingOrder};

/// "No window is active" in an Actively Monitored Desktop order.
const NO_WINDOW: u32 = 0xFFFF_FFFF;
/// `WS_EX_TOPMOST`.
const WS_EX_TOPMOST: u32 = 0x0000_0008;
/// `WS_EX_TOOLWINDOW`.
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
/// `WS_POPUP`.
const WS_POPUP: u32 = 0x8000_0000;
/// `WS_CAPTION`.
const WS_CAPTION: u32 = 0x00C0_0000;

/// One remote window, in remote desktop pixels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWindow {
    pub id: u32,
    /// The owning window, `0` for none (menus and dialogs have one).
    pub owner: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub style: u32,
    pub extended_style: u32,
    pub show: Option<ShowState>,
}

impl RemoteWindow {
    /// Shown or minimized (a client keeps those, to restore them), with an
    /// area to draw.
    pub fn drawable(&self) -> bool {
        matches!(
            self.show,
            Some(ShowState::Show | ShowState::Maximized | ShowState::Minimized)
        ) && self.width > 0
            && self.height > 0
            && self.width <= 16384
            && self.height <= 16384
            && self.width * self.height <= 32 * 1024 * 1024
            && self.x.unsigned_abs() <= 65536
            && self.y.unsigned_abs() <= 65536
    }

    pub fn minimized(&self) -> bool {
        self.show == Some(ShowState::Minimized)
    }

    pub fn topmost(&self) -> bool {
        self.extended_style & WS_EX_TOPMOST != 0
    }

    /// A menu, tooltip or other window without a caption that comes and goes
    /// with what it belongs to.
    pub fn transient(&self) -> bool {
        self.extended_style & WS_EX_TOOLWINDOW != 0
            || (self.style & WS_POPUP != 0 && self.style & WS_CAPTION != WS_CAPTION)
    }

    fn apply(&mut self, order: &WindowOrder) {
        let WindowOrderBody::State(state) = &order.body else {
            return;
        };
        if let Some(o) = state.owner_window_id {
            self.owner = o;
        }
        if let Some(t) = &state.title {
            self.title.clone_from(t);
        }
        if let Some(st) = state.style {
            self.style = st.style;
            self.extended_style = st.extended_style;
        }
        if let Some(sh) = state.show_state {
            self.show = Some(sh);
        }
        if let Some(p) = state.window_offset {
            (self.x, self.y) = (p.x, p.y);
        }
        if let Some(z) = state.window_size {
            (self.width, self.height) = (z.width, z.height);
        }
    }
}

// Keep spare metadata for hidden and over-budget windows. Later orders are
// deltas, so losing even one initial order makes the stream unreliable.
const MAX_TRACKED: usize = 512;
const MAX_DRAWN: usize = 256;

/// The server's windows, kept up to date from its orders.
#[derive(Debug, Default, Clone)]
pub struct WindowTracker {
    windows: BTreeMap<u32, RemoteWindow>,
    /// Topmost first, as the server last sent it.
    z_order: Vec<u32>,
    active: Option<u32>,
}

/// What a client draws: the drawable windows, bottom first, and the active one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowSnapshot {
    pub windows: Vec<RemoteWindow>,
    pub active: Option<u32>,
}

impl WindowTracker {
    /// Applies `orders` in order; `true` when [`Self::snapshot`] changed.
    /// End the session if the server exceeds the metadata limit.
    pub fn apply(&mut self, orders: &[WindowingOrder]) -> Result<bool, &'static str> {
        let before = self.snapshot();
        for order in orders {
            match order {
                WindowingOrder::Window(w) => match w.body {
                    WindowOrderBody::Deleted => {
                        self.windows.remove(&w.window_id);
                        self.z_order.retain(|&id| id != w.window_id);
                        if self.active == Some(w.window_id) {
                            self.active = None;
                        }
                    }
                    WindowOrderBody::State(_) => {
                        if self.windows.len() >= MAX_TRACKED
                            && !self.windows.contains_key(&w.window_id)
                        {
                            return Err("Too many RemoteApp windows to track.");
                        }
                        let entry =
                            self.windows
                                .entry(w.window_id)
                                .or_insert_with(|| RemoteWindow {
                                    id: w.window_id,
                                    ..RemoteWindow::default()
                                });
                        entry.apply(w);
                    }
                    _ => {}
                },
                WindowingOrder::NotifyIcon(_) => {}
                WindowingOrder::Desktop(DesktopOrder::NonMonitored) => {
                    *self = Self::default();
                }
                WindowingOrder::Desktop(DesktopOrder::ActivelyMonitored(d)) => {
                    if d.arc_began {
                        *self = Self::default();
                    }
                    if let Some(active) = d.active_window_id {
                        self.active = (active != NO_WINDOW && active != 0).then_some(active);
                    }
                    if let Some(z) = &d.z_order {
                        self.z_order.clone_from(z);
                    }
                }
            }
        }
        Ok(self.snapshot() != before)
    }

    /// The drawable windows, bottom of the Z order first.
    pub fn snapshot(&self) -> WindowSnapshot {
        let rank = |id: u32| {
            self.z_order
                .iter()
                .position(|&z| z == id)
                .unwrap_or(usize::MAX)
        };
        let mut windows: Vec<RemoteWindow> = self
            .windows
            .values()
            .filter(|w| w.drawable())
            .cloned()
            .collect();
        // Unranked windows are newest and go on top.
        windows.sort_by_key(|w| std::cmp::Reverse(rank(w.id)));
        let unranked = windows
            .iter()
            .take_while(|w| rank(w.id) == usize::MAX)
            .count();
        windows.rotate_left(unranked);
        // Each visible window retains an RGBA image. Budget 256 MiB across
        // the desktop, preferring the frontmost windows.
        let mut pixels = 64 * 1024 * 1024;
        let mut keep = std::collections::BTreeSet::new();
        for minimized in [false, true] {
            for w in windows.iter().rev().filter(|w| w.minimized() == minimized) {
                let area = w.width * w.height;
                if keep.len() < MAX_DRAWN && area <= pixels {
                    pixels -= area;
                    keep.insert(w.id);
                }
            }
        }
        windows.retain(|w| keep.contains(&w.id));
        WindowSnapshot {
            active: self.active.filter(|a| windows.iter().any(|w| w.id == *a)),
            windows,
        }
    }
}

#[cfg(test)]
mod tests {
    use ironrdp_pdu::window::{
        MonitoredDesktop, WindowPoint, WindowSize, WindowState, WindowStyle,
    };

    use super::*;

    fn state(id: u32, new: bool, f: impl FnOnce(&mut WindowState)) -> WindowingOrder {
        let mut s = WindowState::default();
        f(&mut s);
        WindowingOrder::Window(WindowOrder {
            window_id: id,
            is_new: new,
            body: WindowOrderBody::State(Box::new(s)),
        })
    }

    fn shown(id: u32, x: i32, y: i32, w: u32, h: u32) -> WindowingOrder {
        state(id, true, |s| {
            s.title = Some(format!("w{id}"));
            s.show_state = Some(ShowState::Show);
            s.style = Some(WindowStyle {
                style: 0x16cf_0000,
                extended_style: 0x0001_0100,
            });
            s.window_offset = Some(WindowPoint { x, y });
            s.window_size = Some(WindowSize {
                width: w,
                height: h,
            });
        })
    }

    fn desktop(f: impl FnOnce(&mut MonitoredDesktop)) -> WindowingOrder {
        let mut d = MonitoredDesktop::default();
        f(&mut d);
        WindowingOrder::Desktop(DesktopOrder::ActivelyMonitored(d))
    }

    #[test]
    fn large_windows_share_a_pixel_budget() {
        let mut t = WindowTracker::default();
        t.apply(&[
            shown(1, 0, 0, 8192, 4096),
            shown(2, 0, 0, 8192, 4096),
            shown(3, 0, 0, 8192, 4096),
            state(3, false, |s| s.show_state = Some(ShowState::Minimized)),
        ])
        .unwrap();
        let windows = t.snapshot().windows;
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().all(|w| !w.minimized()));
    }

    #[test]
    fn unreasonable_geometry_is_never_published() {
        let mut t = WindowTracker::default();
        t.apply(&[
            shown(1, 0, 0, 1, u32::MAX),
            shown(2, 0, i32::MAX, 40, 40),
            shown(3, 0, 0, 16384, 16384),
            shown(4, -40, 0, 3840, 2160),
        ])
        .unwrap();
        assert_eq!(t.snapshot().windows.len(), 1);
        assert_eq!(t.snapshot().windows[0].id, 4);
    }

    #[test]
    fn partial_updates_survive_the_draw_limit() {
        let mut t = WindowTracker::default();
        let orders: Vec<_> = (1..=257).map(|id| shown(id, 0, 0, 10, 20)).collect();
        t.apply(&orders).unwrap();
        assert_eq!(t.snapshot().windows.len(), MAX_DRAWN);
        t.apply(&[
            state(257, false, |s| s.show_state = Some(ShowState::Hide)),
            state(1, false, |s| s.title = Some("updated".into())),
        ])
        .unwrap();
        let snapshot = t.snapshot();
        let w = snapshot.windows.iter().find(|w| w.id == 1).unwrap();
        assert_eq!((w.width, w.height, w.title.as_str()), (10, 20, "updated"));
        let excess: Vec<_> = (258..=513).map(|id| state(id, true, |_| {})).collect();
        assert!(t.apply(&excess).is_err());
        assert_eq!(t.windows.len(), MAX_TRACKED);
    }

    #[test]
    fn hidden_and_empty_windows_are_not_drawn() {
        let mut t = WindowTracker::default();
        let hidden = state(1, true, |s| s.show_state = Some(ShowState::Hide));
        let empty = state(2, true, |s| s.show_state = Some(ShowState::Show));
        assert!(!t.apply(&[hidden, empty]).unwrap());
        assert!(t.snapshot().windows.is_empty());
        assert!(t.apply(&[shown(3, 0, 0, 10, 10)]).unwrap());
        assert_eq!(t.snapshot().windows.len(), 1);
    }

    #[test]
    fn updates_merge_into_the_window() {
        let mut t = WindowTracker::default();
        t.apply(&[shown(5, 1, 2, 30, 40)]).unwrap();
        assert!(t
            .apply(&[state(5, false, |s| {
                s.window_offset = Some(WindowPoint { x: 9, y: 8 })
            })])
            .unwrap());
        let w = &t.snapshot().windows[0];
        assert_eq!(
            (w.x, w.y, w.width, w.height, w.title.as_str()),
            (9, 8, 30, 40, "w5")
        );
        // Repeating it changes nothing.
        assert!(!t
            .apply(&[state(5, false, |s| {
                s.window_offset = Some(WindowPoint { x: 9, y: 8 })
            })])
            .unwrap());
    }

    #[test]
    fn minimized_windows_stay_and_deleted_ones_go() {
        let mut t = WindowTracker::default();
        t.apply(&[shown(5, 0, 0, 30, 40), shown(6, 0, 0, 30, 40)])
            .unwrap();
        assert!(t
            .apply(&[state(5, false, |s| {
                s.show_state = Some(ShowState::Minimized)
            })])
            .unwrap());
        t.apply(&[WindowingOrder::Window(WindowOrder {
            window_id: 6,
            is_new: false,
            body: WindowOrderBody::Deleted,
        })])
        .unwrap();
        let windows = t.snapshot().windows;
        assert_eq!(windows.len(), 1);
        assert!(windows[0].minimized());
    }

    #[test]
    fn reused_id_inherits_neither_focus_nor_z_order() {
        let mut t = WindowTracker::default();
        t.apply(&[
            shown(1, 0, 0, 5, 5),
            shown(2, 0, 0, 5, 5),
            desktop(|d| {
                d.active_window_id = Some(1);
                d.z_order = Some(vec![2, 1]);
            }),
        ])
        .unwrap();
        assert!(t
            .apply(&[
                WindowingOrder::Window(WindowOrder {
                    window_id: 1,
                    is_new: false,
                    body: WindowOrderBody::Deleted,
                }),
                shown(1, 0, 0, 5, 5),
            ])
            .unwrap());
        let snapshot = t.snapshot();
        assert_eq!(snapshot.active, None);
        assert_eq!(
            snapshot.windows.iter().map(|w| w.id).collect::<Vec<_>>(),
            [2, 1]
        );
    }

    #[test]
    fn not_monitored_discards_everything() {
        let mut t = WindowTracker::default();
        t.apply(&[shown(5, 0, 0, 30, 40)]).unwrap();
        t.apply(&[WindowingOrder::Desktop(DesktopOrder::NonMonitored)])
            .unwrap();
        assert_eq!(t.snapshot(), WindowSnapshot::default());
    }

    #[test]
    fn z_order_puts_the_topmost_last_and_new_windows_on_top() {
        let mut t = WindowTracker::default();
        t.apply(&[
            shown(1, 0, 0, 5, 5),
            shown(2, 0, 0, 5, 5),
            shown(3, 0, 0, 5, 5),
            desktop(|d| d.z_order = Some(vec![2, 1])),
        ])
        .unwrap();
        let ids: Vec<u32> = t.snapshot().windows.iter().map(|w| w.id).collect();
        assert_eq!(ids, [1, 2, 3]);
    }

    #[test]
    fn the_active_window_must_exist() {
        let mut t = WindowTracker::default();
        t.apply(&[
            shown(1, 0, 0, 5, 5),
            desktop(|d| d.active_window_id = Some(1)),
        ])
        .unwrap();
        assert_eq!(t.snapshot().active, Some(1));
        t.apply(&[desktop(|d| d.active_window_id = Some(NO_WINDOW))])
            .unwrap();
        assert_eq!(t.snapshot().active, None);
        t.apply(&[desktop(|d| d.active_window_id = Some(42))])
            .unwrap();
        assert_eq!(t.snapshot().active, None);
    }

    #[test]
    fn menus_are_transient() {
        let menu = RemoteWindow {
            style: 0x8400_0000,
            extended_style: 0x0000_0180,
            ..RemoteWindow::default()
        };
        let main = RemoteWindow {
            style: 0x16cf_0000,
            extended_style: 0x0001_0100,
            ..RemoteWindow::default()
        };
        assert!(menu.transient());
        assert!(!main.transient());
    }
}
