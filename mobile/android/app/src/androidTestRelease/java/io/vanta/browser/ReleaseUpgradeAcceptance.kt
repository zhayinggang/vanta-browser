package io.vanta.browser

import android.content.Context
import android.content.pm.ApplicationInfo
import android.database.sqlite.SQLiteDatabase
import android.os.Bundle
import android.os.Process
import android.system.Os
import android.util.Base64
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Test
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.UpsertProfileReq

class ReleaseUpgradeAcceptance {
    @Test
    fun upgradePhase() = runBlocking {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val args = InstrumentationRegistry.getArguments()
        val phase = checkNotNull(args.getString("vantaPhase"))
        check(phase in setOf("prepare", "queue", "retained", "reconnect"))
        fun stage(step: String) {
            instrumentation.sendStatus(0, Bundle().apply { putString("vantaUpgradeStep", step) })
        }
        check(context.packageName == "io.vanta.browser.upgrade" && context.applicationInfo.uid == Process.myUid())
        check(context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE == 0)
        val version = context.packageManager.getPackageInfo(context.packageName, 0)
        check(version.longVersionCode == args.getString("vantaVersion")?.toLongOrNull())
        val port = checkNotNull(args.getString("vantaPort")?.toIntOrNull())
        check(port in 1..65535)
        val origin = "https://127.0.0.1:$port"
        val certificate = Base64.decode(args.getString("vantaCa"), Base64.DEFAULT).decodeToString()
        val preferences = context.getSharedPreferences("connection", Context.MODE_PRIVATE)
        if (phase == "prepare") {
            check(!preferences.contains("apiOrigin"))
            check(preferences.edit().putString("apiOrigin", origin).commit())
        }
        check(preferences.getString("apiOrigin", null) == origin) { "The saved server origin changed" }

        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val window = SingleWindow()
        val storage = AndroidCredentials(context)
        val openedSecrets = ConcurrentHashMap<String, String>()
        val observedStorage = object : SecureStorageProvider by storage {
            override fun getSecret(key: String) = storage.getSecret(key)?.also {
                openedSecrets[sha256(key)] = sha256(it)
            }
        }
        // Only the fixture client trusts the ephemeral local Go server.
        val connector = BookmarkAcceptanceConnector(certificate)
        lateinit var session: BookmarkAcceptanceConnector.Session
        lateinit var database: File
        val host = CoreHost(context.filesDir, observedStorage, window, scope, connector = CoreConnector { config, vault, events, network ->
            database = File(config.databasePath)
            connector.open(config, vault, events, network).also { session = it }
        })

        try {
            val online = phase == "prepare" || phase == "reconnect"
            host.setForeground(true)
            host.notifyNetworkChanged(online)
            stage("open_sdk")
            host.connect(checkNotNull(preferences.getString("apiOrigin", null)))
            if (phase == "prepare") {
                host.loginPassword(checkNotNull(args.getString("vantaAccount")),
                    checkNotNull(args.getString("vantaPassword")))
                createProfiles(session)
            }
            stage("restore_session")
            val auth = withTimeout(25_000) {
                host.state.mapNotNull { (it.auth as? AuthState.Active)?.session }.first()
            }
            stage("load_profiles")
            val profiles = host.listProfiles().sortedBy { it.id }
            check(profiles.size == 2 && profiles.map { it.bookmarkSyncMode }.toSet().size == 2)
            val isolated = profiles.single { it.bookmarkSyncMode == BookmarkSyncMode.PROFILE_ISOLATED }.id
            val record = JSONObject()
                .put("version", version.longVersionCode).put("uid", Process.myUid())
                .put("first_install", version.firstInstallTime).put("last_update", version.lastUpdateTime)
                .put("origin", sha256(origin)).put("session", sha256("${auth.userId}\n${auth.sessionId}"))
                .put("profiles", sha256(JSONArray(profiles.map { listOf(it.id, it.name, it.bookmarkSyncMode.name) }).toString()))
                .put("profile_count", profiles.size).put("isolated_scope", isolated)
            if (online) {
                record.put("runtime_profiles", checkRuntime(host, window, profiles))
            }
            record.put("profile_dirs", profileDirectories(context, origin, auth.userId, profiles))
            val drafts = drafts(isolated)
            if (phase == "queue") {
                queueDrafts(host, session, scope, drafts, isolated, ::stage)
            }
            stage("check_persisted_data")
            if (phase == "queue" || phase == "retained") {
                val credentials = sealedCredentials(context)
                check(credentials.keys == openedSecrets.keys) { "The SDK did not decrypt every saved credential" }
                record.put("credential_count", credentials.size)
                    .put("credential_ciphertexts", sha256(JSONObject(credentials).toString()))
                    .put("decrypted_credentials", sha256(JSONObject(openedSecrets.toSortedMap()).toString()))
            }
            if (phase != "prepare") record.put("edits", readDrafts(session, drafts))

            stage("close_sdk")
            host.disconnect()
            // Inspect the durable queue after Rust closes its SQLite connections.
            stage("read_outbox")
            val outbox = readOutbox(database)
            if (phase == "queue" || phase == "retained") {
                check(outbox.length() == drafts.size) { "Some offline edits are missing from the persisted queue" }
                record.put("outbox", sha256(outbox.toString()))
            } else {
                check(outbox.length() == 0) { "The SDK still has unsent edits after syncing both scopes" }
            }
            record.put("queued", outbox.length())
            instrumentation.sendStatus(0, Bundle().apply { putString("vantaUpgradeReceipt", record.toString()) })
        } finally {
            try {
                host.disconnect()
            } finally {
                scope.cancel()
            }
        }
    }

