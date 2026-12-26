import Foundation
import OSLog

/// The last lines Halo logged since it opened, for Export Diagnostics (app shell spec:
/// "the last 500 log lines, with no secrets and no addresses"). Logs are read from
/// this process only, so earlier launches aren't included. A process reading its own
/// log can see values logged as private, so nothing secret may be logged at all;
/// `redact` takes out IP addresses and dotted host names.
enum DiagnosticsLog {
    static let subsystem = "com.spencermcguire.halord"
    static let lineLimit = 500

    /// Up to `limit` of this launch's Halo log lines, oldest first, with addresses removed.
    static func recentLines(limit: Int = lineLimit) -> [String] {
        do {
            let store = try OSLogStore(scope: .currentProcessIdentifier)
            let predicate = NSPredicate(format: "subsystem == %@", subsystem)
            let entries = try store.getEntries(at: store.position(timeIntervalSinceLatestBoot: 0),
                                               matching: predicate)
            var lines: [String] = []
            for case let entry as OSLogEntryLog in entries {
                lines.append(line(entry))
                if lines.count > limit { lines.removeFirst(lines.count - limit) }
            }
            return lines
        } catch {
            return ["(Halo's log couldn't be read: \(error.localizedDescription))"]
        }
    }

    private static func line(_ entry: OSLogEntryLog) -> String {
        let level = switch entry.level {
        case .debug: "debug"
        case .info: "info"
        case .notice: "notice"
        case .error: "error"
        case .fault: "fault"
        default: "log"
        }
        return "\(entry.date.formatted(.iso8601.year().month().day().time(includingFractionalSeconds: true).timeZone(separator: .omitted))) [\(entry.category)] \(level): \(redact(entry.composedMessage))"
    }

    // MARK: Redaction

    /// IPv4 addresses, with an optional port.
    private static var ipv4: Regex<Substring> { /\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b/ }
    /// Full IPv6 or a compressed address with groups on either side of "::" optional.
    /// Match the whole suffix even for leading compression, while leaving times alone.
    private static var ipv6: Regex<Substring> { /\b(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}\b|(?:\b[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6}\b)?/ }
    /// Host names with at least one dot whose last label is letters, like "pc.local" or
    /// "rdp.example.com", with an optional port. A file name such as "notes.txt" looks the
    /// same and is removed too, which is the safe side. Only known network cases are kept.
    private static var hostName: Regex<Substring> { /\b(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z]{2,63}(?::\d{1,5})?\b/ }

    /// `text` with IP addresses and dotted host names replaced by "<address>".
    static func redact(_ text: String) -> String {
        // Remove the dotted tail of IPv4-mapped IPv6 before matching any hex groups.
        text.replacing(ipv4, with: "<address>")
            .replacing(ipv6, with: "<address>")
            .replacing(hostName) { match in
                switch match.output {
                case "Halo.NetworkKind.dns", "Halo.NetworkKind.refused", "Halo.NetworkKind.timeout",
                     "Halo.NetworkKind.unreachable", "Halo.NetworkKind.lost": String(match.output)
                default: "<address>"
                }
            }
    }
}
