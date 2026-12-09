package io.vanta.browser

import java.io.File
import java.net.URI
import java.security.MessageDigest
import java.util.Locale
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.CoreClient
import uniffi.vanta_core.DeviceInfo
import uniffi.vanta_core.NetworkStateProvider
import uniffi.vanta_core.Platform
import uniffi.vanta_core.ProfileRuntimeConfig
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.SdkConfig
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncStatus
import uniffi.vanta_core.`init` as openCore

internal interface CoreSession {
    val bookmarks: BookmarkPort
    suspend fun loginPassword(account: String, password: String, device: DeviceInfo): AuthSession
    suspend fun loginOtp(target: String, code: String, device: DeviceInfo): AuthSession
    suspend fun logout(clearLocalData: Boolean)
    suspend fun listProfiles(): List<ProfileSummary>
    suspend fun getProfile(id: String): ProfileRuntimeConfig
    fun setAppForeground(foreground: Boolean)
    fun notifyNetworkChanged(online: Boolean)
    fun setBookmarkScope(scopeId: String)
    suspend fun shutdown()
}

internal fun interface CoreConnector {
    suspend fun open(
        config: SdkConfig,
        storage: SecureStorageProvider,
        listener: SyncEventListener,
        network: NetworkStateProvider,
    ): CoreSession
}

private class NativeCoreSession(private val handle: CoreClient) : CoreSession {
    private val auth = handle.auth()
    private val profiles = handle.profiles()
    private val lifecycle = handle.lifecycle()
    private val bookmarkModule = handle.bookmarks()
    override val bookmarks = SdkBookmarkPort(bookmarkModule)

    override suspend fun loginPassword(account: String, password: String, device: DeviceInfo) =
        auth.loginPassword(account, password, device)

    override suspend fun loginOtp(target: String, code: String, device: DeviceInfo) =
        auth.loginOtp(target, code, device)

    override suspend fun logout(clearLocalData: Boolean) = auth.logout(clearLocalData)
    override suspend fun listProfiles() = profiles.listProfiles()
    override suspend fun getProfile(id: String) = profiles.getProfilePayload(id)
    override fun setAppForeground(foreground: Boolean) = lifecycle.setAppForeground(foreground)
    override fun notifyNetworkChanged(online: Boolean) = lifecycle.notifyNetworkChanged(online)
    override fun setBookmarkScope(scopeId: String) = lifecycle.setBookmarkScope(scopeId)

    override suspend fun shutdown() {
        try {
            lifecycle.shutdown()
        } finally {
            bookmarkModule.close()
            profiles.close()
            auth.close()
            lifecycle.close()
            handle.close()
        }
    }
}

/** Runtime configuration lives only at the native window boundary. */
internal class WindowBinding(
    val generation: Long,
    val scope: String,
    val profileId: String,
    val directory: File,
    val fingerprintJson: String,
    val proxy: ProxyConfig?,
)

internal interface ProfileWindow {
    suspend fun attach(binding: WindowBinding): Boolean
    suspend fun detach(generation: Long, allowBootstrap: Boolean = false)
    fun launch() = Unit
    fun openLink(address: String) { throw SdkException.Unavailable() }
}

/** In-process window binding for host tests. */
internal class SingleWindow : ProfileWindow {
    @Volatile
    var active: WindowBinding? = null
        private set

    override suspend fun attach(binding: WindowBinding): Boolean {
        active = binding
        return true
    }

    override suspend fun detach(generation: Long, allowBootstrap: Boolean) {
        if (active?.generation == generation) active = null
    }
}

internal data class HostState(
    val origin: String? = null,
    val auth: AuthState = AuthState.SignedOut,
    val profile: ProfileSummary? = null,
)

