# App Store screenshots

The screenshots use a demo vault of made-up computers, never your own vault. Two of those
computers reach local test servers that show made-up content:

- **web-01** (SSH): `test-sshd` on 127.0.0.1:2222. The session it shows is in `greeting.txt`.
- **Studio** (VNC): `test-vncd` on 127.0.0.1:5959. The desktop it shows is `desktop.html`.

## 1. Start the servers

```bash
scripts/screenshots/serve.sh
```

This renders `desktop.html` with Chrome into `build/screenshots/`, then runs both servers
until you press Ctrl-C.

## 2. Launch a debug build with the demo vault

These launch options only work in a debug build. The data goes in a temporary folder, so your
own vault and RemoteApp workspaces stay untouched:

```text
-HaloTestDataName shots -HaloResetData YES -HaloNoKeychain YES -HaloDemoData YES
```

- **Mac:** `open -n build/dd-shots/Build/Products/Debug/Halo.app --args <options>`
- **iPhone and iPad simulators:** `xcrun simctl launch <device> com.spencermcguire.halord <options>`

The first connection to each computer asks to trust it. The Studio VNC password is the test
server's fixture password, `halotest`. `DemoData.swift` builds the vault.

## 3. Capture

- **Mac:** size the window to 1280×800 points, run `screencapture -x -l<window id> raw.png`,
  then `swift scripts/screenshots/frame-mac.swift raw.png out.png` puts it on a 2880×1800 backdrop.
- **iPhone 6.9″ and iPad 13″:** simulator screenshots are already App Store sizes.
  Set the status bar first with `xcrun simctl status_bar <device> override --time 9:41`.

## 4. Make upload copies

Simulator screenshots have an alpha channel, which App Store Connect rejects. Save JPEG copies:

```bash
sips -s format jpeg -s formatOptions best shot.png --out shot.jpg
```
