package io.vanta.browser

import java.math.BigInteger
import java.net.URI
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.BookmarkSyncModuleInterface
import uniffi.vanta_core.NodeType
import uniffi.vanta_core.RootKind
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncResult
import uniffi.vanta_core.SyncStatus

interface BookmarkPort {
    suspend fun getBookmarkTree(scopeId: String): List<BookmarkNodeDto>
    suspend fun getSyncStatus(scopeId: String): SyncStatus
    suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>)
    suspend fun triggerSyncNow(scopeId: String): SyncResult
}

class SdkBookmarkPort(private val module: BookmarkSyncModuleInterface) : BookmarkPort {
    override suspend fun getBookmarkTree(scopeId: String) = module.getBookmarkTree(scopeId)
    override suspend fun getSyncStatus(scopeId: String) = module.getSyncStatus(scopeId)
    override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) =
        module.enqueueLocalOps(scopeId, ops)
    override suspend fun triggerSyncNow(scopeId: String) = module.triggerSyncNow(scopeId)
}

class BookmarkProjection(nodes: List<BookmarkNodeDto> = emptyList()) {
    private val visible = nodes.filterNot { it.isDeleted }.associate { it.nodeUuid to it.copy() }
    private val barRoot = root(RootKind.BOOKMARK_BAR)
    private val otherRoot = root(RootKind.OTHER)
    private val byParent = visible.values.filter { it.parentUuid != null }
        .groupBy { it.parentUuid }
        .mapValues { (_, siblings) -> siblings.sortedWith(compareBy({ it.rankKey }, { it.nodeUuid })) }

    val bar: BookmarkNodeDto? get() = barRoot?.copy()
    val other: BookmarkNodeDto? get() = otherRoot?.copy()
    val quickLinks: List<BookmarkNodeDto>
        get() = barRoot?.let { root -> childrenOf(root.nodeUuid).filter { it.nodeType == NodeType.URL } }.orEmpty()
    internal val hasRoots: Boolean get() = barRoot != null && otherRoot != null

    fun node(id: String): BookmarkNodeDto? = visible[id]?.copy()

    fun childrenOf(parentUuid: String): List<BookmarkNodeDto> =
        byParent[parentUuid].orEmpty().map { it.copy() }

    private fun root(kind: RootKind): BookmarkNodeDto? = visible.values.firstOrNull {
        it.rootKind == kind && it.nodeType == NodeType.FOLDER && it.parentUuid == null
    }
}

enum class BookmarkProblem { OFFLINE, SYNC_FAILED, READ_FAILED }

data class BookmarkState(
    val generation: Long? = null,
    val scopeId: String? = null,
    val projection: BookmarkProjection = BookmarkProjection(),
    val status: SyncStatus? = null,
    val problem: BookmarkProblem? = null,
    val syncing: Boolean = false,
) {
    val pendingCount: UInt get() = status?.pendingCount ?: 0u
}

/** Presentation state for one authorized SDK bookmark scope. The SDK owns the durable Outbox. */
class BookmarkBar(private val scope: CoroutineScope) {
    companion object {
        const val ACCOUNT_SCOPE = "00000000-0000-0000-0000-000000000000"
    }

    private class Binding(
        val generation: Long,
        val scopeId: String,
        val port: BookmarkPort,
        val jobs: Job,
    ) {
        var readRevision = 0L
        var statusRevision = 0L
    }

    private val guard = Any()
    private val mutableState = MutableStateFlow(BookmarkState())
    private var binding: Binding? = null
    private var foreground = false
    private var online: Boolean? = null
    val state: StateFlow<BookmarkState> = mutableState.asStateFlow()

    fun bind(generation: Long, scopeId: String, port: BookmarkPort) {
        val active = Binding(generation, scopeId, port, SupervisorJob(scope.coroutineContext[Job]))
        val retired = synchronized(guard) {
            val previous = binding
            binding = active
            mutableState.value = BookmarkState(generation = generation, scopeId = scopeId)
            previous
        }
        retired?.jobs?.cancel()
        refreshLater(active, bootstrap = true)
    }

    fun unbind() {
        val retired = synchronized(guard) {
            val previous = binding
            binding = null
            mutableState.value = BookmarkState()
            previous
        }
        retired?.jobs?.cancel()
    }

    fun onBookmarksApplied(generation: Long, scopeId: String, delta: BookmarkDelta) {
        if (!delta.full && delta.nodes.isEmpty()) return
        val active = synchronized(guard) { matching(generation, scopeId) } ?: return
        // Read the projection with pending local edits from the SDK.
        refreshLater(active)
    }

