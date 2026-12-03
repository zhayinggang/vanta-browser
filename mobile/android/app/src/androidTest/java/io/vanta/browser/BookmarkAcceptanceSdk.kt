package io.vanta.browser

import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Memory
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure
import java.lang.ref.Reference
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkDelta
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.BookmarkPatchOp
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.DeviceInfo
import uniffi.vanta_core.NetworkStateProvider
import uniffi.vanta_core.NodeType
import uniffi.vanta_core.ProfileRuntimeConfig
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.ProxyScheme
import uniffi.vanta_core.RootKind
import uniffi.vanta_core.SdkConfig
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.SyncPhase
import uniffi.vanta_core.SyncResult
import uniffi.vanta_core.SyncStatus
import uniffi.vanta_core.UpsertProfileReq

// The Android binary exports both UniFFI and this C ABI. The latter already
// accepts a private trust root, so the real TLS fixture needs neither a second
// SDK build nor a change to the phone's trust store or production connector.
@Structure.FieldOrder("bytes", "length")
open class BookmarkSdkView : Structure(), Structure.ByValue {
    @JvmField var bytes: Pointer? = null
    @JvmField var length: Long = 0

    fun readBytes(): ByteArray = bytes?.getByteArray(0, Math.toIntExact(length)) ?: byteArrayOf()
    fun text(): String = readBytes().decodeToString()

    companion object {
        fun of(value: ByteArray) = BookmarkSdkView().apply {
            length = value.size.toLong()
            if (value.isNotEmpty()) bytes = Memory(length).apply { write(0, value, 0, value.size) }
        }
    }
}

fun interface BookmarkSdkOpened : Callback {
    fun accept(context: Pointer?, code: Int, client: Pointer?)
}

fun interface BookmarkSdkDone : Callback {
    fun accept(context: Pointer?, code: Int, value: BookmarkSdkView)
}

fun interface BookmarkSdkGet : Callback {
    fun accept(context: Pointer?, key: BookmarkSdkView, out: Pointer): Int
}

fun interface BookmarkSdkSet : Callback {
    fun accept(context: Pointer?, key: BookmarkSdkView, value: BookmarkSdkView): Int
}

fun interface BookmarkSdkDelete : Callback {
    fun accept(context: Pointer?, key: BookmarkSdkView): Int
}

fun interface BookmarkSdkRead : Callback {
    fun accept(context: Pointer?, value: BookmarkSdkView)
}

fun interface BookmarkSdkOnline : Callback {
    fun accept(context: Pointer?): Byte
}

@Structure.FieldOrder("abi", "bytes", "context", "get", "release", "put", "delete", "online", "event")
class BookmarkSdkHost : Structure() {
    @JvmField var abi = 1
    @JvmField var bytes = 0
    @JvmField var context: Pointer? = null
    @JvmField var get: BookmarkSdkGet? = null
    @JvmField var release: BookmarkSdkRead? = null
    @JvmField var put: BookmarkSdkSet? = null
    @JvmField var delete: BookmarkSdkDelete? = null
    @JvmField var online: BookmarkSdkOnline? = null
    @JvmField var event: BookmarkSdkRead? = null
}

interface BookmarkSdkAbi : Library {
    fun vanta_core_abi_version(): Int
    fun vanta_open(config: BookmarkSdkView, host: BookmarkSdkHost, callback: BookmarkSdkOpened, ctx: Pointer?): Int
    fun vanta_submit(client: Pointer, request: BookmarkSdkView, callback: BookmarkSdkDone, ctx: Pointer?): Int
    fun vanta_close(client: Pointer, drained: BookmarkSdkDone, ctx: Pointer?): Int
}

private fun json(vararg fields: Pair<String, Any?>) = JSONObject().apply {
    for ((name, value) in fields) put(name, value ?: JSONObject.NULL)
}

private fun JSONObject.stringOrNull(name: String) = if (isNull(name)) null else getString(name)
private fun JSONObject.longOrNull(name: String) = if (isNull(name)) null else getLong(name)
private fun JSONArray.nodes() = List(length()) { getJSONObject(it).node() }
private fun JSONObject.node() = BookmarkNodeDto(
    getString("node_uuid"), stringOrNull("parent_uuid"),
    when (stringOrNull("root_kind")) {
        "bookmark_bar" -> RootKind.BOOKMARK_BAR
        "other" -> RootKind.OTHER
        null -> null
        else -> error("Unexpected fixture root")
    },
    if (getString("node_type") == "folder") NodeType.FOLDER else NodeType.URL,
    getString("title"), stringOrNull("url"), getString("rank_key"), getBoolean("is_deleted"),
    getLong("version"), getLong("created_at_ms"), getLong("updated_at_ms"),
)
private fun JSONObject.auth() = AuthSession(getString("user_id"), getString("session_id"), getLong("expires_at_ms"))
private fun JSONObject.profile() = ProfileSummary(
    getString("id"), getString("name"), BookmarkSyncMode.valueOf(getString("bookmark_sync_mode").uppercase()),
)
private fun JSONObject.proxy() = ProxyConfig(
    ProxyScheme.valueOf(getString("scheme").uppercase()), getString("host"), getInt("port").toUShort(),
    stringOrNull("username"), stringOrNull("password"),
)
private fun JSONObject.status() = SyncStatus(
    getString("scope_id"), SyncPhase.valueOf(getString("phase").uppercase()), getInt("pending_count").toUInt(),
    longOrNull("last_success_ms"), longOrNull("error_code")?.toInt(),
)
private fun JSONObject.delta() = BookmarkDelta(getBoolean("full"), getLong("version"), getJSONArray("nodes").nodes())

