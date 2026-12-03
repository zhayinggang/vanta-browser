package io.vanta.browser

import androidx.test.platform.app.InstrumentationRegistry
import java.io.DataInputStream
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.DeviceInfo
import uniffi.vanta_core.ProfileRuntimeConfig
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.ProxyScheme
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncStatus

class CoreHostDeviceTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    @get:Rule
    val files = TemporaryFolder.builder().parentFolder(context.cacheDir).assureDeletion().build()

    @Test
    fun kotlinHostLoadsRustAndReturnsItsOfflineError() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val host = CoreHost(files.root, AndroidCredentials(context), SingleWindow(), scope)
        try {
            withTimeout(30_000) {
                host.connect(ORIGIN)
                assertEquals(ORIGIN, host.state.value.origin)
                val database = files.root.walkTopDown().single { it.name == "sync.sqlite" }
                val header = DataInputStream(database.inputStream().buffered()).use { reader ->
                    ByteArray(16).also(reader::readFully)
                }
                assertEquals("SQLite format 3\u0000", header.decodeToString())

                val failure = runCatching {
                    host.loginPassword("device-test.invalid", UUID.randomUUID().toString())
                }.exceptionOrNull()
                assertTrue("Expected Rust's NetworkOffline error, got $failure", failure is SdkException.NetworkOffline)
                assertEquals(AuthState.SignedOut, host.state.value.auth)
            }
        } finally {
            try {
                host.disconnect()
            } finally {
                scope.cancel()
            }
        }
        assertNull(host.state.value.origin)
    }

    @Test
    fun singleWindowSwitchesHostBindingsAndRejectsAnOldGeneration() = runBlocking {
        val mode = BookmarkSyncMode.PROFILE_ISOLATED
        val first = profile(mode, ProxyConfig(ProxyScheme.HTTPS, "proxy-a.invalid", 8443u, null, null))
        val second = profile(mode, ProxyConfig(ProxyScheme.SOCKS5, "proxy-b.invalid", 1080u, null, null))
        val pending = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        var firstRequests = 0
        val connector = CoreConnector { _, _, listener, _ ->
            FixtureSession(listener) { id ->
                if (id == second.profile.id) {
                    second
                } else {
                    assertEquals(first.profile.id, id)
                    if (++firstRequests == 2) {
                        pending.complete(Unit)
                        release.await()
                    }
                    first
                }
            }
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val window = SingleWindow()
        val host = CoreHost(files.root, AndroidCredentials(context), window, scope, connector = connector)
        try {
            withTimeout(30_000) {
                host.connect(ORIGIN)
                host.loginPassword("device-test.invalid", UUID.randomUUID().toString())
                host.state.first { it.auth is AuthState.Active }

                assertTrue(host.selectProfile(first.profile.id))
                val firstBinding = requireNotNull(window.active)
                assertEquals(first.profile.id, firstBinding.profileId)
                assertEquals(first.proxy, firstBinding.proxy)
                assertTrue(firstBinding.directory.isDirectory)
                File(firstBinding.directory, "fixture-marker").writeText("first profile")

                val oldSelection = async { host.selectProfile(first.profile.id) }
                pending.await()
                assertNull(window.active)
                assertTrue(host.selectProfile(second.profile.id))
                val secondBinding = requireNotNull(window.active)
                assertEquals(second.profile.id, secondBinding.profileId)
                assertEquals(second.proxy, secondBinding.proxy)
                assertTrue(secondBinding.directory.isDirectory)
                assertNotEquals(firstBinding.directory, secondBinding.directory)
                assertTrue(secondBinding.generation > firstBinding.generation)
                assertFalse(File(secondBinding.directory, "fixture-marker").exists())

                release.complete(Unit)
                assertFalse(oldSelection.await())
                assertEquals(secondBinding, window.active)

                assertTrue(host.selectProfile(first.profile.id))
                val returned = requireNotNull(window.active)
                assertEquals(firstBinding.directory, returned.directory)
                assertEquals(firstBinding.proxy, returned.proxy)
                assertTrue(returned.generation > secondBinding.generation)
                assertEquals("first profile", File(returned.directory, "fixture-marker").readText())
            }
        } finally {
            try {
                host.disconnect()
            } finally {
                scope.cancel()
            }
        }
        assertNull(window.active)
    }

    // Profile configuration fixture only. This exercises the Kotlin binding slot, independent of Chromium.
    internal class FixtureSession(
        private val listener: SyncEventListener,
        private val session: AuthSession = AuthSession(UUID.randomUUID().toString(), UUID.randomUUID().toString(), 0),
        private val loadProfile: suspend (String) -> ProfileRuntimeConfig,
    ) : CoreSession {
        override val bookmarks = object : BookmarkPort {
            override suspend fun getBookmarkTree(scopeId: String) = emptyList<BookmarkNodeDto>()
            override suspend fun getSyncStatus(scopeId: String) = SyncStatus(scopeId, SyncPhase.SYNCED, 0u, null, null)
            override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) = error("Unexpected edit")
            override suspend fun triggerSyncNow(scopeId: String) = error("Unexpected sync")
        }

        override suspend fun loginPassword(account: String, password: String, device: DeviceInfo): AuthSession {
            listener.onAuthStateChanged(AuthState.Active(session))
            return session
        }

        override suspend fun loginOtp(target: String, code: String, device: DeviceInfo) = error("Unexpected OTP login")
        override suspend fun logout(clearLocalData: Boolean) = listener.onAuthStateChanged(AuthState.SignedOut)
        override suspend fun listProfiles() = error("Unexpected profile listing")
        override suspend fun getProfile(id: String) = loadProfile(id)
        override fun setAppForeground(foreground: Boolean) = Unit
        override fun notifyNetworkChanged(online: Boolean) = Unit
        override fun setBookmarkScope(scopeId: String) = Unit
        override suspend fun shutdown() = Unit
    }

    private companion object {
        const val ORIGIN = "https://device-test.invalid"

        fun profile(mode: BookmarkSyncMode, proxy: ProxyConfig): ProfileRuntimeConfig =
            ProfileRuntimeConfig(ProfileSummary(UUID.randomUUID().toString(), proxy.host, mode), "{}", proxy)
    }
}
