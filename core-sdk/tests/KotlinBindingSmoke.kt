import java.nio.file.Files
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.runBlocking
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.NetworkStateProvider
import uniffi.vanta_core.SdkConfig
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncStatus
import uniffi.vanta_core.`init` as openSdk

private class Host : SecureStorageProvider, SyncEventListener, NetworkStateProvider {
    private val reads = AtomicInteger()
    private val networkQueries = AtomicInteger()

    val wasInitialized: Boolean
        get() = reads.get() == 1 && networkQueries.get() == 1

    override fun getSecret(key: String): ByteArray? {
        check(key.endsWith("/index"))
        reads.incrementAndGet()
        return null
    }

    override fun setSecret(key: String, `val`: ByteArray) {
        error("unexpected write to the credential store")
    }

    override fun deleteSecret(key: String) {
        error("unexpected credential deletion")
    }

    override fun isOnline(): Boolean {
        networkQueries.incrementAndGet()
        return false
    }

    override fun onAuthStateChanged(state: AuthState) {}
    override fun onBookmarksApplied(scopeId: String, delta: BookmarkDelta) {}
    override fun onSyncStatusChanged(status: SyncStatus) {}
}

private suspend inline fun <reified E : SdkException> expect(call: () -> Unit) {
    try {
        call()
        error("expected SDK error ${E::class.simpleName}")
    } catch (error: SdkException) {
        check(error is E)
    }
}

fun main() = runBlocking {
    val dir = Files.createTempDirectory("vanta-kotlin-binding").toFile()
    try {
        val db = dir.resolve("sync.sqlite")
        val device = "10000000-0000-4000-8000-000000000001"
        val scope = "20000000-0000-4000-8000-000000000001"
        val host = Host()
        val insecure = SdkConfig("http://localhost", db.absolutePath, device)
        expect<SdkException.InvalidArgument> { openSdk(insecure, host, host, host) }
        val config = SdkConfig("https://localhost", db.absolutePath, device)
        openSdk(config, host, host, host).use { client ->
            check(db.isFile && host.wasInitialized)
            val lifecycle = client.lifecycle()
            val auth = client.auth()
            val bookmarks = client.bookmarks()
            lifecycle.setAppForeground(false)
            lifecycle.notifyNetworkChanged(false)
            lifecycle.setBookmarkScope(scope)
            expect<SdkException.Unauthorized> { auth.getValidAccessToken() }
            expect<SdkException.Unauthorized> { bookmarks.getBookmarkTree(scope) }
            lifecycle.shutdown()
            lifecycle.shutdown()
            expect<SdkException.Closed> { bookmarks.getBookmarkTree(scope) }
        }
        println("Kotlin binding smoke test passed")
    } finally {
        dir.deleteRecursively()
    }
}
