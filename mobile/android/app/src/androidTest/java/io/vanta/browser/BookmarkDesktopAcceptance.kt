package io.vanta.browser

import android.app.UiAutomation
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.TextView
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Test
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.SyncPhase

/** Driven by tests/bookmarks.py with a disposable real Go backend and desktop Chromium. */
class BookmarkDesktopAcceptance {
    private val runner = InstrumentationRegistry.getInstrumentation()
    private val app = runner.targetContext.applicationContext as VantaApplication
    private val lifecycle get() = ActivityLifecycleMonitorRegistry.getInstance()
    private val accessibility by lazy { runner.getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES) }

    @Test
    fun crossDeviceBookmarks() = runBlocking {
        val token = requireNotNull(InstrumentationRegistry.getArguments().getString("vantaBookmarkRun"))
        require(token.matches(Regex("[0-9a-f]{24}")))
        val receipt = File(app.filesDir, "bookmark-acceptance/$token")
        val config = JSONObject(File(receipt, "config.json").readText())
        val jobs = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val host = CoreHost(receipt, AndroidCredentials(app), ChromiumProfileWindow(AndroidChromiumTransport(app)),
            jobs, connector = BookmarkAcceptanceConnector(config.getString("ca")))
        val normal = withContext(Dispatchers.Main) { app.replaceInactiveHost(host) }
        var activity: MainActivity? = null
        try {
            mark(receipt, "launch")
            activity = await("the Android host Activity") { mainActivity(Stage.RESUMED) }
            host.notifyNetworkChanged(true)
            host.connect(config.getString("origin"))
            val session = host.loginPassword(config.getString("account"), config.getString("password"))
            val first = withTimeout(35_000) { host.bookmarkBar.state.first { it.projection.bar != null && it.projection.other != null } }
            val bar = checkNotNull(first.projection.bar).nodeUuid
            val other = checkNotNull(first.projection.other).nodeUuid
            val folders = config.getBoolean("seeded_folders")
            check(first.projection.childrenOf(bar).isNotEmpty() && first.projection.childrenOf(other).isNotEmpty())
            tap("管理书签")
            tap("其他书签")
            if (folders) uiNode("Fixture group 0001")
            tap("返回根目录")
            tap("书签栏")
            if (folders) uiNode("Fixture group 0000")
            tap("关闭")
            mark(receipt, "ready", JSONObject().put("bar", bar).put("other", other).put("user", session.userId))

            val desktop = config.getString("desktop_title")
            await("the desktop edit in Android's quick links") {
                withContext(Dispatchers.Main) { activity.window.decorView.textVisible(desktop).takeIf { it } }
            }
            check(host.bookmarkBar.state.value.projection.quickLinks.any { it.title == desktop && it.parentUuid == bar })
            mark(receipt, "desktop_received")

            // Fill the real management panel before arming the online latency measurement.
            tap("管理书签")
            tap("其他书签")
            tap("添加书签")
            input("名称", config.getString("android_title"))
            input("HTTP 或 HTTPS 地址", "https://bookmark-fixture.example.invalid/android")
            val save = uiNode("保存")
            mark(receipt, "android_armed")
            waitFor(receipt, "write_android")
            check(save.performAction(AccessibilityNodeInfo.ACTION_CLICK))
            val android = config.getString("android_title")
            await("Android's edit in the correct permanent root") {
                host.bookmarkBar.state.value.projection.childrenOf(other).find { it.title == android }
            }
            tap("关闭")
            mark(receipt, "android_saved")

            waitFor(receipt, "go_background")
            await("Android Activity onStop") { mainActivity(Stage.STOPPED) }
            mark(receipt, "background")
            waitFor(receipt, "background_change_committed")
            val missed = config.getString("background_title")
            check(host.bookmarkBar.state.value.projection.childrenOf(bar).none { it.title == missed })
            mark(receipt, "background_verified")
            await("a fresh foreground Activity") { mainActivity(Stage.RESUMED) }
            await("automatic foreground catch-up") {
                host.bookmarkBar.state.value.projection.childrenOf(bar).find { it.title == missed }
            }
            mark(receipt, "caught_up")

            waitFor(receipt, "offline")
            host.notifyNetworkChanged(false)
            val offline = config.getString("offline_title")
            host.bookmarkBar.add(bar, offline, "https://bookmark-fixture.example.invalid/offline")
            val pending = withTimeout(12_000) { host.bookmarkBar.state.first {
                it.pendingCount == 1u && it.status?.phase == SyncPhase.OFFLINE_PENDING
            } }
            check(pending.projection.quickLinks.any { it.title == offline })
            mark(receipt, "offline_saved", JSONObject().put("pending", pending.pendingCount.toInt()))
            waitFor(receipt, "network_restored")
            host.notifyNetworkChanged(true)
            val final = withTimeout(25_000) { host.bookmarkBar.state.first {
                it.pendingCount == 0u && it.status?.phase == SyncPhase.SYNCED
            } }
            mark(receipt, "replayed", JSONObject().put("rows", orderedRows(final.projection)))
            waitFor(receipt, "finish")
        } finally {
            withContext(NonCancellable) {
                if (host.state.value.auth is AuthState.Active) runCatching { host.logout(clearLocalData = true) }
                host.disconnect()
                withContext(Dispatchers.Main) { activity?.finish() }
                await("the acceptance Activity to close") {
                    withContext(Dispatchers.Main) { (activity?.isDestroyed != false).takeIf { it } }
                }
                withContext(Dispatchers.Main) { app.replaceInactiveHost(normal) }
                jobs.cancel()
            }
        }
    }

    private suspend fun mainActivity(stage: Stage): MainActivity? = withContext(Dispatchers.Main) {
        lifecycle.getActivitiesInStage(stage).filterIsInstance<MainActivity>().singleOrNull()
    }

    private fun orderedRows(projection: BookmarkProjection): JSONArray {
        val rows = JSONArray()
        listOf(checkNotNull(projection.bar), checkNotNull(projection.other)).forEachIndexed { rootIndex, root ->
            val pending = ArrayDeque<Pair<Int, BookmarkNodeDto>>()
            projection.childrenOf(root.nodeUuid).asReversed().forEach { pending.addLast(rootIndex to it) }
            while (pending.isNotEmpty()) {
                val (parent, node) = pending.removeLast()
                val index = rows.length() + 2
                rows.put(JSONArray().put(parent).put(node.title).put(node.url ?: JSONObject.NULL))
                projection.childrenOf(node.nodeUuid).asReversed().forEach { pending.addLast(index to it) }
            }
        }
        return rows
    }

    private fun View.textVisible(text: String): Boolean = isShown && when (this) {
        is TextView -> this.text.toString() == text
        is ViewGroup -> (0 until childCount).any { getChildAt(it).textVisible(text) }
        else -> false
    }

    private suspend fun uiNode(text: String): AccessibilityNodeInfo = await("Android control '$text'") {
        accessibility.rootInActiveWindow?.findAccessibilityNodeInfosByText(text)?.firstOrNull {
            it.isVisibleToUser && it.text?.toString() == text
        }
    }

    private suspend fun tap(text: String) {
        var node: AccessibilityNodeInfo? = uiNode(text)
        while (node != null && !node.isClickable) node = node.parent
        check(node != null && node.performAction(AccessibilityNodeInfo.ACTION_CLICK)) { "Could not tap '$text'" }
    }

    private suspend fun input(hint: String, value: String) {
        val entry = await("editable Android control '$hint'") {
            val root = accessibility.rootInActiveWindow ?: return@await null
            val queue = ArrayDeque<AccessibilityNodeInfo>().apply { add(root) }
            while (queue.isNotEmpty()) {
                val node = queue.removeFirst()
                if (node.isVisibleToUser && node.isEditable && node.hintText?.toString() == hint) return@await node
                for (i in 0 until node.childCount) node.getChild(i)?.let(queue::addLast)
            }
            null
        }
        check(entry.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, value)
        }))
    }

    private suspend fun <T : Any> await(description: String, read: suspend () -> T?): T {
        repeat(1300) {
            read()?.let { return it }
            delay(25)
        }
        error("Timed out waiting for $description")
    }

    private suspend fun waitFor(directory: File, name: String) {
        await("fixture signal $name") { File(directory, "$name.json").isFile.takeIf { it } }
    }

    private fun mark(directory: File, name: String, data: JSONObject = JSONObject()) {
        val temporary = File(directory, "$name.next")
        temporary.writeText(data.toString())
        check(temporary.renameTo(File(directory, "$name.json")))
    }
}
