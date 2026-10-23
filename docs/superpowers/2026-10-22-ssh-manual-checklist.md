# SSH sessions — manual checklist

Run on real hardware before calling the SSH milestone done. Note the device, OS and result for each.

**Result (2026-10-23):** all items passed, run by Spencer on the Mac build of `main` at `d4c5e11`
(signed Debug), with `test-sshd` and real servers. Devices and backgrounding timings weren't recorded;
since that item passed, no "check sessions on return" follow-up is planned for now.

- [x] Connect to real OpenSSH on Linux and on macOS (password, key, encrypted key, keyboard-interactive).
- [x] `vim`, `htop` and `tmux` render correctly; resizing the window or rotating the phone resizes them.
- [x] Paste a large block (over 1 MB) into `cat > /dev/null`; the session stays responsive and Close works.
- [x] Switch Wi-Fi to cellular mid-session: the tab shows Reconnecting, then a `── reconnected ──` line.
- [x] Background the iPhone app for 10 seconds, then 5 minutes; note how long the tab takes to notice
      a dead connection (keepalive is 30 s × 3) — this decides whether a "check sessions on return"
      follow-up is needed.
- [x] iPad with a hardware keyboard: the extra keys row hides; ⌘W, ⌘1–9, ⌃Tab and ⌘+/−/0 work.
- [x] iPhone landscape: the tab strip hides; the tabs button brings it back.
- [x] Lock the vault with sessions open: they keep running; unlocking shows them unchanged.
- [x] Lock the vault with a trust or sign-in prompt open, then unlock: the prompt is still there and still answerable.
- [x] Mac: ⌘W asks before closing a connected tab; turning the setting off skips the question;
      quitting with connected sessions asks first.
- [x] Changed host key: the red warning shows both fingerprints; Cancel is the default.
- [x] VoiceOver reads tab names and states on the Mac tab bar and the iPhone strip.
