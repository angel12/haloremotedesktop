import SwiftUI

/// The Recovery screen (requests to approve, waiting holders). STUB: Plan R4 Task 4 fills
/// this in; Server Account links to it from its Recovery row.
struct RecoveryView: View {
    let server: ServerStore

    var body: some View {
        Form { Text("Recovery") }
            .formStyle(.grouped)
            .navigationTitle("Recovery")
    }
}
