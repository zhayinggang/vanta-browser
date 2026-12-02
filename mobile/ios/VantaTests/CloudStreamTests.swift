import XCTest
@testable import Vanta

final class CloudStreamTests: XCTestCase {
    @MainActor
    func testDefaultLocalModeDoesNotReadCredentialsOrContactTransport() async {
        let scope = streamScope()
        let transport = TransportProbe(session: SessionProbe(scope: scope))
        let stream = CloudStream(transport: transport)
        stream.setScope(scope)
        await stream.connect {
            XCTFail("Default mode must not read an access token")
            return ""
        }

        XCTAssertFalse(stream.isEnabled)
        assertLocal(stream, .local)
        let attempts = await transport.grants
        let authorizations = await transport.authorizations
        XCTAssertTrue(attempts.isEmpty)
        XCTAssertTrue(authorizations.isEmpty)
    }

    @MainActor
    func testOptInWithoutDeploymentFallsBackWithoutReadingCredentials() async {
        let stream = CloudStream()
        stream.setScope(streamScope())
        stream.setEnabled(true)
        await stream.connect {
            XCTFail("An unconfigured transport must not read an access token")
            return ""
        }

        assertLocal(stream, .fallback(.unavailable))
    }

    @MainActor
    func testAuthorizedStreamExposesRemoteCapabilitiesUntilDisconnect() async {
        let closed = XCTestExpectation(description: "Remote session closes")
        let scope = streamScope()
        let session = SessionProbe(scope: scope) { closed.fulfill() }
        let transport = TransportProbe(session: session)
        let stream = CloudStream(transport: transport)
        stream.setScope(scope)
        stream.setEnabled(true)
        assertLocal(stream, .local)
        await stream.connect { "test-vanta-bearer" }

        XCTAssertEqual(stream.state, .streaming)
        XCTAssertTrue(stream.capabilities.extensions)
        XCTAssertTrue(stream.capabilities.deepFingerprint)
        let authorizations = await transport.authorizations
        let grants = await transport.grants
        XCTAssertEqual(authorizations.count, 1)
        XCTAssertEqual(authorizations.first?.scope, scope)
        XCTAssertEqual(authorizations.first?.token, "test-vanta-bearer")
        XCTAssertEqual(grants.count, 1)
        XCTAssertEqual(grants.first?.scope, scope)
        XCTAssertEqual(grants.first?.ticket, "test-remote-ticket")

        stream.disconnect()
        stream.disconnect()
        assertLocal(stream, .local)
        await fulfillment(of: [closed], timeout: 3)
        let closeCount = await session.closeCount
        XCTAssertEqual(closeCount, 1)
    }

    @MainActor
    func testGrantMustBeFreshScopedAndSeparateFromVantaBearer() async {
        let scope = streamScope()
        let other = streamScope()
        let badGrants = [
            CloudStreamGrant(scope: other, expiresAt: .distantFuture, ticket: "test-remote-ticket"),
            CloudStreamGrant(scope: scope, expiresAt: .distantPast, ticket: "test-remote-ticket"),
            CloudStreamGrant(scope: scope, expiresAt: .distantFuture, ticket: "test-vanta-bearer")
        ]
        for grant in badGrants {
            let transport = TransportProbe(session: SessionProbe(scope: scope), returnedGrant: grant)
            let stream = CloudStream(transport: transport)
            stream.setScope(scope)
            stream.setEnabled(true)
            await stream.connect { "test-vanta-bearer" }

            assertLocal(stream, .fallback(.authorizationRequired))
            let connections = await transport.grants
            XCTAssertTrue(connections.isEmpty)
        }
    }

    @MainActor
    func testSessionForAnotherAccountIsClosedWithoutPublishingRemoteCapabilities() async {
        let scope = streamScope()
        let other = streamScope(userID: UUID().uuidString)
        let session = SessionProbe(scope: other)
        let transport = TransportProbe(session: session)
        let stream = CloudStream(transport: transport)
        stream.setScope(scope)
        stream.setEnabled(true)
        await stream.connect { "test-vanta-bearer" }

        assertLocal(stream, .fallback(.authorizationRequired))
        let closeCount = await session.closeCount
        XCTAssertEqual(closeCount, 1)
    }

