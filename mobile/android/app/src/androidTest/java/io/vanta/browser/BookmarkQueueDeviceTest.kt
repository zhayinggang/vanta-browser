package io.vanta.browser

import android.database.sqlite.SQLiteDatabase
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.BookmarkSyncModule
import uniffi.vanta_core.NetworkStateProvider
import uniffi.vanta_core.SdkConfig
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncStatus
import uniffi.vanta_core.`init` as openCore

class BookmarkQueueDeviceTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    @get:Rule
    val files = TemporaryFolder.builder().parentFolder(context.cacheDir).assureDeletion().build()

    @Test
    fun bothBookmarkRootsRetainOfflineEditsAcrossRustSdkReopen() = runBlocking {
        val config = SdkConfig("https://bookmark-test.invalid", files.root.resolve("sync.sqlite").path, uuid())
        val savedSession = SavedSession(config)
        val credentials = AndroidCredentials(context)
        val barRoot = SyncedRoot(uuid(), "bookmark_bar", "Bookmarks bar")
        val otherRoot = SyncedRoot(uuid(), "other", "Other bookmarks")

        try {
            savedSession.writeTo(credentials)
            withTimeout(30_000) {
                withBookmarks(config, credentials, savedSession) { module ->
                    assertTrue(module.getBookmarkTree(SCOPE).isEmpty())
                }
                seedSyncedRoots(config.databasePath, savedSession.userId, listOf(barRoot, otherRoot))
                withBookmarks(config, credentials, savedSession) { module ->
                    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
                    val bar = BookmarkBar(scope)
                    try {
                        bar.bind(1, SCOPE, SdkBookmarkPort(module))
                        val initial = bar.state.first { it.projection.hasRoots }.projection
                        assertEquals(barRoot.id, initial.bar?.nodeUuid)
                        assertEquals(otherRoot.id, initial.other?.nodeUuid)
                        bar.add(barRoot.id, "Offline quick link", "https://bookmark-test.invalid/quick")
                        bar.add(otherRoot.id, "Offline other link", "https://bookmark-test.invalid/other")
                        assertQueued(module, barRoot.id, otherRoot.id)
                    } finally {
                        bar.unbind()
                        scope.cancel()
                    }
                }

                withBookmarks(config, credentials, savedSession) { module ->
                    assertQueued(module, barRoot.id, otherRoot.id)
                }
            }
        } finally {
            savedSession.removeFrom(credentials)
        }
    }

    private suspend fun assertQueued(module: BookmarkSyncModule, barRootId: String, otherRootId: String) {
        val projection = BookmarkProjection(module.getBookmarkTree(SCOPE))
        assertEquals(barRootId, projection.bar?.nodeUuid)
        assertEquals(otherRootId, projection.other?.nodeUuid)
        assertEquals(listOf("Offline quick link"), projection.quickLinks.map { it.title })
        assertEquals(listOf("Offline other link"), projection.childrenOf(otherRootId).map { it.title })
        val status = module.getSyncStatus(SCOPE)
        assertEquals(SyncPhase.OFFLINE_PENDING, status.phase)
        assertEquals(2u, status.pendingCount)
    }

    // An already synchronized base uses the actual outbox for edits. First import uses a separate staging tree.
    private fun seedSyncedRoots(databasePath: String, account: String, roots: List<SyncedRoot>) {
        SQLiteDatabase.openDatabase(databasePath, null, SQLiteDatabase.OPEN_READWRITE).use { database ->
            database.beginTransaction()
            try {
                database.execSQL(
                    "INSERT INTO sync_state(account, scope, applied_version) VALUES (?, ?, 1)",
                    arrayOf(account, SCOPE),
                )
                for (root in roots) {
                    val rank = "0000000000000001"
                    val node = JSONObject().put("node_uuid", root.id).put("parent_uuid", JSONObject.NULL)
                        .put("root_kind", root.kind).put("node_type", "folder").put("title", root.title)
                        .put("url", JSONObject.NULL).put("rank_key", rank).put("is_deleted", false)
                        .put("version", 1).put("created_at_ms", 1).put("updated_at_ms", 1)
                    database.execSQL(
                        "INSERT INTO bookmark_nodes(account, scope, node_uuid, rank_key, node_json) VALUES (?, ?, ?, ?, ?)",
                        arrayOf(account, SCOPE, root.id, rank, node.toString()),
                    )
                }
                database.setTransactionSuccessful()
            } finally {
                database.endTransaction()
            }
        }
    }

    private data class SyncedRoot(val id: String, val kind: String, val title: String)

    private suspend fun withBookmarks(
        config: SdkConfig,
        credentials: AndroidCredentials,
        savedSession: SavedSession,
        block: suspend (BookmarkSyncModule) -> Unit,
    ) {
        val restored = CompletableDeferred<AuthSession>()
        val listener = object : SyncEventListener {
            override fun onAuthStateChanged(state: AuthState) {
                if (state is AuthState.Active) restored.complete(state.session)
            }
            override fun onBookmarksApplied(scopeId: String, delta: BookmarkDelta) = Unit
            override fun onSyncStatusChanged(status: SyncStatus) = Unit
        }
        val offline = object : NetworkStateProvider { override fun isOnline() = false }
        openCore(config, credentials, listener, offline).use { core ->
            core.lifecycle().use { lifecycle ->
                try {
                    assertEquals(savedSession.userId, restored.await().userId)
                    core.bookmarks().use { block(it) }
                } finally {
                    withContext(NonCancellable) { lifecycle.shutdown() }
                }
            }
        }
    }

    // Seed the persisted SDK vault format to exercise offline restore without a live account or network.
    private class SavedSession(config: SdkConfig) {
        val userId = uuid()
        private val sessionId = uuid()
        private val namespace = "vanta.auth.v1/${config.apiOrigin}/${config.deviceId}"
        private val indexKey = "$namespace/index"
        private val sessionKey = "$namespace/$userId/$sessionId"

        fun writeTo(credentials: AndroidCredentials) {
            val identity = JSONObject().put("user_id", userId).put("session_id", sessionId)
            val index = JSONObject().put("active", identity)
                .put("pending", JSONArray()).put("erasing", JSONArray())
            val session = JSONObject().put("access_token", uuid()).put("refresh_token", uuid())
                .put("expires_at_ms", System.currentTimeMillis() + 600_000).put("rotating", false)
            credentials.setSecret(sessionKey, session.toString().encodeToByteArray())
            credentials.setSecret(indexKey, index.toString().encodeToByteArray())
        }

        fun removeFrom(credentials: AndroidCredentials) {
            try {
                credentials.deleteSecret(indexKey)
            } finally {
                credentials.deleteSecret(sessionKey)
            }
        }
    }

    private companion object {
        const val SCOPE = BookmarkBar.ACCOUNT_SCOPE

        fun uuid(): String = UUID.randomUUID().toString()
    }
}
