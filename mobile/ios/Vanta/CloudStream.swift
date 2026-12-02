import Combine
import Foundation

struct CloudStreamScope: Equatable, Sendable {
    let apiOrigin: URL
    let userID: String
    let sessionID: String
    let environmentID: UUID

    fileprivate var isValid: Bool {
        guard let origin = URLComponents(url: apiOrigin, resolvingAgainstBaseURL: false),
              origin.scheme?.lowercased() == "https", let host = origin.host, !host.isEmpty,
              origin.user == nil, origin.password == nil, origin.query == nil, origin.fragment == nil,
              origin.path.isEmpty || origin.path == "/",
              origin.port.map({ (1...65535).contains($0) }) ?? true,
              UUID(uuidString: userID) != nil, UUID(uuidString: sessionID) != nil else {
            return false
        }
        return environmentID != UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    }
}

struct CloudStreamGrant: Sendable, CustomDebugStringConvertible {
    let scope: CloudStreamScope
    let expiresAt: Date
    let ticket: String

    var debugDescription: String { "CloudStreamGrant(<redacted>)" }
}

enum CloudStreamEnd: Sendable {
    case disconnected
    case revoked
}

/// A live remote Chromium session with WebRTC resources owned by the transport.
/// close releases media, input and signaling resources and is idempotent.
protocol CloudStreamSession: Sendable {
    var scope: CloudStreamScope { get }
    var termination: AsyncStream<CloudStreamEnd> { get }
    func close() async
}

/// The app supplies an authenticated native transport when a deployment supports streaming.
/// Exchange the SDK credential only with its trusted HTTPS authority. That authority must
/// derive the account and session from the access token and authorize the environment.
/// Connect uses only the short-lived remote grant. Credential material stays in memory and
/// out of logs. Implementations must honor cancellation or settle within a bounded timeout.
protocol CloudStreamTransport: Sendable {
    func authorize(scope: CloudStreamScope, accessToken: String) async throws -> CloudStreamGrant
    func connect(grant: CloudStreamGrant) async throws -> any CloudStreamSession
}

enum CloudStreamFailure: LocalizedError, Equatable, Sendable {
    case unavailable
    case authorizationRequired
    case connectionFailed
    case transportEnded

    var errorDescription: String? {
        switch self {
        case .unavailable: "当前没有已配置的云端串流服务。"
        case .authorizationRequired: "串流授权无效，请重新登录或选择环境。"
        case .connectionFailed: "无法建立云端串流连接。"
        case .transportEnded: "云端串流已断开。"
        }
    }
}

enum CloudStreamState: Equatable, Sendable {
    case local
    case connecting
    case streaming
    case fallback(CloudStreamFailure)
}

struct CloudStreamCapabilities: Equatable, Sendable {
    let extensions: Bool
    let deepFingerprint: Bool
}

@MainActor
final class CloudStream: ObservableObject {
    @Published private(set) var isEnabled = false
    @Published private(set) var state: CloudStreamState = .local

    private let transport: (any CloudStreamTransport)?
    private var scope: CloudStreamScope?
    private var generation = UUID()
    private var session: (any CloudStreamSession)?
    private var attempt: Task<Void, Never>?
    private var observer: Task<Void, Never>?
    private var draining: Task<Void, Never>?

    init(transport: (any CloudStreamTransport)? = nil) {
        self.transport = transport
    }

    deinit {
        attempt?.cancel()
        observer?.cancel()
        if let session { Task { await session.close() } }
    }

    var capabilities: CloudStreamCapabilities {
        let remote = state == .streaming
        return CloudStreamCapabilities(extensions: remote, deepFingerprint: remote)
    }

    func setEnabled(_ enabled: Bool) {
        guard enabled != isEnabled else { return }
        isEnabled = enabled
        if !enabled { disconnect() }
    }

    /// The host calls this when the authenticated session or environment changes.
    /// Switching scope retires the old stream. Opening another requires an explicit connect.
    func setScope(_ scope: CloudStreamScope?) {
        guard scope != self.scope else { return }
        self.scope = scope
        disconnect()
    }

    func connect(accessToken: @escaping @MainActor () async throws -> String) async {
        guard isEnabled, state != .connecting, state != .streaming, !Task.isCancelled else { return }
        guard let transport else {
            state = .fallback(.unavailable)
            return
        }
        guard let scope, scope.isValid else {
            state = .fallback(.authorizationRequired)
            return
        }

        let generation = UUID()
        self.generation = generation
        state = .connecting
        let predecessor = draining
        let task = Task { [weak self] in
            await predecessor?.value
            guard self?.isCurrent(generation) == true else { return }
            defer {
                if self?.generation == generation { self?.attempt = nil }
            }
            do {
                let token: String
                do {
                    token = try await accessToken()
                } catch is CancellationError {
                    throw CancellationError()
                } catch {
                    throw CloudStreamFailure.authorizationRequired
                }
                guard self?.isCurrent(generation) == true else { return }
                guard !token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                    throw CloudStreamFailure.authorizationRequired
                }
                let grant = try await transport.authorize(scope: scope, accessToken: token)
                guard self?.isCurrent(generation) == true else { return }
                guard grant.scope == scope, grant.expiresAt > .now,
                      !grant.ticket.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                      grant.ticket != token else {
                    throw CloudStreamFailure.authorizationRequired
                }

                let opened = try await transport.connect(grant: grant)
                guard self?.isCurrent(generation) == true else {
                    await opened.close()
                    return
                }
                guard opened.scope == scope else {
                    await opened.close()
                    throw CloudStreamFailure.authorizationRequired
                }
                guard self?.attach(opened, generation: generation) == true else {
                    await opened.close()
                    return
                }
            } catch is CancellationError {
                if self?.generation == generation { self?.disconnect() }
            } catch {
                let reason = error as? CloudStreamFailure ?? .connectionFailed
                self?.degrade(to: reason, generation: generation)
            }
        }
        attempt = task
        await withTaskCancellationHandler {
            await task.value
        } onCancel: { [weak self] in
            task.cancel()
            Task { @MainActor in
                if self?.generation == generation { self?.disconnect() }
            }
        }
    }

    func disconnect() {
        retire(state: .local)
    }

    private func isCurrent(_ generation: UUID) -> Bool {
        self.generation == generation && isEnabled && !Task.isCancelled
    }

    private func attach(_ opened: any CloudStreamSession, generation: UUID) -> Bool {
        guard isCurrent(generation) else { return false }
        session = opened
        state = .streaming
        observer = Task { [weak self] in
            var termination = opened.termination.makeAsyncIterator()
            let reason = await termination.next()
            guard !Task.isCancelled else { return }
            self?.degrade(
                to: reason == .revoked ? .authorizationRequired : .transportEnded,
                generation: generation
            )
        }
        return true
    }

    private func degrade(to reason: CloudStreamFailure, generation: UUID) {
        guard isCurrent(generation) else { return }
        if reason == .authorizationRequired { scope = nil }
        retire(state: .fallback(reason))
    }

    private func retire(state: CloudStreamState) {
        generation = UUID()
        let interrupted = attempt
        let closing = session
        interrupted?.cancel()
        observer?.cancel()
        attempt = nil
        observer = nil
        session = nil
        self.state = state

        if interrupted != nil || closing != nil {
            let predecessor = draining
            draining = Task {
                await predecessor?.value
                await interrupted?.value
                await closing?.close()
            }
        }
    }
}
