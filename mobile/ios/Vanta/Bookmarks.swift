import Combine
import Foundation

struct BookmarkProjection {
    let bar: BookmarkNodeDto?
    let other: BookmarkNodeDto?
    private let nodes: [String: BookmarkNodeDto]
    private let childrenByParent: [String: [BookmarkNodeDto]]

    init(nodes: [BookmarkNodeDto] = []) {
        let visible = nodes.filter { !$0.isDeleted }
        bar = visible.first { $0.rootKind == .bookmarkBar && $0.parentUuid == nil }
        other = visible.first { $0.rootKind == .other && $0.parentUuid == nil }
        self.nodes = Dictionary(visible.map { ($0.nodeUuid, $0) }, uniquingKeysWith: { _, latest in latest })
        childrenByParent = Dictionary(grouping: visible.filter { $0.parentUuid != nil }) { $0.parentUuid ?? "" }
            .mapValues { siblings in
                siblings.sorted { ($0.rankKey, $0.nodeUuid) < ($1.rankKey, $1.nodeUuid) }
            }
    }

    func node(_ id: String) -> BookmarkNodeDto? { nodes[id] }

    func children(of parentID: String) -> [BookmarkNodeDto] { childrenByParent[parentID] ?? [] }
}

private enum BookmarkInputError: LocalizedError {
    case invalidTitle
    case invalidAddress
    case invalidParent
    case permanentRoot

    var errorDescription: String? {
        switch self {
        case .invalidTitle: "请输入书签名称。"
        case .invalidAddress: "请输入有效的 HTTP 或 HTTPS 地址。"
        case .invalidParent: "请选择有效的书签文件夹。"
        case .permanentRoot: "永久根文件夹不能修改、移动或删除。"
        }
    }
}

@MainActor
final class Bookmarks: ObservableObject {
    static let accountScope = "00000000-0000-0000-0000-000000000000"

    @Published private(set) var tree = BookmarkProjection()
    @Published private(set) var status: SyncStatus?
    @Published private(set) var problem: String?
    @Published private(set) var issues: [PendingBookmarkIssue] = []
    @Published private(set) var synchronizing = false

    private let module: any BookmarkSyncModuleProtocol
    private let scopeID: String
    private let isCurrent: () -> Bool
    private var revision: UInt64 = 0
    private var refresh: Task<Void, Never>?
    private var active = true

    init(module: any BookmarkSyncModuleProtocol, scopeID: String, isCurrent: @escaping () -> Bool) {
        self.module = module
        self.scopeID = scopeID
        self.isCurrent = isCurrent
    }

    deinit { refresh?.cancel() }

    func invalidate() {
        active = false
        refresh?.cancel()
        tree = BookmarkProjection()
        status = nil
        issues = []
        problem = nil
    }

    private var isValid: Bool { active && isCurrent() && !Task.isCancelled }

    func receive(_ event: CoreEvent) {
        guard isValid else { return }
        switch event {
        case .bookmarks(let scope, _) where scope == scopeID:
            queueReload()
        case .sync(let status) where status.scopeId == scopeID:
            self.status = status
            queueReload()
        default:
            break
        }
    }

    private func queueReload() {
        refresh?.cancel()
        refresh = Task { [weak self] in await self?.reload() }
    }

    func reload() async {
        guard isValid else { return }
        revision &+= 1
        let request = revision
        do {
            let nodes = try await module.getBookmarkTree(scopeId: scopeID)
            let latest = try await module.getSyncStatus(scopeId: scopeID)
            let pending = latest.pendingCount > 0 || latest.phase == .failed
                ? try await module.getPendingBookmarkIssues(scopeId: scopeID)
                : []
            guard isValid, request == revision else { return }
            tree = BookmarkProjection(nodes: nodes)
            status = latest
            issues = pending
        } catch {
            if isValid && request == revision { problem = error.localizedDescription }
        }
    }

    func sync() async {
        await synchronize { try await module.triggerSyncNow(scopeId: scopeID) }
    }

    func chooseInitial(_ choice: InitialBookmarkChoice) async {
        await synchronize { try await module.resolveInitialBookmarks(scopeId: scopeID, choice: choice) }
    }

