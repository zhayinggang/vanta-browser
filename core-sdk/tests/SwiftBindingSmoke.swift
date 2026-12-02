import Foundation

private final class Host: SecureStorageProvider, SyncEventListener, NetworkStateProvider, @unchecked Sendable {
    private let lock = NSLock()
    private var reads = 0
    private var networkQueries = 0

    var wasInitialized: Bool {
        lock.withLock { reads == 1 && networkQueries == 1 }
    }

    func getSecret(key: String) throws -> Data? {
        precondition(key.hasSuffix("/index"))
        lock.withLock { reads += 1 }
        return nil
    }

    func setSecret(key: String, val: Data) throws {
        preconditionFailure("unexpected write to the credential store")
    }

    func deleteSecret(key: String) throws {
        preconditionFailure("unexpected credential deletion")
    }

    func isOnline() -> Bool {
        lock.withLock { networkQueries += 1 }
        return false
    }

    func onAuthStateChanged(state: AuthState) {}
    func onBookmarksApplied(scopeId: String, delta: BookmarkDelta) {}
    func onSyncStatusChanged(status: SyncStatus) {}
}

private func expect(_ expected: SdkError, _ call: () async throws -> Void) async throws {
    do {
        try await call()
        preconditionFailure("expected SDK error \(expected)")
    } catch let actual as SdkError where actual == expected {
        return
    }
}

@main
private enum SwiftBindingSmoke {
    static func main() async throws {
        let files = FileManager.default
        let dir = files.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try files.createDirectory(at: dir, withIntermediateDirectories: false)
        defer { try? files.removeItem(at: dir) }

        let path = dir.appendingPathComponent("sync.sqlite").path
        let device = "10000000-0000-4000-8000-000000000001"
        let scope = "20000000-0000-4000-8000-000000000001"
        let host = Host()
        let insecure = SdkConfig(apiOrigin: "http://localhost", databasePath: path, deviceId: device)
        try await expect(.InvalidArgument) {
            _ = try await `init`(config: insecure, storage: host, listener: host, network: host)
        }
        let config = SdkConfig(apiOrigin: "https://localhost", databasePath: path, deviceId: device)
        let client = try await `init`(config: config, storage: host, listener: host, network: host)
        precondition(files.fileExists(atPath: path) && host.wasInitialized)
        let lifecycle = client.lifecycle()
        let auth = client.auth()
        let bookmarks = client.bookmarks()
        try lifecycle.setAppForeground(foreground: false)
        try lifecycle.notifyNetworkChanged(online: false)
        try lifecycle.setBookmarkScope(scopeId: scope)
        try await expect(.Unauthorized) {
            _ = try await auth.getValidAccessToken()
        }
        try await expect(.Unauthorized) {
            _ = try await bookmarks.getBookmarkTree(scopeId: scope)
        }
        try await lifecycle.shutdown()
        try await lifecycle.shutdown()
        try await expect(.Closed) {
            _ = try await bookmarks.getBookmarkTree(scopeId: scope)
        }
        print("Swift binding smoke test passed")
    }
}
