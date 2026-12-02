import Foundation
import Network
import Security
import XCTest
@testable import Vanta

final class BookmarkTests: XCTestCase {
    @MainActor
    func testLiveDesktopChromiumConvergence() async throws {
        let fixture = try DesktopBookmarkFixture.load()
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let ios = BookmarkSDKClient(
            deviceID: UUID().uuidString.lowercased(),
            database: directory.appendingPathComponent("ios.sqlite"),
            rootCertificate: fixture.ca,
            account: fixture.account,
            password: fixture.password
        )
        do {
            try await ios.open(origin: fixture.origin)
            let session = try await ios.login()
            let version = try await ios.sync()
            let initial = try await ios.tree()
            let projection = BookmarkProjection(nodes: initial.map(\.dto))
            let bar = try XCTUnwrap(projection.bar).nodeUuid
            let other = try XCTUnwrap(projection.other).nodeUuid
            XCTAssertNotEqual(bar, other)
            try fixture.publish("ios_ready", ["version": version, "bar": bar, "other": other, "userID": session.userId])

            let desktopOnline = try await fixture.waitFor("desktop_online", as: DesktopBookmarkNotice.self)
            let received = try await waitForBookmark(ios, nodeID: desktopOnline.nodeID, phase: "desktop WSS delivery") {
                $0.title == "Desktop online" && $0.parentUuid == bar
            }
            XCTAssertEqual(received.version, desktopOnline.version)
            try fixture.publish("ios_seen_desktop", [
                "nodeID": received.nodeUuid, "version": received.version, "seenAt": Date().timeIntervalSince1970,
            ])

            let startedAt = Date().timeIntervalSince1970
            try await ios.network(false)
            let added = try await ios.editOffline(origin: fixture.origin) { model in
                try await model.save(
                    nodeID: nil, title: "iOS online", address: "https://bookmark-fixture.example.invalid/ios",
                    parentID: other
                )
                XCTAssertEqual(model.status?.pendingCount, 1)
                return try XCTUnwrap(model.tree.children(of: other).first { $0.title == "iOS online" }).nodeUuid
            }
            try await ios.network(true)
            let afterAdd = try await ios.sync()
            XCTAssertEqual(afterAdd, desktopOnline.version + 1)
            try fixture.publish("ios_online", ["nodeID": added, "version": afterAdd, "startedAt": startedAt])

            let offline = try await fixture.waitFor("offline", as: DesktopBookmarkNotice.self)
            XCTAssertEqual(offline.version, afterAdd)
            try await ios.network(false)
            let title = "iOS offline title"
            let before = try await ios.tree()
            let edited = try XCTUnwrap(before.first { $0.nodeUuid == offline.nodeID })
            XCTAssertEqual(edited.parentUuid, bar)
            try await ios.editOffline(origin: fixture.origin) { model in
                try await model.save(nodeID: edited.nodeUuid, title: title, address: edited.url, parentID: bar)
                XCTAssertEqual(model.status?.pendingCount, 1)
            }
            // Reopen after the durable write while the backend remains unavailable.
            try await ios.close()
            try await ios.open(origin: fixture.origin, online: false)
            let pending = try await ios.status()
            XCTAssertEqual(pending.phase, "offline_pending")
            XCTAssertEqual(pending.pendingCount, 1)
            let queued = try await ios.tree()
            let pendingNode = try XCTUnwrap(queued.first { $0.nodeUuid == offline.nodeID })
            XCTAssertEqual(pendingNode.title, title)
            XCTAssertEqual(pendingNode.parentUuid, bar)
            try fixture.publish("ios_offline", ["nodeID": offline.nodeID, "version": afterAdd, "pending": pending.pendingCount])

            let reconnected = try await fixture.waitFor("reconnected", as: DesktopBookmarkNotice.self)
            XCTAssertEqual(reconnected.nodeID, offline.nodeID)
            XCTAssertEqual(reconnected.version, afterAdd + 1)
            try await ios.network(true)
            let finalVersion = try await ios.sync()
            XCTAssertEqual(finalVersion, reconnected.version + 1)
            let finalTree = try await ios.tree()
            let finalProjection = BookmarkProjection(nodes: finalTree.map(\.dto))
            XCTAssertEqual(finalProjection.bar?.nodeUuid, bar)
            XCTAssertEqual(finalProjection.other?.nodeUuid, other)
            let merged = try XCTUnwrap(finalProjection.node(offline.nodeID))
            XCTAssertEqual(merged.title, title)
            XCTAssertEqual(merged.parentUuid, other)
            XCTAssertEqual(merged.url, edited.url)
            let finalStatus = try await ios.status()
            XCTAssertEqual(finalStatus.pendingCount, 0)
            try fixture.publishTree(finalTree, version: finalVersion)
            _ = try await fixture.waitFor("complete", as: DesktopBookmarkCompletion.self)
            try await ios.close()
        } catch {
            try? await ios.close()
            throw error
        }
    }

