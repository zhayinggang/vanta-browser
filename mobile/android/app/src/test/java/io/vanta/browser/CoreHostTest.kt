package io.vanta.browser

import java.io.File
import java.nio.file.Files
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.DeviceInfo
import uniffi.vanta_core.Platform
import uniffi.vanta_core.ProfileRuntimeConfig
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.ProxyScheme
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncResult
import uniffi.vanta_core.SyncStatus

@OptIn(ExperimentalCoroutinesApi::class)
class CoreHostTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun androidLoginUsesSdkAndRetainsAStableDeviceId() = runTest {
        val fixture = Fixture(this)
        fixture.host.notifyNetworkChanged(true)
        fixture.host.setForeground(true)
        fixture.host.connect("https://CORE.example.invalid:443/")
        runCurrent()
        assertEquals("https://core.example.invalid", fixture.host.state.value.origin)
        val first = fixture.connections.single()
        val session = fixture.host.loginPassword("fixture-account", "fixture-password")
        runCurrent()
        assertEquals(AuthState.Active(session), fixture.host.state.value.auth)
        assertEquals(DeviceInfo(fixture.deviceIds.single(), Platform.ANDROID), first.loginDevice)
        assertEquals("password", first.loginMethod)
        assertEquals(BookmarkBar.ACCOUNT_SCOPE, fixture.host.bookmarkBar.state.value.scopeId)
        assertTrue(fixture.onlineAtOpen.single())

