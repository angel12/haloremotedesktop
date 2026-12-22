import XCTest

extension XCUIApplication {
    /// The app as UI tests launch it: without animations, which XCUITest otherwise
    /// waits on after every step (see HaloApp.init).
    static func forTesting() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments += ["-HaloNoAnimations", "YES"]
        return app
    }

    /// Launches with a fresh data folder and no Keychain, then creates a vault and lands unlocked.
    static func freshUnlocked(dataName: String = "uitest-\(UUID().uuidString)",
                              throughUI: Bool = false) -> XCUIApplication {
        let app = XCUIApplication.forTesting()
        app.launchArguments += [
            "-HaloTestDataName", dataName,
            "-HaloResetData", "YES",
            "-HaloNoKeychain", "YES",
        ]
        if !throughUI {
            app.launchArguments += ["-HaloSeedTestVault", "YES"]
            app.launch()
            XCTAssertTrue(app.descendants(matching: .any)["mainView"].waitForExistence(timeout: 20))
            return app
        }
        let passphrase = "correct horse battery"
        app.launch()
        app.buttons["createVault"].tap()
        let pass = app.secureTextFields["passphrase"]
        XCTAssertTrue(pass.waitForExistence(timeout: 5))
        pass.tap(); pass.typeText(passphrase)
        let confirm = app.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(passphrase)
        app.buttons["create"].tap()
        let code = app.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.text.split(separator: "-").last ?? "")
        XCTAssertEqual(lastGroup.count, 4)
        let field = app.textFields["lastGroup"]
        field.tap(); field.typeText(lastGroup.lowercased())
        app.buttons["continue"].tap()
        // Not "lock": iPad's toolbar can fold it into its overflow menu.
        XCTAssertTrue(app.descendants(matching: .any)["mainView"].waitForExistence(timeout: 5))
        return app
    }

    /// Launches again on an existing test data folder (no reset) and unlocks with the passphrase.
    static func relaunchUnlocked(dataName: String, passphrase: String = "correct horse battery") -> XCUIApplication {
        let app = XCUIApplication.forTesting()
        app.launchArguments += ["-HaloTestDataName", dataName, "-HaloNoKeychain", "YES"]
        app.launch()
        XCTAssertTrue(app.buttons["usePassphrase"].waitForExistence(timeout: 10))
        app.buttons["usePassphrase"].tap()
        let field = app.secureTextFields["unlockPassphrase"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(passphrase)
        app.buttons["unlockSubmit"].tap()
        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 20))
        return app
    }

    /// Any element with this id: macOS shows a toolbar menu as a menu button and its
    /// entries as menu items, where iOS shows buttons.
    func element(_ id: String) -> XCUIElement { descendants(matching: .any)[id].firstMatch }

    func addFolder(_ name: String) {
        element("addMenu").clickOrTap()
        element("newFolder").clickOrTap()
        let field = textFields["newFolderName"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.clickOrTap(); field.typeText(name)
        buttons["createFolder"].clickOrTap()
    }

    func addComputer(_ name: String, address: String) {
        element("addMenu").clickOrTap()
        element("newComputer").clickOrTap()
        let n = textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.clickOrTap(); n.typeText(name)
        let a = textFields["newComputerAddress"]
        a.clickOrTap(); a.typeText(address)
        buttons["createComputer"].clickOrTap()
    }

    /// The root list's New Local Vault…: name, passphrase, then its Recovery Key.
    func addVault(_ name: String, passphrase: String) {
        let menu = element("addVaultMenu")
        menu.scrollIntoView(in: self)
        // On iPhone the row is a wide button whose menu only answers over its label, at the left.
        menu.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.5)).tap()
        let item = element("newLocalVault")
        if item.waitForExistence(timeout: 2) { item.tap() } else { buttons["New Local Vault…"].firstMatch.tap() }
        let field = textFields["vaultName"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(name)
        let pass = secureTextFields["passphrase"]
        pass.tap(); pass.typeText(passphrase)
        let confirm = secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(passphrase)
        buttons["create"].tap()
        let code = staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.text.split(separator: "-").last ?? "")
        let typed = textFields["lastGroup"]
        typed.tap(); typed.typeText(lastGroup)
        buttons["continue"].tap()
        XCTAssertTrue(code.waitForNonExistence(timeout: 5))
    }

    /// Add ▸ New Computer in ▸ `vault`.
    func addComputer(_ name: String, address: String, in vault: String) {
        element("addMenu").tap()
        element("newComputerIn").tap()
        let item = element("newComputerIn-\(vault)")
        if item.waitForExistence(timeout: 2) { item.tap() } else { buttons[vault].firstMatch.tap() }
        let n = textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = textFields["newComputerAddress"]
        a.tap(); a.typeText(address)
        buttons["createComputer"].tap()
    }

    /// A locked vault's section: Unlock with Passphrase….
    func unlockVault(_ name: String, passphrase: String) {
        let button = buttons["unlockVault-\(name)"]
        button.scrollIntoView(in: self)
        XCTAssertTrue(button.waitForExistence(timeout: 10))
        button.tap()
        let field = secureTextFields["vaultPassphrase"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(passphrase)
        buttons["vaultUnlockSubmit"].tap()
        XCTAssertTrue(field.waitForNonExistence(timeout: 20))
    }
}

