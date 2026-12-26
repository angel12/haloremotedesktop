# Remote Desktop — manual checklist

Run on real hardware before calling the RDP milestone done. Note the device, OS and result for each.
The server: the Windows 11 Pro PC, with Remote Desktop turned on (Settings ▸ System ▸ Remote Desktop),
"Require devices to use Network Level Authentication" on, and a local account and a Microsoft account
that may sign in remotely. Run each section on the Mac, an iPad (with and without a hardware keyboard)
and an iPhone unless it says otherwise.

**Result:** not yet run.

**Certificates**
- [ ] First connection: "Trust This Computer?" with "Halo hasn't seen this computer's certificate
      before.", the PC's name as "Issued to", "Self-signed, or not trusted by this device", and "It's
      issued to PC01, not pc01.local. Windows names its certificate after the computer, so this is
      usual." when the address differs. Connect pins it; the next connection asks nothing.
- [ ] Cancel on the first prompt: "Not connected: the certificate wasn't trusted."
- [ ] A changed certificate (on the PC: delete the Remote Desktop certificate under Certificates (Local
      Computer) ▸ Remote Desktop and restart the Remote Desktop Services service): "Certificate Changed",
      the previous fingerprint, Cancel as the default button. Return cancels and Escape cancels, on the
      Mac and on an iPad with a hardware keyboard; then Connect replaces the pin without asking again.
      *Note for the iPad: when a prompt appears, `GraphicalHostView` resigns `MetalSessionView`'s first
      responder, and nothing in the certificate sheet becomes first responder, so the `UIKeyCommand`s
      that `.keyboardShortcut` makes may never be reached (the UI tests' synthesized keys weren't). If
      this fails on the iPad, the follow-up is to give the sheet a first responder.*
- [ ] A renewal: when the PC's certificate is near its expiry (it renews itself about every six
      months; check its "Valid" dates in the prompt), the Changed prompt reads "The previous certificate
      expires on <date>" (or "expired on") and "Windows renews its own certificate, so this is expected if
      nothing else changed."
- [ ] A certificate that changes during a reconnect (drop Wi-Fi, change it, bring Wi-Fi back): the tab
      closes with "The certificate changed. Reconnect to check the new one.", and Reconnect asks as Changed.
- [ ] A prompt on a tab in the background (open two RDP tabs, switch away while the second connects):
      the prompt is there when you return to the tab, and answering it connects. Note whether anything
      tells you a background tab is waiting (nothing does yet).

**Sign-in (NLA)**
- [ ] A local account as `PCNAME\user` and as `.\user`; Save keeps it, and the next connect asks nothing.
- [ ] A Microsoft account as `user@outlook.com` with its password.
- [ ] The user-name field hints "DOMAIN\user or user@domain".
- [ ] A wrong password: the prompt comes back once with "The user name or password is incorrect.".
- [ ] If you can arrange them: an expired password ("The password has expired."), a locked account
      ("The account is locked."), a disabled account ("The account is disabled.") and an account not in
      Remote Desktop Users ("This account isn't allowed to sign in remotely.").
- [ ] NLA off for the connection while the PC requires it: "This computer requires Network Level
      Authentication. Turn on NLA for this connection."
- [ ] NLA off on both: Windows shows its own sign-in screen, or signs in with the saved credential.

**Display**
- [ ] The first size: a new tab opens at the window's size (Mac), the iPad's and the iPhone's screen
      area, with no resize just after connecting; Windows' text is sharp at Auto (200% on a Retina Mac
      or iPad, 300% on iPhone).
- [ ] The Display Scaling menu: Auto, 100%, 125%, 150%, 200%, 300% and Low resolution each apply live
      with Fit window in Smart Sizing; Low resolution makes a quarter-size desktop scaled up.
- [ ] With Actual Size, or with Fixed or Match display, the menu says "Applies in Smart Sizing or the
      next time you connect" or "Applies the next time you connect", and the change waits.
- [ ] Save as Connection Default: the inspector's "Display scaling" shows the choice, with "Auto" for
      Auto, and the next new tab uses it.
- [ ] Resizing the Mac window and rotating the iPad and iPhone resize the desktop after a moment.
- [ ] Fixed (1280 × 720) and Match display start at those sizes and never resize.
- [ ] iPhone: the floating toolbar with every control (Display, Display Scaling, Send Keys, Paste to
      Remote, Keyboard, Trackpad, Full Screen) fits in portrait and landscape, or note what's cut off.
- [ ] 32 bpp (RemoteFX) and 16 bpp (bitmaps, the connection's Color depth) both draw correctly; the
      golden fixtures below show which codec Windows used.
- [ ] RemoteFX confirmed in a verbose log, which counts the codec for each update (spec §10).
- [ ] 4K on the Mac and 1080p video on the iPhone; note fps and CPU in Instruments.

**Pointer and touch**
- [ ] Windows' pointer shapes (arrow, I-beam over text, resize arrows) follow on the Mac and iPad;
      large pointers at 300% stay sharp.
- [ ] iPhone and iPad trackpad and direct touch, two-finger scroll and right-click, as for VNC.
- [ ] Mouse back and forward buttons go back and forward in Edge.

**Keys**
- [ ] Mac: ⌘ is the Windows key: ⌘ alone opens Start, ⌘R opens Run, ⌘E opens Explorer. ⌃⌥⌘ gives the
      keyboard back.
- [ ] Send Keys: Ctrl+Alt+Del shows Windows' security screen (Lock, Switch user, Sign out, Task
      Manager). Win, Win+R, Win+L (locks the PC), Alt+Tab, Alt+F4 and F1–F12 work.