internal class CoreHost(
    private val privateFiles: File,
    private val storage: SecureStorageProvider,
    private val window: ProfileWindow,
    private val scope: CoroutineScope,
    private val ui: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val connector: CoreConnector = CoreConnector { config, storage, listener, network ->
        NativeCoreSession(openCore(config, storage, listener, network))
    },
) {
    private val mutableState = MutableStateFlow(HostState())
    val state = mutableState.asStateFlow()
    val bookmarkBar = BookmarkBar(scope)

    private val connectionLock = Mutex()
    private val windowLock = Mutex()
    private val bookmarkGeneration = AtomicLong()
    private var profileGeneration = 0L
    private var browserGeneration: Long? = null
    private var foreground = false
    private var online = false
    private var authChange: AuthChange? = null
    private var connection: Connection? = null
    private var bookmarkScope: String? = null

    suspend fun connect(rawOrigin: String): Unit = withContext(ui) {
        connectionLock.withLock {
            if (connection != null) throw SdkException.NotReady()
            val origin = trustedOrigin(rawOrigin)
            val config = withContext(io) {
                val dir = privateDirectory(privateFiles, "core", digest(origin))
                SdkConfig(origin, File(dir, "sync.sqlite").path, deviceId())
            }
            val events = Channel<CoreEvent>(Channel.UNLIMITED)
            val eventSink = eventSink(events)
            val networkAtOpen = online && foreground
            val provider = object : NetworkStateProvider { override fun isOnline() = networkAtOpen }
            val opened = try {
                // Retain ownership of the SDK handle when the caller is cancelled during open.
                withContext(NonCancellable) { connector.open(config, storage, eventSink, provider) }
            } catch (error: Throwable) {
                events.cancel()
                throw error
            }
            try {
                currentCoroutineContext().ensureActive()
                opened.setAppForeground(foreground)
                if (online != networkAtOpen) opened.notifyNetworkChanged(online)
            } catch (error: Throwable) {
                events.cancel()
                withContext(NonCancellable) { runCatching { opened.shutdown() } }
                throw error
            }

            val active = Connection(opened, config, events)
            connection = active
            mutableState.value = HostState(origin = origin)
            active.receiver = scope.launch(ui) {
                for (event in events) if (connection === active) applyEvent(active, event)
            }
        }
    }

    suspend fun setForeground(foreground: Boolean): Unit = withContext(ui) {
        this@CoreHost.foreground = foreground
        connection?.sdk?.setAppForeground(foreground)
        bookmarkBar.onForegroundChanged(foreground)
    }

    suspend fun notifyNetworkChanged(online: Boolean): Unit = withContext(ui) {
        this@CoreHost.online = online
        connection?.sdk?.notifyNetworkChanged(online)
        bookmarkBar.onNetworkChanged(online)
    }

    suspend fun loginPassword(account: String, password: String): AuthSession = changeAuth(AuthChange.LOGIN) {
        it.sdk.loginPassword(account, password, DeviceInfo(it.config.deviceId, Platform.ANDROID))
    }

    suspend fun loginOtp(target: String, code: String): AuthSession = changeAuth(AuthChange.LOGIN) {
        it.sdk.loginOtp(target, code, DeviceInfo(it.config.deviceId, Platform.ANDROID))
    }

    suspend fun logout(clearLocalData: Boolean = false): Unit = changeAuth(AuthChange.LOGOUT) {
        invalidateWindow()
        unbindBookmarks()
        val browserFailure = try {
            retireWindow()
            null
        } catch (error: SdkException) {
            error
        }
        try {
            it.sdk.logout(clearLocalData)
            if (connection === it) applyAuth(it, AuthState.SignedOut)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (connection === it && mutableState.value.auth is AuthState.Active) {
                bindBookmarks(it, BookmarkBar.ACCOUNT_SCOPE)
            }
            throw error
        }
        browserFailure?.let { failure -> if (browserGeneration != null) throw failure }
    }

    private suspend fun <T> changeAuth(action: AuthChange, call: suspend (Connection) -> T): T =
        withContext(ui) {
            val connected = connection ?: throw SdkException.Closed()
            if (authChange != null) throw SdkException.NotReady()
            authChange = action
            try {
                val result = call(connected)
                if (connection !== connected) throw SdkException.Closed()
                result
            } finally {
                authChange = null
            }
        }

    suspend fun listProfiles(): List<ProfileSummary> = withContext(ui) {
        val connected = connection ?: throw SdkException.Closed()
        val session = requireSession()
        val profiles = connected.sdk.listProfiles()
        checkSession(connected, session)
        profiles
    }

    suspend fun selectProfile(id: String): Boolean = withContext(ui) {
        val connected = connection ?: throw SdkException.Closed()
        val session = requireSession()
        val profileId = canonicalUUID(id)
        val generation = invalidateWindow()
        bindBookmarks(connected, BookmarkBar.ACCOUNT_SCOPE)
        retireWindow(allowBootstrap = true)
        if (!currentProfile(connected, session, generation)) return@withContext false
        val runtime = try {
            connected.sdk.getProfile(profileId)
        } catch (error: Exception) {
            currentCoroutineContext().ensureActive()
            if (!currentProfile(connected, session, generation)) return@withContext false
            throw error
        }
        if (!currentProfile(connected, session, generation)) return@withContext false
        if (runtime.profile.id != profileId) throw SdkException.InvalidArgument()
        val origin = connected.config.apiOrigin
        val accountId = canonicalUUID(session.userId)
        val directory = withContext(io) {
            privateDirectory(privateFiles, "profiles", digest(origin), accountId, profileId)
        }
        val binding = WindowBinding(
            generation, digest("$origin\n$accountId\n$profileId"), profileId,
            directory, runtime.fingerprintJson, runtime.proxy?.copy(),
        )
        windowLock.withLock {
            if (!currentProfile(connected, session, generation)) return@withLock false
            browserGeneration = generation
            try {
                val accepted = withContext(io) { window.attach(binding) }
                if (!accepted) {
                    browserGeneration = null
                    throw SdkException.Unavailable()
                }
                currentCoroutineContext().ensureActive()
                if (!currentProfile(connected, session, generation)) {
                    clearWindowLocked(generation)
                    return@withLock false
                }
                bindBookmarks(connected, bookmarkScope(profileId, runtime.profile.bookmarkSyncMode))
                window.launch()
                mutableState.value = mutableState.value.copy(profile = runtime.profile)
                true
            } catch (failure: Throwable) {
                if (browserGeneration == generation) runCatching { clearWindowLocked(generation) }
                if (currentProfile(connected, session, generation)) {
                    bindBookmarks(connected, BookmarkBar.ACCOUNT_SCOPE)
                }
                throw failure
            }
        }
    }

    suspend fun openBookmark(generation: Long, nodeUuid: String): Unit = withContext(ui) {
        windowLock.withLock {
            requireSession()
            if (browserGeneration != profileGeneration || mutableState.value.profile == null) {
                throw SdkException.NotReady()
            }
            window.openLink(bookmarkBar.link(generation, nodeUuid))
        }
    }

    suspend fun disconnect(): Unit = withContext(ui) {
        connectionLock.withLock {
            val active = connection ?: return@withLock
            connection = null
            invalidateWindow()
            unbindBookmarks()
            active.events.cancel()
            active.receiver?.cancel()
            mutableState.value = HostState()
            withContext(NonCancellable) {
                try {
                    retireWindow()
                } finally {
                    active.sdk.shutdown()
                }
            }
        }
    }

    private suspend fun applyEvent(active: Connection, event: CoreEvent) {
        when (event) {
            is CoreEvent.Auth -> {
                if (authChange != AuthChange.LOGOUT || event.state !is AuthState.Active) {
                    applyAuth(active, event.state)
                }
            }
            is CoreEvent.Bookmarks -> bookmarkBar.onBookmarksApplied(event.generation, event.scopeId, event.delta)
            is CoreEvent.Status -> bookmarkBar.onSyncStatusChanged(event.generation, event.status)
        }
    }

    private suspend fun applyAuth(active: Connection, auth: AuthState) {
        val before = (mutableState.value.auth as? AuthState.Active)?.session
        val after = (auth as? AuthState.Active)?.session
        val switched = !sameSession(before, after)
        if (switched) {
            invalidateWindow()
            unbindBookmarks()
        }
        mutableState.value = mutableState.value.copy(auth = auth)
        if (after != null && bookmarkScope == null) bindBookmarks(active, BookmarkBar.ACCOUNT_SCOPE)
        if (switched) {
            try {
                retireWindow()
            } catch (_: SdkException) {
                // Keep the old generation for retry without retaining its credentials or host state.
            }
        }
    }

    private fun bindBookmarks(active: Connection, scopeId: String) {
        if (bookmarkScope == scopeId) return
        unbindBookmarks()
        active.sdk.setBookmarkScope(scopeId)
        bookmarkScope = scopeId
        val generation = bookmarkGeneration.get()
        bookmarkBar.bind(generation, scopeId, object : BookmarkPort {
            override suspend fun getBookmarkTree(scopeId: String) =
                onBound(active, generation) { it.getBookmarkTree(scopeId) }

            override suspend fun getSyncStatus(scopeId: String) =
                onBound(active, generation) { it.getSyncStatus(scopeId) }

            override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) =
                onBound(active, generation) { it.enqueueLocalOps(scopeId, ops) }

            override suspend fun triggerSyncNow(scopeId: String) =
                onBound(active, generation) { it.triggerSyncNow(scopeId) }
        })
    }

    private suspend fun <T> onBound(active: Connection, generation: Long, call: suspend (BookmarkPort) -> T): T =
        withContext(ui) {
            fun check() {
                if (active !== connection || generation != bookmarkGeneration.get()) throw SdkException.Closed()
            }
            check()
            val result = call(active.sdk.bookmarks)
            check()
            result
        }

    private fun unbindBookmarks() {
        bookmarkGeneration.incrementAndGet()
        bookmarkScope = null
        bookmarkBar.unbind()
    }

    private fun invalidateWindow(): Long {
        val generation = ++profileGeneration
        mutableState.value = mutableState.value.copy(profile = null)
        return generation
    }

    private suspend fun retireWindow(allowBootstrap: Boolean = false) = withContext(NonCancellable) {
        windowLock.withLock {
            val retired = browserGeneration
            if (retired != null && retired != profileGeneration) clearWindowLocked(retired, allowBootstrap)
        }
    }

    private suspend fun clearWindowLocked(generation: Long, allowBootstrap: Boolean = false) = withContext(NonCancellable) {
        withContext(io) { window.detach(generation, allowBootstrap) }
        browserGeneration = null
    }

    private fun currentProfile(active: Connection, session: AuthSession, generation: Long) =
        active === connection && sameSession(session, currentSession()) &&
            generation == profileGeneration && authChange == null

    private fun checkSession(active: Connection, session: AuthSession) {
        if (active !== connection || !sameSession(session, currentSession()) || authChange != null) {
            throw SdkException.Unauthorized()
        }
    }

    private fun requireSession(): AuthSession {
        if (authChange != null) throw SdkException.NotReady()
        return currentSession() ?: throw SdkException.Unauthorized()
    }

    private fun currentSession() = (mutableState.value.auth as? AuthState.Active)?.session

    private fun deviceId(): String {
        val key = "vanta.android.device-id"
        storage.getSecret(key)?.let { return canonicalUUID(it.toString(Charsets.UTF_8)) }
        return UUID.randomUUID().toString().also { storage.setSecret(key, it.toByteArray(Charsets.UTF_8)) }
    }

    private fun eventSink(events: Channel<CoreEvent>) = object : SyncEventListener {
        override fun onAuthStateChanged(state: AuthState) {
            events.trySend(CoreEvent.Auth(state))
        }

        override fun onBookmarksApplied(scopeId: String, delta: BookmarkDelta) {
            events.trySend(CoreEvent.Bookmarks(bookmarkGeneration.get(), scopeId, delta))
        }

        override fun onSyncStatusChanged(status: SyncStatus) {
            events.trySend(CoreEvent.Status(bookmarkGeneration.get(), status))
        }
    }

    private class Connection(val sdk: CoreSession, val config: SdkConfig, val events: Channel<CoreEvent>) {
        var receiver: Job? = null
    }

    private enum class AuthChange { LOGIN, LOGOUT }

    private sealed interface CoreEvent {
        data class Auth(val state: AuthState) : CoreEvent
        data class Bookmarks(val generation: Long, val scopeId: String, val delta: BookmarkDelta) : CoreEvent
        data class Status(val generation: Long, val status: SyncStatus) : CoreEvent
    }
}