extension XCUIElement {
    /// Clicks on the Mac and taps elsewhere, for helpers both platforms use. On macOS 27
    /// `tap()` is a touch rather than a click, and a touch doesn't open a menu button.
    func clickOrTap() {
        #if os(macOS)
        click()
        #else
        tap()
        #endif
    }

    /// A static text's string: iOS exposes it as the label, macOS as the value.
    var text: String {
        if let value = value as? String, !value.isEmpty { return value }
        return label
    }

    #if os(macOS)
    /// Drags this window left by its toolbar until its right edge is on screen. With the
    /// inspector open the window is wider than a hosted runner's 1024-point display.
    func dragRightEdgeOnScreen() {
        guard let screen = NSScreen.main else { return XCTFail("no screen") }
        let overflow = frame.maxX - screen.frame.maxX
        guard overflow > 0 else { return }
        let grip = coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0)).withOffset(CGVector(dx: 0, dy: 26))
        // A drag moves the window a few points less than the pointer, so go past the edge.
        grip.click(forDuration: 0.2, thenDragTo: grip.withOffset(CGVector(dx: -overflow - 20, dy: 0)))
        XCTAssertLessThanOrEqual(frame.maxX, screen.frame.maxX, "the window's right edge is on screen")
    }

    /// Whether this list draws a selection highlight behind `label`'s row: the row's
    /// padding just above the label differs from the list's background at its left edge.
    func drawsHighlight(at label: XCUIElement) -> Bool {
        guard let image = screenshot().image.cgImage(forProposedRect: nil, context: nil, hints: nil),
              let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data)
        else { return false }
        let scale = CGFloat(image.width) / frame.width
        func brightness(_ point: CGPoint) -> CGFloat {
            let x = Int((point.x - frame.minX) * scale), y = Int((point.y - frame.minY) * scale)
            let i = y * image.bytesPerRow + x * image.bitsPerPixel / 8
            return (CGFloat(bytes[i]) + CGFloat(bytes[i + 1]) + CGFloat(bytes[i + 2])) / (3 * 255)
        }
        let y = label.frame.minY - 4
        let row = brightness(CGPoint(x: label.frame.minX + 4, y: y))
        let background = brightness(CGPoint(x: frame.minX + 2, y: y))
        return abs(row - background) > 0.04
    }
    #endif

    /// Swipes up (lazy forms only materialise visible rows) until the element exists and is hittable.
    func scrollIntoView(in app: XCUIApplication, maxSwipes: Int = 6) {
        var n = 0
        while !(exists && isHittable) && n < maxSwipes {
            app.swipeUp()
            n += 1
        }
    }
}

