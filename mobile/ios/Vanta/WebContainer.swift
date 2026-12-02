import Foundation
import Network
import WebKit

enum WebStoragePolicy {
    case automatic
    case temporary
}

struct WebCapabilities {
    let isPersistent: Bool
    let supportsProxy: Bool
    let notice: String?

    static func current(storagePolicy: WebStoragePolicy = .automatic) -> Self {
        if #available(iOS 17.0, *), storagePolicy == .automatic {
            return Self(isPersistent: true, supportsProxy: true, notice: nil)
        }
        return Self(
            isPersistent: false,
            supportsProxy: false,
            notice: "此环境使用临时隔离。关闭容器后不保留网页数据，环境代理需要 iOS 17 或更高版本。"
        )
    }
}

enum WebContainerError: LocalizedError, Equatable {
    case invalidEnvironment
    case proxyUnavailable
    case invalidProxy
    case invalidAddress

    var errorDescription: String? {
        switch self {
        case .invalidEnvironment: "环境标识无效。"
        case .proxyUnavailable: "此环境需要代理。请使用 iOS 17 或更高版本打开。"
        case .invalidProxy: "环境代理配置无效。"
        case .invalidAddress: "请输入有效的 HTTP 或 HTTPS 地址。"
        }
    }
}

@MainActor
final class WebContainer {
    private static let emptyID = UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))

    let dataStore: WKWebsiteDataStore
    let webView: WKWebView
    let capabilities: WebCapabilities

    init(environmentID: UUID, proxy: ProxyConfig? = nil, storagePolicy: WebStoragePolicy = .automatic) throws {
        guard environmentID != Self.emptyID else { throw WebContainerError.invalidEnvironment }
        let capabilities = WebCapabilities.current(storagePolicy: storagePolicy)
        let store: WKWebsiteDataStore
        if #available(iOS 17.0, *), capabilities.isPersistent {
            let proxyConfigurations = try proxy.map { [try Self.proxyConfiguration($0)] } ?? []
            store = WKWebsiteDataStore(forIdentifier: environmentID)
            store.proxyConfigurations = proxyConfigurations
        } else {
            guard proxy == nil else { throw WebContainerError.proxyUnavailable }
            store = .nonPersistent()
        }
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = store
        self.dataStore = store
        self.webView = WKWebView(frame: .zero, configuration: configuration)
        self.capabilities = capabilities
    }

    func load(_ address: String) throws {
        guard let url = URL(string: address.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = url.host, !host.isEmpty, url.user == nil, url.password == nil else {
            throw WebContainerError.invalidAddress
        }
        webView.load(URLRequest(url: url))
    }

    @available(iOS 17.0, *)
    private static func proxyConfiguration(_ proxy: ProxyConfig) throws -> ProxyConfiguration {
        var host = proxy.host
        if host.hasPrefix("["), host.hasSuffix("]") {
            host = String(host.dropFirst().dropLast())
        }
        guard !host.isEmpty, host.rangeOfCharacter(from: .whitespacesAndNewlines.union(.controlCharacters)) == nil,
              !host.contains(where: { "/\\@?#[]".contains($0) }),
              !host.contains(":") || IPv6Address(host) != nil,
              proxy.port != 0, let port = NWEndpoint.Port(rawValue: proxy.port),
              proxy.username != nil || proxy.password == nil else {
            throw WebContainerError.invalidProxy
        }
        let endpoint = NWEndpoint.hostPort(host: NWEndpoint.Host(host), port: port)
        var configuration: ProxyConfiguration
        switch proxy.scheme {
        case .http:
            configuration = ProxyConfiguration(httpCONNECTProxy: endpoint)
        case .https:
            configuration = ProxyConfiguration(httpCONNECTProxy: endpoint, tlsOptions: NWProtocolTLS.Options())
        case .socks5:
            configuration = ProxyConfiguration(socksv5Proxy: endpoint)
        }
        configuration.allowFailover = false
        if let username = proxy.username {
            configuration.applyCredential(username: username, password: proxy.password ?? "")
        }
        return configuration
    }
}
