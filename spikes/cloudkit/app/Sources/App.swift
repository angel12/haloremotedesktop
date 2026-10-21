import CloudKit
import SwiftUI

@MainActor @Observable
final class UILog {
    var lines: [String] = []
    var records: [RecordView] = []
    func add(_ s: String) {
        let t = Date().formatted(date: .omitted, time: .standard)
        lines.insert("\(t) \(s)", at: 0)
        if lines.count > 300 { lines.removeLast() }
    }
}

/// Rust -> Swift callback. Invoked synchronously on whatever thread made the
/// Rust call (Rust releases its lock first). We only hop; never block here.
final class Listener: SyncListener {
    let ui: UILog
    let store: @Sendable () -> SyncStore?
    let driver: @Sendable () -> SyncDriver?
    init(ui: UILog, store: @escaping @Sendable () -> SyncStore?, driver: @escaping @Sendable () -> SyncDriver?) {
        self.ui = ui; self.store = store; self.driver = driver
    }
    func outboxChanged(ids: [String]) {
        guard let d = driver() else { return }
        Task { await d.enqueue(ids) }
    }
    func recordsChanged() {
        // Re-entrant call into Rust from inside a Rust callback: must not deadlock.
        let recs = store()?.records() ?? []
        let ui = self.ui
        Task { @MainActor in ui.records = recs }
    }
}

@MainActor
final class AppModel {
    let ui = UILog()
    let node: String
    var store: SyncStore!
    var driver: SyncDriver!

    init() {
        setvbuf(stdout, nil, _IOLBF, 0)
        let d = UserDefaults.standard
        let n = d.string(forKey: "node") ?? {
            #if os(macOS)
            let n = "mac-" + UUID().uuidString.prefix(4)
            #else
            let n = "ios-" + UUID().uuidString.prefix(4)
            #endif
            d.set(n, forKey: "node"); return n
        }()
        node = n
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let path = dir.appendingPathComponent("halo-sync-spike.json").path
        store = try! SyncStore.open(path: path, node: n)
        driver = SyncDriver(store: store, ui: ui)
        let s = store!, dr = driver!
        store.setListener(listener: Listener(ui: ui, store: { s }, driver: { dr }))
        ui.records = store.records()
        ui.add("node \(n), store \(path)")
        if ProcessInfo.processInfo.environment["HALO_OFFLINE"] != nil {
            // Simulated offline (Mac): no CKSyncEngine at all; edits only reach Rust's outbox.
            ui.add("OFFLINE mode: sync engine not started")
            print("[sync] OFFLINE mode: sync engine not started")
        } else {
            Task { await dr.start() }
        }
        #if os(macOS)
        // Test hook: lines in <AppSupport>/halo-sync-spike.cmd drive the Mac side from a shell.
        let cmd = dir.appendingPathComponent("halo-sync-spike.cmd")
        Task { @MainActor in
            while true {
                try? await Task.sleep(for: .seconds(1))
                guard let text = try? String(contentsOf: cmd, encoding: .utf8) else { continue }
                try? FileManager.default.removeItem(at: cmd)
                for line in text.split(separator: "\n") {
                    let p = line.split(separator: " ", maxSplits: 3).map(String.init)
                    switch p.first {
                    case "edit" where p.count == 4:
                        try? s.localEdit(id: p[1], field: p[2], value: p[3])
                    case "sync": await dr.syncNow()
                    case "dump":
                        for r in s.records() {
                            let f = r.fields.map { "\($0.name)=\($0.value)@\($0.hlc.node)" }.joined(separator: " ")
                            print("[dump] \(r.id) dirty=\(r.dirty) \(f)")
                        }
                    default: print("[cmd] unknown: \(line)")
                    }
                }
            }
        }
        #endif
    }
}

@main
struct SyncHarnessApp: App {
    @State private var model = AppModel()
    var body: some Scene {
        WindowGroup { ContentView(model: model, ui: model.ui) }
    }
}

struct ContentView: View {
    let model: AppModel
    @Bindable var ui: UILog
    @State private var recordID = "shared"
    @State private var field = "name"
    @State private var value = ""

    var body: some View {
        NavigationStack {
            List {
                Section("Edit (\(model.node))") {
                    TextField("record id", text: $recordID)
                    Picker("field", selection: $field) {
                        ForEach(["name", "port", "user"], id: \.self) { Text($0) }
                    }
                    TextField("value", text: $value)
                    Button("Write") {
                        try? model.store.localEdit(id: recordID, field: field, value: value)
                        value = ""
                    }
                    Button("Sync now") { Task { await model.driver.syncNow() } }
                }
                Section("Records") {
                    ForEach(ui.records, id: \.id) { r in
                        VStack(alignment: .leading) {
                            Text("\(r.id)\(r.dirty ? "  • pending" : "")\(r.hasVersion ? "" : "  (never synced)")").bold()
                            ForEach(r.fields, id: \.name) { f in
                                Text("\(f.name) = \(f.value)   [\(f.hlc.wallMs % 100000).\(f.hlc.counter) \(f.hlc.node)]")
                                    .font(.caption.monospaced())
                            }
                        }
                    }
                }
                Section("Log") {
                    ForEach(Array(ui.lines.enumerated()), id: \.offset) { _, l in
                        Text(l).font(.caption2.monospaced())
                    }
                }
            }
            .navigationTitle("Sync Harness")
        }
    }
}