/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, `test-vncd`
/// (from `crates/vnc-testserver`) on 127.0.0.1:5959 with its log on 5960, and
/// `test-rdpd` (from `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on
/// 3391 and certificate rotation on 3392, and `test-pved` (from `crates/proxmox-testserver`)
/// on 127.0.0.1:8007 with its log on 8008, and `test-kvmd` (from `crates/pikvm-testserver`) on
/// 127.0.0.1:8443 with its log on 8444 and its signal switch on 8445, and `test-halo-server`
/// (from `crates/server-testserver`) on 127.0.0.1:8787 with a TOTP code on 8788. The simulator
/// shares the Mac's network.
enum TestServer {
    static var isRunning: Bool { portOpen(2222) }
    static var haloServerIsRunning: Bool { portOpen(8787) }

    /// `test-halo-server`'s user and the one Halo passphrase every test uses (the server's
    /// data lives until it stops, so its key pair may come from an earlier test).
    static let haloServerURL = "http://127.0.0.1:8787"
    static let haloServerUser = "ada"
    static let haloServerPassword = "halo-test-password"
    static let haloServerPassphrase = "halo server passphrase"

    /// A TOTP code `test-halo-server` hasn't accepted yet. Each works once; the port waits up
    /// to 30 s for the next one, so this reads with a longer timeout than the logs.
    static func haloServerCode() -> String { haloServerCode(asking: nil) }

    /// The named user's next code (a directory user's pending enrolment's code until she has
    /// enrolled), from the code port's second protocol.
    /// Note: DirectoryFlowTests needs a freshly started `test-halo-server` (it expects dana's
    /// first sign-in to ask for two-factor setup).
    static func haloServerCode(for user: String) -> String { haloServerCode(asking: user) }

    private static func haloServerCode(asking user: String?) -> String {
        guard let fd = connected(to: 8788) else { return "" }
        defer { close(fd) }
        if let user {
            let line = Array("\(user)\n".utf8)
            _ = line.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
        }
        var timeout = timeval(tv_sec: 40, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 64)
        while true {
            let n = read(fd, &buffer, buffer.count)
            if n <= 0 { break }
            data.append(contentsOf: buffer[0..<n])
        }
        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }
    static var vncIsRunning: Bool { portOpen(5959) }
    static var rdpIsRunning: Bool { portOpen(3390) }
    static var pvedIsRunning: Bool { portOpen(8007) }
    static var kvmdIsRunning: Bool { portOpen(8443) }

    private static func connected(to port: UInt16) -> Int32? {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
        if ok { return fd }
        close(fd)
        return nil
    }

    static func portOpen(_ port: UInt16) -> Bool {
        guard let fd = connected(to: port) else { return false }
        close(fd)
        return true
    }

    /// What `test-vncd` has received so far: `key <1|0> <keysym hex>`,
    /// `ptr <mask> <x> <y>` and `cut <text>` lines (its log port sends them and closes).
    static func vncLog() -> [String] { log(port: 5960) }

    /// What `test-rdpd` has received so far: `key <1|0> <scancode hex> <1 extended|0>`,
    /// `uni <1|0> <unit hex>`, `ptr …`, `cut <text>` and `size <w> <h> <scale>`
    /// lines. The log covers the server's whole life, so tests compare counts.
    static func rdpLog() -> [String] { log(port: 3391) }

    /// The API requests `test-pved` has answered so far:
    /// `<method> <path under /api2/json> <status> <token id>` lines, then
    /// `websockets <n>`. It covers the server's whole life, so tests compare counts.
    static func pvedLog() -> [String] { log(port: 8008) }

    /// What `test-kvmd` has seen so far: `login <user> <ok|refused>`,
    /// `print <text>`, `key <name> <1|0>`, … then `streams <n>`. It covers
    /// the server's whole life, so tests compare counts.
    static func kvmdLog() -> [String] { log(port: 8444) }