    @MainActor
    private func waitForBookmark(
        _ client: BookmarkSDKClient,
        nodeID: String,
        phase: String,
        matching: (BookmarkWireNode) -> Bool
    ) async throws -> BookmarkWireNode {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(15))
        repeat {
            let tree = try await client.tree()
            if let node = tree.first(where: { $0.nodeUuid == nodeID }), matching(node) {
                return node
            }
            try await Task.sleep(for: .milliseconds(100))
        } while clock.now < deadline
        throw BookmarkFixtureError.timedOut(phase)
    }

    @MainActor
    func testTwoSDKClientsConvergeAcrossOfflineReplayAndArchiveFloor() async throws {
        let contract = BookmarkContract()
        let peer = try await Task.detached {
            try BookmarkHTTPSPeer { request in contract.respond(request) }
        }.value
        let origin = try await peer.start()
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }

        let first = BookmarkSDKClient(deviceID: contract.firstDevice, database: directory.appendingPathComponent("first.sqlite"))
        let second = BookmarkSDKClient(deviceID: contract.secondDevice, database: directory.appendingPathComponent("second.sqlite"))
        do {
            try await first.open(origin: origin)
            try await second.open(origin: origin)
            let firstSession = try await first.login()
            let secondSession = try await second.login()
            XCTAssertEqual(firstSession.userId, secondSession.userId)
            XCTAssertNotEqual(firstSession.sessionId, secondSession.sessionId)
            let initialFirstVersion = try await first.sync()
            let initialSecondVersion = try await second.sync()
            XCTAssertEqual(initialFirstVersion, 2)
            XCTAssertEqual(initialSecondVersion, 2)
            let initialTree = try await first.tree()
            let initialProjection = BookmarkProjection(nodes: initialTree.map(\.dto))
            XCTAssertEqual(initialProjection.bar?.nodeUuid, BookmarkContract.bar)
            XCTAssertEqual(initialProjection.other?.nodeUuid, BookmarkContract.other)
            XCTAssertEqual(initialProjection.children(of: BookmarkContract.bar).map(\.nodeUuid),
                           [BookmarkContract.bookmark])

            try await first.network(false)
            try await second.network(false)
            async let updated: Void = first.editOffline(origin: origin) { @MainActor model in
                try await model.save(
                    nodeID: BookmarkContract.bookmark, title: "edited offline",
                    address: BookmarkContract.url, parentID: BookmarkContract.bar
                )
                XCTAssertEqual(model.tree.node(BookmarkContract.bookmark)?.title, "edited offline")
                XCTAssertEqual(model.status?.pendingCount, 1)
            }
            async let moved: Void = second.enqueue([
                "op": "move", "node_uuid": BookmarkContract.bookmark,
                "new_parent_uuid": BookmarkContract.other, "new_rank_key": "0000000000000200",
            ])
            _ = try await (updated, moved)

            let offlineFirst = try await first.tree()
            let offlineSecond = try await second.tree()
            XCTAssertEqual(offlineFirst.first { $0.nodeUuid == BookmarkContract.bookmark }?.title, "edited offline")
            XCTAssertEqual(offlineSecond.first { $0.nodeUuid == BookmarkContract.bookmark }?.parentUuid, BookmarkContract.other)
            let beforeReopen = try await second.status()
            XCTAssertEqual(beforeReopen.phase, "offline_pending")
            XCTAssertEqual(beforeReopen.pendingCount, 1)
            XCTAssertTrue(contract.pushes.isEmpty)

            try await second.close()
            try await second.open(origin: origin, online: false)
            let reopened = try await second.status()
            XCTAssertEqual(reopened.phase, "offline_pending")
            XCTAssertEqual(reopened.pendingCount, 1)
            let reopenedTree = try await second.tree()
            XCTAssertEqual(reopenedTree, offlineSecond)

            try await first.network(true)
            let pushedFirstVersion = try await first.sync()
            XCTAssertEqual(pushedFirstVersion, 3)
            try await first.network(false)

            try await second.network(true)
            let replayedSecondVersion = try await second.sync()
            XCTAssertEqual(replayedSecondVersion, 4)
            try await second.network(false)

            // Represent server compaction after the retention window without changing a system clock.
            try contract.archiveThrough(4)
            let archivedAddition = try await first.editOffline(origin: origin) { model in
                try await model.save(
                    nodeID: nil, title: "queued across archival",
                    address: BookmarkContract.url, parentID: BookmarkContract.bar
                )
                return try XCTUnwrap(model.tree.children(of: BookmarkContract.bar)
                    .first { $0.title == "queued across archival" }).nodeUuid
            }
            let archivePending = try await first.status()
            XCTAssertEqual(archivePending.pendingCount, 1)
            try await first.network(true)
            let restoredFirstVersion = try await first.sync()
            try await second.network(true)
            let restoredSecondVersion = try await second.sync()

            XCTAssertEqual(restoredFirstVersion, 5)
            XCTAssertEqual(restoredFirstVersion, restoredSecondVersion)
            let firstTree = try await first.tree()
            let secondTree = try await second.tree()
            XCTAssertEqual(firstTree, secondTree)
            XCTAssertEqual(firstTree.count, 4)
            let finalProjection = BookmarkProjection(nodes: secondTree.map(\.dto))
            XCTAssertEqual(finalProjection.children(of: BookmarkContract.bar).map(\.nodeUuid),
                           [archivedAddition])
            XCTAssertEqual(finalProjection.children(of: BookmarkContract.other).map(\.nodeUuid),
                           [BookmarkContract.bookmark])
            let edited = try XCTUnwrap(firstTree.first { $0.nodeUuid == BookmarkContract.bookmark })
            XCTAssertEqual(edited.parentUuid, BookmarkContract.other)
            XCTAssertEqual(edited.title, "edited offline")
            let added = try XCTUnwrap(firstTree.first { $0.nodeUuid == archivedAddition })
            XCTAssertEqual(added.parentUuid, BookmarkContract.bar)
            XCTAssertEqual(added.title, "queued across archival")
            let firstStatus = try await first.status()
            let secondStatus = try await second.status()
            XCTAssertEqual(firstStatus.pendingCount, 0)
            XCTAssertEqual(secondStatus.pendingCount, 0)

            let pushes = contract.pushes
            XCTAssertEqual(pushes.map(\.status), [200, 409, 200, 410, 200])
            XCTAssertEqual(pushes.map(\.base), [2, 2, 3, 3, 4])
            XCTAssertEqual(pushes.map(\.device), [
                contract.firstDevice, contract.secondDevice, contract.secondDevice,
                contract.firstDevice, contract.firstDevice,
            ])
            XCTAssertNotEqual(pushes.first(where: { $0.status == 409 })?.batch, pushes.first(where: { $0.base == 3 && $0.status == 200 })?.batch)
            let full = contract.pulls.filter { $0.since == 0 }
            XCTAssertTrue(full.contains { $0.device == contract.firstDevice && $0.version == 4 },
                          "An archived cursor must fall back to a full snapshot before replay.")

            try await first.close()
            try await second.close()
        } catch {
            try? await first.close()
            try? await second.close()
            throw error
        }
    }
}

