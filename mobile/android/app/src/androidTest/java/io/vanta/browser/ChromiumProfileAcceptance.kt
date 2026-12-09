package io.vanta.browser

import android.app.UiAutomation
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.vanta_core.AuthSession
import uniffi.vanta_core.AuthState
import uniffi.vanta_core.BookmarkSyncMode
import uniffi.vanta_core.ProfileRuntimeConfig
import uniffi.vanta_core.ProfileSummary
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.ProxyScheme

/** Opt-in device test for a locally signed, side-by-side Chromium build and loopback proxy. */
class ChromiumProfileAcceptance {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext

    @get:Rule
    val files = TemporaryFolder.builder().parentFolder(context.cacheDir).assureDeletion().build()

    @Test
    fun enterDocumentSearchQuery() = runBlocking {
        val query = requireNotNull(InstrumentationRegistry.getArguments().getString("vantaQuery"))
        require(query.matches(Regex("[0-9]{12}")))
        val automation = instrumentation.getUiAutomation(
            UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES,
        )
        withTimeout(8_000) {
            while (true) {
                val root = automation.rootInActiveWindow
                val packageName = root?.packageName?.toString()
                if (root != null && packageName != null && packageName.endsWith(".documentsui")) {
                    val field = root.findAccessibilityNodeInfosByViewId("$packageName:id/search_src_text")
                        .singleOrNull { it.isEditable && it.isVisibleToUser }
                    if (field != null) {
                        assertTrue(field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
                            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, query)
                        }))
                        return@withTimeout
                    }
                }
                delay(100)
            }
        }
    }

    @Test
    fun selectThroughHost() = runBlocking {
        val arguments = InstrumentationRegistry.getArguments()
        val label = requireNotNull(arguments.getString("vantaProfile"))
        val lease = context.getSharedPreferences("chromium-acceptance-lease", Context.MODE_PRIVATE)
        val endpoint = AndroidChromiumTransport(context, "org.chromium.chrome.vantaaccept")
        val transport = object : ChromiumTransport {
            override suspend fun call(method: String, parameters: Bundle, allowBootstrap: Boolean): Boolean {
                reportStage("binder_${method}_started")
                return endpoint.call(method, parameters, allowBootstrap).also { accepted ->
                    reportStage(if (accepted) "binder_${method}_accepted" else "binder_${method}_rejected")
                }
            }

            override fun launch() {
                reportStage("browser_launch_started")
                endpoint.launch()
                reportStage("browser_launch_dispatched")
            }
        }
        if (label == "stop") {
            val epoch = requireNotNull(lease.getString("epoch", null))
            val generation = lease.getLong("generation", 0)
            assertTrue(generation > 0)
            assertTrue(withContext(Dispatchers.IO) {
                transport.call("deactivate", Bundle().apply {
                    putString("hostEpoch", epoch)
                    putLong("generation", generation)
                })
            })
            assertTrue(lease.edit().clear().commit())
            return@runBlocking
        }
        require(label == "a" || label == "b")
        val port = arguments.getString("vantaProxyPort")?.toUShortOrNull()
        require(port != null && port > 0u)
        val profileId = if (label == "a") PROFILE_A else PROFILE_B
        val runtime = ProfileRuntimeConfig(
            ProfileSummary(profileId, "Architecture fixture $label", BookmarkSyncMode.PROFILE_ISOLATED),
            "{}",
            ProxyConfig(ProxyScheme.HTTP, "127.0.0.1", port, "vanta-fixture-$label", "test-proxy-password-$label"),
        )
        val epoch = UUID.randomUUID().toString()
        val browser = ChromiumProfileWindow(transport, epoch)
        var accepted: WindowBinding? = null
        val window = object : ProfileWindow by browser {
            override suspend fun attach(binding: WindowBinding): Boolean =
                browser.attach(binding).also { if (it) accepted = binding }
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val connector = CoreConnector { _, _, listener, _ ->
            CoreHostDeviceTest.FixtureSession(listener, SESSION) { id ->
                assertEquals(profileId, id)
                runtime
            }
        }
        val host = CoreHost(files.root, AndroidCredentials(context), window, scope, connector = connector)
        var foreground: MainActivity? = null
        var retain = false
        try {
            reportStage("host_activity_requested")
            foreground = openForegroundHost()
            reportStage("host_activity_resumed")
            withTimeout(30_000) {
                host.connect("https://chromium-architecture-fixture.invalid")
                host.setForeground(true)
                host.loginPassword("architecture-fixture.invalid", UUID.randomUUID().toString())
                host.state.first { it.auth is AuthState.Active }
                reportStage("host_profile_selection_started")
                assertTrue(host.selectProfile(profileId))
                assertEquals(profileId, host.state.value.profile?.id)
                val binding = requireNotNull(accepted)
                assertTrue(lease.edit().putString("epoch", epoch).putLong("generation", binding.generation).commit())
                reportStage("profile_ready", binding.scope)
                retain = true
            }
        } finally {
            try {
                if (!retain) host.disconnect()
            } finally {
                scope.cancel()
                withContext(Dispatchers.Main.immediate) { foreground?.finish() }
            }
        }
    }

    private suspend fun openForegroundHost(): MainActivity = withTimeout(15_000) {
        withContext(Dispatchers.Main.immediate) {
            val launch = Intent(context, MainActivity::class.java).addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK,
            )
            context.startActivity(launch)
        }
        var activity: MainActivity? = null
        while (activity == null) {
            activity = withContext(Dispatchers.Main.immediate) {
                ActivityLifecycleMonitorRegistry.getInstance().getActivitiesInStage(Stage.RESUMED)
                    .filterIsInstance<MainActivity>().singleOrNull()
            }
            if (activity == null) delay(100)
        }
        activity
    }

    private fun reportStage(name: String, scope: String? = null) {
        instrumentation.sendStatus(2, Bundle().apply {
            putString("vantaStage", name)
            scope?.let { putString("vantaScope", it) }
        })
    }

    private companion object {
        const val PROFILE_A = "51000000-0000-4000-8000-000000000001"
        const val PROFILE_B = "51000000-0000-4000-8000-000000000002"
        val SESSION = AuthSession(
            "51000000-0000-4000-8000-000000000003",
            "51000000-0000-4000-8000-000000000004",
            0,
        )
    }
}