private fun sameSession(left: AuthSession?, right: AuthSession?) =
    left?.userId == right?.userId && left?.sessionId == right?.sessionId

private fun bookmarkScope(profileId: String, mode: BookmarkSyncMode) =
    if (mode == BookmarkSyncMode.PROFILE_ISOLATED) profileId else BookmarkBar.ACCOUNT_SCOPE

private fun canonicalUUID(id: String): String {
    val uuid = runCatching { UUID.fromString(id).toString() }.getOrNull()
    if (uuid == null || !uuid.equals(id, ignoreCase = true)) throw SdkException.InvalidArgument()
    return uuid
}

private fun trustedOrigin(value: String): String {
    val uri = runCatching { URI(value.trim()) }.getOrNull() ?: throw SdkException.InvalidArgument()
    if (!uri.scheme.equals("https", ignoreCase = true) || uri.host.isNullOrEmpty() ||
        uri.userInfo != null || uri.rawQuery != null || uri.rawFragment != null ||
        (uri.rawPath != "" && uri.rawPath != "/") || (uri.port != -1 && uri.port !in 1..65535)
    ) {
        throw SdkException.InvalidArgument()
    }
    return URI("https", null, uri.host.lowercase(Locale.ROOT), if (uri.port == 443) -1 else uri.port, "", null, null)
        .toASCIIString()
}

private fun digest(value: String) =
    MessageDigest.getInstance("SHA-256").digest(value.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }

private fun privateDirectory(base: File, vararg components: String): File {
    try {
        val dir = components.fold(base.canonicalFile) { parent, segment -> File(parent, segment) }
        if (dir.canonicalFile != dir || (!dir.mkdirs() && !dir.isDirectory) || dir.canonicalFile != dir) {
            throw SdkException.StorageIoException()
        }
        return dir
    } catch (_: java.io.IOException) {
        throw SdkException.StorageIoException()
    } catch (_: SecurityException) {
        throw SdkException.StorageIoException()
    }
}
