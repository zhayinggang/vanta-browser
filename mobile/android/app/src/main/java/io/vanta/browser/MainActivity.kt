package io.vanta.browser

import android.app.Activity
import android.app.AlertDialog
import android.app.Application
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.ScrollView
import android.widget.TextView
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkNodeDto
import uniffi.vanta_core.NodeType
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SyncPhase

class VantaApplication : Application() {
    private val jobs = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    internal lateinit var host: CoreHost
        private set
    private var foregroundOwner: Any? = null

    override fun onCreate() {
        super.onCreate()
        val window = ChromiumProfileWindow(AndroidChromiumTransport(this))
        host = CoreHost(filesDir, AndroidCredentials(this), window, jobs)
        val connectivity = getSystemService(ConnectivityManager::class.java)
        fun updateNetwork() {
            jobs.launch {
                val current = connectivity.getNetworkCapabilities(connectivity.activeNetwork)
                val online = current?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true
                runCatching { host.notifyNetworkChanged(online) }
            }
        }
        connectivity.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = updateNetwork()
            override fun onLost(network: Network) = updateNetwork()
            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) = updateNetwork()
        })
        updateNetwork()
    }

    internal fun foreground(owner: Any, visible: Boolean) {
        if (visible) {
            foregroundOwner = owner
        } else {
            if (foregroundOwner !== owner) return
            foregroundOwner = null
        }
        jobs.launch { runCatching { host.setForeground(visible) } }
    }

    // The instrumentation fixture needs a private API certificate and an
    // isolated SDK database while exercising this Activity's real lifecycle.
    internal fun replaceInactiveHost(replacement: CoreHost): CoreHost {
        check(foregroundOwner == null)
        return host.also { host = replacement }
    }
}

class MainActivity : Activity() {
    private val applicationHost get() = application as VantaApplication
    private val host get() = applicationHost.host
    private val jobs = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val windowToken = Any()
    private val preferences by lazy { getSharedPreferences("connection", Context.MODE_PRIVATE) }
    private lateinit var content: LinearLayout
    private lateinit var message: TextView
    private var quickLinks: LinearLayout? = null
    private var syncStatus: TextView? = null
    private var sessionKey: String? = null
    private var renderedConnection: String? = null
    private var renderedRevoked = false
    private var showingBookmarks: AlertDialog? = null
    private var updateOpenFolder: ((BookmarkState) -> Unit)? = null
    private var bookmarkEditor: AlertDialog? = null
    private var busy = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val root = column()
        root.setOnApplyWindowInsetsListener { view, insets ->
            @Suppress("DEPRECATION")
            if (Build.VERSION.SDK_INT >= 30) {
                val space = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                view.setPadding(space.left + dp(16), space.top + dp(8), space.right + dp(16), space.bottom + dp(8))
            } else {
                view.setPadding(
                    insets.systemWindowInsetLeft + dp(16), insets.systemWindowInsetTop + dp(8),
                    insets.systemWindowInsetRight + dp(16), insets.systemWindowInsetBottom + dp(8),
                )
            }
            insets
        }
        val scroll = ScrollView(this)
        val layout = column()
        content = column()
        message = TextView(this)
        layout.addView(content)
        layout.addView(message)
        scroll.addView(layout)
        root.addView(scroll)
        setContentView(root)
        root.requestApplyInsets()
        renderHost(force = true)
        jobs.launch { host.state.collect { renderHost() } }
        jobs.launch { host.bookmarkBar.state.collect { renderBookmarks(it) } }

