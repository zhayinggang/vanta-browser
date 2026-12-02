import Foundation
import Security
import XCTest
@testable import Vanta

@MainActor
final class BindingTests: XCTestCase {
    func testKeychainRoundTripReplacementAndServiceIsolation() throws {
        let fixture = try BindingFixture()
        let other = try BindingFixture()
        defer {
            fixture.cleanUp()
            other.cleanUp()
        }
        let key = "test-credential"
        let original = Data([0, 1, 2, 255])
        let updated = Data([255, 2, 1, 0])

        XCTAssertNil(try fixture.storage.getSecret(key: key))
        try fixture.storage.setSecret(key: key, val: original)
        let reopened = KeychainStorage(service: fixture.service)
        XCTAssertEqual(try reopened.getSecret(key: key), original)
        try fixture.assertDeviceOnlyProtection(for: key)
        XCTAssertNil(try other.storage.getSecret(key: key))

        try other.storage.setSecret(key: key, val: original)
        try reopened.setSecret(key: key, val: updated)
        XCTAssertEqual(try fixture.storage.getSecret(key: key), updated)
        try fixture.storage.deleteSecret(key: key)
        try fixture.storage.deleteSecret(key: key)
        XCTAssertNil(try reopened.getSecret(key: key))
        XCTAssertEqual(try other.storage.getSecret(key: key), original)
    }

    func testGeneratedBindingOpensSQLiteAndReturnsTypedLoginError() async throws {
        let fixture = try BindingFixture()
        defer { fixture.cleanUp() }
        let insecureHost = CoreHost(storage: fixture.storage)
        var insecureConfig = fixture.config
        insecureConfig.apiOrigin = "http://127.0.0.1:1"
        try await expectSdkError(.InvalidArgument) {
            try await insecureHost.start(config: insecureConfig, monitorNetwork: false)
        }
        XCTAssertNil(insecureHost.client)
        XCTAssertFalse(FileManager.default.fileExists(atPath: fixture.config.databasePath))

        try await withHost(fixture) { host, _ in
            XCTAssertTrue(FileManager.default.fileExists(atPath: fixture.config.databasePath))
            XCTAssertEqual(host.authState, .signedOut)
            try await expectSdkError(.NetworkOffline) {
                _ = try await host.loginPassword(
                    account: "binding@example.invalid",
                    password: "fixture-password"
                )
            }
            try await expectSdkError(.NetworkOffline) {
                _ = try await host.loginOTP(target: "binding@example.invalid", code: "123456")
            }
        }
    }

    func testRestoresSessionAndOfflineLogoutPreservesPendingRevocation() async throws {
        let fixture = try BindingFixture()
        defer { fixture.cleanUp() }
        try fixture.seedSession()

        try await withHost(fixture) { host, client in
            try await waitForAuthState(.active(session: fixture.session), on: host)
            let accessToken = try await client.auth().getValidAccessToken()
            XCTAssertTrue(accessToken == fixture.credentials.access_token)
            try fixture.assertNoCredentialsOnDisk()

            try await host.logout(clearLocalData: true)
            try await waitForAuthState(.signedOut, on: host)
            try await expectSdkError(.Unauthorized) {
                _ = try await client.auth().getValidAccessToken()
            }
            let index = try fixture.readIndex()
            XCTAssertNil(index.active)
            XCTAssertEqual(index.pending, [fixture.identity])
            XCTAssertNotNil(try fixture.storage.getSecret(key: fixture.credentialKey))
        }

        try await withHost(fixture) { host, client in
            XCTAssertEqual(host.authState, .signedOut)
            try await expectSdkError(.Unauthorized) {
                _ = try await client.auth().getValidAccessToken()
            }
        }
        try fixture.assertNoCredentialsOnDisk()
    }

    func testRestoreReportsRevokedWhenActiveKeychainEntryIsGone() async throws {
        let fixture = try BindingFixture()
        defer { fixture.cleanUp() }
        try fixture.seedSession()
        try fixture.storage.deleteSecret(key: fixture.credentialKey)

        try await withHost(fixture) { host, client in
            try await waitForAuthState(.revoked, on: host)
            try await expectSdkError(.Unauthorized) {
                _ = try await client.auth().getValidAccessToken()
            }
            let index = try fixture.readIndex()
            XCTAssertNil(index.active)
            XCTAssertTrue(index.pending.isEmpty)
            XCTAssertNil(try fixture.storage.getSecret(key: fixture.credentialKey))
        }
    }

    func testRestoreQuarantinesInterruptedRefresh() async throws {
        let fixture = try BindingFixture()
        defer { fixture.cleanUp() }
        try fixture.seedSession(rotating: true)

        try await withHost(fixture) { host, client in
            try await waitForAuthState(.revoked, on: host)
            try await expectSdkError(.Unauthorized) {
                _ = try await client.auth().getValidAccessToken()
            }
            let index = try fixture.readIndex()
            XCTAssertNil(index.active)
            XCTAssertEqual(index.pending, [fixture.identity])
            try fixture.assertNoCredentialsOnDisk()
        }
    }