    @MainActor
    func testInvalidOriginAndRevokedScopeKeepCredentialsOutsideTransport() async {
        let closed = XCTestExpectation(description: "Revoked remote session closes")
        let scope = streamScope()
        let session = SessionProbe(scope: scope) { closed.fulfill() }
        let transport = TransportProbe(session: session)
        let stream = CloudStream(transport: transport)
        stream.setScope(streamScope(origin: "http://stream-test.invalid"))
        stream.setEnabled(true)
        await stream.connect {
            XCTFail("Insecure origins must not read an access token")
            return ""
        }
        assertLocal(stream, .fallback(.authorizationRequired))

        stream.setScope(scope)
        await stream.connect { "test-vanta-bearer" }
        XCTAssertEqual(stream.state, .streaming)
        await session.end(.revoked)
        await fulfillment(of: [closed], timeout: 3)
        assertLocal(stream, .fallback(.authorizationRequired))

        await stream.connect {
            XCTFail("Revoked scopes must be established again before reading another access token")
            return ""
        }
        let authorizations = await transport.authorizations
        XCTAssertEqual(authorizations.count, 1)
    }

    @MainActor
    func testDisablingWhileConnectingClosesLateSession() async {
        let scope = streamScope()
        let connecting = XCTestExpectation(description: "Transport started to open")
        let gate = ConnectGate(started: connecting)
        let session = SessionProbe(scope: scope)
        let transport = TransportProbe(session: session, gate: gate)
        let stream = CloudStream(transport: transport)
        stream.setScope(scope)
        stream.setEnabled(true)
        let request = Task { await stream.connect { "test-vanta-bearer" } }

        await fulfillment(of: [connecting], timeout: 3)
        assertLocal(stream, .connecting)
        stream.setEnabled(false)
        assertLocal(stream, .local)

        await gate.release()
        await request.value
        let closeCount = await session.closeCount
        XCTAssertEqual(closeCount, 1)
        XCTAssertFalse(stream.isEnabled)
        assertLocal(stream, .local)
    }

    @MainActor
    func testAccountChangeDrainsOldAttemptBeforeOpeningNextScope() async {
        let firstScope = streamScope()
        let secondScope = streamScope(userID: UUID().uuidString)
        let connecting = XCTestExpectation(description: "First connect is in flight")
        let oldClosed = XCTestExpectation(description: "Old account stream closes")
        let gate = ConnectGate(started: connecting)
        let first = SessionProbe(scope: firstScope) { oldClosed.fulfill() }
        let second = SessionProbe(scope: secondScope)
        let transport = TransportProbe(session: first, nextSession: second, gate: gate)
        let stream = CloudStream(transport: transport)
        stream.setScope(firstScope)
        stream.setEnabled(true)
        let old = Task { await stream.connect { "test-first-bearer" } }

        await fulfillment(of: [connecting], timeout: 3)
        stream.setScope(secondScope)
        assertLocal(stream, .local)
        let next = Task {
            await stream.connect {
                let closeCount = await first.closeCount
                XCTAssertEqual(closeCount, 1)
                return "test-second-bearer"
            }
        }
        await gate.release()
        await fulfillment(of: [oldClosed], timeout: 3)
        await old.value
        await next.value

        XCTAssertEqual(stream.state, .streaming)
        let authorizations = await transport.authorizations
        XCTAssertEqual(authorizations.map(\.scope), [firstScope, secondScope])
        stream.disconnect()
    }