    /// Waits until `test-kvmd`'s log passes `check`.
    static func waitForKvmdLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
        wait(timeout, for: kvmdLog, check)
    }

    /// Turns `test-kvmd`'s video signal on or off. Each connection to its
    /// signal port flips it and answers the new state, so this flips at most twice.
    static func setKvmdSignal(online: Bool) {
        let wanted = online ? "online" : "offline"
        for _ in 0..<2 where log(port: 8445).first == wanted { return }
    }

    /// Gives `test-rdpd` a new certificate for later connections.
    static func rotateRdpCertificate() {
        _ = log(port: 3392)
    }

    /// Reads a log port until the server closes it. A server that stalls fails the test
    /// within seconds: with no read timeout, it hung until the 300 s test allowance.
    private static func log(port: UInt16) -> [String] {
        guard let fd = connected(to: port) else { return [] }
        defer { close(fd) }
        var timeout = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = read(fd, &buffer, buffer.count)
            if n < 0, errno == EAGAIN || errno == EWOULDBLOCK {
                XCTFail("the test server's log on port \(port) stalled")
                break
            }
            if n <= 0 { break }
            data.append(contentsOf: buffer[0..<n])
        }
        return String(decoding: data, as: UTF8.self).split(separator: "\n").map(String.init)
    }

    /// Waits until `test-vncd`'s log passes `check`.
    static func waitForVncLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
        wait(timeout, for: vncLog, check)
    }

    /// Waits until `test-rdpd`'s log passes `check`.
    static func waitForRdpLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
        wait(timeout, for: rdpLog, check)
    }

    private static func wait(_ timeout: TimeInterval, for log: () -> [String], _ check: ([String]) -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        repeat {
            if check(log()) { return true }
            Thread.sleep(forTimeInterval: 0.25)
        } while Date() < deadline
        return false
    }
}

#if os(iOS)
extension XCTestCase {
    /// Adds a computer at 127.0.0.1 with one connection, Screen Sharing on
    /// port 5959 (`test-vncd`).
    @MainActor
    func addScreenSharingComputer(_ name: String, in app: XCUIApplication) {
        app.element("addMenu").tap()
        app.element("newComputer").tap()
        let n = app.textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = app.textFields["newComputerAddress"]
        a.tap(); a.typeText("127.0.0.1")
        app.switches["protocol-ssh"].switches.firstMatch.tap()
        app.switches["protocol-screenSharing"].switches.firstMatch.tap()
        app.buttons["createComputer"].tap()
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let link = app.buttons["link-Screen Sharing (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "5959")
        // Number pad has no Return: move to a text field, submit, then leave the editor.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5),
                      "Dismiss the keyboard before popping the connection editor")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }

