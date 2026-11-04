import Foundation

extension ProxmoxGuestRecord {
    /// "VM 104" or "CT 200".
    var idText: String { "\(kind == .qemu ? "VM" : "CT") \(vmid)" }

    /// The guest's name, else its ID.
    var displayName: String { name ?? idText }

    /// The inspector's guest row: "web-01 · VM 104 on pve2".
    var summary: String {
        if let name { "\(name) · \(idText) on \(node)" } else { "\(idText) on \(node)" }
    }
}

/// A Proxmox guest's power state as Rust last reported it, and when.
struct GuestStatus: Equatable {
    var state: GuestPower
    var uptimeSecs: UInt64
    var at: Date

    /// The power menu's header: "Running · up 3 d", counting from `at`.
    func header(now: Date) -> String {
        switch state {
        case .running:
            let elapsed = UInt64(max(0, now.timeIntervalSince(at)))
            return uptimeSecs == 0 ? "Running" : "Running · up \(Self.duration(uptimeSecs + elapsed))"
        case .stopped: return "Off"
        case .paused: return "Paused"
        case .unknown: return "State unknown"
        }
    }

    /// The largest whole unit: "3 d", "5 h", "12 min", "40 s".
    static func duration(_ secs: UInt64) -> String {
        if secs >= 86_400 { return "\(secs / 86_400) d" }
        if secs >= 3_600 { return "\(secs / 3_600) h" }
        if secs >= 60 { return "\(secs / 60) min" }
        return "\(secs) s"
    }
}

/// What the power menu asks before it acts (spec §8).
struct PowerConfirmation: Equatable {
    var title: String
    var message: String
}

extension PowerActionRecord {
    var title: String {
        switch self {
        case .start: "Start"
        case .reboot: "Reboot"
        case .shutdown: "Shut Down"
        case .reset: "Reset"
        case .stop: "Stop"
        }
    }

    var symbol: String {
        switch self {
        case .start: "play"
        case .reboot: "arrow.clockwise"
        case .shutdown: "power"
        case .reset: "arrow.counterclockwise"
        case .stop: "stop"
        }
    }

    /// Reset and Stop lose unsaved work: their buttons are destructive.
    var isDestructive: Bool { self == .reset || self == .stop }

    /// For UI tests: "start", "reboot", "shutdown", "reset", "stop".
    var id: String { String(describing: self) }

    /// What to ask first; Start doesn't ask.
    func confirmation(name: String) -> PowerConfirmation? {
        switch self {
        case .start: nil
        case .reboot: PowerConfirmation(title: "Reboot \(name)?",
                                        message: "Halo asks \(name)'s operating system to restart.")
        case .shutdown: PowerConfirmation(title: "Shut down \(name)?",
                                          message: "Halo asks \(name)'s operating system to shut down.")
        case .reset: PowerConfirmation(title: "Reset \(name)?",
                                       message: "This is like pressing the reset button; unsaved work is lost.")
        case .stop: PowerConfirmation(title: "Stop \(name)?", message: "This is like pulling the power cord.")
        }
    }

    /// The menu's items: Start only when the guest is off; Reset only for a VM.
    static func menu(kind: GuestKindRecord, off: Bool) -> [PowerActionRecord] {
        if off { return [.start] }
        return kind == .qemu ? [.reboot, .shutdown, .reset, .stop] : [.reboot, .shutdown, .stop]
    }
}