private enum BookmarkFixtureError: Error {
    case sdk(Int32)
    case missingHandle
    case certificate(OSStatus)
    case listener
    case archiveFloor
    case invalidLiveConfig
    case timedOut(String)
}

private struct DesktopBookmarkNotice: Decodable {
    let nodeID: String
    let version: Int64
}

private struct DesktopBookmarkCompletion: Decodable {}

private struct DesktopBookmarkFixture: Decodable {
    let origin: String
    let ca: String
    let account: String
    let password: String
    let directory: String

    static func load() throws -> Self {
        guard let path = ProcessInfo.processInfo.environment["VANTA_BOOKMARK_DESKTOP_CONFIG"] else {
            throw XCTSkip("The real desktop scenario is launched by mobile/ios/tests/bookmark_desktop.py.")
        }
        let fixture = try JSONDecoder().decode(Self.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
        guard let api = URLComponents(string: fixture.origin), api.scheme == "https",
              api.host == "127.0.0.1", let port = api.port, (1...65535).contains(port),
              api.user == nil, api.password == nil, api.query == nil, api.fragment == nil,
              api.path.isEmpty || api.path == "/",
              fixture.directory.hasPrefix("/"), !fixture.ca.isEmpty,
              !fixture.account.isEmpty, !fixture.password.isEmpty else {
            throw BookmarkFixtureError.invalidLiveConfig
        }
        return fixture
    }

    func publish(_ stage: String, _ fields: [String: Any]) throws {
        let data = try JSONSerialization.data(withJSONObject: fields)
        try data.write(to: marker(stage), options: .atomic)
    }

    func publishTree(_ nodes: [BookmarkWireNode], version: Int64) throws {
        struct Tree: Encodable {
            let version: Int64
            let nodes: [BookmarkWireNode]
        }
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let data = try encoder.encode(Tree(version: version, nodes: nodes))
        try data.write(to: marker("ios_final"), options: .atomic)
    }

    func waitFor<Value: Decodable>(_ stage: String, as type: Value.Type) async throws -> Value {
        let url = marker(stage)
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(45))
        repeat {
            if FileManager.default.fileExists(atPath: url.path) {
                return try JSONDecoder().decode(type, from: Data(contentsOf: url))
            }
            try await Task.sleep(for: .milliseconds(100))
        } while clock.now < deadline
        throw BookmarkFixtureError.timedOut(stage)
    }

    private func marker(_ stage: String) -> URL {
        URL(fileURLWithPath: directory, isDirectory: true).appendingPathComponent("\(stage).json")
    }
}

private struct BookmarkWireNode: Codable, Equatable {
    let nodeUuid: String
    let parentUuid: String?
    let rootKind: String?
    let nodeType: String
    let title: String
    let url: String?
    let rankKey: String
    let isDeleted: Bool
    let version: Int64
    let createdAtMs: Int64
    let updatedAtMs: Int64

    var dto: BookmarkNodeDto {
        let root: RootKind?
        switch rootKind {
        case "bookmark_bar": root = .bookmarkBar
        case "other": root = .other
        default: root = nil
        }
        return BookmarkNodeDto(
            nodeUuid: nodeUuid, parentUuid: parentUuid, rootKind: root,
            nodeType: nodeType == "folder" ? .folder : .url, title: title, url: url,
            rankKey: rankKey, isDeleted: isDeleted, version: version,
            createdAtMs: createdAtMs, updatedAtMs: updatedAtMs
        )
    }
}

private struct BookmarkWireStatus: Decodable {
    let phase: String
    let pendingCount: Int
}

private struct BookmarkWireSession: Decodable {
    let userId: String
    let sessionId: String
}

private struct BookmarkWireResult: Decodable {
    let newVersion: Int64
}

private let bookmarkOK = Int32(VANTA_OK.rawValue)

private func bytes(of view: VantaView) -> Data {
    guard let pointer = view.ptr, view.len > 0 else { return Data() }
    return Data(bytes: pointer, count: view.len)
}

private final class BookmarkReply<Value> {
    let continuation: CheckedContinuation<Value, Error>

