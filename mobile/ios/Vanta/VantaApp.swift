import CryptoKit
import SwiftUI
import WebKit

@main
struct VantaApp: App {
    @StateObject private var host = CoreHost()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            AccountScreen(host: host)
                .onAppear { apply(scenePhase) }
                .onChange(of: scenePhase) { apply($0) }
        }
    }

    private func apply(_ phase: ScenePhase) {
        switch phase {
        case .active: try? host.setForeground(true)
        case .background: try? host.setForeground(false)
        default: break
        }
    }
}

private struct AccountScreen: View {
    @ObservedObject var host: CoreHost
    @AppStorage("lastAPIOrigin") private var lastOrigin = ""
    @State private var origin = ""
    @State private var account = ""
    @State private var credential = ""
    @State private var otp = false
    @State private var busy = false
    @State private var restoreAttempted = false
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            if let session = host.session, let origin = host.apiOrigin {
                EnvironmentScreen(host: host, session: session, origin: origin)
                    .id(session.sessionId)
            } else {
                Form {
                    if host.client == nil {
                        TextField("HTTPS API 地址", text: $origin)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        Button("连接") { Task { await connect() } }
                            .disabled(origin.isEmpty || busy)
                    } else {
                        if host.authState == .revoked {
                            Text("会话已失效，请重新登录。")
                        }
                        Picker("登录方式", selection: $otp) {
                            Text("密码").tag(false)
                            Text("验证码").tag(true)
                        }
                        .pickerStyle(.segmented)
                        .onChange(of: otp) { _ in credential = "" }
                        TextField("账号", text: $account)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        SecureField(otp ? "验证码" : "密码", text: $credential)
                            .textContentType(otp ? .oneTimeCode : .password)
                            .keyboardType(otp ? .numberPad : .default)
                        Button("登录") { Task { await login() } }
                            .disabled(busy || account.isEmpty || credential.isEmpty)
                        Button("断开连接") { Task { await disconnect() } }
                            .disabled(busy)
                    }
                    if busy { ProgressView() }
                    if let problem { Text(problem).foregroundStyle(.red) }
                }
                .navigationTitle("Vanta")
            }
        }
        .task {
            guard !restoreAttempted else { return }
            restoreAttempted = true
            origin = lastOrigin
            if !origin.isEmpty { await connect() }
        }
    }

    private func connect() async {
        guard !busy else { return }
        busy = true
        problem = nil
        defer { busy = false }
        do {
            try await host.start(apiOrigin: origin)
            lastOrigin = host.apiOrigin ?? ""
        } catch is CancellationError {
        } catch {
            problem = error.localizedDescription
        }
    }

    private func disconnect() async {
        guard !busy else { return }
        busy = true
        problem = nil
        defer { busy = false }
        lastOrigin = ""
        do {
            try await host.shutdown()
        } catch {
            problem = error.localizedDescription
        }
    }

    private func login() async {
        guard !busy else { return }
        busy = true
        problem = nil
        defer { busy = false }
        let input = credential
        credential = ""
        do {
            if otp {
                _ = try await host.loginOTP(target: account, code: input)
            } else {
                _ = try await host.loginPassword(account: account, password: input)
            }
        } catch {
            problem = error.localizedDescription
        }
    }
}

private struct EnvironmentScreen: View {
    @ObservedObject var host: CoreHost
    let session: AuthSession
    let origin: String

    @StateObject private var cloudStream = CloudStream()
    @State private var profiles: [ProfileSummary] = []
    @State private var selected: ProfileSummary?
    @State private var container: WebContainer?
    @State private var bookmarkScope: String?
    @State private var bookmarks: Bookmarks?
    @State private var showBookmarks = false
    @State private var loadingProfile: Task<Void, Never>?
    @State private var address = ""
    @State private var problem: String?
    @State private var switching = false
    @State private var signingOut = false

