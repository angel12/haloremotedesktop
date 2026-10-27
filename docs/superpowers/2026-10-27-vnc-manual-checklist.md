# VNC and Screen Sharing — manual checklist

Run on real hardware before calling the VNC and Screen Sharing milestone done. Note the device, OS and
result for each. The servers: a Mac with Screen Sharing turned on (System Settings ▸ General ▸ Sharing),
and a Linux VNC server (for example TigerVNC's `x0vncserver` or `x11vnc`), one with ExtendedDesktopSize
and, if possible, one without.

**Result:** not yet run.

**Sign-in and trust**
- [ ] Screen Sharing with "Sign in with" set to the Mac user: the "isn't encrypted" prompt once, then
      user name and password; Save keeps both, and the next connect asks nothing.
- [ ] Screen Sharing with "Sign in with" set to the VNC password, and plain VNC with a password: the
      prompt says the password is at most 8 characters.
- [ ] A VNC server with no password: "doesn't ask for a password" once, then never again.
- [ ] A wrong password: the prompt comes back with the server's reason when it gives one.

**Display**
- [ ] Full-screen video on the Mac at 60 fps; note the CPU use in Instruments (Time Profiler).
- [ ] 1080p on an iPhone; note the CPU use.
- [ ] Resizing the Mac window or rotating the iPhone resizes the remote (with ExtendedDesktopSize);
      without it, Smart Sizing scales.
- [ ] Actual Size: ⌥-scroll pans on the Mac; on iPhone the trackpad cursor pans at the edges, and in
      direct touch one finger pans.
- [ ] Pinch zooms; a two-finger double tap resets the zoom.

**Keyboard (Mac)**
- [ ] Clicking the screen shows the "Press ⌃⌥⌘ together" hint for 3 s; ⌘Q, ⌘W and ⌘H go to the remote, not Halo.
- [ ] Pressing ⌃⌥⌘ together and letting go gives the keyboard back: ⌘W then closes the tab.
- [ ] ⌘Tab away while holding ⌘: the remote doesn't keep ⌘ held when you come back.
- [ ] Send Keys: ⌘Q, ⌘Tab, ⌃⌥Delete, ⌘Space and F1–F12 reach the remote.
- [ ] ⌘C and ⌘V on the remote Mac copy and paste there.

**Touch and keyboard (iPhone and iPad)**
- [ ] Trackpad (the default): one finger moves the cursor, faster flicks move it further; tap clicks;
      two-finger tap right-clicks; long press then drag drags; two fingers scroll the remote.
- [ ] Direct touch: a tap clicks under the finger; long press then drag drags; two fingers scroll.
- [ ] The keyboard button shows the software keyboard with the extra keys row; capitals and symbols
      such as `!` type correctly on the remote Mac; ⌃, ⌥ and ⌘ latch for one key and lock on a
      second tap; ⌘ + C copies on the remote.
- [ ] iPad with a hardware keyboard: keys go to the remote as soon as the screen is in front; the extra
      keys row hides; ⌘V pastes the iPad's clipboard on the remote.
- [ ] iPad with a hardware keyboard: ⌘V pastes the iPad's clipboard on the remote exactly once; ⌘W and ⌃Tab still act on Halo's tabs (see spec §15).
- [ ] iPad with a trackpad or mouse: the pointer moves the remote cursor; clicks and scrolling work.

**Clipboard**
- [ ] Mac: copy on the Mac, then click into the screen: ⌘V on the remote pastes it. Copy on the remote:
      it's on the Mac's pasteboard.
- [ ] iPhone: Paste to Remote sends the iPhone's clipboard without the system's paste prompt; text
      copied on the remote reaches the iPhone's clipboard while its tab is in front.
- [ ] The connection's Clipboard setting off: nothing moves either way, and Paste to Remote is gone.
- [ ] View only (VNC): no input or clipboard is sent, and the toolbar shows the lock and no input buttons.

**Sessions**
- [ ] Wi-Fi to cellular mid-session: the tab shows Reconnecting, then the screen again.
- [ ] Six or more screens open on an iPhone, then a low-memory warning (Simulator ▸ Debug ▸ Simulate
      Memory Warning): background screens redraw when you return to them.