        fixture.host.disconnect()
        fixture.host.connect("https://core.example.invalid")
        runCurrent()
        fixture.host.loginOtp("fixture-account", "123456")
        runCurrent()
        assertEquals("otp", fixture.connections.last().loginMethod)
        assertEquals(fixture.deviceIds[0], fixture.deviceIds[1])
        assertTrue(first.closed)
        fixture.host.disconnect()
    }

    @Test fun insecureOriginsNeverReachTheSdk() = runTest {
        val fixture = Fixture(this)
        for (bad in listOf("http://example.invalid", "https://pass@site.invalid", "https://site.invalid/?token=x")) {
            try {
                fixture.host.connect(bad)
                fail("invalid API origin accepted")
            } catch (_: SdkException.InvalidArgument) {
                assertTrue(fixture.connections.isEmpty())
            }
        }
    }

    @Test fun switchingEnvironmentReplacesDirectoryAndProxyInOneWindow() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[A] = profile(A, proxy)
        sdk.profiles[B] = profile(B, null)

        assertTrue(fixture.host.selectProfile(A))
        val first = requireNotNull(fixture.window.active)
        assertTrue(first.directory.isDirectory)
        assertTrue(first.scope.matches(Regex("[0-9a-f]{64}")))
        assertEquals(proxy, first.proxy)
        assertFalse(fixture.host.state.value.toString().contains("fixture-secret"))
        assertEquals(A, fixture.host.bookmarkBar.state.value.scopeId)
        assertTrue(fixture.host.selectProfile(B))
        val second = requireNotNull(fixture.window.active)
        assertEquals(B, second.profileId)
        assertNotEquals(first.directory, second.directory)
        assertNotEquals(first.scope, second.scope)
        assertTrue(second.directory.isDirectory)
        assertNull(second.proxy)
        assertEquals(B, fixture.host.bookmarkBar.state.value.scopeId)
        assertEquals(listOf(A, B), fixture.window.attachments)

        assertTrue(fixture.host.selectProfile(A))
        assertEquals(first.directory, fixture.window.active?.directory)
        assertEquals(first.scope, fixture.window.active?.scope)
        sdk.events.onAuthStateChanged(AuthState.Active(anotherAccount))
        runCurrent()
        assertNull(fixture.window.active)
        assertTrue(fixture.host.selectProfile(A))
        assertNotEquals(first.directory, fixture.window.active?.directory)
        assertNotEquals(first.scope, fixture.window.active?.scope)
        fixture.host.disconnect()
    }

    @Test fun rejectedWindowActivationDoesNotPublishOrLaunchAndCanBeRetried() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[A] = profile(A, proxy)
        fixture.window.accepted = false

        val rejection = runCatching { fixture.host.selectProfile(A) }.exceptionOrNull()
        assertTrue(rejection is SdkException.Unavailable)
        assertNull(fixture.host.state.value.profile)
        assertEquals(BookmarkBar.ACCOUNT_SCOPE, fixture.host.bookmarkBar.state.value.scopeId)
        assertEquals(0, fixture.window.launches)

        fixture.window.accepted = true
        assertTrue(fixture.host.selectProfile(A))
        assertEquals(1, fixture.window.launches)
        fixture.host.disconnect()
    }

    @Test fun profileSelectionCanWakeTheKernelToRetireAStoppedWindow() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[A] = profile(A, null)
        sdk.profiles[B] = profile(B, null)
        assertTrue(fixture.host.selectProfile(A))
        val first = requireNotNull(fixture.window.active).generation

        assertTrue(fixture.host.selectProfile(B))
        val second = requireNotNull(fixture.window.active).generation
        fixture.host.logout()

        assertEquals(listOf(first, second), fixture.window.detached)
        assertEquals(listOf(first), fixture.window.bootstrapRetirements)
        fixture.host.disconnect()
    }

    @Test fun revocationWhileWindowActivationIsPendingCleansItsGenerationBeforeLaunch() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[A] = profile(A, proxy)
        val release = CompletableDeferred<Unit>()
        fixture.window.beforeAccept = { release.await() }

        val opening = async { fixture.host.selectProfile(A) }
        runCurrent()
        val pendingGeneration = requireNotNull(fixture.window.attemptedGeneration)
        sdk.events.onAuthStateChanged(AuthState.Revoked)
        runCurrent()
        assertEquals(AuthState.Revoked, fixture.host.state.value.auth)

        release.complete(Unit)
        assertFalse(opening.await())
        assertEquals(listOf(pendingGeneration), fixture.window.detached)
        assertNull(fixture.window.active)
        assertNull(fixture.host.state.value.profile)
        assertEquals(0, fixture.window.launches)
        fixture.host.disconnect()
    }

    @Test fun lateProfileAndPreviousConnectionCallbacksAreDiscarded() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[B] = profile(B, null)
        val late = CompletableDeferred<ProfileRuntimeConfig>()
        sdk.deferred[A] = late
        val older = async { fixture.host.selectProfile(A) }
        runCurrent()
        assertNull(fixture.window.active)
        assertTrue(fixture.host.selectProfile(B))
        late.complete(profile(A, proxy))
        assertFalse(older.await())
        assertEquals(listOf(B), fixture.window.attachments)

        fixture.host.disconnect()
        fixture.host.connect(ORIGIN)
        sdk.events.onAuthStateChanged(AuthState.Active(anotherAccount))
        runCurrent()
        assertEquals(AuthState.SignedOut, fixture.host.state.value.auth)
        assertNull(fixture.host.bookmarkBar.state.value.scopeId)
        assertNull(fixture.window.active)
        fixture.host.disconnect()
    }

    @Test fun revocationRetiresAnInFlightProfile() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        val late = CompletableDeferred<ProfileRuntimeConfig>()
        sdk.deferred[A] = late
        val opening = async { fixture.host.selectProfile(A) }
        runCurrent()
        sdk.events.onAuthStateChanged(AuthState.Revoked)
        runCurrent()
        late.complete(profile(A, proxy))
        assertFalse(opening.await())
        assertEquals(AuthState.Revoked, fixture.host.state.value.auth)
        assertNull(fixture.window.active)
        assertNull(fixture.host.bookmarkBar.state.value.generation)
        fixture.host.disconnect()
    }

    @Test fun lifecycleAndOfflineLogoutAreForwardedToTheSameSdk() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.lifecycle.clear()
        fixture.host.setForeground(true)
        fixture.host.notifyNetworkChanged(false)
        fixture.host.setForeground(false)
        fixture.host.notifyNetworkChanged(true)
        fixture.host.setForeground(true)
        assertEquals(listOf("foreground:true", "online:false", "foreground:false", "online:true", "foreground:true"),
            sdk.lifecycle)
        fixture.host.logout()
        runCurrent()
        assertEquals(false, sdk.cleared)
        assertEquals(AuthState.SignedOut, fixture.host.state.value.auth)
        assertNull(fixture.host.bookmarkBar.state.value.scopeId)
        fixture.host.disconnect()
    }

    @Test fun openingInBackgroundDoesNotStartAnOnlineSdkBeforeApplyingLifecycle() = runTest {
        val fixture = Fixture(this)
        fixture.host.notifyNetworkChanged(true)
        fixture.host.connect(ORIGIN)
        assertFalse(fixture.onlineAtOpen.single())
        assertEquals(listOf("foreground:false", "online:true"), fixture.connections.single().lifecycle)
        fixture.host.disconnect()
    }

    @Test fun cancellationBeforeOpenCompletesClosesTheUnpublishedSdk() = runTest {
        val gate = CompletableDeferred<Unit>()
        val fixture = Fixture(this, gate)
        val opening = launch { fixture.host.connect(ORIGIN) }
        runCurrent()
        opening.cancel()
        gate.complete(Unit)
        opening.cancelAndJoin()
        assertTrue(fixture.connections.single().closed)
        assertNull(fixture.host.state.value.origin)
    }

    @Test fun profileDirectoryCannotBeRedirectedOutsideTheAppRoot() = runTest {
        val fixture = Fixture(this)
        val sdk = fixture.signedIn()
        sdk.profiles[A] = profile(A, proxy)
        val outside = folder.newFolder("other")
        Files.createSymbolicLink(File(fixture.files, "profiles").toPath(), outside.toPath())
        try {
            fixture.host.selectProfile(A)
            fail("symlink-backed profile was accepted")
        } catch (_: SdkException.StorageIoException) {
            assertNull(fixture.window.active)
            assertTrue(outside.list().orEmpty().isEmpty())
        }
        fixture.host.disconnect()
    }

    private inner class Fixture(private val test: TestScope, gate: CompletableDeferred<Unit>? = null) {
        val files = folder.newFolder()
        val window = RecordingWindow()
        val connections = mutableListOf<FakeSdk>()
        val deviceIds = mutableListOf<String>()
        val onlineAtOpen = mutableListOf<Boolean>()
        private val dispatcher = StandardTestDispatcher(test.testScheduler)
        val host = CoreHost(
            files, MemorySecrets(), window, test.backgroundScope, dispatcher, dispatcher,
            CoreConnector { config, _, listener, network ->
                deviceIds.add(config.deviceId)
                onlineAtOpen.add(network.isOnline())
                val sdk = FakeSdk(listener)
                connections.add(sdk)
                gate?.await()
                sdk
            },
        )
        suspend fun signedIn(): FakeSdk {
            host.connect(ORIGIN)
            host.loginPassword("fixture-account", "fixture-password")
            test.runCurrent()
            return connections.single()
        }
    }

    private class MemorySecrets : SecureStorageProvider {
        private val values = mutableMapOf<String, ByteArray>()
        override fun getSecret(key: String) = values[key]?.copyOf()
        override fun setSecret(key: String, `val`: ByteArray) { values[key] = `val`.copyOf() }
        override fun deleteSecret(key: String) { values.remove(key) }
    }

    private class RecordingWindow : ProfileWindow {
        var active: WindowBinding? = null
        var accepted = true
        var beforeAccept: suspend () -> Unit = {}
        var attemptedGeneration: Long? = null
        var launches = 0
        val attachments = mutableListOf<String>()
        val detached = mutableListOf<Long>()
        val bootstrapRetirements = mutableListOf<Long>()
        override suspend fun attach(binding: WindowBinding): Boolean {
            attemptedGeneration = binding.generation
            beforeAccept()
            if (!accepted) return false
            check(active == null)
            active = binding
            attachments.add(binding.profileId)
            return true
        }
        override suspend fun detach(generation: Long, allowBootstrap: Boolean) {
            detached.add(generation)
            if (allowBootstrap) bootstrapRetirements.add(generation)
            if (active?.generation == generation) active = null
        }
        override fun launch() {
            launches++
        }
    }

    private class FakeSdk(val events: SyncEventListener) : CoreSession {
        var loginDevice: DeviceInfo? = null
        var loginMethod: String? = null
        var closed = false
        var cleared: Boolean? = null
        val lifecycle = mutableListOf<String>()
        val profiles = mutableMapOf<String, ProfileRuntimeConfig>()
        val deferred = mutableMapOf<String, CompletableDeferred<ProfileRuntimeConfig>>()
        override val bookmarks = object : BookmarkPort {
            override suspend fun getBookmarkTree(scopeId: String) = emptyList<BookmarkNodeDto>()
            override suspend fun getSyncStatus(scopeId: String) = SyncStatus(scopeId, SyncPhase.SYNCED, 0u, null, null)
            override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) = Unit
            override suspend fun triggerSyncNow(scopeId: String) = SyncResult(0u, 0u, 0u, 1)
        }
        override suspend fun loginPassword(account: String, password: String, device: DeviceInfo) = login("password", device)
        override suspend fun loginOtp(target: String, code: String, device: DeviceInfo) = login("otp", device)
        private fun login(method: String, device: DeviceInfo): AuthSession {
            loginDevice = device
            loginMethod = method
            events.onAuthStateChanged(AuthState.Active(initialAccount))
            return initialAccount
        }
        override suspend fun logout(clearLocalData: Boolean) {
            cleared = clearLocalData
            events.onAuthStateChanged(AuthState.SignedOut)
        }
        override suspend fun listProfiles() = profiles.values.map { it.profile }
        override suspend fun getProfile(id: String) = deferred[id]?.await() ?: profiles.getValue(id)
        override fun setAppForeground(foreground: Boolean) { lifecycle.add("foreground:$foreground") }
        override fun notifyNetworkChanged(online: Boolean) { lifecycle.add("online:$online") }
        override fun setBookmarkScope(scopeId: String) { lifecycle.add("scope:$scopeId") }
        override suspend fun shutdown() { closed = true }
    }

    companion object {
        private const val ORIGIN = "https://core.example.invalid"
        private const val A = "10000000-0000-4000-8000-000000000001"
        private const val B = "10000000-0000-4000-8000-000000000002"
        private val initialAccount = AuthSession("10000000-0000-4000-8000-000000000003", A, 0)
        private val anotherAccount = AuthSession("10000000-0000-4000-8000-000000000004", B, 0)
        private val proxy = ProxyConfig(ProxyScheme.HTTPS, "proxy.example.invalid", 443u, "test", "fixture-secret")
        private fun profile(id: String, proxy: ProxyConfig?) =
            ProfileRuntimeConfig(ProfileSummary(id, id, BookmarkSyncMode.PROFILE_ISOLATED), "{}", proxy)
    }
}
