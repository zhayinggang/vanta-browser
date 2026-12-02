import Combine
import CryptoKit
import Foundation
import Network
import Security

final class KeychainStorage: SecureStorageProvider {
    private let service: String

    init(service: String = "io.vanta.browser.sdk") {
        self.service = service
    }

    private func query(_ key: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
            kSecAttrSynchronizable as String: false
        ]
    }

    func getSecret(key: String) throws -> Data? {
        var attributes = query(key)
        attributes[kSecReturnData as String] = true
        attributes[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(attributes as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let value = result as? Data else {
            throw SdkError.CryptoError
        }
        return value
    }

    func setSecret(key: String, val: Data) throws {
        let attributes = query(key)
        let updated = [kSecValueData as String: val]
        let status = SecItemUpdate(attributes as CFDictionary, updated as CFDictionary)
        if status == errSecSuccess { return }
        guard status == errSecItemNotFound else { throw SdkError.CryptoError }

        var entry = attributes
        entry[kSecValueData as String] = val
        entry[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let added = SecItemAdd(entry as CFDictionary, nil)
        if added == errSecDuplicateItem {
            guard SecItemUpdate(attributes as CFDictionary, updated as CFDictionary) == errSecSuccess else {
                throw SdkError.CryptoError
            }
        } else if added != errSecSuccess {
            throw SdkError.CryptoError
        }
    }

    func deleteSecret(key: String) throws {
        let status = SecItemDelete(query(key) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw SdkError.CryptoError
        }
    }
}

enum CoreEvent: Sendable {
    case auth(AuthState)
    case bookmarks(String, BookmarkDelta)
    case sync(SyncStatus)
}

private enum HostMessage: Sendable {
    case event(CoreEvent)
    case network(Bool)
}

private final class CoreCallbacks: SyncEventListener, NetworkStateProvider {
    private let online: Bool
    private let messages: AsyncStream<HostMessage>.Continuation

    init(online: Bool, messages: AsyncStream<HostMessage>.Continuation) {
        self.online = online
        self.messages = messages
    }

    func isOnline() -> Bool { online }

    func onAuthStateChanged(state: AuthState) { messages.yield(.event(.auth(state))) }

    func onBookmarksApplied(scopeId: String, delta: BookmarkDelta) {
        messages.yield(.event(.bookmarks(scopeId, delta)))
    }

    func onSyncStatusChanged(status: SyncStatus) { messages.yield(.event(.sync(status))) }
}

@MainActor
final class CoreHost: ObservableObject {
    @Published private(set) var authState: AuthState = .signedOut
    @Published private(set) var client: CoreClient?
    @Published private(set) var apiOrigin: String?
    private let eventPublisher = PassthroughSubject<CoreEvent, Never>()
    var events: AnyPublisher<CoreEvent, Never> { eventPublisher.eraseToAnyPublisher() }

    private let storage: KeychainStorage
    private var device: DeviceInfo?
    private var foreground = true
    private var transitioning = false
    private var changingAuth = false
    private var monitor: NWPathMonitor?
    private var messages: AsyncStream<HostMessage>.Continuation?
    private var eventTask: Task<Void, Never>?

    init(storage: KeychainStorage = KeychainStorage()) {
        self.storage = storage
    }

    deinit {
        monitor?.cancel()
        messages?.finish()
        eventTask?.cancel()
    }

    var session: AuthSession? {
        guard case .active(let session) = authState else { return nil }
        return session
    }

    func start(apiOrigin rawOrigin: String) async throws {
        let origin = try Self.canonicalOrigin(rawOrigin)
        let storage = self.storage
        try await open(initiallyOnline: false, monitorNetwork: true) {
            try await Task.detached { try Self.configuration(origin: origin, storage: storage) }.value
        }
    }

    func start(config: SdkConfig, initiallyOnline: Bool = false, monitorNetwork: Bool = true) async throws {
        try await open(initiallyOnline: initiallyOnline, monitorNetwork: monitorNetwork) { config }
    }

    private func open(
        initiallyOnline: Bool,
        monitorNetwork: Bool,
        configuration: () async throws -> SdkConfig
    ) async throws {
        guard !transitioning, client == nil else { throw SdkError.NotReady }
        transitioning = true
        defer { transitioning = false }
        let config = try await configuration()
        try Task.checkCancellation()
        let (stream, continuation) = AsyncStream.makeStream(of: HostMessage.self)
        let callbacks = CoreCallbacks(online: initiallyOnline, messages: continuation)
        // Keep ownership of the open result even when the scene's task is cancelled.
        let opening = Task {
            try await Vanta.`init`(config: config, storage: storage, listener: callbacks, network: callbacks)
        }
        let connected: CoreClient
        do {
            connected = try await opening.value
        } catch {
            continuation.finish()
            throw error
        }
        do {
            try Task.checkCancellation()
            try connected.lifecycle().setAppForeground(foreground: foreground)
        } catch {
            continuation.finish()
            try? await connected.lifecycle().shutdown()
            throw error
        }

        device = DeviceInfo(deviceId: config.deviceId, platform: .ios)
        apiOrigin = config.apiOrigin
        client = connected
        messages = continuation
        eventTask = Task { [weak self] in
            for await message in stream {
                guard !Task.isCancelled, let self else { return }
                switch message {
                case .event(let event):
                    if case .auth(let state) = event { self.authState = state }
                    self.eventPublisher.send(event)
                case .network(let online):
                    try? self.notifyNetworkChanged(online)
                }
            }
        }
        if monitorNetwork {
            let path = NWPathMonitor()
            path.pathUpdateHandler = { continuation.yield(.network($0.status == .satisfied)) }
            path.start(queue: DispatchQueue(label: "io.vanta.browser.network"))
            monitor = path
        }
    }

    func setForeground(_ foreground: Bool) throws {
        self.foreground = foreground
        try client?.lifecycle().setAppForeground(foreground: foreground)
    }

    func notifyNetworkChanged(_ online: Bool) throws {
        try client?.lifecycle().notifyNetworkChanged(online: online)
    }

    func loginPassword(account: String, password: String) async throws -> AuthSession {
        try await changeAuth { auth, device in
            try await auth.loginPassword(account: account, password: password, deviceInfo: device)
        }
    }

    func loginOTP(target: String, code: String) async throws -> AuthSession {
        try await changeAuth { auth, device in
            try await auth.loginOtp(target: target, code: code, deviceInfo: device)
        }
    }

    func logout(clearLocalData: Bool) async throws {
        try await changeAuth { auth, _ in try await auth.logout(clearLocalData: clearLocalData) }
    }

    private func changeAuth<T>(_ change: (AuthModuleProtocol, DeviceInfo) async throws -> T) async throws -> T {
        guard !changingAuth, let client, let device else { throw SdkError.NotReady }
        changingAuth = true
        defer { changingAuth = false }
        return try await change(client.auth(), device)
    }

    func shutdown() async throws {
        guard !transitioning else { throw SdkError.NotReady }
        guard let client else { return }
        transitioning = true
        defer { transitioning = false }
        monitor?.cancel()
        monitor = nil
        messages?.finish()
        messages = nil
        eventTask?.cancel()
        eventTask = nil
        self.client = nil
        apiOrigin = nil
        device = nil
        authState = .signedOut
        // Rust drains its socket, storage work and callbacks independently of the scene.
        try await Task { try await client.lifecycle().shutdown() }.value
    }

    private nonisolated static func canonicalOrigin(_ raw: String) throws -> String {
        guard var url = URLComponents(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
              url.scheme?.lowercased() == "https", let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
              url.path.isEmpty || url.path == "/",
              url.port.map({ (1...65535).contains($0) }) ?? true else {
            throw SdkError.InvalidArgument
        }
        url.scheme = "https"
        url.host = host.lowercased()
        url.path = ""
        if url.port == 443 { url.port = nil }
        guard let origin = url.url?.absoluteString else { throw SdkError.InvalidArgument }
        return origin
    }

    private nonisolated static func configuration(origin: String, storage: KeychainStorage) throws -> SdkConfig {
        let deviceKey = "vanta.ios.device-id"
        let id: UUID
        if let stored = try storage.getSecret(key: deviceKey) {
            guard let value = String(data: stored, encoding: .utf8), let device = UUID(uuidString: value) else {
                throw SdkError.CryptoError
            }
            id = device
        } else {
            id = UUID()
            try storage.setSecret(key: deviceKey, val: Data(id.uuidString.lowercased().utf8))
        }
        let originKey = SHA256.hash(data: Data(origin.utf8)).map { String(format: "%02x", $0) }.joined()
        let support = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true
        )
        let directory = support.appendingPathComponent("Vanta/\(originKey)", isDirectory: true)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        return SdkConfig(
            apiOrigin: origin, databasePath: directory.appendingPathComponent("sync.sqlite").path,
            deviceId: id.uuidString.lowercased()
        )
    }
}