    /// Taps a Screen Sharing computer, accepts "isn't encrypted" and signs in.
    @MainActor
    func connectScreenFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
        app.buttons["node-\(name)"].tap()
        let insecure = app.buttons["insecureContinue"]
        XCTAssertTrue(insecure.waitForExistence(timeout: 10), app.debugDescription)
        insecure.tap()
        let user = app.textFields["promptUser"]
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap(); user.typeText("halo")
        let secret = app.secureTextFields["promptSecret"]
        secret.tap(); secret.typeText("halo-test")
        if save {
            let toggle = app.switches["promptSave"]
            toggle.switches.firstMatch.tap()
            XCTAssertEqual(toggle.value as? String, "1", "Save should be on")
        }
        app.buttons["promptConnect"].tap()
        waitUntilConnected(name, in: app)
    }

    /// Adds a computer at 127.0.0.1 with one connection, Remote Desktop on
    /// port 3390 (`test-rdpd`), with its sound off so the tests stay quiet.
    @MainActor
    func addRemoteDesktopComputer(_ name: String, in app: XCUIApplication) {
        app.element("addMenu").tap()
        app.element("newComputer").tap()
        let n = app.textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = app.textFields["newComputerAddress"]
        a.tap(); a.typeText("127.0.0.1")
        app.switches["protocol-ssh"].switches.firstMatch.tap()
        app.switches["protocol-rdp"].switches.firstMatch.tap()
        app.buttons["createComputer"].tap()
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let link = app.buttons["link-Remote Desktop (RDP) (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "3390")
        // Number pad has no Return: move to a text field, submit, then leave the editor.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5),
                      "Dismiss the keyboard before popping the connection editor")
        let audio = app.descendants(matching: .any)["field-rdp.audio"]
        audio.scrollIntoView(in: app)
        audio.buttons.firstMatch.tap()
        app.buttons["Off"].tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }

    /// Adds a computer at 127.0.0.1 with one connection, Proxmox Console on
    /// port 8007 (`test-pved`), and leaves its connection's settings open.
    @MainActor
    func addProxmoxComputer(_ name: String, in app: XCUIApplication) {
        app.element("addMenu").tap()
        app.element("newComputer").tap()
        let n = app.textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = app.textFields["newComputerAddress"]
        a.tap(); a.typeText("127.0.0.1")
        app.switches["protocol-ssh"].switches.firstMatch.tap()
        let proxmox = app.switches["protocol-proxmox"]
        proxmox.scrollIntoView(in: app)
        proxmox.switches.firstMatch.tap()
        app.buttons["createComputer"].tap()
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let link = app.buttons["link-Proxmox Console (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "8007")
        // Number pad has no Return: commit by moving focus to another field. The editor stays
        // open, so keep that keyboard up: dismissing it changes where the Form scrolls once the
        // guest fields take focus, and lazily drops the Guest summary row the test then reads.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
    }

    /// Adds a computer at 127.0.0.1 with one connection, GL.iNet / PiKVM on
    /// port 8443 (`test-kvmd`), and goes back to the list.
    @MainActor
    func addKvmComputer(_ name: String, in app: XCUIApplication) {
        app.element("addMenu").tap()
        app.element("newComputer").tap()
        let n = app.textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = app.textFields["newComputerAddress"]
        a.tap(); a.typeText("127.0.0.1")
        app.switches["protocol-ssh"].switches.firstMatch.tap()
        let kvm = app.switches["protocol-piKvm"]
        kvm.scrollIntoView(in: app)
        kvm.switches.firstMatch.tap()
        app.buttons["createComputer"].tap()
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let link = app.buttons["link-GL.iNet / PiKVM (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5), app.debugDescription)
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "8443")
        // Number pad has no Return: move to a text field, submit, then leave the editor.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5),
                      "Dismiss the keyboard before popping the connection editor")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }

    /// Taps a Remote Desktop computer, trusts its certificate and signs in.
    @MainActor
    func connectRemoteDesktopFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
        app.buttons["node-\(name)"].tap()
        let trust = app.buttons["certificateConnect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
        trust.tap()
        signInToRemoteDesktop(save: save, in: app)
        waitUntilConnected(name, in: app)
    }

    /// Answers `test-rdpd`'s sign-in prompt.
    @MainActor
    func signInToRemoteDesktop(save: Bool, in app: XCUIApplication) {
        let user = app.textFields["promptUser"]
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap(); user.typeText("halo")
        let secret = app.secureTextFields["promptSecret"]
        secret.tap(); secret.typeText("halo-test")
        if save {
            let toggle = app.switches["promptSave"]
            toggle.switches.firstMatch.tap()
            XCTAssertEqual(toggle.value as? String, "1", "Save should be on")
        }
        app.buttons["promptConnect"].tap()
    }

    @MainActor
    func waitUntilConnected(_ name: String, in app: XCUIApplication) {
        let tab = app.descendants(matching: .any)["tab-\(name)"]
        XCTAssertTrue(tab.waitForExistence(timeout: 10))
        expectation(for: NSPredicate(format: "value == 'connected'"), evaluatedWith: tab)
        waitForExpectations(timeout: 15)
    }
}
#endif