    init(_ continuation: CheckedContinuation<Value, Error>) {
        self.continuation = continuation
    }
}

private final class BookmarkVault: SecureStorageProvider, SyncEventListener, NetworkStateProvider, @unchecked Sendable {
    private let lock = NSLock()
    private var values: [Data: Data] = [:]
    private var online = false

    func read(_ key: Data) -> Data? { lock.withLock { values[key] } }
    func save(_ key: Data, _ value: Data) { lock.withLock { values[key] = value } }
    func delete(_ key: Data) { lock.withLock { values[key] = nil } }
    func setOnline(_ enabled: Bool) { lock.withLock { online = enabled } }
    func isOnline() -> Bool { lock.withLock { online } }

    func getSecret(key: String) throws -> Data? { read(Data(key.utf8)) }
    func setSecret(key: String, val: Data) throws { save(Data(key.utf8), val) }
    func deleteSecret(key: String) throws { delete(Data(key.utf8)) }
    func onAuthStateChanged(state: AuthState) {}
    func onBookmarksApplied(scopeId: String, delta: BookmarkDelta) {}
    func onSyncStatusChanged(status: SyncStatus) {}

    func callbacks() -> VantaHostV1 {
        VantaHostV1(
            abi_version: vanta_core_abi_version(),
            struct_size: UInt32(MemoryLayout<VantaHostV1>.size),
            ctx: Unmanaged.passUnretained(self).toOpaque(),
            get_secret: { context, key, output in
                guard let value = BookmarkVault.from(context).read(bytes(of: key)) else {
                    output?.pointee = VantaView(ptr: nil, len: 0)
                    return bookmarkOK
                }
                let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: max(1, value.count))
                _ = value.copyBytes(to: UnsafeMutableBufferPointer(start: pointer, count: value.count))
                output?.pointee = VantaView(ptr: UnsafePointer(pointer), len: value.count)
                return bookmarkOK
            },
            release_secret: { _, value in
                if let pointer = value.ptr { UnsafeMutablePointer(mutating: pointer).deallocate() }
            },
            set_secret: { context, key, value in
                BookmarkVault.from(context).save(bytes(of: key), bytes(of: value))
                return bookmarkOK
            },
            delete_secret: { context, key in
                BookmarkVault.from(context).delete(bytes(of: key))
                return bookmarkOK
            },
            is_online: { context in BookmarkVault.from(context).isOnline() ? 1 : 0 },
            on_event: nil
        )
    }

    private static func from(_ context: UnsafeMutableRawPointer?) -> BookmarkVault {
        // vanta_open copies the pointer and the owning test client keeps it valid through close.
        Unmanaged<BookmarkVault>.fromOpaque(context!).takeUnretainedValue()
    }
}

@MainActor
private final class BookmarkSDKClient {
    private let deviceID: String
    private let database: URL
    private let rootCertificate: String
    private let account: String
    private let password: String
    private let vault = BookmarkVault()
    private var handle: OpaquePointer?

    init(
        deviceID: String,
        database: URL,
        rootCertificate: String = BookmarkTLSMaterial.root,
        account: String = "fixture@vanta.invalid",
        password: String = "fixture-only"
    ) {
        self.deviceID = deviceID
        self.database = database
        self.rootCertificate = rootCertificate
        self.account = account
        self.password = password
    }

    func open(origin: String, online: Bool = true) async throws {
        vault.setOnline(online)
        let config = try JSONSerialization.data(withJSONObject: [
            "api_origin": origin,
            "database_path": database.path,
            "device_id": deviceID,
            "root_certificate_pem": rootCertificate,
        ])
        var host = vault.callbacks()
        handle = try await withCheckedThrowingContinuation { continuation in
            let context = Unmanaged.passRetained(BookmarkReply<OpaquePointer>(continuation)).toOpaque()
            let result = config.withUnsafeBytes { raw in
                vanta_open(VantaView(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count), &host, { context, status, client in
                    let reply = Unmanaged<BookmarkReply<OpaquePointer>>.fromOpaque(context!).takeRetainedValue()
                    if status != bookmarkOK {
                        reply.continuation.resume(throwing: BookmarkFixtureError.sdk(status))
                    } else if let client {
                        reply.continuation.resume(returning: client)
                    } else {
                        reply.continuation.resume(throwing: BookmarkFixtureError.missingHandle)
                    }
                }, context)
            }
            if result != bookmarkOK {
                Unmanaged<BookmarkReply<OpaquePointer>>.fromOpaque(context).release()
                continuation.resume(throwing: BookmarkFixtureError.sdk(result))
            }
        }
    }

