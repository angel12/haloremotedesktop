#if os(iOS)
import GameController
import SwiftTerm
import UIKit

/// The row of extra keys above the software keyboard: Esc, Ctrl, Alt, Tab, arrows
/// and `| ~ / -`, with a second page of F1–F12, Home, End, PgUp and PgDn.
/// Hidden while a hardware keyboard is attached.
@MainActor
final class ExtraKeysBar: UIInputView {
    private weak var terminal: TerminalController?
    private var secondPage = false
    private var ctrl: StickyState = .off { didSet { syncModifiers() } }
    private var alt: StickyState = .off { didSet { syncModifiers() } }
    private let stack = UIStackView()
    private var observers: [NSObjectProtocol] = []

    static func install(on terminal: TerminalController) {
        guard !(terminal.view.inputAccessoryView is ExtraKeysBar), terminal.view.extraKeysBar == nil else { return }
        let bar = ExtraKeysBar(terminal: terminal)
        terminal.view.extraKeysBar = bar
        bar.updateForKeyboard()
    }

    private init(terminal: TerminalController) {
        self.terminal = terminal
        super.init(frame: CGRect(x: 0, y: 0, width: 320, height: 44), inputViewStyle: .keyboard)
        Self.installRow(stack, in: self)
        rebuild()
        let center = NotificationCenter.default
        observers = [
            center.addObserver(forName: .GCKeyboardDidConnect, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.updateForKeyboard() }
            },
            center.addObserver(forName: .GCKeyboardDidDisconnect, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.updateForKeyboard() }
            },
            center.addObserver(forName: .terminalViewControlModifierReset, object: terminal.view, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.keyTyped() }
            },
            center.addObserver(forName: .terminalViewMetaModifierReset, object: terminal.view, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.keyTyped() }
            },
        ]
    }

    isolated deinit {
        observers.forEach(NotificationCenter.default.removeObserver)
    }

    required init?(coder: NSCoder) { nil }

    /// Shows the bar only without a hardware keyboard.
    private func updateForKeyboard() {
        guard let view = terminal?.view else { return }
        let hardware = GCKeyboard.coalesced != nil
        view.inputAccessoryView = hardware ? nil : self
        if view.isFirstResponder { view.reloadInputViews() }
    }

    private func rebuild() {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if secondPage {
            for key in ExtraKey.secondPage { stack.addArrangedSubview(Self.button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) }) }
        } else {
            stack.addArrangedSubview(Self.button("esc", "Escape") { [weak self] in self?.send(.esc) })
            stack.addArrangedSubview(Self.modifierButton("ctrl", "Control", ctrl) { [weak self] in self?.ctrl = (self?.ctrl ?? .off).next })
            stack.addArrangedSubview(Self.modifierButton("alt", "Alt", alt) { [weak self] in self?.alt = (self?.alt ?? .off).next })
            for key in ExtraKey.firstPage where key != .esc {
                stack.addArrangedSubview(Self.button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) })
            }
        }
        stack.addArrangedSubview(Self.button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") { [weak self] in
            guard let self else { return }
            secondPage.toggle()
            rebuild()
        })
    }

    /// Lays out an extra keys row (this one, or a remote screen's): keys share
    /// the width equally, and the row scrolls sideways when that's narrower than
    /// a key's label, so no label wraps.
    static func installRow(_ stack: UIStackView, in bar: UIInputView) {
        bar.allowsSelfSizing = true
        let scroll = UIScrollView()
        scroll.showsHorizontalScrollIndicator = false
        scroll.alwaysBounceVertical = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        bar.addSubview(scroll)
        stack.axis = .horizontal
        stack.distribution = .fillEqually
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        let fill = stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor)
        fill.priority = .defaultLow
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: bar.leadingAnchor, constant: 4),
            scroll.trailingAnchor.constraint(equalTo: bar.trailingAnchor, constant: -4),
            scroll.topAnchor.constraint(equalTo: bar.topAnchor, constant: 4),
            scroll.bottomAnchor.constraint(equalTo: bar.bottomAnchor, constant: -4),
            bar.heightAnchor.constraint(equalToConstant: 44),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            stack.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
            stack.widthAnchor.constraint(greaterThanOrEqualTo: scroll.frameLayoutGuide.widthAnchor),
            fill,
        ])
    }

    /// A key on an extra keys row (this one, or a remote screen's).
    static func button(_ title: String, _ label: String, action: @escaping () -> Void) -> UIButton {
        var config = UIButton.Configuration.gray()
        config.title = title
        config.contentInsets = NSDirectionalEdgeInsets(top: 2, leading: 2, bottom: 2, trailing: 2)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = UIFont.monospacedSystemFont(ofSize: 13, weight: .medium)
            return attrs
        }
        let b = UIButton(configuration: config, primaryAction: UIAction { _ in
            UIDevice.current.playInputClick()
            action()
        })
        b.accessibilityLabel = label
        b.accessibilityIdentifier = "extraKey-\(title)"
        // Never narrower than its label on one line: the row scrolls instead.
        b.setContentCompressionResistancePriority(.required, for: .horizontal)
        return b
    }

    static func modifierButton(_ title: String, _ label: String, _ state: StickyState,
                               action: @escaping () -> Void) -> UIButton {
        let b = Self.button(title, label, action: action)
        b.configuration?.baseBackgroundColor = switch state {
        case .off: nil
        case .latched: .systemBlue.withAlphaComponent(0.4)
        case .locked: .systemBlue
        }
        b.accessibilityValue = switch state {
        case .off: "off"
        case .latched: "next key"
        case .locked: "locked"
        }
        return b
    }

    private func send(_ key: ExtraKey) {
        guard let terminal else { return }
        var bytes = key.bytes(applicationCursor: terminal.applicationCursor)
        if ctrl != .off, bytes.count == 1, let c = bytes.first, (0x40...0x7f).contains(c | 0x20) {
            bytes = [c & 0x1f]
        }
        if alt != .off { bytes.insert(0x1b, at: 0) }
        terminal.type(bytes)
        keyTyped()
    }

    /// A latched modifier applies to one key; a locked one stays.
    private func keyTyped() {
        let (newCtrl, newAlt) = (ctrl.afterKey, alt.afterKey)
        if newCtrl != ctrl { ctrl = newCtrl } else { syncModifiers() }
        if newAlt != alt { alt = newAlt }
    }

    /// SwiftTerm applies Ctrl/Alt to the next key typed on the software keyboard.
    private func syncModifiers() {
        guard let view = terminal?.view else { return }
        if view.controlModifier != (ctrl != .off) { view.controlModifier = ctrl != .off }
        if view.metaModifier != (alt != .off) { view.metaModifier = alt != .off }
        if !secondPage { rebuild() }
    }
}

private nonisolated(unsafe) var extraKeysBarKey: UInt8 = 0

extension TerminalView {
    /// Keeps the bar alive while a hardware keyboard has it detached.
    fileprivate var extraKeysBar: ExtraKeysBar? {
        get { objc_getAssociatedObject(self, &extraKeysBarKey) as? ExtraKeysBar }
        set { objc_setAssociatedObject(self, &extraKeysBarKey, newValue, .OBJC_ASSOCIATION_RETAIN_NONATOMIC) }
    }
}
#endif
