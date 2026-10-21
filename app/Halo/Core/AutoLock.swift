import Foundation

/// Decides whether returning to the app should lock the vault.
@MainActor
final class AutoLock {
    static let never = -1
    static let choices: [Int] = [0, 60, 300, 900, 3600, never]
    private static let key = "autoLockSeconds"

    private let defaults: UserDefaults
    private let now: () -> Date
    private var leftAt: Date?

    init(defaults: UserDefaults = .standard, now: @escaping () -> Date = Date.init) {
        self.defaults = defaults
        self.now = now
    }

    /// Seconds away before locking; `AutoLock.never` disables it. Default 5 minutes.
    var timeoutSeconds: Int {
        get { defaults.object(forKey: Self.key) as? Int ?? 300 }
        set { defaults.set(newValue, forKey: Self.key) }
    }

    func didLeave() {
        if leftAt == nil { leftAt = now() }
    }

    func shouldLockOnReturn() -> Bool {
        guard let leftAt else { return false }
        self.leftAt = nil
        let timeout = timeoutSeconds
        if timeout == Self.never { return false }
        return now().timeIntervalSince(leftAt) >= TimeInterval(timeout)
    }
}