    @MainActor
    func testFailedAndEndedTransportDegradeWithoutAnAutomaticReconnect() async {
        let scope = streamScope()
        let closed = XCTestExpectation(description: "Disconnected remote session closes")
        let session = SessionProbe(scope: scope) { closed.fulfill() }
        let transport = TransportProbe(session: session, failFirstConnect: true)
        let stream = CloudStream(transport: transport)
        stream.setScope(scope)
        stream.setEnabled(true)
        await stream.connect { "test-vanta-bearer" }
        assertLocal(stream, .fallback(.connectionFailed))
        let afterFailure = await transport.grants
        XCTAssertEqual(afterFailure.count, 1)

        await stream.connect { "test-vanta-bearer" }
        XCTAssertEqual(stream.state, .streaming)
        await session.end(.disconnected)
        await fulfillment(of: [closed], timeout: 3)
        assertLocal(stream, .fallback(.transportEnded))
        let afterDisconnect = await transport.grants
        XCTAssertEqual(afterDisconnect.count, 2)
    }

    @MainActor
    private func assertLocal(
        _ stream: CloudStream,
        _ expected: CloudStreamState,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertEqual(stream.state, expected, file: file, line: line)
        XCTAssertFalse(stream.capabilities.extensions, file: file, line: line)
        XCTAssertFalse(stream.capabilities.deepFingerprint, file: file, line: line)
    }
}

private func streamScope(
    userID: String = "00000000-0000-0000-0000-000000000101",
    origin: String = "https://stream-test.invalid"
) -> CloudStreamScope {
    CloudStreamScope(
        apiOrigin: URL(string: origin)!,
        userID: userID,
        sessionID: UUID().uuidString,
        environmentID: UUID()
    )
}

private actor ConnectGate {
    private let started: XCTestExpectation
    private var receipt: CheckedContinuation<Void, Never>?
    private var released = false

    init(started: XCTestExpectation) {
        self.started = started
    }

    func wait() async {
        guard !released else { return }
        await withCheckedContinuation { continuation in
            receipt = continuation
            started.fulfill()
        }
    }

    func release() {
        released = true
        receipt?.resume()
        receipt = nil
    }
}

private actor SessionProbe: CloudStreamSession {
    nonisolated let scope: CloudStreamScope
    nonisolated let termination: AsyncStream<CloudStreamEnd>
    private let events: AsyncStream<CloudStreamEnd>.Continuation
    private let onClose: @Sendable () -> Void
    private(set) var closeCount = 0

    init(scope: CloudStreamScope, onClose: @escaping @Sendable () -> Void = {}) {
        self.scope = scope
        self.onClose = onClose
        (termination, events) = AsyncStream.makeStream(of: CloudStreamEnd.self)
    }

    func close() async {
        closeCount += 1
        events.finish()
        onClose()
    }

    func end(_ reason: CloudStreamEnd) {
        events.yield(reason)
    }
}

private actor TransportProbe: CloudStreamTransport {
    struct Authorization: Sendable {
        let scope: CloudStreamScope
        let token: String
    }

    private let session: SessionProbe
    private let nextSession: SessionProbe?
    private let returnedGrant: CloudStreamGrant?
    private let gate: ConnectGate?
    private let failFirstConnect: Bool
    private(set) var authorizations: [Authorization] = []
    private(set) var grants: [CloudStreamGrant] = []

    init(
        session: SessionProbe,
        nextSession: SessionProbe? = nil,
        returnedGrant: CloudStreamGrant? = nil,
        gate: ConnectGate? = nil,
        failFirstConnect: Bool = false
    ) {
        self.session = session
        self.nextSession = nextSession
        self.returnedGrant = returnedGrant
        self.gate = gate
        self.failFirstConnect = failFirstConnect
    }

    func authorize(scope: CloudStreamScope, accessToken: String) async throws -> CloudStreamGrant {
        authorizations.append(Authorization(scope: scope, token: accessToken))
        return returnedGrant ?? CloudStreamGrant(scope: scope, expiresAt: .distantFuture, ticket: "test-remote-ticket")
    }

    func connect(grant: CloudStreamGrant) async throws -> any CloudStreamSession {
        grants.append(grant)
        if grants.count == 1 {
            if failFirstConnect { throw URLError(.notConnectedToInternet) }
            await gate?.wait()
            return session
        }
        return nextSession ?? session
    }
}
