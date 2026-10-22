# SSH sessions — manual checklist

Run on real hardware before calling the SSH milestone done. Note the device, OS and result for each.

- [ ] Connect to real OpenSSH on Linux and on macOS (password, key, encrypted key, keyboard-interactive).
- [ ] `vim`, `htop` and `tmux` render correctly; resizing the window or rotating the phone resizes them.
- [ ] Paste a large block (over 1 MB) into `cat > /dev/null`; the session stays responsive and Close works.
- [ ] Switch Wi-Fi to cellular mid-session: the tab shows Reconnecting, then a `── reconnected ──` line.
- [ ] Background the iPhone app for 10 seconds, then 5 minutes; note how long the tab takes to notice
      a dead connection (keepalive is 30 s × 3) — this decides whether a "check sessions on return"
      follow-up is needed.
- [ ] iPad with a hardware keyboard: the extra keys row hides; ⌘W, ⌘1–9, ⌃Tab and ⌘+/−/0 work.
- [ ] iPhone landscape: the tab strip hides; the tabs button brings it back.
- [ ] Lock the vault with sessions open: they keep running; unlocking shows them unchanged.
- [ ] Lock the vault with a trust or sign-in prompt open, then unlock: the prompt is still there and still answerable.
- [ ] Mac: ⌘W asks before closing a connected tab; turning the setting off skips the question;
      quitting with connected sessions asks first.
- [ ] Changed host key: the red warning shows both fingerprints; Cancel is the default.
- [ ] VoiceOver reads tab names and states on the Mac tab bar and the iPhone strip.
