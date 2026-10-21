import Foundation

extension HaloError {
    var kind: ErrorKind {
        switch self {
        case .Failed(let kind, _, _): kind
        }
    }

    var userMessage: String {
        switch self {
        case .Failed(_, let message, _): message
        }
    }
}

/// A user-presentable message for any error thrown while talking to the core or Keychain.
func presentableMessage(_ error: Error) -> String {
    if let halo = error as? HaloError { return halo.userMessage }
    return "Something went wrong: \(error.localizedDescription)"
}