    func close() async throws {
        guard let handle else { return }
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            let context = Unmanaged.passRetained(BookmarkReply<Void>(continuation)).toOpaque()
            let result = vanta_close(handle, { context, status, _ in
                let reply = Unmanaged<BookmarkReply<Void>>.fromOpaque(context!).takeRetainedValue()
                if status == bookmarkOK {
                    reply.continuation.resume()
                } else {
                    reply.continuation.resume(throwing: BookmarkFixtureError.sdk(status))
                }
            }, context)
            if result == bookmarkOK {
                self.handle = nil
            } else {
                Unmanaged<BookmarkReply<Void>>.fromOpaque(context).release()
                continuation.resume(throwing: BookmarkFixtureError.sdk(result))
            }
        }
    }

    func login() async throws -> BookmarkWireSession {
        let result = try await request("login_password", [
            "account": account,
            "password": password,
            "device_info": ["device_id": deviceID, "platform": "ios"],
        ])
        return try decode(BookmarkWireSession.self, from: result)
    }

    func network(_ online: Bool) async throws {
        _ = try await request("notify_network_changed", ["online": online])
    }

    func enqueue(_ operation: [String: Any]) async throws {
        _ = try await request("enqueue_local_ops", ["scope_id": BookmarkContract.scope, "ops": [operation]])
    }

    func editOffline<T>(origin: String, run: @MainActor (Bookmarks) async throws -> T) async throws -> T {
        // The C entry point is needed only for the private loopback CA. At the
        // offline boundary the Swift host uses exactly the same SQLite and vault.
        try await close()
        vault.setOnline(false)
        let config = SdkConfig(apiOrigin: origin, databasePath: database.path, deviceId: deviceID)
        let client = try await Vanta.`init`(config: config, storage: vault, listener: vault, network: vault)
        let model = Bookmarks(module: client.bookmarks(), scopeID: BookmarkContract.scope) { true }
        let result: T
        do {
            await model.reload()
            result = try await run(model)
            model.invalidate()
            try await client.lifecycle().shutdown()
        } catch {
            model.invalidate()
            try? await client.lifecycle().shutdown()
            throw error
        }
        try await open(origin: origin, online: false)
        return result
    }

    func tree() async throws -> [BookmarkWireNode] {
        try await scoped("get_bookmark_tree", [BookmarkWireNode].self).sorted { $0.nodeUuid < $1.nodeUuid }
    }

    func status() async throws -> BookmarkWireStatus {
        try await scoped("get_sync_status", BookmarkWireStatus.self)
    }

    func sync() async throws -> Int64 {
        try await scoped("trigger_sync_now", BookmarkWireResult.self).newVersion
    }

    private func scoped<T: Decodable>(_ method: String, _ type: T.Type) async throws -> T {
        let result = try await request(method, ["scope_id": BookmarkContract.scope])
        return try decode(type, from: result)
    }

    private func decode<T: Decodable>(_ type: T.Type, from result: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: result)
    }

    private func request(_ method: String, _ params: [String: Any]) async throws -> Data {
        guard let handle else { throw BookmarkFixtureError.missingHandle }
        let payload = try JSONSerialization.data(withJSONObject: ["method": method, "params": params])
        return try await withCheckedThrowingContinuation { continuation in
            let context = Unmanaged.passRetained(BookmarkReply<Data>(continuation)).toOpaque()
            let result = payload.withUnsafeBytes { raw in
                vanta_submit(handle, VantaView(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count), { context, status, response in
                    let reply = Unmanaged<BookmarkReply<Data>>.fromOpaque(context!).takeRetainedValue()
                    if status == bookmarkOK {
                        reply.continuation.resume(returning: bytes(of: response))
                    } else {
                        reply.continuation.resume(throwing: BookmarkFixtureError.sdk(status))
                    }
                }, context)
            }
            if result != bookmarkOK {
                Unmanaged<BookmarkReply<Data>>.fromOpaque(context).release()
                continuation.resume(throwing: BookmarkFixtureError.sdk(result))
            }
        }
    }
}

// A deterministic HTTPS peer for the Go sync wire contract. The same Rust
// clients and SQLite paths are used before and after going offline.
private final class BookmarkContract: @unchecked Sendable {
    static let scope = "00000000-0000-0000-0000-000000000000"
    static let bar = "70000000-0000-4000-8000-000000000001"
    static let other = "70000000-0000-4000-8000-000000000002"
    static let bookmark = "70000000-0000-4000-8000-000000000010"
    static let url = "https://example.invalid/"
    let firstDevice = "80000000-0000-4000-8000-000000000001"
    let secondDevice = "80000000-0000-4000-8000-000000000002"

    struct Push {
        let device: String
        let base: Int64
        let batch: String
        let status: Int
    }

    struct Pull {
        let device: String
        let since: Int64
        let version: Int64
    }

    private let lock = NSLock()
    private var version: Int64 = 2
    private var floor: Int64 = 1
    private var nodes: [String: [String: Any]]
    private var receipts: [String: (body: Data, response: [String: Any])] = [:]
    private var mutations: [Push] = []
    private var snapshots: [Pull] = []

    var pushes: [Push] { lock.withLock { mutations } }
    var pulls: [Pull] { lock.withLock { snapshots } }

    init() {
        nodes = [
            Self.bar: Self.node(id: Self.bar, root: "bookmark_bar", title: "Bookmark bar",
                                rank: "0000000000000001", version: 1),
            Self.other: Self.node(id: Self.other, root: "other", title: "Other bookmarks",
                                  rank: "0000000000000002", version: 1),
            Self.bookmark: Self.node(id: Self.bookmark, parent: Self.bar, title: "Original",
                                     rank: "0000000000000100", version: 2),
        ]
    }

    func archiveThrough(_ value: Int64) throws {
        try lock.withLock {
            guard floor < value, value <= version else { throw BookmarkFixtureError.archiveFloor }
            floor = value
        }
    }