    private func synchronize(_ run: () async throws -> SyncResult) async {
        guard isValid, !synchronizing else { return }
        synchronizing = true
        problem = nil
        defer { synchronizing = false }
        do {
            _ = try await run()
        } catch SdkError.NetworkOffline {
            // The SDK keeps the SQLite queue and wakes it on reconnect.
        } catch {
            if isValid { problem = error.localizedDescription }
        }
        await reload()
    }

    func save(nodeID: String?, title: String, address: String?, parentID: String) async throws {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else { throw BookmarkInputError.invalidTitle }
        let url: String?
        if let address {
            let cleaned = address.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let parts = URLComponents(string: cleaned),
                  let scheme = parts.scheme?.lowercased(), ["https", "http"].contains(scheme),
                  let host = parts.host, !host.isEmpty, parts.user == nil, parts.password == nil,
                  let parsed = parts.url else { throw BookmarkInputError.invalidAddress }
            url = parsed.absoluteString
        } else {
            url = nil
        }
        if let nodeID {
            let node = try editableNode(nodeID)
            guard (node.nodeType == .url) == (url != nil) else { throw BookmarkInputError.invalidAddress }
            try await enqueue(.update(nodeUuid: nodeID, title: title, url: url))
        } else {
            guard tree.node(parentID)?.nodeType == .folder else { throw BookmarkInputError.invalidParent }
            let rank = try Self.rankAfter(tree.children(of: parentID).last?.rankKey)
            let node = BookmarkNodeDto(
                nodeUuid: UUID().uuidString.lowercased(), parentUuid: parentID, rootKind: nil,
                nodeType: url == nil ? .folder : .url, title: title, url: url, rankKey: rank,
                isDeleted: false, version: 0, createdAtMs: 0, updatedAtMs: 0
            )
            try await enqueue(.create(node: node))
        }
    }

    func remove(_ nodeID: String) async throws {
        _ = try editableNode(nodeID)
        try await enqueue(.delete(nodeUuid: nodeID))
    }

    func move(_ nodeID: String, to parentID: String) async throws {
        let node = try editableNode(nodeID)
        guard tree.node(parentID)?.nodeType == .folder, parentID != nodeID else {
            throw BookmarkInputError.invalidParent
        }
        guard node.parentUuid != parentID else { return }
        let previous = tree.children(of: parentID).last
        try await enqueue(.moveBetween(nodeUuid: nodeID, newParentUuid: parentID, leftUuid: previous?.nodeUuid, rightUuid: nil))
    }

    func discardIssue(_ sequence: Int64) async {
        guard isValid else { return }
        do {
            try await module.resolvePendingBookmarkIssue(scopeId: scopeID, sequence: sequence, replacement: nil)
            problem = nil
        } catch {
            if isValid { problem = error.localizedDescription }
        }
        await reload()
    }

    private func editableNode(_ id: String) throws -> BookmarkNodeDto {
        guard let node = tree.node(id) else { throw SdkError.NotFound }
        guard node.rootKind == nil else { throw BookmarkInputError.permanentRoot }
        return node
    }

    private func enqueue(_ operation: BookmarkPatchOp) async throws {
        guard isValid else { throw SdkError.Closed }
        try await module.enqueueLocalOps(scopeId: scopeID, ops: [operation])
        if isValid { problem = nil }
        await reload()
    }

    private static func rankAfter(_ previous: String?) throws -> String {
        var result = [UInt8](repeating: 0, count: 16)
        let code = result.withUnsafeMutableBufferPointer { rank in
            guard let previous else { return vanta_core_rank_between(nil, nil, rank.baseAddress) }
            return Array(previous.utf8).withUnsafeBufferPointer { left in
                guard left.count == 16 else { return Int32(VANTA_INVALID_ARGUMENT.rawValue) }
                return vanta_core_rank_between(left.baseAddress, nil, rank.baseAddress)
            }
        }
        // Equal keys are ordered by UUID and can be rebalanced by the SDK's placement operation.
        if code == VANTA_VERSION_CONFLICT.rawValue, let previous { return previous }
        guard code == VANTA_OK.rawValue else { throw SdkError.InvalidArgument }
        return String(decoding: result, as: UTF8.self)
    }
}
