#if os(iOS)
import UIKit

/// A remote screen's extra keys row above the software keyboard: Esc, the
/// sticky ⌃, ⌥ and ⌘, Tab and the arrows, with a second page of F1–F12,
/// Home, End, PgUp and PgDn. Keys go to the remote as key presses. The view
/// hides it while a hardware keyboard is attached.
@MainActor
final class GraphicalKeysBar: UIInputView {
    private weak var controller: GraphicalController?
    private var secondPage = false
    private let stack = UIStackView()

    static let firstPage: [ExtraKey] = [.tab, .left, .up, .down, .right]

    init(controller: GraphicalController) {
        self.controller = controller
        super.init(frame: CGRect(x: 0, y: 0, width: 320, height: 44), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        stack.axis = .horizontal
        stack.distribution = .fillEqually
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            heightAnchor.constraint(equalToConstant: 44),
        ])
        rebuild()
    }

    required init?(coder: NSCoder) { nil }

    /// Shows the modifiers' states again (the controller changed them).
    func rebuild() {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let keys = secondPage ? ExtraKey.secondPage : [.esc] + Self.firstPage
        if !secondPage {
            add(key: .esc)
            let sticky = controller?.sticky ?? StickyModifiers()
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("ctrl", "Control", sticky.control) { [weak self] in
                self?.controller?.sticky.control = sticky.control.next
            })
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌥", "Option", sticky.option) { [weak self] in
                self?.controller?.sticky.option = sticky.option.next
            })
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌘", "Command", sticky.command) { [weak self] in
                self?.controller?.sticky.command = sticky.command.next
            })
        }
        for key in keys where key != .esc { add(key: key) }
        stack.addArrangedSubview(ExtraKeysBar.button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") {
            [weak self] in
            guard let self else { return }
            secondPage.toggle()
            rebuild()
        })
    }

    private func add(key: ExtraKey) {
        stack.addArrangedSubview(ExtraKeysBar.button(key.title, key.accessibilityLabel) { [weak self] in
            self?.controller?.extraKey(key)
        })
    }
}
#endif
