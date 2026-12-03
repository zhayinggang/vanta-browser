package io.vanta.browser

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.NodeType
import uniffi.vanta_core.RootKind
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncResult
import uniffi.vanta_core.SyncStatus

@OptIn(ExperimentalCoroutinesApi::class)
class BookmarkBarTest {
    @Test
    fun rootsAreMappedByKindAndChildrenSortByRankThenUuid() {
        val first = link(6, BAR, rank = "0000000000000002")
        val second = link(8, BAR, rank = "0000000000000002")
        val folder = node(9, BAR, rank = "0000000000000001")
        val otherLink = link(10, OTHER)
        val projection = BookmarkProjection(listOf(
            otherLink, second, otherRoot, folder, first, barRoot, link(7, BAR).copy(isDeleted = true),
        ))

        assertEquals(BAR, projection.bar?.nodeUuid)
        assertEquals(OTHER, projection.other?.nodeUuid)
        assertEquals(listOf(folder.nodeUuid, first.nodeUuid, second.nodeUuid), projection.childrenOf(BAR).map { it.nodeUuid })
        assertEquals(listOf(first.nodeUuid, second.nodeUuid), projection.quickLinks.map { it.nodeUuid })
        assertEquals(listOf(otherLink.nodeUuid), projection.childrenOf(OTHER).map { it.nodeUuid })
        assertNull(projection.node(id(7)))
        first.title = "mutated SDK value"
        projection.node(first.nodeUuid)!!.title = "mutated UI copy"
        assertEquals("Node 6", projection.node(first.nodeUuid)?.title)
    }

    @Test
    fun quickLinkRequiresTheCurrentBindingAndAWebAddress() = runTest {
        val valid = link(6, BAR)
        val invalid = link(7, BAR).copy(url = "file:///tmp/foreign")
        val model = BookmarkBar(backgroundScope)
        val port = FakeBookmarkPort(roots + valid + invalid)
        model.bind(1, SCOPE, port)
        runCurrent()
        assertEquals(valid.url, model.link(1, valid.nodeUuid))
        assertTrue(runCatching { model.link(1, invalid.nodeUuid) }.exceptionOrNull() is IllegalArgumentException)

        model.bind(2, SCOPE, port)
        runCurrent()
        assertTrue(runCatching { model.link(1, valid.nodeUuid) }.exceptionOrNull() is SdkException.Closed)
    }

    @Test
    fun offlineEditsAreAcknowledgedByThePortAndReappearAfterRebind() = runTest {
        val port = FakeBookmarkPort(roots).apply { online = false }
        val bar = BookmarkBar(backgroundScope)
        bar.bind(1, SCOPE, port)
        runCurrent()
        val acknowledge = CompletableDeferred<Unit>()
        port.beforeEnqueue = { acknowledge.await() }
        val writing = launch { bar.add(BAR, "  Offline link  ", "https://example.invalid/") }
        runCurrent()
        assertTrue(bar.state.value.projection.quickLinks.isEmpty())
        assertEquals(0u, bar.state.value.pendingCount)

        acknowledge.complete(Unit)
        writing.join()
        val local = bar.state.value.projection.quickLinks.single()
        assertEquals("Offline link", local.title)
        assertEquals("Uzzzzzzzzzzzzzzz", local.rankKey)
        assertEquals(SyncPhase.OFFLINE_PENDING, bar.state.value.status?.phase)
        assertEquals(1u, bar.state.value.pendingCount)
        assertEquals(listOf(BookmarkPatchOp.Create(local)), port.enqueued)

        bar.unbind()
        val reopened = BookmarkBar(backgroundScope)
        reopened.bind(2, SCOPE, port)
        runCurrent()
        assertEquals(local, reopened.state.value.projection.quickLinks.single())
        assertEquals(1u, reopened.state.value.pendingCount)
        reopened.syncNow()
        assertEquals(BookmarkProblem.OFFLINE, reopened.state.value.problem)
        assertEquals(1u, reopened.state.value.pendingCount)
        port.online = true
        reopened.syncNow()
        assertEquals(2, port.syncCalls)
        assertEquals(0u, reopened.state.value.pendingCount)
        assertEquals(4L, reopened.state.value.status?.lastSuccessMs)
        assertNull(reopened.state.value.problem)
    }