    func respond(_ request: BookmarkHTTPRequest) -> Data {
        lock.withLock {
            guard let parts = URLComponents(string: request.target) else { return response(400) }
            if parts.path == "/api/v1/auth/login", request.method == "POST" {
                return login(request.body)
            }
            let bearer = request.headers["authorization"]
            guard let device = [firstDevice, secondDevice].first(where: { bearer == "Bearer \($0)" }) else {
                return response(401)
            }
            if parts.path == "/api/v1/ws" {
                // Force the SDK to exercise its documented HTTPS compensation path.
                return response(501)
            }
            guard parts.path == "/api/v1/bookmarks/sync" else { return response(404) }
            switch request.method {
            case "GET":
                let query = parts.queryItems ?? []
                guard query.first(where: { $0.name == "scope_id" })?.value == Self.scope,
                      let cursor = query.first(where: { $0.name == "since_version" })?.value,
                      let since = Int64(cursor), since >= 0 else { return response(400) }
                if since != 0 && since < floor { return fault(410, "snapshot_required") }
                if since > version { return fault(409, "version_conflict") }
                snapshots.append(Pull(device: device, since: since, version: version))
                let selected = nodes.keys.sorted().compactMap { key -> [String: Any]? in
                    guard let node = nodes[key], let revision = node["version"] as? Int64,
                          since == 0 || revision > since else { return nil }
                    return node
                }
                return response(200, [
                    "scope_id": Self.scope, "mode": since == 0 ? "full" : "delta",
                    "sync_version": version, "nodes": selected,
                ])
            case "POST":
                return push(request.body, device: device)
            default:
                return response(400)
            }
        }
    }

    private func login(_ body: Data) -> Data {
        guard let login = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
              login["method"] as? String == "password", login["account"] as? String == "fixture@vanta.invalid",
              login["password"] as? String == "fixture-only",
              let device = login["device"] as? [String: Any], device["platform"] as? String == "ios",
              let id = device["device_id"] as? String, [firstDevice, secondDevice].contains(id) else {
            return response(400)
        }
        return response(200, [
            "token_type": "Bearer", "access_token": id, "refresh_token": "fixture-refresh-\(id)",
            "expires_in": 900, "refresh_expires_in": 3600,
            "user_id": "90000000-0000-4000-8000-000000000001", "session_id": id,
        ])
    }

    private func push(_ body: Data, device: String) -> Data {
        guard let push = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
              push["scope_id"] as? String == Self.scope,
              let batch = push["batch_id"] as? String, UUID(uuidString: batch) != nil,
              let base = push["base_version"] as? Int64,
              let ops = push["ops"] as? [[String: Any]], !ops.isEmpty else {
            return response(400)
        }
        if let receipt = receipts[batch] {
            guard receipt.body == body else { return fault(409, "batch_id_reused") }
            return response(200, receipt.response)
        }
        if base < floor {
            mutations.append(Push(device: device, base: base, batch: batch, status: 410))
            return fault(410, "snapshot_required")
        }
        if base != version {
            mutations.append(Push(device: device, base: base, batch: batch, status: 409))
            return fault(409, "version_conflict")
        }
        let next = version + 1
        var updated = nodes
        for op in ops {
            switch op["op"] as? String {
            case "update":
                guard let id = op["node_uuid"] as? String, var old = updated[id], old["root_kind"] is NSNull,
                      let title = op["title"] as? String, let url = op["url"] as? String else {
                    return fault(409, "invalid_tree")
                }
                old["title"] = title
                old["url"] = url
                old["version"] = next
                updated[id] = old
            case "move":
                guard let id = op["node_uuid"] as? String, var old = updated[id], old["root_kind"] is NSNull,
                      let parent = op["new_parent_uuid"] as? String, updated[parent]?["node_type"] as? String == "folder",
                      let rank = op["new_rank_key"] as? String else {
                    return fault(409, "invalid_tree")
                }
                old["parent_uuid"] = parent
                old["rank_key"] = rank
                old["version"] = next
                updated[id] = old
            case "create":
                guard let node = op["node"] as? [String: Any],
                      let id = node["node_uuid"] as? String, UUID(uuidString: id) != nil, updated[id] == nil,
                      let parent = node["parent_uuid"] as? String, updated[parent]?["node_type"] as? String == "folder",
                      node["node_type"] as? String == "url", node["url"] as? String == Self.url,
                      let title = node["title"] as? String, let rank = node["rank_key"] as? String else {
                    return fault(409, "invalid_tree")
                }
                updated[id] = Self.node(id: id, parent: parent, title: title, rank: rank, version: next)
            default:
                return fault(409, "invalid_tree")
            }
        }
        nodes = updated
        version = next
        let ack: [String: Any] = [
            "batch_id": batch, "new_version": version, "applied_count": ops.count,
            "conflicts_resolved": 0,
        ]
        receipts[batch] = (body, ack)
        mutations.append(Push(device: device, base: base, batch: batch, status: 200))
        return response(200, ack)
    }

    private static func node(
        id: String, root: String? = nil, parent: String? = nil, title: String, rank: String, version: Int64
    ) -> [String: Any] {
        [
            "node_uuid": id, "parent_uuid": parent as Any? ?? NSNull(), "root_kind": root as Any? ?? NSNull(),
            "node_type": root == nil ? "url" : "folder", "title": title,
            "url": root == nil ? Self.url as Any : NSNull(), "rank_key": rank,
            "created_at": "2023-11-14T22:13:20Z", "updated_at": "2023-11-14T22:13:20Z",
            "is_deleted": false, "version": version,
        ]
    }

    private func fault(_ status: Int, _ code: String) -> Data {
        response(status, ["code": code, "message": "Loopback fixture", "latest_version": version])
    }