    fun onSyncStatusChanged(generation: Long, status: SyncStatus) {
        synchronized(guard) {
            val active = matching(generation, status.scopeId) ?: return
            active.statusRevision++
            val current = mutableState.value
            mutableState.value = current.copy(
                status = status.copy(),
                problem = if (status.phase == SyncPhase.SYNCED) null else current.problem,
            )
        }
    }

    fun onForegroundChanged(foreground: Boolean) {
        val active = synchronized(guard) {
            if (this.foreground == foreground) return
            this.foreground = foreground
            binding
        } ?: return
        // The host has already forwarded foreground to the SDK, which reconnects WSS
        // first and delivers the catch-up through the scope listener.
        refreshLater(active, bootstrap = foreground)
    }

    fun onNetworkChanged(online: Boolean) {
        val active = synchronized(guard) {
            if (this.online == online) return
            this.online = online
            binding
        } ?: return
        refreshLater(active, bootstrap = online)
    }

    suspend fun refresh() {
        val active = synchronized(guard) { binding } ?: return
        refresh(active)
    }

    suspend fun syncNow() {
        val active = synchronized(guard) { binding } ?: return
        synchronize(active)
    }

    internal fun link(generation: Long, nodeUuid: String): String = synchronized(guard) {
        if (binding?.generation != generation) throw SdkException.Closed()
        val address = mutableState.value.projection.node(nodeUuid)?.takeIf { it.nodeType == NodeType.URL }?.url
        webAddress(requireNotNull(address) { "书签链接已不存在。" })
    }

    suspend fun enqueue(ops: List<BookmarkPatchOp>) {
        val active = synchronized(guard) { binding } ?: throw SdkException.Closed()
        persist(active, ops)
    }

    suspend fun add(parentUuid: String, title: String, url: String? = null) {
        val (active, tree) = editSnapshot()
        require(tree.node(parentUuid)?.nodeType == NodeType.FOLDER) { "请选择有效的书签文件夹。" }
        val address = url?.let(::webAddress)
        val node = BookmarkNodeDto(
            nodeUuid = UUID.randomUUID().toString(), parentUuid = parentUuid, rootKind = null,
            nodeType = if (address == null) NodeType.FOLDER else NodeType.URL,
            title = bookmarkTitle(title), url = address,
            rankKey = rankAfter(tree.childrenOf(parentUuid).lastOrNull()?.rankKey),
            isDeleted = false, version = 0, createdAtMs = 0, updatedAtMs = 0,
        )
        persist(active, listOf(BookmarkPatchOp.Create(node)))
    }

    suspend fun update(nodeUuid: String, title: String, url: String?) {
        val (active, tree) = editSnapshot()
        val node = editable(tree, nodeUuid)
        require((node.nodeType == NodeType.URL) == (url != null)) { "书签类型不能更改。" }
        persist(active, listOf(BookmarkPatchOp.Update(nodeUuid, bookmarkTitle(title), url?.let(::webAddress))))
    }

    suspend fun remove(nodeUuid: String) {
        val (active, tree) = editSnapshot()
        editable(tree, nodeUuid)
        persist(active, listOf(BookmarkPatchOp.Delete(nodeUuid)))
    }

    suspend fun move(nodeUuid: String, parentUuid: String) {
        val (active, tree) = editSnapshot()
        val node = editable(tree, nodeUuid)
        require(parentUuid != nodeUuid && tree.node(parentUuid)?.nodeType == NodeType.FOLDER) {
            "请选择有效的书签文件夹。"
        }
        if (node.parentUuid == parentUuid) return
        val preceding = tree.childrenOf(parentUuid).lastOrNull()?.nodeUuid
        persist(active, listOf(BookmarkPatchOp.MoveBetween(nodeUuid, parentUuid, preceding, null)))
    }

    // All callers hold guard when checking the currently published identity.
    private fun matching(generation: Long, scopeId: String): Binding? = binding?.takeIf {
        it.generation == generation && it.scopeId == scopeId
    }

    private fun refreshLater(active: Binding, bootstrap: Boolean = false) {
        scope.launch(active.jobs) {
            refresh(active)
            if (bootstrap) synchronize(active, bootstrap = true)
        }
    }

