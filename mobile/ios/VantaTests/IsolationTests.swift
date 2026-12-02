import Foundation
import Network
import WebKit
import XCTest
@testable import Vanta

final class IsolationTests: XCTestCase {
    @MainActor
    func testNamedStoresKeepCookiesAndLocalStorageAcrossEnvironmentSwitches() async throws {
        guard #available(iOS 17, *) else { throw XCTSkip("Named stores require iOS 17.") }
        let site = try LoopbackSite()
        defer { site.stop() }
        let url = try await site.start()
        let alphaID = UUID()
        let betaID = UUID()
        defer {
            for id in [alphaID, betaID] {
                WKWebsiteDataStore.remove(forIdentifier: id) { _ in }
            }
        }
        do {
            let alpha = try WebContainer(environmentID: alphaID)
            XCTAssertTrue(alpha.capabilities.isPersistent)
            XCTAssertTrue(alpha.capabilities.supportsProxy)
            XCTAssertNil(alpha.capabilities.notice)
            XCTAssertEqual(alpha.dataStore.identifier, alphaID)
            try await PageLoad.open(url, in: alpha.webView)
            try await assertWebsiteState(in: alpha.webView, storage: "", cookie: "")
            try await writeWebsiteState(in: alpha.webView, value: "alpha")
            try await assertWebsiteState(in: alpha.webView, storage: "alpha", cookie: "alpha")
        }
        do {
            let beta = try WebContainer(environmentID: betaID)
            XCTAssertEqual(beta.dataStore.identifier, betaID)
            try await PageLoad.open(url, in: beta.webView)
            try await assertWebsiteState(in: beta.webView, storage: "", cookie: "")
            try await writeWebsiteState(in: beta.webView, value: "beta")
            try await assertWebsiteState(in: beta.webView, storage: "beta", cookie: "beta")
        }
        let reopened = try WebContainer(environmentID: alphaID)
        try await PageLoad.open(url, in: reopened.webView)
        try await assertWebsiteState(in: reopened.webView, storage: "alpha", cookie: "alpha")
    }

    @MainActor
    func testTemporaryStoresAreSeparateAndDiscardDataWhenRecreated() async throws {
        let site = try LoopbackSite()
        defer { site.stop() }
        let url = try await site.start()
        let id = UUID()
        do {
            let temporary = try WebContainer(environmentID: id, storagePolicy: .temporary)
            XCTAssertFalse(temporary.dataStore.isPersistent)
            XCTAssertFalse(temporary.capabilities.isPersistent)
            XCTAssertFalse(temporary.capabilities.supportsProxy)
            XCTAssertFalse(try XCTUnwrap(temporary.capabilities.notice).isEmpty)
            try await PageLoad.open(url, in: temporary.webView)
            try await writeWebsiteState(in: temporary.webView, value: "temporary")
            try await assertWebsiteState(in: temporary.webView, storage: "temporary", cookie: "temporary")

            let other = try WebContainer(environmentID: UUID(), storagePolicy: .temporary)
            try await PageLoad.open(url, in: other.webView)
            try await assertWebsiteState(in: other.webView, storage: "", cookie: "")
        }
        let reopened = try WebContainer(environmentID: id, storagePolicy: .temporary)
        try await PageLoad.open(url, in: reopened.webView)
        try await assertWebsiteState(in: reopened.webView, storage: "", cookie: "")
    }

    @MainActor
    func testConfiguredProxyBelongsToItsNamedStoreAndDisallowsDirectFailover() throws {
        guard #available(iOS 17, *) else { throw XCTSkip("Per-store proxies require iOS 17.") }
        let alphaID = UUID()
        let betaID = UUID()
        let directID = UUID()
        let defaultProxyCount = WKWebsiteDataStore.default().proxyConfigurations.count
        defer {
            for id in [alphaID, betaID, directID] {
                WKWebsiteDataStore.remove(forIdentifier: id) { _ in }
            }
        }
        let alpha = try WebContainer(
            environmentID: alphaID,
            proxy: ProxyConfig(scheme: .http, host: "127.0.0.1", port: 19001, username: nil, password: nil)
        )
        let direct = try WebContainer(environmentID: directID)
        let beta = try WebContainer(
            environmentID: betaID,
            proxy: ProxyConfig(scheme: .socks5, host: "127.0.0.1", port: 19002, username: nil, password: nil)
        )
        XCTAssertEqual(alpha.dataStore.proxyConfigurations.count, 1)
        XCTAssertEqual(beta.dataStore.proxyConfigurations.count, 1)
        XCTAssertEqual(alpha.dataStore.proxyConfigurations.first?.allowFailover, false)
        XCTAssertEqual(beta.dataStore.proxyConfigurations.first?.allowFailover, false)
        XCTAssertTrue(direct.dataStore.proxyConfigurations.isEmpty)
        XCTAssertEqual(WKWebsiteDataStore.default().proxyConfigurations.count, defaultProxyCount)
    }