    func testForegroundChangesReachTheRustSyncLifecycle() async throws {
        let fixture = try BindingFixture()
        defer { fixture.cleanUp() }
        try fixture.seedSession()

        try await withHost(fixture) { host, client in
            try await waitForAuthState(.active(session: fixture.session), on: host)
            let scope = UUID().uuidString.lowercased()
            let bookmarks = client.bookmarks()

            // Allow the SDK to use the loopback endpoint only after placing it in the background.
            try host.setForeground(false)
            try host.notifyNetworkChanged(true)
            let background = try await bookmarks.getSyncStatus(scopeId: scope)
            XCTAssertEqual(background.phase, .offlinePending)

            try host.setForeground(true)
            let foreground = try await bookmarks.getSyncStatus(scopeId: scope)
            XCTAssertEqual(foreground.phase, .synced)

            try host.notifyNetworkChanged(false)
            let offline = try await bookmarks.getSyncStatus(scopeId: scope)
            XCTAssertEqual(offline.phase, .offlinePending)
        }
    }

    private func withHost(
        _ fixture: BindingFixture,
        run: (CoreHost, CoreClient) async throws -> Void
    ) async throws {
        let host = CoreHost(storage: fixture.storage)
        try await host.start(config: fixture.config, initiallyOnline: false, monitorNetwork: false)
        do {
            let client = try XCTUnwrap(host.client)
            try await run(host, client)
            try await host.shutdown()
        } catch {
            try? await host.shutdown()
            throw error
        }
    }

    private func waitForAuthState(_ expected: AuthState, on host: CoreHost) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(3))
        while host.authState != expected && clock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(host.authState, expected)
    }

    private func expectSdkError(_ expected: SdkError, run: () async throws -> Void) async throws {
        do {
            try await run()
            XCTFail("The SDK unexpectedly accepted the operation.")
        } catch let error as SdkError {
            XCTAssertEqual(error, expected)
        }
    }
}

private struct BindingFixture {
    // The test fixtures match the Rust vault's persisted format so startup exercises the
    // generated callbacks and the same recovery path as a restart.
    struct Identity: Codable, Equatable {
        let user_id: String
        let session_id: String

        init() {
            user_id = UUID().uuidString.lowercased()
            session_id = UUID().uuidString.lowercased()
        }
    }

    struct Index: Codable {
        var active: Identity?
        var pending: [Identity] = []
        var erasing: [Identity] = []
    }

    struct Credentials: Encodable {
        let access_token = "test-access-" + UUID().uuidString
        let refresh_token = "test-refresh-" + UUID().uuidString
        let expires_at_ms = Int64(Date().timeIntervalSince1970 * 1_000) + 3_600_000
        var rotating = false
    }

    let service = "io.vanta.binding-test." + UUID().uuidString
    let folder: URL
    let config: SdkConfig
    let identity = Identity()
    let credentials = Credentials()
    var storage: KeychainStorage { KeychainStorage(service: service) }

    private var namespace: String { "vanta.auth.v1/\(config.apiOrigin)/\(config.deviceId)" }
    private var indexKey: String { namespace + "/index" }
    var credentialKey: String { namespace + "/\(identity.user_id)/\(identity.session_id)" }
    var session: AuthSession {
        AuthSession(
            userId: identity.user_id,
            sessionId: identity.session_id,
            expiresAtMs: credentials.expires_at_ms
        )
    }

    init() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        config = SdkConfig(
            apiOrigin: "https://127.0.0.1:1",
            databasePath: folder.appendingPathComponent("bookmarks.sqlite3").path,
            deviceId: UUID().uuidString.lowercased()
        )
    }

    func seedSession(rotating: Bool = false) throws {
        var entry = credentials
        entry.rotating = rotating
        let encoder = JSONEncoder()
        try storage.setSecret(key: credentialKey, val: encoder.encode(entry))
        try storage.setSecret(key: indexKey, val: encoder.encode(Index(active: identity)))
    }

    func readIndex() throws -> Index {
        let data = try XCTUnwrap(storage.getSecret(key: indexKey))
        return try JSONDecoder().decode(Index.self, from: data)
    }

    func assertNoCredentialsOnDisk() throws {
        let access = Data(credentials.access_token.utf8)
        let refresh = Data(credentials.refresh_token.utf8)
        for file in try FileManager.default.contentsOfDirectory(
            at: folder, includingPropertiesForKeys: nil
        ) {
            let bytes = try Data(contentsOf: file)
            XCTAssertNil(bytes.range(of: access))
            XCTAssertNil(bytes.range(of: refresh))
        }
    }

    func assertDeviceOnlyProtection(for key: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
            kSecAttrSynchronizable as String: false,
            kSecReturnAttributes as String: true
        ]
        var result: CFTypeRef?
        XCTAssertEqual(SecItemCopyMatching(query as CFDictionary, &result), errSecSuccess)
        let attributes = try XCTUnwrap(result as? [String: Any])
        XCTAssertEqual(
            attributes[kSecAttrAccessible as String] as? String,
            kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String
        )
    }

    func cleanUp() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: false
        ]
        let status = SecItemDelete(query as CFDictionary)
        XCTAssertTrue(status == errSecSuccess || status == errSecItemNotFound)
        do {
            try FileManager.default.removeItem(at: folder)
        } catch {
            XCTFail("Could not remove the fixture SQLite directory.")
        }
    }
}