    private func response(_ status: Int, _ object: [String: Any] = [:]) -> Data {
        let payload = (try? JSONSerialization.data(withJSONObject: object)) ?? Data()
        let head = "HTTP/1.1 \(status) Fixture\r\nContent-Type: application/json\r\nContent-Length: \(payload.count)\r\nConnection: close\r\n\r\n"
        return Data(head.utf8) + payload
    }
}

private struct BookmarkHTTPRequest: Sendable {
    let method: String
    let target: String
    let headers: [String: String]
    let body: Data
}

private final class BookmarkHTTPSPeer: Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "VantaTests.BookmarkHTTPSPeer")
    private let respond: @Sendable (BookmarkHTTPRequest) -> Data

    init(respond: @escaping @Sendable (BookmarkHTTPRequest) -> Data) throws {
        self.respond = respond
        guard let pkcs12 = Data(base64Encoded: BookmarkTLSMaterial.identity, options: .ignoreUnknownCharacters) else {
            throw BookmarkFixtureError.certificate(errSecDecode)
        }
        var items: CFArray?
        var options: [String: Any] = [kSecImportExportPassphrase as String: "loopback-only"]
        if #available(iOS 18, *) { options[kSecImportToMemoryOnly as String] = true }
        let status = SecPKCS12Import(pkcs12 as CFData, options as CFDictionary, &items)
        guard status == errSecSuccess,
              let item = (items as? [[String: Any]])?.first,
              let imported = item[kSecImportItemIdentity as String],
              CFGetTypeID(imported as CFTypeRef) == SecIdentityGetTypeID(),
              let identity = sec_identity_create(imported as! SecIdentity) else {
            throw BookmarkFixtureError.certificate(status)
        }
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_local_identity(tls.securityProtocolOptions, identity)
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(tls.securityProtocolOptions, "http/1.1")
        let parameters = NWParameters(tls: tls, tcp: NWProtocolTCP.Options())
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
    }

    deinit { listener.cancel() }

    func start() async throws -> String {
        let started = XCTestExpectation(description: "TLS fixture listens")
        listener.stateUpdateHandler = { state in
            switch state {
            case .ready, .failed, .cancelled: started.fulfill()
            default: break
            }
        }
        let queue = self.queue
        let respond = self.respond
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            Self.receive(connection, buffer: Data(), respond: respond)
        }
        listener.start(queue: queue)
        defer { listener.stateUpdateHandler = nil }
        guard await XCTWaiter.fulfillment(of: [started], timeout: 5) == .completed,
              listener.state == .ready, let port = listener.port else {
            throw BookmarkFixtureError.listener
        }
        return "https://127.0.0.1:\(port.rawValue)"
    }

    private static func receive(
        _ connection: NWConnection, buffer: Data, respond: @escaping @Sendable (BookmarkHTTPRequest) -> Data
    ) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 8192) { received, _, ended, error in
            var bytes = buffer
            if let received { bytes.append(received) }
            if let request = request(from: bytes) {
                connection.send(content: respond(request), completion: .contentProcessed { _ in connection.cancel() })
            } else if ended || error != nil || bytes.count >= 65_536 {
                connection.cancel()
            } else {
                receive(connection, buffer: bytes, respond: respond)
            }
        }
    }

    private static func request(from bytes: Data) -> BookmarkHTTPRequest? {
        guard let separator = bytes.range(of: Data("\r\n\r\n".utf8)),
              let head = String(data: bytes[..<separator.lowerBound], encoding: .utf8) else { return nil }
        let lines = head.components(separatedBy: "\r\n")
        let requestLine = lines[0].split(separator: " ")
        guard requestLine.count == 3 else { return nil }
        var headers: [String: String] = [:]
        for line in lines.dropFirst() {
            let pair = line.split(separator: ":", maxSplits: 1)
            guard pair.count == 2 else { continue }
            headers[pair[0].lowercased()] = pair[1].trimmingCharacters(in: .whitespaces)
        }
        let length = headers["content-length"].flatMap(Int.init) ?? 0
        let bodyStart = separator.upperBound
        guard length >= 0, length <= bytes.count - bodyStart else { return nil }
        return BookmarkHTTPRequest(method: String(requestLine[0]), target: String(requestLine[1]),
                                   headers: headers, body: bytes[bodyStart..<(bodyStart + length)])
    }
}

// Localhost-only test identity. The disposable private key is used by the
// loopback server and this CA is trusted only by the two fixture clients.
private enum BookmarkTLSMaterial {
    static let root = """
    -----BEGIN CERTIFICATE-----
    MIIBjjCCATOgAwIBAgICEAAwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhVmFudGEg
    Qm9va21hcmsgTG9vcGJhY2sgVGVzdCBSb290MB4XDTIwMDEwMTAwMDAwMFoXDTQ2
    MDEwMTAwMDAwMFowLDEqMCgGA1UEAwwhVmFudGEgQm9va21hcmsgTG9vcGJhY2sg
    VGVzdCBSb290MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEXU6DStgku7GZBpkH
    C5VQoZurSTLwiXxMnCGFjB7l0jvFyf8m6IlkPUfxCFl6VJHX7t/Zv0QKXMIKhO93
    YMb9OaNFMEMwEgYDVR0TAQH/BAgwBgEB/wIBADAOBgNVHQ8BAf8EBAMCAQYwHQYD
    VR0OBBYEFIPalVl4p3Ql2MyGY7OOzZ6JxPrXMAoGCCqGSM49BAMCA0kAMEYCIQCx
    TJLhSvAUYGlIDWlME7pY9fcMFyihJEgj1Dw5qG6hqwIhAOf6NAI9NgpoN1eh6dKY
    nYRngpMMkOEFY5NUWRSbdEM9
    -----END CERTIFICATE-----
    """

