import Foundation

/// Slows down guessing at the lock screen (design spec §8: a wrong passphrase or
/// Recovery Key gets a rate-limited retry). The first five wrong tries are free;
/// after that each one waits longer: 30 seconds, 1 minute, 5 minutes, then 15 minutes.
/// A right one clears the count. Typos in a Recovery Key (its checksum catches them)
/// and Face ID / Touch ID don't count.
///
/// The count is a file in Halo's folder, so quitting the app doesn't reset it.
struct UnlockThrottle: Codable, Equatable {
    static let fileName = "unlock-throttle.json"
    static let freeAttempts = 5

    private(set) var failures = 0
    private(set) var lastFailure: Date?

    /// How long to wait after `failures` wrong tries in a row.
    static func delay(afterFailures failures: Int) -> TimeInterval {
        switch failures - freeAttempts {
        case ..<0: 0
        case 0: 30
        case 1: 60
        case 2: 5 * 60
        default: 15 * 60
        }
    }

    /// When the next try is allowed, or nil if it is now. A clock set back before the
    /// last failure restarts the wait from `now`, so it can't skip it or block forever.
    mutating func waitUntil(now: Date) -> Date? {
        guard var last = lastFailure else { return nil }
        if last > now {
            last = now
            lastFailure = now
        }
        let until = last.addingTimeInterval(Self.delay(afterFailures: failures))
        return until > now ? until : nil
    }

    mutating func recordFailure(now: Date) {
        failures += 1
        lastFailure = now
    }

    mutating func reset() {
        failures = 0
        lastFailure = nil
    }

    /// "Try again in 30 seconds." for a wait that ends at `until`.
    static func waitMessage(until: Date, now: Date) -> String {
        let seconds = max(Int(until.timeIntervalSince(now).rounded(.up)), 1)
        let wait: String
        if seconds < 60 {
            wait = seconds == 1 ? "1 second" : "\(seconds) seconds"
        } else {
            let minutes = (seconds + 59) / 60
            wait = minutes == 1 ? "1 minute" : "\(minutes) minutes"
        }
        return "Too many wrong tries. Try again in \(wait)."
    }

    // MARK: File

    static func load(from url: URL?) -> UnlockThrottle {
        guard let url, let data = try? Data(contentsOf: url),
              let throttle = try? JSONDecoder().decode(UnlockThrottle.self, from: data) else { return UnlockThrottle() }
        return throttle
    }

    func save(to url: URL?) {
        guard let url else { return }
        if self == UnlockThrottle() {
            try? FileManager.default.removeItem(at: url)
        } else if let data = try? JSONEncoder().encode(self) {
            try? data.write(to: url, options: .atomic)
        }
    }
}