    @Test
    fun permanentRootsAreProtectedAndMovesUseSiblingAnchors() = runTest {
        val source = link(6, BAR)
        val targetSibling = link(7, OTHER)
        val port = FakeBookmarkPort(roots + source + targetSibling).apply { online = false }
        val bar = BookmarkBar(backgroundScope)
        bar.bind(7, SCOPE, port)
        runCurrent()
        val invalid = listOf<suspend () -> Unit>(
            { bar.remove(BAR) },
            { bar.update(OTHER, "Changed", null) },
            { bar.move(BAR, OTHER) },
            { bar.add(BAR, "Invalid link", "file:///tmp/test") },
        )
        for (attempt in invalid) {
            val failure = runCatching { attempt() }.exceptionOrNull()
            assertTrue(failure is IllegalArgumentException)
        }
        assertTrue(port.enqueued.isEmpty())

        bar.move(source.nodeUuid, OTHER)
        assertEquals(
            BookmarkPatchOp.MoveBetween(source.nodeUuid, OTHER, targetSibling.nodeUuid, null),
            port.enqueued.single(),
        )
        bar.update(source.nodeUuid, "Updated", "https://example.invalid/new")
        assertEquals("Updated", bar.state.value.projection.node(source.nodeUuid)?.title)
        bar.remove(source.nodeUuid)
        assertNull(bar.state.value.projection.node(source.nodeUuid))
        assertEquals(3u, bar.state.value.pendingCount)
    }

    @Test
    fun foregroundRefreshWaitsForSdkCompensationForKnownScopes() = runTest {
        val port = FakeBookmarkPort(roots + link(6, BAR))
        val model = BookmarkBar(backgroundScope)
        model.onForegroundChanged(true)
        model.bind(1, SCOPE, port)
        runCurrent()
        val before = port.treeReads

        port.foreground = false
        model.onForegroundChanged(false)
        runCurrent()
        assertEquals(SyncPhase.OFFLINE_PENDING, model.state.value.status?.phase)

        port.foreground = true
        model.onForegroundChanged(true)
        runCurrent()
        assertTrue(port.treeReads > before)
        assertEquals(0, port.syncCalls)
        port.nodes = roots + link(7, BAR)
        model.onBookmarksApplied(1, SCOPE, BookmarkDelta(false, 11, listOf(link(7, BAR))))
        runCurrent()
        assertEquals(listOf(id(7)), model.state.value.projection.quickLinks.map { it.nodeUuid })
        assertEquals(0, port.syncCalls)
    }

    @Test
    fun unseenScopeBootstrapsOnlyOnceItCanGoOnlineInForeground() = runTest {
        val port = FakeBookmarkPort(emptyList()).apply {
            online = false
            hydrateOnSync = true
        }
        val bar = BookmarkBar(backgroundScope)
        bar.onNetworkChanged(false)
        bar.bind(1, SCOPE, port)
        runCurrent()
        assertEquals(0, port.syncCalls)
        bar.onForegroundChanged(true)
        runCurrent()
        assertEquals(0, port.syncCalls)

        port.online = true
        bar.onNetworkChanged(true)
        runCurrent()
        assertEquals(1, port.syncCalls)
        assertEquals(BAR, bar.state.value.projection.bar?.nodeUuid)
        bar.onNetworkChanged(true)
        runCurrent()
        assertEquals(1, port.syncCalls)
    }

    @Test
    fun sameScopeInAnotherAccountDropsRetiredReadsAndCallbacks() = runTest {
        val stale = CompletableDeferred<List<BookmarkNodeDto>>()
        val first = FakeBookmarkPort(roots + link(6, BAR)).apply {
            readTree = { withContext(NonCancellable) { stale.await() } }
        }
        val second = FakeBookmarkPort(roots + link(8, BAR))
        val bar = BookmarkBar(backgroundScope)
        bar.bind(1, SCOPE, first)
        runCurrent()
        assertEquals(1, first.treeReads)
        bar.bind(2, SCOPE, second)
        runCurrent()
        val reads = second.treeReads
        stale.complete(first.nodes)
        bar.onBookmarksApplied(1, SCOPE, BookmarkDelta(true, 10, first.nodes))
        bar.onSyncStatusChanged(1, SyncStatus(SCOPE, SyncPhase.OFFLINE_PENDING, 2u, null, null))
        bar.onSyncStatusChanged(2, SyncStatus(OTHER, SyncPhase.OFFLINE_PENDING, 3u, null, null))
        runCurrent()
        assertEquals(reads, second.treeReads)
        assertEquals(2L, bar.state.value.generation)
        assertEquals(listOf(id(8)), bar.state.value.projection.quickLinks.map { it.nodeUuid })
        assertEquals(0u, bar.state.value.pendingCount)
    }

    @Test
    fun delayedStatusReadCannotOverwriteAcceptedNewerCallback() = runTest {
        val stale = CompletableDeferred<SyncStatus>()
        val port = FakeBookmarkPort(roots).apply { readStatus = { stale.await() } }
        val bar = BookmarkBar(backgroundScope)
        bar.bind(1, SCOPE, port)
        runCurrent()
        bar.onSyncStatusChanged(1, SyncStatus(SCOPE, SyncPhase.OFFLINE_PENDING, 4u, null, null))
        stale.complete(SyncStatus(SCOPE, SyncPhase.SYNCED, 0u, null, null))
        runCurrent()
        assertEquals(BAR, bar.state.value.projection.bar?.nodeUuid)
        assertEquals(4u, bar.state.value.pendingCount)
        assertEquals(SyncPhase.OFFLINE_PENDING, bar.state.value.status?.phase)
        assertFalse(bar.state.value.syncing)
    }