        val previous = preferences.getString("apiOrigin", null)
        if (previous != null && host.state.value.origin == null) launchAction {
            host.connect(previous)
        }
    }

    override fun onStart() {
        super.onStart()
        applicationHost.foreground(windowToken, true)
    }

    override fun onStop() {
        applicationHost.foreground(windowToken, false)
        super.onStop()
    }

    override fun onDestroy() {
        showingBookmarks?.dismiss()
        bookmarkEditor?.dismiss()
        jobs.cancel()
        super.onDestroy()
    }

    private fun renderHost(force: Boolean = false) {
        val info = host.state.value
        val active = (info.auth as? AuthState.Active)?.session
        val key = active?.let { "${it.userId}/${it.sessionId}" }
        val revoked = info.auth == AuthState.Revoked
        if (!force && key == sessionKey && info.origin == renderedConnection && revoked == renderedRevoked) return
        showingBookmarks?.dismiss()
        bookmarkEditor?.dismiss()
        sessionKey = key
        renderedConnection = info.origin
        renderedRevoked = revoked
        quickLinks = null
        syncStatus = null
        content.removeAllViews()
        content.addView(TextView(this).apply { text = "Vanta"; textSize = 26f })
        if (active == null) renderSignIn(info.origin, revoked) else renderAccount()
    }

    private fun renderSignIn(connected: String?, revoked: Boolean) {
        if (revoked) content.addView(TextView(this).apply { text = "设备会话已失效，请重新登录。" })
        val origin = field("HTTPS API 地址", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        origin.setText(connected ?: preferences.getString("apiOrigin", ""))
        origin.isEnabled = connected == null
        content.addView(origin)
        val account = field("账号或验证码接收地址")
        val credential = field("密码或验证码", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
        credential.isSaveEnabled = false
        credential.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        credential.imeOptions = credential.imeOptions or android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        content.addView(account)
        content.addView(credential)
        fun signIn(otp: Boolean) {
            if (busy) return
            val input = credential.text.toString()
            credential.text.clear()
            launchAction {
                if (host.state.value.origin == null) {
                    host.connect(origin.text.toString())
                    preferences.edit().putString("apiOrigin", host.state.value.origin).apply()
                }
                if (otp) host.loginOtp(account.text.toString(), input)
                else host.loginPassword(account.text.toString(), input)
            }
        }
        content.addView(button("密码登录") { signIn(false) })
        content.addView(button("验证码登录") { signIn(true) })
        if (connected != null) content.addView(button("更换服务源") {
            launchAction {
                host.disconnect()
                preferences.edit().remove("apiOrigin").apply()
                renderHost(force = true)
            }
        })
    }

    private fun renderAccount() {
        val environment = TextView(this).apply { text = host.state.value.profile?.name ?: "账号共享书签" }
        content.addView(environment)
        content.addView(button("切换环境") {
            launchAction {
                val entries = host.listProfiles()
                if (entries.isEmpty()) {
                    message.text = "暂无可用环境。"
                } else {
                    AlertDialog.Builder(this@MainActivity).setTitle("环境").setItems(
                        entries.map { it.name }.toTypedArray(),
                    ) { _, index ->
                        val selected = entries[index]
                        launchAction {
                            try {
                                if (host.selectProfile(selected.id)) message.text = "已在 Chromium 中打开环境。"
                            } finally {
                                environment.text = host.state.value.profile?.name ?: "账号共享书签"
                            }
                        }
                    }.show()
                }
            }
        })
        content.addView(TextView(this).apply { text = "书签栏"; textSize = 18f })
        val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        quickLinks = row
        content.addView(HorizontalScrollView(this).apply { addView(row) })
        syncStatus = TextView(this).also(content::addView)
        content.addView(button("管理书签") { showBookmarkFolder(null) })
        content.addView(button("立即同步") { launchAction { host.bookmarkBar.syncNow() } })
        content.addView(button("退出登录") { launchAction { host.logout() } })
        renderBookmarks(host.bookmarkBar.state.value)
    }

    private fun renderBookmarks(state: BookmarkState) {
        // Full folders remain available in the manager with ListView recycling.
        quickLinks?.let { row ->
            row.removeAllViews()
            state.generation?.let { generation ->
                state.projection.quickLinks.take(12).forEach { node ->
                    row.addView(button(node.title) { openLink(generation, node.nodeUuid) })
                }
            }
        }
        val status = state.status
        syncStatus?.text = when {
            state.syncing -> "同步中"
            state.problem == BookmarkProblem.OFFLINE || status?.phase == SyncPhase.OFFLINE_PENDING -> "离线待同步"
            state.problem != null || status?.phase == SyncPhase.FAILED -> "同步异常，可立即重试"
            status?.phase == SyncPhase.SYNCING -> "同步中"
            status?.phase == SyncPhase.SYNCED -> "已同步"
            else -> "等待书签同步"
        } + " · 待上传 ${state.pendingCount}"
        updateOpenFolder?.invoke(state)
    }

    private fun showBookmarkFolder(parent: BookmarkNodeDto?) {
        val generation = host.bookmarkBar.state.value.generation ?: return
        var nodes = emptyList<BookmarkNodeDto>()
        val area = column()
        val rows = ArrayAdapter<String>(this, android.R.layout.simple_list_item_1)
        val emptyRoots = TextView(this).apply { text = "联网后将同步两个永久根。" }
        area.addView(emptyRoots)
        val list = ListView(this).apply {
            adapter = rows
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(320))
            setOnItemClickListener { _, _, index, _ ->
                if (generation != host.bookmarkBar.state.value.generation) return@setOnItemClickListener
                val node = nodes.getOrNull(index) ?: return@setOnItemClickListener
                if (node.nodeType == NodeType.FOLDER) {
                    showingBookmarks?.dismiss()
                    showBookmarkFolder(node)
                } else {
                    openLink(generation, node.nodeUuid)
                }
            }
            if (parent != null) setOnItemLongClickListener { _, _, index, _ ->
                if (generation == host.bookmarkBar.state.value.generation) {
                    nodes.getOrNull(index)?.let { bookmarkActions(generation, parent, it) }
                }
                true
            }
        }
        area.addView(list)
        if (parent != null) {
            area.addView(button("添加书签") { editBookmark(generation, parent, null, folder = false) })
            area.addView(button("新建文件夹") { editBookmark(generation, parent, null, folder = true) })
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle(parent?.title ?: "管理书签")
            .setView(area)
            .setNegativeButton("关闭", null)
            .apply {
                if (parent != null) setNeutralButton("返回根目录") { _, _ -> showBookmarkFolder(null) }
            }
            .show()
        showingBookmarks = dialog
        updateOpenFolder = update@{ latest ->
            val projection = latest.projection
            if (generation != latest.generation || (parent != null && projection.node(parent.nodeUuid) == null)) {
                bookmarkEditor?.dismiss()
                dialog.dismiss()
                return@update
            }
            val bar = projection.bar
            nodes = if (parent == null) listOfNotNull(bar, projection.other) else projection.childrenOf(parent.nodeUuid)
            emptyRoots.visibility = if (parent == null && nodes.isEmpty()) View.VISIBLE else View.GONE
            rows.setNotifyOnChange(false)
            rows.clear()
            rows.addAll(nodes.map { node ->
                if (parent != null) node.title else if (node.nodeUuid == bar?.nodeUuid) "书签栏" else "其他书签"
            })
            rows.notifyDataSetChanged()
        }
        dialog.setOnDismissListener {
            if (showingBookmarks === dialog) {
                showingBookmarks = null
                updateOpenFolder = null
            }
        }
        updateOpenFolder?.invoke(host.bookmarkBar.state.value)
    }

    private fun bookmarkActions(generation: Long, parent: BookmarkNodeDto, node: BookmarkNodeDto) {
        bookmarkEditor = AlertDialog.Builder(this).setTitle(node.title).setItems(arrayOf("编辑", "删除")) { _, index ->
            if (index == 0) editBookmark(generation, parent, node, folder = node.nodeType == NodeType.FOLDER)
            else bookmarkEditor = AlertDialog.Builder(this).setTitle("删除书签？")
                .setNegativeButton("取消", null)
                .setPositiveButton("删除") { _, _ ->
                    saveBookmarkChange(generation) { host.bookmarkBar.remove(node.nodeUuid) }
                }
                .show()
        }.show()
    }

    private fun editBookmark(generation: Long, parent: BookmarkNodeDto, node: BookmarkNodeDto?, folder: Boolean) {
        if (generation != host.bookmarkBar.state.value.generation) return
        val form = column().apply { setPadding(dp(20), 0, dp(20), 0) }
        val title = field("名称").apply { setText(node?.title.orEmpty()) }
        val address = field("HTTP 或 HTTPS 地址").apply { setText(node?.url.orEmpty()) }
        form.addView(title)
        if (!folder) form.addView(address)
        bookmarkEditor = AlertDialog.Builder(this).setTitle(if (node == null) "新建" else "编辑")
            .setView(form)
            .setNegativeButton("取消", null)
            .setPositiveButton("保存") { _, _ ->
                saveBookmarkChange(generation) {
                    val url = if (folder) null else address.text.toString()
                    if (node == null) host.bookmarkBar.add(parent.nodeUuid, title.text.toString(), url)
                    else host.bookmarkBar.update(node.nodeUuid, title.text.toString(), url)
                }
            }.show()
    }

    private fun saveBookmarkChange(generation: Long, change: suspend () -> Unit) {
        launchAction {
            if (generation != host.bookmarkBar.state.value.generation) return@launchAction
            change()
        }
    }

    private fun openLink(generation: Long, nodeUuid: String) {
        launchAction {
            try {
                host.openBookmark(generation, nodeUuid)
            } catch (_: SdkException.NotReady) {
                message.text = "请先选择 Chromium 环境。"
            }
        }
    }

    private fun launchAction(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        message.text = ""
        jobs.launch {
            try {
                action()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                message.text = when (error) {
                    is SdkException.NetworkOffline -> "网络不可用。"
                    is SdkException.Unauthorized -> "请重新登录。"
                    is SdkException.CryptoException -> "系统安全库不可用。"
                    is IllegalArgumentException, is SdkException.InvalidArgument -> "请检查输入。"
                    else -> "操作未完成，可重试。"
                }
            } catch (_: LinkageError) {
                message.text = "当前设备无法加载 ARM64 SDK。"
            } finally {
                busy = false
            }
        }
    }

    private fun dp(size: Int): Int = (size * resources.displayMetrics.density).toInt()
    private fun column() = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    private fun button(title: String, action: () -> Unit) = Button(this).apply {
        text = title
        setOnClickListener { action() }
    }
    private fun field(label: String, kind: Int = InputType.TYPE_CLASS_TEXT) = EditText(this).apply {
        hint = label
        inputType = kind
        setSingleLine()
    }
}