    @MainActor
    func testTemporaryStorageRejectsAProxyInsteadOfOpeningADirectConnection() throws {
        let proxy = ProxyConfig(scheme: .https, host: "127.0.0.1", port: 19001, username: nil, password: nil)
        XCTAssertThrowsError(
            try WebContainer(environmentID: UUID(), proxy: proxy, storagePolicy: .temporary)
        ) { error in
            XCTAssertEqual(error as? WebContainerError, .proxyUnavailable)
        }
        if #unavailable(iOS 17) {
            XCTAssertThrowsError(try WebContainer(environmentID: UUID(), proxy: proxy)) { error in
                XCTAssertEqual(error as? WebContainerError, .proxyUnavailable)
            }
        }
    }

    @MainActor
    func testZeroIdentifierIsRejectedBeforeCreatingWebKitStore() throws {
        let identifier = try XCTUnwrap(UUID(uuidString: "00000000-0000-0000-0000-000000000000"))
        XCTAssertThrowsError(try WebContainer(environmentID: identifier)) { error in
            XCTAssertEqual(error as? WebContainerError, .invalidEnvironment)
        }
    }

    @MainActor
    func testWebKitRoutesEachEnvironmentToItsOwnProxy() async throws {
        guard #available(iOS 17, *) else { throw XCTSkip("Per-store proxies require iOS 17.") }
        let alphaHost = "alpha-vanta-proxy.invalid"
        let betaHost = "beta-vanta-proxy.invalid"
        let alphaConnect = XCTestExpectation(description: "Alpha site reaches the alpha proxy")
        let betaConnect = XCTestExpectation(description: "Beta site reaches the beta proxy")
        let alphaProxy = try rejectingProxy(for: alphaHost, observed: alphaConnect)
        let betaProxy = try rejectingProxy(for: betaHost, observed: betaConnect)
        defer {
            alphaProxy.stop()
            betaProxy.stop()
        }
        let alphaAddress = try await alphaProxy.start()
        let betaAddress = try await betaProxy.start()
        let alphaPort = UInt16(try XCTUnwrap(alphaAddress.port))
        let betaPort = UInt16(try XCTUnwrap(betaAddress.port))
        let alphaID = UUID()
        let betaID = UUID()
        defer {
            for id in [alphaID, betaID] { WKWebsiteDataStore.remove(forIdentifier: id) { _ in } }
        }
        let alpha = try WebContainer(
            environmentID: alphaID,
            proxy: ProxyConfig(scheme: .http, host: "127.0.0.1", port: alphaPort, username: nil, password: nil)
        )
        let beta = try WebContainer(
            environmentID: betaID,
            proxy: ProxyConfig(scheme: .http, host: "127.0.0.1", port: betaPort, username: nil, password: nil)
        )
        defer {
            alpha.webView.stopLoading()
            beta.webView.stopLoading()
        }
        try alpha.load("https://\(alphaHost)/")
        try beta.load("https://\(betaHost)/")
        await fulfillment(of: [alphaConnect, betaConnect], timeout: 10)
    }

    private func rejectingProxy(for host: String, observed: XCTestExpectation) throws -> LoopbackSite {
        try LoopbackSite { request in
            if String(decoding: request, as: UTF8.self).hasPrefix("CONNECT \(host):443 ") {
                observed.fulfill()
            }
            // Fail the CONNECT locally before any origin connection or TLS handshake.
            return Data("HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".utf8)
        }
    }

    @MainActor
    private func writeWebsiteState(in view: WKWebView, value: String) async throws {
        _ = try await view.callAsyncJavaScript("""
            localStorage.setItem('environmentMarker', value);
            document.cookie = 'environmentMarker=' + value + '; Path=/; Max-Age=600; SameSite=Lax';
            """, arguments: ["value": value], in: nil, contentWorld: .page)
    }

    @MainActor
    private func assertWebsiteState(
        in view: WKWebView,
        storage: String,
        cookie: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        let storageValue = try await view.evaluateJavaScript("localStorage.getItem('environmentMarker') ?? ''") as? String
        let documentCookies = try await view.evaluateJavaScript("document.cookie") as? String
        let requestCookies = try await view.callAsyncJavaScript(
            "return await (await fetch('/observe-cookie')).text();",
            arguments: [:], in: nil, contentWorld: .page
        ) as? String
        let cookies = await withCheckedContinuation { continuation in
            view.configuration.websiteDataStore.httpCookieStore.getAllCookies {
                continuation.resume(returning: $0)
            }
        }
        XCTAssertEqual(storageValue, storage, file: file, line: line)
        let expectedCookies = cookie.isEmpty ? "" : "environmentMarker=\(cookie)"
        XCTAssertEqual(documentCookies, expectedCookies, file: file, line: line)
        XCTAssertEqual(requestCookies, expectedCookies, file: file, line: line)
        XCTAssertEqual(
            cookies.filter { $0.name == "environmentMarker" }.map(\.value),
            cookie.isEmpty ? [] : [cookie],
            file: file,
            line: line
        )
    }
}