    @Test
    fun manualSyncIsSingleFlightAndRetiredFailureIsDiscarded() = runTest {
        val finish = CompletableDeferred<Unit>()
        val retired = FakeBookmarkPort(roots).apply {
            beforeSync = {
                finish.await()
                throw SdkException.HttpTimeout()
            }
        }
        val current = FakeBookmarkPort(roots + link(8, BAR))
        val bar = BookmarkBar(backgroundScope)
        bar.bind(1, SCOPE, retired)
        runCurrent()
        val request = launch { bar.syncNow() }
        runCurrent()
        assertTrue(bar.state.value.syncing)
        bar.syncNow()
        assertEquals(1, retired.syncCalls)

        bar.bind(2, SCOPE, current)
        runCurrent()
        finish.complete(Unit)
        request.join()
        assertFalse(bar.state.value.syncing)
        assertNull(bar.state.value.problem)
        assertEquals(listOf(id(8)), bar.state.value.projection.quickLinks.map { it.nodeUuid })
    }

    private class FakeBookmarkPort(initial: List<BookmarkNodeDto>) : BookmarkPort {
        var nodes = initial
        var online = true
        var foreground = true
        var hydrateOnSync = false
        var treeReads = 0
        var syncCalls = 0
        var beforeEnqueue: suspend () -> Unit = {}
        var beforeSync: suspend () -> Unit = {}
        var readTree: (suspend () -> List<BookmarkNodeDto>)? = null
        var readStatus: (suspend () -> SyncStatus)? = null
        val enqueued = mutableListOf<BookmarkPatchOp>()
        private var waiting = 0u
        private var lastSuccess: Long? = null

        override suspend fun getBookmarkTree(scopeId: String): List<BookmarkNodeDto> {
            assertEquals(SCOPE, scopeId)
            treeReads++
            return readTree?.invoke() ?: nodes
        }

        override suspend fun getSyncStatus(scopeId: String): SyncStatus {
            assertEquals(SCOPE, scopeId)
            return readStatus?.invoke() ?: SyncStatus(
                SCOPE, if (online && foreground) SyncPhase.SYNCED else SyncPhase.OFFLINE_PENDING,
                waiting, lastSuccess, null,
            )
        }

        override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) {
            assertEquals(SCOPE, scopeId)
            beforeEnqueue()
            enqueued += ops
            waiting += ops.size.toUInt()
            for (op in ops) {
                nodes = when (op) {
                    is BookmarkPatchOp.Create -> nodes + op.node
                    is BookmarkPatchOp.Update -> nodes.map {
                        if (it.nodeUuid == op.nodeUuid) it.copy(title = op.title, url = op.url) else it
                    }
                    is BookmarkPatchOp.Delete -> nodes.filterNot { it.nodeUuid == op.nodeUuid }
                    is BookmarkPatchOp.MoveBetween -> nodes.map {
                        if (it.nodeUuid == op.nodeUuid) it.copy(parentUuid = op.newParentUuid) else it
                    }
                    is BookmarkPatchOp.Move -> throw AssertionError("The host uses a relative placement operation.")
                }
            }
        }

        override suspend fun triggerSyncNow(scopeId: String): SyncResult {
            assertEquals(SCOPE, scopeId)
            syncCalls++
            beforeSync()
            if (!online || !foreground) throw SdkException.NetworkOffline()
            if (hydrateOnSync) nodes = roots
            lastSuccess = 4
            return SyncResult(0u, waiting, 0u, 4).also { waiting = 0u }
        }
    }

    private companion object {
        const val SCOPE = BookmarkBar.ACCOUNT_SCOPE
        val BAR = id(1)
        val OTHER = id(2)
        val barRoot = node(1, null, RootKind.BOOKMARK_BAR)
        val otherRoot = node(2, null, RootKind.OTHER)
        val roots = listOf(barRoot, otherRoot)

        fun id(index: Int) = "90000000-0000-4000-8000-" + index.toString().padStart(12, '0')

        fun node(index: Int, parent: String?, root: RootKind? = null, rank: String = "0000000000000001") =
            BookmarkNodeDto(id(index), parent, root, NodeType.FOLDER, "Node $index", null, rank, false, 1, 0, 0)

        fun link(index: Int, parent: String, rank: String = "0000000000000001") =
            node(index, parent, rank = rank).copy(nodeType = NodeType.URL, url = "https://example.invalid/")
    }
}