- [ ] iPhone and iPad: the extra keys row says "Win" instead of ⌘ on RDP tabs, and ⌘ on VNC tabs; Win
      latched then R opens Run.
- [ ] Keyboard layouts, with "Keyboard layout" left at auto: a British, a German and a French (AZERTY)
      Mac layout type the right characters in Notepad; Canadian – PC, Canadian – CSA and Brazilian type
      their accents (dead keys) correctly. An explicit setting (`de-CH`) overrides the Mac's layout.
- [ ] iPad with a hardware keyboard set to a non-US layout: keys type that layout's characters.
- [ ] Typed text from the software keyboard, including emoji and accented letters, appears as typed.

**Clipboard**
- [ ] Mac: copy non-Latin text (Grüße, 你好, emoji) on the Mac, then ⌘V on the PC; copy on the PC, then
      ⌘V on the Mac.
- [ ] Mac: copy text locally, focus the PC, then copy a screenshot in Windows Snipping Tool.
      Ctrl+V in Paint pastes the screenshot. Copy fresh text on the Mac and Ctrl+V in Notepad pastes it.
- [ ] Paste a Snipping Tool screenshot into Preview on Mac, then copy a Mac screenshot and paste it into Paint.
- [ ] Copy a formatted selection with emoji between Word and TextEdit in both directions. Check the formatting
      in rich text mode and the plain fallback in Notepad.
- [ ] Copy two regular files under 7 MiB total between Finder and Explorer both ways. Verify names and bytes.
      Focusing the PC alone must not send local file contents. Use Ctrl+V or Paste to Remote.
- [ ] Repeat the same file paste after two minutes idle. With file streaming disabled, check that
      Ctrl+V reports the limitation and leaves the destination unchanged.
- [ ] On a slow uplink, paste a near-limit image and scroll continuously. Verify the session stays connected.
- [ ] Copy a bitmap larger than 7 MiB on Windows with no PNG fallback. It should still paste within Windows.
- [ ] Check an oversized local copy or a folder does not paste stale text or disconnect the session.
- [ ] iPhone: Paste to Remote sends the clipboard; text copied on the PC reaches the iPhone while its
      tab is in front.
- [ ] Copy a file from iOS Files, tap Paste to Remote and paste in Explorer. Copy back to a different
      folder in Files and compare bytes. Check a portrait photo stays upright in Paint.
- [ ] In two RDP tabs, copy in A and focus B. Only an explicit paste should send A's copy to B.
- [ ] The connection's "Share clipboard" off: nothing moves either way, and Paste to Remote is gone.

**Sound**
- [ ] Windows' Sound settings show "Remote Audio" as the output, and a short Windows sound plays on the device.
- [ ] Audio "Play on this device": a YouTube video on the PC plays on the Mac, iPad and iPhone, in sync
      with the picture within about a tenth of a second, with no growing delay after ten minutes.
- [ ] Only the tab in front plays: switch to another tab and the sound stops; switch back and it starts
      within a moment.
- [ ] iPhone: Halo's sound plays in Silent mode, like a video app, and music from another app keeps playing with it.
- [ ] Audio "Play on the remote computer" and "Off": nothing plays on the device. (Remote also plays
      nothing on the PC until IronRDP can ask for it; note what happens.)
- [ ] Unplugging headphones on the Mac or iPhone: sound continues on the speaker.

**Bandwidth**
- [ ] With Activity Monitor (Mac) or the iPhone's Settings ▸ Cellular, note the data used per minute
      watching a video at Auto, 100% and Low resolution, and with Audio on and off (PCM is about
      1.4 Mbit/s).

**Sessions**
- [ ] Wi-Fi to cellular mid-session: the tab shows Reconnecting, then the desktop again without asking
      for the password or certificate (the auto-reconnect cookie).
- [ ] The PC sleeping, then waking: the tab reconnects.
- [ ] Windows' reasons for ending a session: Start ▸ Sign out reads "You signed out of Windows.";
      signing in at the PC itself reads "Someone else signed in to this computer."; an administrator's
      disconnect (`logoff` or Task Manager ▸ Users ▸ Disconnect from another session) and an idle timeout
      (Group Policy) show their messages. None of them reconnects.

**Golden fixtures (E1 Task 10 Step 5)**

Recorded once from the Windows 11 Pro PC, with the user present. Plan E1's `record` example reads the
host and sign-in from `~/.config/halo-spikes/.env` (`HALO_RDP_HOST`, `HALO_RDP_USER`,
`HALO_RDP_PASSWORD`, optionally `HALO_RDP_PORT`), which only the user creates, so nothing secret is
typed, printed or put on a command line. Until then the golden test passes with no recordings.
- [ ] The user creates the `.env` file, signs in on the PC and leaves a plain desktop with nothing
      private on it, then moves a window around while each recording runs.
- [ ] Follow E1 Task 10 Step 5 (`docs/superpowers/plans/2026-10-27-halo-rdp-plan-e1.md`): record
      `win11-32bpp.hrdpcap` (RemoteFX) and `win11-16bpp.hrdpcap` (interleaved and planar) into
      `crates/proto-rdp/tests/fixtures`, then write each one's `.sha256` with the `replay` example.
- [ ] `HALO_RDP_REQUIRE_RECORDINGS=1 cargo test -p halo-proto-rdp --test golden -- --nocapture` prints `2 golden recordings checked`.
- [ ] The 32 bpp recording is clearly smaller than the 16 bpp one; if not, Windows didn't use
      RemoteFX (spec §12, first risk). Note both sizes here.
