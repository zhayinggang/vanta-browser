import SwiftUI

@MainActor
struct BookmarksPanel: View {
    @ObservedObject var bookmarks: Bookmarks
    let open: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var folderPath: [String] = []
    @State private var draft: BookmarkDraft?
    @State private var removal: BookmarkRemoval?
    @State private var operationError: String?
    @State private var changing = false

    var body: some View {
        navigation
        .task { await bookmarks.reload() }
        .sheet(item: $draft) { item in
            BookmarkEditor(draft: item) { title, address in
                try await bookmarks.save(nodeID: item.nodeID, title: title, address: address, parentID: item.parentID)
            }
        }
        .alert(
            removal?.title ?? "",
            isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
            presenting: removal
        ) { selection in
            Button("取消", role: .cancel) {}
            Button(selection.action, role: .destructive) {
                performChange {
                    switch selection {
                    case .item(let node): try await bookmarks.remove(node.nodeUuid)
                    case .issue(let sequence): await bookmarks.discardIssue(sequence)
                    case .replaceLocal: await bookmarks.chooseInitial(.replaceWithCloud)
                    }
                }
            }
        } message: { selection in
            Text(selection.message)
        }
        .alert("书签操作失败", isPresented: Binding(
            get: { operationError != nil },
            set: { if !$0 { operationError = nil } }
        )) {
            Button("好", role: .cancel) {}
        } message: {
            Text(operationError ?? "")
        }
    }

