import SwiftUI

struct SheetHost: View {
    let sheet: MainSheet

    var body: some View {
        Group {
            switch sheet {
            case .newFolder(let parent): NewFolderSheet(parent: parent)
            case .newComputer(let parent): NewComputerSheet(parent: parent)
            case .rename(let id, let name): RenameSheet(id: id, name: name)
            case .move(let ids): MoveSheet(ids: ids)
            case .credentials: CredentialsView()
            case .settings: SettingsView()
            }
        }
        .sheetScopedMessage()
    }
}