    private suspend fun refresh(active: Binding) {
        val (read, statusMark) = synchronized(guard) {
            if (binding !== active) return
            ++active.readRevision to active.statusRevision
        }
        try {
            val tree = BookmarkProjection(active.port.getBookmarkTree(active.scopeId))
            val latest = active.port.getSyncStatus(active.scopeId)
            synchronized(guard) {
                if (binding !== active || read != active.readRevision) return
                val current = mutableState.value
                val status = if (statusMark == active.statusRevision && latest.scopeId == active.scopeId) {
                    latest.copy()
                } else current.status
                val problem = when {
                    current.problem == BookmarkProblem.READ_FAILED -> null
                    current.problem == BookmarkProblem.OFFLINE && status?.phase != SyncPhase.OFFLINE_PENDING -> null
                    else -> current.problem
                }
                mutableState.value = current.copy(projection = tree, status = status, problem = problem)
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            synchronized(guard) {
                if (binding === active && read == active.readRevision) {
                    val current = mutableState.value
                    mutableState.value = current.copy(problem = current.problem ?: BookmarkProblem.READ_FAILED)
                }
            }
        }
    }

    private suspend fun synchronize(active: Binding, bootstrap: Boolean = false) {
        synchronized(guard) {
            val current = mutableState.value
            if (binding !== active || current.syncing) return
            if (bootstrap && (!foreground || online == false || current.projection.hasRoots ||
                    current.status?.phase == null || current.status.phase == SyncPhase.AWAITING_INITIAL_CHOICE)
            ) return
            mutableState.value = current.copy(syncing = true, problem = null)
        }
        var problem: BookmarkProblem? = null
        try {
            active.port.triggerSyncNow(active.scopeId)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: SdkException.NetworkOffline) {
            problem = BookmarkProblem.OFFLINE
        } catch (_: Exception) {
            problem = BookmarkProblem.SYNC_FAILED
        } finally {
            synchronized(guard) {
                if (binding === active) mutableState.value = mutableState.value.copy(syncing = false, problem = problem)
            }
        }
        refresh(active)
    }

    private fun editSnapshot(): Pair<Binding, BookmarkProjection> = synchronized(guard) {
        (binding ?: throw SdkException.Closed()) to mutableState.value.projection
    }

    private fun editable(tree: BookmarkProjection, id: String): BookmarkNodeDto {
        val node = requireNotNull(tree.node(id)) { "书签已不存在。" }
        require(node.rootKind == null) { "永久根文件夹不能编辑、移动或删除。" }
        return node
    }

    private suspend fun persist(active: Binding, ops: List<BookmarkPatchOp>) {
        if (ops.isEmpty()) return
        synchronized(guard) { if (binding !== active) throw SdkException.Closed() }
        active.port.enqueueLocalOps(active.scopeId, ops.toList())
        refresh(active)
    }
}

private fun bookmarkTitle(input: String): String = input.trim().also {
    require(it.isNotEmpty()) { "请输入书签名称。" }
}

private fun webAddress(input: String): String {
    val address = input.trim()
    val parsed = runCatching { URI(address) }.getOrNull()
    require(parsed?.scheme?.lowercase() in setOf("http", "https") &&
        !parsed?.host.isNullOrEmpty() && parsed?.userInfo == null) { "请输入有效的 HTTP 或 HTTPS 地址。" }
    return address
}

private const val ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
private const val RANK_WIDTH = 16
private val radix = BigInteger.valueOf(ALPHABET.length.toLong())
private val upperBound = radix.pow(RANK_WIDTH).subtract(BigInteger.ONE)

private fun rankAfter(previous: String?): String {
    val lowerBound = previous?.let { rank ->
        require(rank.length == RANK_WIDTH) { "书签排序键无效。" }
        rank.fold(BigInteger.ZERO) { value, digit ->
            val index = ALPHABET.indexOf(digit)
            require(index >= 0) { "书签排序键无效。" }
            value.multiply(radix).add(BigInteger.valueOf(index.toLong()))
        }
    } ?: BigInteger.ZERO
    val gap = upperBound.subtract(lowerBound)
    // Equal ranks sort by UUID when there is no free position before the upper bound.
    if (previous != null && gap == BigInteger.ONE) return previous
    require(gap > BigInteger.ONE) { "书签排序键无效。" }
    var next = lowerBound.add(gap.shiftRight(1))
    return CharArray(RANK_WIDTH) { '0' }.also { encoded ->
        for (index in encoded.lastIndex downTo 0) {
            val (quotient, remainder) = next.divideAndRemainder(radix)
            encoded[index] = ALPHABET[remainder.toInt()]
            next = quotient
        }
    }.concatToString()
}