private fun BookmarkPatchOp.encode(): JSONObject = when (this) {
    is BookmarkPatchOp.Create -> json("op" to "create", "node" to json(
        "node_uuid" to node.nodeUuid, "parent_uuid" to node.parentUuid, "root_kind" to node.rootKind?.name?.lowercase(),
        "node_type" to node.nodeType.name.lowercase(), "title" to node.title, "url" to node.url,
        "rank_key" to node.rankKey, "is_deleted" to node.isDeleted, "version" to node.version,
        "created_at_ms" to node.createdAtMs, "updated_at_ms" to node.updatedAtMs,
    ))
    is BookmarkPatchOp.Update -> json("op" to "update", "node_uuid" to nodeUuid, "title" to title, "url" to url)
    is BookmarkPatchOp.Move -> json("op" to "move", "node_uuid" to nodeUuid,
        "new_parent_uuid" to newParentUuid, "new_rank_key" to newRankKey)
    is BookmarkPatchOp.MoveBetween -> json("op" to "move_between", "node_uuid" to nodeUuid,
        "new_parent_uuid" to newParentUuid, "left_uuid" to leftUuid, "right_uuid" to rightUuid)
    is BookmarkPatchOp.Delete -> json("op" to "delete", "node_uuid" to nodeUuid)
}

private fun sdkError(code: Int): Throwable = when (code) {
    1 -> SdkException.NetworkOffline()
    9 -> SdkException.NotReady()
    10 -> SdkException.Closed()
    else -> IllegalStateException("Android SDK acceptance call failed with code $code")
}

internal class BookmarkAcceptanceConnector(private val certificate: String) : CoreConnector {
    private val abi = Native.load("vanta_core", BookmarkSdkAbi::class.java)

    override suspend fun open(config: SdkConfig, storage: SecureStorageProvider, listener: SyncEventListener,
                              network: NetworkStateProvider): Session {
        check(abi.vanta_core_abi_version() == 1)
        val allocated = ConcurrentHashMap<Long, Memory>()
        val table = BookmarkSdkHost().apply {
            bytes = size()
            get = BookmarkSdkGet { _, key, out ->
                try {
                    val view = BookmarkSdkView.of(storage.getSecret(key.text()) ?: byteArrayOf())
                    val allocation = view.bytes as? Memory
                    if (allocation != null) allocated[Pointer.nativeValue(allocation)] = allocation
                    out.setPointer(0, view.bytes)
                    out.setLong(Native.POINTER_SIZE.toLong(), view.length)
                    0
                } catch (_: Exception) { 7 }
            }
            release = BookmarkSdkRead { _, value -> allocated.remove(Pointer.nativeValue(value.bytes))?.close() }
            put = BookmarkSdkSet { _, key, value ->
                try { storage.setSecret(key.text(), value.readBytes()); 0 } catch (_: Exception) { 7 }
            }
            delete = BookmarkSdkDelete { _, key ->
                try { storage.deleteSecret(key.text()); 0 } catch (_: Exception) { 7 }
            }
            online = BookmarkSdkOnline { if (network.isOnline()) 1.toByte() else 0.toByte() }
            event = BookmarkSdkRead { _, data ->
                val event = JSONObject(data.text())
                when (event.getString("event")) {
                    "auth_state_changed" -> {
                        val auth = event.getJSONObject("state")
                        listener.onAuthStateChanged(when (auth.getString("kind")) {
                            "active" -> AuthState.Active(auth.getJSONObject("session").auth())
                            "revoked" -> AuthState.Revoked
                            else -> AuthState.SignedOut
                        })
                    }
                    "bookmarks_applied" -> listener.onBookmarksApplied(event.getString("scope_id"), event.getJSONObject("delta").delta())
                    "sync_status_changed" -> listener.onSyncStatusChanged(event.getJSONObject("status").status())
                }
            }
        }
        val reply = CompletableDeferred<Pointer>()
        val callback = BookmarkSdkOpened { _, code, client ->
            if (code == 0 && client != null) reply.complete(client) else reply.completeExceptionally(sdkError(code))
        }
        val settings = json("api_origin" to config.apiOrigin, "database_path" to config.databasePath,
            "device_id" to config.deviceId, "root_certificate_pem" to certificate)
        val code = abi.vanta_open(BookmarkSdkView.of(settings.toString().encodeToByteArray()), table, callback, null)
        if (code != 0) throw sdkError(code)
        val client = try { reply.await() } finally { Reference.reachabilityFence(callback) }
        return Session(abi, client, table)
    }

