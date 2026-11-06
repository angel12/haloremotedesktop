# GL.iNet / PiKVM — manual checklist

Spec: `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md` (§9). Run it against the GL.iNet Comet at 10.99.1.149, on the Mac and an iPhone. You need:
- the KVM's web login (user name and password);
- a computer plugged into the KVM's HDMI and USB that you can type into freely, such as a text editor, and whose display resolution you can change;
- a way to unplug the HDMI cable, or to put that computer to sleep.

Keep the KVM's web page closed while you test, unless a step says otherwise. Halo has to start the KVM's video on its own.

Tick each box, and write down anything odd next to it: what you did, what you saw, and the time.

## 1. Setting up

- [ ] **Add the computer.** Add a computer with the KVM's address and one **GL.iNet / PiKVM** connection.
  - [ ] The connection's port is 443.
  - [ ] Its settings show **View only** and **Scaling**, and no resize or clipboard settings.
- [ ] **A folder default.** Set Scaling on the computer's folder for GL.iNet / PiKVM. The connection shows it as "From *folder*".

## 2. First connect

- [ ] **The certificate.** Connect. **Trust This KVM?** appears.
  - [ ] The server line is the address, without `:443`.
  - [ ] It says the certificate is self-signed, and that a name other than the address is usual.
- [ ] **The help.** The sign-in prompt offers **Signing In to a KVM…**. It explains the web page's login, appending a two-factor code to the password, and the certificate.
- [ ] **A wrong password** says the sign-in was rejected and asks again.
- [ ] **The right password** connects. The computer's screen appears within about two seconds.
- [ ] **Save** the sign-in, close the tab and connect again: no questions this time.

## 3. Typing

- [ ] Letters, digits, punctuation, Return, Tab and Backspace type what you pressed.
- [ ] ⌘ and ⌥ combinations reach the computer (for example ⌘A to select all on a Mac, or Alt+Tab on Windows).
- [ ] **Send Keys** sends its shortcuts and function keys.
- [ ] **iPhone:** the software keyboard types, and its extra keys (Esc, Tab, ⌃, ⌥, ⌘, arrows) work, including held modifiers.

## 4. Pointer and scroll

- [ ] **Mac:** clicks land where your pointer is, and the computer's own pointer in the video follows it closely. Right-click opens a context menu.
- [ ] **Scrolling** both ways, at a normal speed.
- [ ] **iPhone, trackpad mode:** moving, tapping and two-finger scrolling.
- [ ] **iPhone, direct touch:** a tap clicks where your finger is.
- [ ] **Display:** Smart Sizing and Actual Size both work, and Save as Connection Default sets the connection's Scaling.

## 5. Type Clipboard

- [ ] There's **Type Clipboard** in the toolbar, and no **Paste to Remote**.
- [ ] Copy a short ASCII line and use Type Clipboard: it's typed into the computer at once.
- [ ] Copy text with é or an emoji. **Skip Some Characters?** lists them; **Type** types the rest, and **Cancel** types nothing.
- [ ] Copy more than 1,024 characters. **Type *n* Characters?** asks first.
- [ ] **iPhone:** iOS doesn't ask about pasting when you tap Type Clipboard.
- [ ] Typing while the previous text is still being typed shows "Halo is still typing the previous text." when it backs up.

## 6. Signal and size

- [ ] **Unplug the HDMI cable**, or put the computer to sleep. "No video from the computer" appears over the last picture.
  - [ ] Plug it back in, or wake it. The message goes, and the picture is live again within a few seconds.
- [ ] **Change the computer's resolution.** The picture changes to the new size, sharp, with nothing cut off.

## 7. Network and background

- [ ] **Turn Wi-Fi off for about 20 seconds**, then on again. The tab reconnects by itself, without asking for the password.
- [ ] **iPhone:** switch to another app for a minute, then come back. The picture is live again (not a frozen frame) within a few seconds.
- [ ] **Two Halo tabs** on the same KVM both show the picture.

## 8. View only

- [ ] Turn **View only** on for the connection and connect. The toolbar shows the lock, and no Send Keys or Type Clipboard. Typing, clicking and scrolling don't reach the computer.