@MainActor
private final class PageLoad: NSObject, WKNavigationDelegate {
    private let finished = XCTestExpectation(description: "WebKit navigation completes")
    private var navigation: WKNavigation?
    private var error: Error?

    static func open(_ url: URL, in webView: WKWebView) async throws {
        let loader = PageLoad()
        webView.navigationDelegate = loader
        defer {
            webView.navigationDelegate = nil
            withExtendedLifetime(loader) {}
        }
        loader.navigation = try XCTUnwrap(webView.load(URLRequest(url: url)))
        guard await XCTWaiter.fulfillment(of: [loader.finished], timeout: 15) == .completed else {
            throw FixtureError.navigationTimedOut
        }
        if let error = loader.error { throw error }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        complete(navigation, error: nil)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        complete(navigation, error: error)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        complete(navigation, error: error)
    }

    private func complete(_ navigation: WKNavigation?, error: Error?) {
        guard let navigation, navigation === self.navigation else { return }
        self.navigation = nil
        self.error = error
        finished.fulfill()
    }
}

private enum FixtureError: Error {
    case listenerUnavailable
    case navigationTimedOut
}

private final class LoopbackSite {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "VantaTests.LoopbackSite")
    private let respond: @Sendable (Data) -> Data

    init(respond: (@Sendable (Data) -> Data)? = nil) throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
        self.respond = respond ?? { Self.siteResponse(to: $0) }
    }

    deinit {
        listener.cancel()
    }

    func stop() {
        listener.cancel()
    }

    func start() async throws -> URL {
        let started = XCTestExpectation(description: "Loopback site listens")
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
            Self.readHeaders(connection, bytes: Data(), respond: respond)
        }
        listener.start(queue: queue)
        defer { listener.stateUpdateHandler = nil }
        guard await XCTWaiter.fulfillment(of: [started], timeout: 5) == .completed,
              listener.state == .ready, let port = listener.port,
              let url = URL(string: "http://localhost:\(port.rawValue)/") else {
            throw FixtureError.listenerUnavailable
        }
        return url
    }

    private static func readHeaders(
        _ connection: NWConnection,
        bytes: Data,
        respond: @escaping @Sendable (Data) -> Data
    ) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { chunk, _, done, error in
            var request = bytes
            if let chunk { request.append(chunk) }
            if request.range(of: Data("\r\n\r\n".utf8)) != nil {
                connection.send(content: respond(request), completion: .contentProcessed { _ in
                    connection.cancel()
                })
            } else if done || error != nil || request.count >= 16_384 {
                connection.cancel()
            } else {
                readHeaders(connection, bytes: request, respond: respond)
            }
        }
    }

    private static func siteResponse(to request: Data) -> Data {
        let lines = String(decoding: request, as: UTF8.self).components(separatedBy: "\r\n")
        let type: String
        let body: String
        if lines.first?.hasPrefix("GET /observe-cookie ") == true {
            type = "text/plain"
            let header = lines.first { $0.lowercased().hasPrefix("cookie:") }
            body = header?.dropFirst("cookie:".count).trimmingCharacters(in: .whitespaces) ?? ""
        } else {
            type = "text/html"
            body = "<!doctype html><title>Vanta storage fixture</title>"
        }
        let headers = [
            "HTTP/1.1 200 OK", "Content-Type: \(type); charset=utf-8",
            "Content-Length: \(body.utf8.count)", "Cache-Control: no-store",
            "Connection: close", "", "",
        ].joined(separator: "\r\n")
        return Data((headers + body).utf8)
    }
}