    internal class Session(private val abi: BookmarkSdkAbi, private val client: Pointer,
                           private val callbackTable: BookmarkSdkHost) : CoreSession {
        private val pending = ConcurrentHashMap.newKeySet<BookmarkSdkDone>()

        private suspend fun invoke(method: String, params: JSONObject? = null): String = complete { callback ->
            val request = json("method" to method, "params" to params).toString().encodeToByteArray()
            abi.vanta_submit(client, BookmarkSdkView.of(request), callback, null)
        }

        private suspend fun complete(submit: (BookmarkSdkDone) -> Int): String {
            val reply = CompletableDeferred<String>()
            lateinit var callback: BookmarkSdkDone
            callback = BookmarkSdkDone { _, code, value ->
                if (code == 0) reply.complete(value.text()) else reply.completeExceptionally(sdkError(code))
                pending.remove(callback)
            }
            pending.add(callback)
            val code = submit(callback)
            if (code != 0) {
                pending.remove(callback)
                throw sdkError(code)
            }
            return reply.await()
        }

        private fun lifecycle(method: String, params: JSONObject) {
            runBlocking(Dispatchers.IO) { invoke(method, params) }
        }

        private fun deviceInfo(device: DeviceInfo) = json("device_id" to device.deviceId, "platform" to "android")

        override suspend fun loginPassword(account: String, password: String, device: DeviceInfo) =
            JSONObject(invoke("login_password", json("account" to account, "password" to password,
                "device_info" to deviceInfo(device)))).auth()

        override suspend fun loginOtp(target: String, code: String, device: DeviceInfo): AuthSession =
            error("The bookmark fixture uses password authentication")
        override suspend fun logout(clearLocalData: Boolean) {
            invoke("logout", json("clear_local_data" to clearLocalData))
        }
        override suspend fun listProfiles(): List<ProfileSummary> = JSONArray(invoke("list_profiles")).let { items ->
            List(items.length()) { items.getJSONObject(it).profile() }
        }

        override suspend fun getProfile(id: String): ProfileRuntimeConfig =
            JSONObject(invoke("get_profile_payload", json("profile_id" to id))).let { result ->
                ProfileRuntimeConfig(result.getJSONObject("profile").profile(), result.getString("fingerprint_json"),
                    result.optJSONObject("proxy")?.proxy())
            }

        suspend fun saveProfile(request: UpsertProfileReq): ProfileSummary {
            val proxy = request.proxy?.let {
                json("scheme" to it.scheme.name.lowercase(), "host" to it.host, "port" to it.port.toInt(),
                    "username" to it.username, "password" to it.password)
            }
            val data = json("id" to request.id, "name" to request.name, "fingerprint_json" to request.fingerprintJson,
                "bookmark_sync_mode" to request.bookmarkSyncMode.name.lowercase(), "proxy" to proxy)
            return JSONObject(invoke("save_profile", json("req" to data))).profile()
        }
        override fun setAppForeground(foreground: Boolean) = lifecycle("set_app_foreground", json("foreground" to foreground))
        override fun notifyNetworkChanged(online: Boolean) = lifecycle("notify_network_changed", json("online" to online))
        override fun setBookmarkScope(scopeId: String) = lifecycle("set_bookmark_scope", json("scope_id" to scopeId))
        override suspend fun shutdown() {
            try { complete { abi.vanta_close(client, it, null) } } finally { Reference.reachabilityFence(callbackTable) }
        }

        override val bookmarks = object : BookmarkPort {
            override suspend fun getBookmarkTree(scopeId: String) =
                JSONArray(invoke("get_bookmark_tree", json("scope_id" to scopeId))).nodes()
            override suspend fun getSyncStatus(scopeId: String) =
                JSONObject(invoke("get_sync_status", json("scope_id" to scopeId))).status()
            override suspend fun enqueueLocalOps(scopeId: String, ops: List<BookmarkPatchOp>) {
                invoke("enqueue_local_ops", json("scope_id" to scopeId, "ops" to JSONArray(ops.map { it.encode() })))
            }
            override suspend fun triggerSyncNow(scopeId: String): SyncResult {
                val result = JSONObject(invoke("trigger_sync_now", json("scope_id" to scopeId)))
                return SyncResult(result.getInt("pulled_count").toUInt(), result.getInt("pushed_count").toUInt(),
                    result.getInt("conflicts_resolved").toUInt(), result.getLong("new_version"))
            }
        }
    }
}