    private suspend fun createProfiles(session: BookmarkAcceptanceConnector.Session) {
        for ((mode, timezone) in TIMEZONES) {
            val fingerprint = JSONObject().put("schema_version", 1).put("timezone", timezone)
            session.saveProfile(UpsertProfileReq(id = null, name = "Upgrade ${mode.name}", bookmarkSyncMode = mode,
                fingerprintJson = fingerprint.toString(), proxy = null))
        }
    }

    private suspend fun checkRuntime(host: CoreHost, window: SingleWindow, profiles: List<ProfileSummary>): String {
        val runtime = profiles.map { profile ->
            check(host.selectProfile(profile.id)) { "The saved environment could not be selected" }
            val active = checkNotNull(window.active)
            check(active.profileId == profile.id && active.directory.isDirectory)
            val fingerprint = JSONObject(active.fingerprintJson)
            check(fingerprint.getString("timezone") == TIMEZONES.getValue(profile.bookmarkSyncMode))
            val bookmarkScope = if (profile.bookmarkSyncMode == BookmarkSyncMode.PROFILE_ISOLATED) {
                profile.id
            } else {
                BookmarkBar.ACCOUNT_SCOPE
            }
            withTimeout(30_000) {
                host.bookmarkBar.state.first {
                    it.scopeId == bookmarkScope && it.projection.hasRoots && it.status?.pendingCount == 0u
                }
            }
            listOf(profile.id, active.scope, active.fingerprintJson)
        }
        return sha256(JSONArray(runtime).toString())
    }

    private fun profileDirectories(context: Context, origin: String, account: String, profiles: List<ProfileSummary>): String {
        val root = context.filesDir.resolve("profiles/${sha256(origin)}/$account")
        return sha256(JSONArray(profiles.map { profile ->
            val dir = root.resolve(profile.id)
            check(dir.isDirectory) { "A private profile directory is missing" }
            listOf(profile.id, Os.stat(dir.path).st_ino)
        }).toString())
    }