    static let identity = """
    MIIF7wIBAzCCBbUGCSqGSIb3DQEHAaCCBaYEggWiMIIFnjCCBFcGCSqGSIb3DQEHBqCCBE
    gwggREAgEAMIIEPQYJKoZIhvcNAQcBMBwGCiqGSIb3DQEMAQMwDgQInfHHN5FBsgsCAggA
    gIIEEFTbHJ7DFyaHI3d8UNVpmgWx1DLWgsBPPLwx/a0+RzK2ULlUhTDGxBZalR7TNAGxF2
    aSzuR3lP9/6Pj47t1iv1U6bxyqJUTchmJtOPixLs8bwFv1FwI4kKbtdnbUMyO3+tqmcNCa
    B7nGdsseQl52OX49SMh8SiPAzNvBp4wT8v/oYtj+YhmWjEnmQMZpyx+bLMGov0iLssqNbJ
    IDGK0JF8LqqOWDZeaGnh2cGQqWD/iSg8uO51F3zDpzCqge9S5hPGkqT4JGCHRc7+HoTCyi
    saUiIWrFpBstklPuwJEZ8h7BvzklqkPy5akF50FAHd15TVcfcfZntvnaeqsg+MjL4shIF1
    l/KP2XFEFsGOlta/kMh+HL3B2101tZadXTsSQ3dLayRZ5Mq5Zmfx9Z3nt30RU4BwCwTPSc
    IM+hc/36ViUs9lW+uTMQNSxerutKJx8Rx/3P21xZxaMrugSh2wX8t4mkjoVPG8ZY3sYVCz
    yyfIXleYhwExPfBVyK1s2nAPaxsjhVfdin59dvHXolTxe+Z0GRvE1SRPJQQy47P5DBBFbm
    IzfKUaPNCGtWHNJfjXhklGc8fLTJjgfBnzRw4RErZSkokyvrZGV1RiLvzMC/S0Mi3VfuKM
    3N6NYnfiSDjYK5aU28yjxzmX/teEm306rcqXfieYt+thHREDLC61+hopiMij03soasOfsq
    AB35s8yRr7NkGdLc6t0+AJfwYK9jYonjkIJ6PxbEH2VWXNXQdd1aKfJ+8ehw2ohIR575Uy
    5nL6XqDiVgsIejyGeIDKe0fm2jMwn55oc8wGxjkDFIBm/AKGUUKVuVBrUZlBoldwNaZZMG
    mvFI0DhpCvFGTv1/FQQg9tcRyex0wYpD3tMqPJwKlWreLplBvgKO2WYr5OMRTFotcRtkix
    RvZ7jnZ9hDBBkHqUX8DFXazQLrPt/2tFylYG6sJ5IXfl4WwkQTfmaX3PLgHRY41PSDtqAa
    X2EVUFE0jmDCyGJM91Q92fOoPFEyl2+eBg2vG0B3OtKwZE1Ndw/yVxAjfpaoyveGnTVHlD
    s5GUH07QlYV+dE+T/ha0RVOt2jM42X2HYfRhgL8nQ4YThriwEslR6C5NrGHjAItDwrHWd9
    vvc9qmmOP6Vi5svza56ovfH/g6CFlzfLmBzAuPwM3jDrCN59dTB8qDmsRqKuRa0/yI5d1i
    wJj4UO5KPS2MB6a5SU2x4gw31p6/x0cmXPByy1NI5C6fYNftfKn72uyqfxx3NtGsscua2V
    PZymnV8SiPZcmhFhP61nur+ME9sKq2JspmYXZ0lKwdecq6JVh3kQFJleeRbu/02iFqDVCf
    pcdNEyMY920S9lz47zqO7P69328d7/8K3ghsqR2Mjp36NlFqejHE1tpKWreuqfMIIBPwYJ
    KoZIhvcNAQcBoIIBMASCASwwggEoMIIBJAYLKoZIhvcNAQwKAQKggbQwgbEwHAYKKoZIhv
    cNAQwBAzAOBAh4NFjiwQVhVAICCAAEgZAaFcoJ0un1AXKR3/kNxvn2emefu4TJthziq2UP
    QgPnMVvETnEVC3SqEhiwqBiUEKI1wXC5SdHaFLPcaTpanBHZ9Esf6vciqV55KUJ6qSBEfk
    wbfqPzu+xx0IbVc1LGjObqQivwQHIEELeAXLFLFCLAvjNUgwq7CMEQAdmfBEnIa6+yqYnu
    NcWJPR4JNp/I7qsxXjAjBgkqhkiG9w0BCRUxFgQUas3W/qHxZOVJG5rEe/FEIWOisj4wNw
    YJKoZIhvcNAQkUMSoeKABWAGEAbgB0AGEATABvAG8AcABiAGEAYwBrAEYAaQB4AHQAdQBy
    AGUwMTAhMAkGBSsOAwIaBQAEFId5ei3OrWbDLT6kKhIdvhgHfa+nBAjlJVYjLrzBnAICCA
    A=

    """
}
