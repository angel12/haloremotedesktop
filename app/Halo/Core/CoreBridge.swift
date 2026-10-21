import Foundation

/// Receives Rust's change notifications and hops to the main actor. Never blocks.
final class CoreBridge: CoreListener {
    private let onChange: @Sendable (ChangeSet) -> Void

    init(onChange: @escaping @Sendable (ChangeSet) -> Void) {
        self.onChange = onChange
    }

    func changed(change: ChangeSet) {
        onChange(change)
    }
}