    var body: some View {
        VStack(spacing: 8) {
            if let notice = WebCapabilities.current().notice {
                Text(notice).font(.footnote).padding(.horizontal)
            }
            if let problem { Text(problem).foregroundStyle(.red).padding(.horizontal) }
            if case .fallback(let reason) = cloudStream.state {
                Text(reason.localizedDescription).font(.footnote).padding(.horizontal)
            }
            if let container {
                HStack {
                    TextField("网页地址", text: $address)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .onSubmit { navigate(container) }
                    Button("打开") { navigate(container) }.disabled(address.isEmpty)
                }
                .padding(.horizontal)
                if let bookmarks {
                    BookmarkBar(bookmarks: bookmarks, open: openBookmark)
                }
                WebView(view: container.webView).id(ObjectIdentifier(container))
            } else if !switching {
                Text(profiles.isEmpty ? "暂无可用环境" : "请选择环境")
                    .foregroundStyle(.secondary)
                    .frame(maxHeight: .infinity)
            }
            if switching { ProgressView().padding() }
        }
        .navigationTitle(selected?.name ?? "浏览环境")
        .toolbar {
            ToolbarItem(placement: .navigationBarLeading) {
                Menu("环境") {
                    ForEach(profiles, id: \.id) { profile in
                        Button(profile.name) { select(profile) }
                    }
                    Button("刷新环境") { Task { await refresh() } }
                    if selected != nil && container != nil {
                        Toggle("云端串流", isOn: Binding(
                            get: { cloudStream.isEnabled },
                            set: { setCloudStreamEnabled($0) }
                        ))
                    }
                }
                .disabled(signingOut)
            }
            ToolbarItem(placement: .navigationBarTrailing) {
                HStack {
                    Button("书签") { showBookmarks = true }.disabled(bookmarks == nil || signingOut)
                    Button("退出登录") { Task { await logout() } }.disabled(signingOut)
                }
            }
        }
        .sheet(isPresented: $showBookmarks) {
            if let bookmarks { BookmarksPanel(bookmarks: bookmarks, open: openBookmark) }
        }
        .onReceive(host.events) { bookmarks?.receive($0) }
        .task(id: bookmarkScope) {
            guard let bookmarks else { return }
            await bookmarks.reload()
            await bookmarks.sync()
        }
        .task {
            do {
                try bindBookmarks(to: selected)
                await refresh()
            } catch {
                if isCurrentSession { problem = error.localizedDescription }
            }
        }
        .onDisappear {
            loadingProfile?.cancel()
            container?.webView.stopLoading()
            resetCloudStream()
            resetBookmarks()
        }
    }

    private var isCurrentSession: Bool {
        host.session?.sessionId == session.sessionId && host.apiOrigin == origin
    }

    private func refresh() async {
        guard let client = host.client else { return }
        do {
            let available = try await client.profiles().listProfiles()
            guard !Task.isCancelled, isCurrentSession else { return }
            profiles = available
        } catch {
            if !Task.isCancelled && isCurrentSession { problem = error.localizedDescription }
        }
    }

    private func select(_ profile: ProfileSummary) {
        guard let client = host.client, isCurrentSession else { return }
        loadingProfile?.cancel()
        resetCloudStream()
        container?.webView.stopLoading()
        container = nil
        selected = profile
        address = ""
        problem = nil
        do {
            // The cached summary chooses the bookmark scope even when the browser
            // cannot fetch a current proxy configuration.
            try bindBookmarks(to: profile)
        } catch {
            problem = error.localizedDescription
            switching = false
            return
        }
        switching = true
        loadingProfile = Task {
            defer {
                if !Task.isCancelled { switching = false }
            }
            do {
                let runtime = try await client.profiles().getProfilePayload(profileId: profile.id)
                guard !Task.isCancelled, isCurrentSession else { return }
                guard let profileID = UUID(uuidString: runtime.profile.id), runtime.profile.id == profile.id else {
                    throw SdkError.InvalidArgument
                }
                let identifier = Self.storeIdentifier(origin: origin, userID: session.userId, profileID: profileID)
                try bindBookmarks(to: runtime.profile)
                let next = try WebContainer(environmentID: identifier, proxy: runtime.proxy)
                container = next
                selected = runtime.profile
            } catch {
                if !Task.isCancelled && isCurrentSession { problem = error.localizedDescription }
            }
        }
    }