    private var navigation: some View {
        NavigationStack(path: $folderPath) {
            List {
                syncSection
                rootSection("书签栏", root: bookmarks.tree.bar)
                rootSection("其他书签", root: bookmarks.tree.other)
                if !bookmarks.issues.isEmpty {
                    Section("待处理操作") {
                        ForEach(bookmarks.issues, id: \.sequence) { issue in
                            VStack(alignment: .leading, spacing: 8) {
                                Text(issueTitle(issue.operation))
                                Button("放弃此操作", role: .destructive) {
                                    removal = .issue(issue.sequence)
                                }
                                .disabled(changing)
                            }
                        }
                    }
                }
            }
            .navigationTitle("书签")
            .navigationDestination(for: String.self) { id in
                if let folder = bookmarks.tree.node(id), folder.nodeType == .folder {
                    List {
                        folderContents(folder)
                    }
                    .navigationTitle(folder.title)
                    .navigationBarTitleDisplayMode(.inline)
                } else {
                    Text("文件夹已删除")
                        .foregroundStyle(.secondary)
                        .navigationTitle("书签")
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
    }

    private var syncSection: some View {
        Section("同步") {
            if let status = bookmarks.status {
                Text(phaseTitle(status.phase))
                if status.pendingCount > 0 {
                    Text("\(status.pendingCount) 项待上传").foregroundStyle(.secondary)
                }
                if let lastSync = status.lastSuccessMs {
                    Text("上次同步 \(Date(timeIntervalSince1970: Double(lastSync) / 1_000), style: .relative)")
                        .foregroundStyle(.secondary)
                }
                if status.phase == .awaitingInitialChoice {
                    Button("合并到账号书签") { performChange { await bookmarks.chooseInitial(.merge) } }
                        .disabled(changing)
                    Button("以云端覆盖本地", role: .destructive) { removal = .replaceLocal }
                        .disabled(changing)
                }
            } else if bookmarks.problem == nil {
                ProgressView("正在读取本地书签")
            }
            Button("立即同步") { performChange { await bookmarks.sync() } }
                .disabled(changing || bookmarks.synchronizing || bookmarks.status?.phase == .syncing ||
                          bookmarks.status?.phase == .awaitingInitialChoice)
            if let problem = bookmarks.problem {
                Text(problem).foregroundStyle(.secondary)
            }
        }
    }

    private func rootSection(_ title: String, root: BookmarkNodeDto?) -> some View {
        Section {
            if let root {
                folderContents(root)
            } else {
                Text("首次同步后可编辑").foregroundStyle(.secondary)
            }
        } header: {
            Text(title)
        }
    }

    @ViewBuilder
    private func folderContents(_ folder: BookmarkNodeDto) -> some View {
        ForEach(bookmarks.tree.children(of: folder.nodeUuid), id: \.nodeUuid) { node in
            HStack(spacing: 8) {
                if node.nodeType == .folder {
                    NavigationLink(value: node.nodeUuid) {
                        Label(node.title, systemImage: "folder")
                    }
                } else if let address = node.url {
                    Button {
                        dismiss()
                        open(address)
                    } label: {
                        Label(node.title, systemImage: "bookmark")
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                Menu {
                    Button("编辑") {
                        draft = BookmarkDraft(parentID: folder.nodeUuid, isLink: node.nodeType == .url, node: node)
                    }
                    if let bar = bookmarks.tree.bar, bar.nodeUuid != folder.nodeUuid {
                        Button("移至书签栏") {
                            performChange { try await bookmarks.move(node.nodeUuid, to: bar.nodeUuid) }
                        }
                    }
                    if let other = bookmarks.tree.other, other.nodeUuid != folder.nodeUuid {
                        Button("移至其他书签") {
                            performChange { try await bookmarks.move(node.nodeUuid, to: other.nodeUuid) }
                        }
                    }
                    Button("删除", role: .destructive) { removal = .item(node) }
                } label: {
                    Image(systemName: "ellipsis.circle")
                        .frame(minWidth: 44, minHeight: 44)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("管理\(node.title)")
                .disabled(changing)
            }
        }
        Menu {
            Button("新建书签") { draft = BookmarkDraft(parentID: folder.nodeUuid, isLink: true) }
            Button("新建文件夹") { draft = BookmarkDraft(parentID: folder.nodeUuid, isLink: false) }
        } label: {
            Label("添加", systemImage: "plus")
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        }
        .disabled(changing)
    }

    private func performChange(_ change: @escaping () async throws -> Void) {
        guard !changing else { return }
        changing = true
        Task {
            defer { changing = false }
            do {
                try await change()
            } catch is CancellationError {
                return
            } catch {
                operationError = error.localizedDescription
            }
        }
    }

    private func phaseTitle(_ phase: SyncPhase) -> String {
        switch phase {
        case .synced: "已同步"
        case .syncing: "正在同步"
        case .offlinePending: "离线待同步"
        case .failed: "同步异常"
        case .awaitingInitialChoice: "需要处理本地书签"
        }
    }

    private func issueTitle(_ operation: BookmarkPatchOp) -> String {
        switch operation {
        case .create(let node): "创建 \(node.title)"
        case .update(_, let title, _): "编辑 \(title)"
        case .move, .moveBetween: "移动书签"
        case .delete: "删除书签"
        }
    }
}

private enum BookmarkRemoval {
    case item(BookmarkNodeDto)
    case issue(Int64)
    case replaceLocal

    var title: String {
        switch self {
        case .item(let node): "删除\(node.title)？"
        case .issue: "放弃待处理操作？"
        case .replaceLocal: "以云端覆盖本地？"
        }
    }

    var action: String {
        switch self {
        case .item: "删除"
        case .issue: "放弃操作"
        case .replaceLocal: "覆盖本地"
        }
    }

    var message: String {
        switch self {
        case .item(let node):
            node.nodeType == .folder ? "该文件夹与其中的书签将同步删除。" : "该书签将同步删除。"
        case .issue: "这项本地操作将从待同步队列中移除。"
        case .replaceLocal: "登录前保留的本地书签将由账号中的书签替换。"
        }
    }
}

private struct BookmarkDraft: Identifiable {
    let id = UUID()
    let parentID: String
    let isLink: Bool
    var node: BookmarkNodeDto?

    var nodeID: String? { node?.nodeUuid }
}

@MainActor
private struct BookmarkEditor: View {
    let draft: BookmarkDraft
    let save: (String, String?) async throws -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    @State private var address: String
    @State private var saving = false
    @State private var problem: String?

    init(draft: BookmarkDraft, save: @escaping (String, String?) async throws -> Void) {
        self.draft = draft
        self.save = save
        _title = State(initialValue: draft.node?.title ?? "")
        _address = State(initialValue: draft.node?.url ?? "")
    }

    var body: some View {
        NavigationStack {
            Form {
                TextField("名称", text: $title)
                if draft.isLink {
                    TextField("HTTP 或 HTTPS 地址", text: $address)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                if saving { ProgressView("正在保存") }
            }
            .navigationTitle(draft.nodeID == nil ? (draft.isLink ? "新建书签" : "新建文件夹") : "编辑")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("保存") { saveDraft() }
                        .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
                                  (draft.isLink && address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
                }
            }
        }
        .interactiveDismissDisabled(saving)
        .alert("保存失败", isPresented: Binding(
            get: { problem != nil },
            set: { if !$0 { problem = nil } }
        )) {
            Button("好", role: .cancel) {}
        } message: {
            Text(problem ?? "")
        }
    }

    private func saveDraft() {
        guard !saving else { return }
        saving = true
        Task {
            defer { saving = false }
            do {
                try await save(title, draft.isLink ? address : nil)
                dismiss()
            } catch is CancellationError {
                return
            } catch {
                problem = error.localizedDescription
            }
        }
    }
}