    private suspend fun queueDrafts(host: CoreHost, session: BookmarkAcceptanceConnector.Session, scope: CoroutineScope,
                                    drafts: List<Draft>, isolated: String, stage: (String) -> Unit) {
        stage("queue_shared_bookmarks")
        enqueueDrafts(host.bookmarkBar, drafts.filter { it.scope == BookmarkBar.ACCOUNT_SCOPE })
        // The runtime payload requires network. The isolated tree is already
        // cached. Bind its scope on the real SDK before using the cached tree.
        stage("bind_isolated_bookmarks")
        session.setBookmarkScope(isolated)
        val isolatedBar = BookmarkBar(scope).apply { bind(1, isolated, session.bookmarks) }
        try {
            stage("queue_isolated_bookmarks")
            enqueueDrafts(isolatedBar, drafts.filter { it.scope == isolated })
        } finally {
            isolatedBar.unbind()
            session.setBookmarkScope(BookmarkBar.ACCOUNT_SCOPE)
        }
    }

    private suspend fun enqueueDrafts(bar: BookmarkBar, drafts: List<Draft>) {
        for (draft in drafts) {
            withTimeout(20_000) {
                val state = bar.state.first { it.projection.hasRoots }
                bar.add(draft.parent(state.projection), draft.title, draft.url)
            }
        }
    }

    private suspend fun readDrafts(session: BookmarkAcceptanceConnector.Session, drafts: List<Draft>): JSONArray {
        val result = JSONArray()
        for ((scope, scopedDrafts) in drafts.groupBy { it.scope }) {
            session.setBookmarkScope(scope)
            val tree = BookmarkProjection(session.bookmarks.getBookmarkTree(scope))
            for (draft in scopedDrafts) {
                val parent = draft.parent(tree)
                val saved = tree.childrenOf(parent).single { it.title == draft.title && it.url == draft.url }
                result.put(JSONObject().put("scope_id", scope).put("node_uuid", saved.nodeUuid)
                    .put("parent_uuid", parent).put("title", saved.title).put("url", saved.url).put("rank_key", saved.rankKey))
            }
        }
        return result
    }

    private fun readOutbox(database: File): JSONArray = SQLiteDatabase.openDatabase(database.path, null,
        SQLiteDatabase.OPEN_READONLY).use { connection ->
        connection.rawQuery("SELECT seq, account, scope, payload, batch_id, queued_at_ms, server_rejected FROM outbox ORDER BY seq",
            null).use { cursor ->
            JSONArray().apply {
                while (cursor.moveToNext()) {
                    put(JSONArray(List(cursor.columnCount) { cursor.getString(it) ?: JSONObject.NULL }))
                }
            }
        }
    }

    private fun sealedCredentials(context: Context): Map<String, String> {
        val root = context.noBackupFilesDir.resolve("sdk-credentials")
        val files = checkNotNull(root.listFiles { file -> file.isFile && file.extension == "bin" })
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        check(files.size >= 3) { "The session index, session credential, or device identity was not saved" }
        return files.associate { file ->
            val id = file.nameWithoutExtension
            val key = checkNotNull(keyStore.getKey("vanta.sdk.credential.v1.$id", null))
            check(key.encoded == null) { "A credential key was exportable" }
            id to sha256(file.readBytes())
        }.toSortedMap()
    }

    private data class Draft(val scope: String, val onBar: Boolean, val title: String, val url: String) {
        fun parent(tree: BookmarkProjection) = checkNotNull(if (onBar) tree.bar else tree.other).nodeUuid
    }

    private fun drafts(isolated: String) = listOf(
        Draft(BookmarkBar.ACCOUNT_SCOPE, true, "Upgrade toolbar", "https://upgrade.example.invalid/toolbar"),
        Draft(BookmarkBar.ACCOUNT_SCOPE, false, "Upgrade other", "https://upgrade.example.invalid/other"),
        Draft(isolated, true, "Upgrade isolated", "https://upgrade.example.invalid/isolated"),
    )

    private fun sha256(value: String) = sha256(value.encodeToByteArray())
    private fun sha256(value: ByteArray) = MessageDigest.getInstance("SHA-256").digest(value).joinToString("") { "%02x".format(it) }

    private companion object {
        val TIMEZONES = mapOf(BookmarkSyncMode.ACCOUNT_SHARED to "Asia/Shanghai", BookmarkSyncMode.PROFILE_ISOLATED to "Europe/London")
    }
}