    private static func storeIdentifier(origin: String, userID: String, profileID: UUID) -> UUID {
        let namespace = [origin, userID, profileID.uuidString.lowercased()].joined(separator: "\u{0}")
        let bytes = Array(SHA256.hash(data: Data(namespace.utf8)).prefix(16))
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
        ))
    }

    private func navigate(_ container: WebContainer) {
        guard isCurrentSession, !signingOut else { return }
        do {
            try container.load(address)
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }

    private func openBookmark(_ url: String) {
        guard let container else {
            problem = "请选择可用的浏览环境后打开书签。"
            return
        }
        address = url
        navigate(container)
    }

    private func bindBookmarks(to profile: ProfileSummary?) throws {
        guard isCurrentSession, let client = host.client else { return }
        let scope = (profile?.bookmarkSyncMode == .profileIsolated ? profile?.id : nil) ?? Bookmarks.accountScope
        guard bookmarkScope != scope || bookmarks == nil else { return }
        resetBookmarks()
        try client.lifecycle().setBookmarkScope(scopeId: scope)
        let userID = session.userId
        let sessionID = session.sessionId
        let origin = self.origin
        bookmarks = Bookmarks(module: client.bookmarks(), scopeID: scope) { [weak host] in
            host?.session?.userId == userID && host?.session?.sessionId == sessionID && host?.apiOrigin == origin
        }
        bookmarkScope = scope
    }

    private func resetBookmarks() {
        showBookmarks = false
        bookmarks?.invalidate()
        bookmarks = nil
        bookmarkScope = nil
    }

    private func setCloudStreamEnabled(_ enabled: Bool) {
        cloudStream.setEnabled(enabled)
        guard enabled, !signingOut, isCurrentSession, let client = host.client,
              let selected, let environment = UUID(uuidString: selected.id),
              let apiOrigin = URL(string: origin) else { return }
        let scope = CloudStreamScope(
            apiOrigin: apiOrigin, userID: session.userId, sessionID: session.sessionId, environmentID: environment
        )
        cloudStream.setScope(scope)
        Task {
            await cloudStream.connect {
                guard isCurrentSession, self.selected?.id == selected.id, cloudStream.isEnabled else {
                    throw CloudStreamFailure.authorizationRequired
                }
                let token = try await client.auth().getValidAccessToken()
                guard isCurrentSession, self.selected?.id == selected.id, cloudStream.isEnabled else {
                    throw CloudStreamFailure.authorizationRequired
                }
                return token
            }
        }
    }

    private func resetCloudStream() {
        cloudStream.setEnabled(false)
        cloudStream.setScope(nil)
    }

    private func logout() async {
        guard !signingOut else { return }
        signingOut = true
        defer { signingOut = false }
        loadingProfile?.cancel()
        resetCloudStream()
        resetBookmarks()
        switching = false
        container?.webView.stopLoading()
        container = nil
        selected = nil
        address = ""
        do {
            try await host.logout(clearLocalData: false)
        } catch {
            if isCurrentSession {
                problem = error.localizedDescription
                try? bindBookmarks(to: nil)
            }
        }
    }
}

private struct BookmarkBar: View {
    @ObservedObject var bookmarks: Bookmarks
    let open: (String) -> Void

    var body: some View {
        if let bar = bookmarks.tree.bar {
            let links = bookmarks.tree.children(of: bar.nodeUuid).filter { $0.url != nil }
            if !links.isEmpty {
                ScrollView(.horizontal) {
                    HStack {
                        ForEach(links, id: \.nodeUuid) { link in
                            if let url = link.url {
                                Button(link.title) { open(url) }.lineLimit(1)
                            }
                        }
                    }
                    .padding(.horizontal)
                }
                .accessibilityLabel("书签栏")
            }
        }
    }
}

private struct WebView: UIViewRepresentable {
    let view: WKWebView

    func makeUIView(context: Context) -> WKWebView { view }
    func updateUIView(_ uiView: WKWebView, context: Context) {}
}
