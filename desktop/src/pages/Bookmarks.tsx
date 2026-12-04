import { useState } from "react";
import type { BookmarkNode, ProfileSummary, Snapshot } from "../ipc";
import { SyncStatus } from "../components/SyncStatus";

export type BookmarkInitialChoice = "pending" | "merge" | "overwrite";

interface Props {
  state: Snapshot;
  profiles: ProfileSummary[];
  bookmarkNodes: BookmarkNode[] | null;
  busy: boolean;
  initialChoice: BookmarkInitialChoice;
  onOpenInitialChoice(): void;
  onSpaceChange(profileId?: string): void;
  onSync(profileId?: string): void;
  onLogin(): void;
  onGoAccount(): void;
  onNotify(message: string): void;
}

const LOCAL_TREE_ITEMS = [
  { id: "local-1", root: "bar", title: "本地工作台 · 内部文档", origin: "本地" },
  { id: "local-2", root: "other", title: "临时收藏 · 调试环境入口", origin: "本地" },
];

const CLOUD_TREE_ITEMS = [
  { id: "cloud-1", root: "bar", title: "Vanta 控制台 · 生产集群", origin: "云端" },
  { id: "cloud-2", root: "other", title: "团队常用工具清单", origin: "云端" },
];

export function Bookmarks({
  state,
  profiles,
  bookmarkNodes,
  busy,
  initialChoice,
  onOpenInitialChoice,
  onSpaceChange,
  onSync,
  onLogin,
  onGoAccount,
  onNotify,
}: Props) {
  const [space, setSpace] = useState("account_shared");

  if (!state.account) {
    return (
      <div className="page-stack">
        <div className="page-head">
          <div>
            <h1 className="page-title">书签云同步</h1>
            <p className="page-desc">双永久根树形结构，500ms 本地防抖，30 天快照恢复与 90 天墓碑归档。</p>
          </div>
        </div>
        <section className="card empty-state">
          <h2 className="card-title">登录后查看云端书签</h2>
          <p className="muted">登录自建账号后即可选择首次书签合并方式并拉取云端书签树。</p>
          <button type="button" className="btn btn-primary" onClick={onLogin}>
            前往登录
          </button>
        </section>
      </div>
    );
  }

  const isolatedProfiles = profiles.filter(p => p.bookmarkMode === "profile_isolated");
  const activeProfileId = space === "account_shared" ? undefined : space;

  // When real SDK bookmark tree nodes are available from getBookmarkTree(), render them under the two roots.
  const hasRealTree = bookmarkNodes !== null && bookmarkNodes.length > 0;
  let barRealNodes: BookmarkNode[] = [];
  let otherRealNodes: BookmarkNode[] = [];
  if (hasRealTree) {
    const barRoot = bookmarkNodes.find(n => n.rootKind === "bookmark_bar");
    const otherRoot = bookmarkNodes.find(n => n.rootKind === "other");
    const byId = new Map(bookmarkNodes.map(n => [n.id, n]));
    const resolveRoot = (node: BookmarkNode): "bar" | "other" => {
      let cur: BookmarkNode | undefined = node;
      const seen = new Set<string>();
      while (cur && cur.parentId && !seen.has(cur.id)) {
        seen.add(cur.id);
        if (otherRoot && cur.parentId === otherRoot.id) return "other";
        if (barRoot && cur.parentId === barRoot.id) return "bar";
        cur = byId.get(cur.parentId);
      }
      return "bar";
    };
    const nonRoots = bookmarkNodes.filter(n => n.rootKind === null);
    for (const node of nonRoots) {
      if (resolveRoot(node) === "other") otherRealNodes.push(node);
      else barRealNodes.push(node);
    }
  }

  const activeItems =
    initialChoice === "merge"
      ? [...LOCAL_TREE_ITEMS, ...CLOUD_TREE_ITEMS]
      : initialChoice === "overwrite"
        ? CLOUD_TREE_ITEMS
        : LOCAL_TREE_ITEMS;

  const barItems = activeItems.filter(item => item.root === "bar");
  const otherItems = activeItems.filter(item => item.root === "other");

  const choiceBadgeText =
    initialChoice === "merge"
      ? "已合并本地与云端"
      : initialChoice === "overwrite"
        ? "已以云端覆盖本地"
        : "本地树未替换（待选择）";

  const choiceBadgeClass = initialChoice === "pending" ? "warn" : "ok";

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">书签云同步与历史恢复</h1>
          <p className="page-desc">
            双永久根（书签栏 / 其他书签），LexoRank 排序，500ms 防抖合批，跨设备 ≤ 2 秒收敛。
          </p>
        </div>
        <div className="actions-row">
          <select
            className="select"
            aria-label="切换书签空间"
            value={space}
            onChange={e => {
              const next = e.target.value;
              setSpace(next);
              onSpaceChange(next === "account_shared" ? undefined : next);
            }}
          >
            <option value="account_shared">账号共享书签栏（默认）</option>
            {isolatedProfiles.map(p => (
              <option key={p.id} value={p.id}>
                独立空间 · {p.name}
              </option>
            ))}
          </select>
        </div>
      </div>

      {initialChoice === "pending" && (
        <div role="status" className="warn-banner">
          <span>
            首次登录检测到本地书签与云端书签并存。在您做出选择前，当前本地书签树保持原样、不会被替换。
          </span>
          <button type="button" className="btn btn-primary btn-sm" onClick={onOpenInitialChoice}>
            选择合并或覆盖
          </button>
        </div>
      )}

      <SyncStatus state={state.sync} busy={busy} onSync={() => onSync(activeProfileId)} />

      <div className="split-2">
        <section className="card stack-md">
          <div className="card-head">
            <h2 className="card-title">
              {space === "account_shared" ? "账号共享书签树" : `独立环境书签树 (${space})`}
            </h2>
            <div className="actions-row">
              <span className={`badge ${choiceBadgeClass}`}>{choiceBadgeText}</span>
              <span className="badge accent">
                {hasRealTree ? `SDK 实时投影 · ${bookmarkNodes.length} 节点` : "双永久根"}
              </span>
            </div>
          </div>
          <ul className="tree" aria-label="书签树结构">
            <li className="tree-item root">
              <span>▾ 书签栏 (Bookmark Bar)</span>
              <span className="badge">永久根</span>
            </li>
            {hasRealTree
              ? barRealNodes.map(node => (
                  <li key={node.id} className="tree-item i1">
                    <span>{node.nodeType === "folder" ? `▾ ${node.title}` : node.title}</span>
                    <span className="badge">{node.nodeType === "folder" ? "文件夹" : "网址"}</span>
                  </li>
                ))
              : barItems.map(item => (
                  <li key={item.id} className="tree-item i1">
                    <span>{item.title}</span>
                    <span className="badge">{item.origin}</span>
                  </li>
                ))}
            <li className="tree-item root">
              <span>▾ 其他书签 (Other Bookmarks)</span>
              <span className="badge">永久根</span>
            </li>
            {hasRealTree
              ? otherRealNodes.map(node => (
                  <li key={node.id} className="tree-item i1">
                    <span>{node.nodeType === "folder" ? `▾ ${node.title}` : node.title}</span>
                    <span className="badge">{node.nodeType === "folder" ? "文件夹" : "网址"}</span>
                  </li>
                ))
              : otherItems.map(item => (
                  <li key={item.id} className="tree-item i1">
                    <span>{item.title}</span>
                    <span className="badge">{item.origin}</span>
                  </li>
                ))}
          </ul>
          <p className="subtle-text">
            {hasRealTree
              ? "已直连 Rust Core SDK 本地投影，所有增量拉取与书签观察者变更将自动反映在此树中。"
              : initialChoice === "pending"
                ? "当前展示未替换的本地书签树；完成首次同步选择后将从 SDK 拉取云端节点。"
                : "已应用首次同步策略，点击「立即同步」可刷新当前空间的 SDK 本地投影。"}
          </p>
        </section>

        <div className="stack-md">
          <section className="card stack-md">
            <div className="card-head">
              <h2 className="card-title">30 天版本快照与误删恢复</h2>
              <span className="badge">墓碑保留 90 天</span>
            </div>
            <p className="subtle-text">
              服务端保留近 30 天每次提交的后像快照，支持按版本重建误删子树并作为新事务提交；超过 90 天墓碑归档下界的旧游标将触发 410 换基。
            </p>
            <div>
              <button
                type="button"
                className="btn btn-subtle btn-sm"
                onClick={() => onNotify("请通过服务端历史恢复接口按版本号重建误删子树。")}
              >
                查看历史快照
              </button>
            </div>
          </section>

          <section className="card stack-sm">
            <div className="card-head">
              <h2 className="card-title">退出登录与本地队列清理</h2>
              {state.sync && state.sync.pending > 0 && (
                <span className="badge warn">{state.sync.pending} 项待同步</span>
              )}
            </div>
            <p className="subtle-text">
              退出账号时可在「账号与安全」页勾选「清除本地账号书签和待同步操作」，避免公共设备遗留账号书签缓存。
            </p>
            <div>
              <button type="button" className="btn btn-subtle btn-sm" onClick={onGoAccount}>
                前往账号与退出设置
              </button>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
