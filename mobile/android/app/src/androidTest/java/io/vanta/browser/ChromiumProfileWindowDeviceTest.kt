package io.vanta.browser

import android.os.Bundle
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.vanta_core.ProxyConfig
import uniffi.vanta_core.ProxyScheme
import uniffi.vanta_core.SdkException

class ChromiumProfileWindowDeviceTest {
    @Test
    fun activationSendsSecretsOnlyInItsBinderBundle() = runBlocking {
        val calls = mutableListOf<Pair<String, Bundle>>()
        val bootstrapRequests = mutableListOf<Boolean>()
        var launches = 0
        val wire = object : ChromiumTransport {
            override suspend fun call(method: String, parameters: Bundle, allowBootstrap: Boolean): Boolean {
                calls.add(method to Bundle(parameters))
                bootstrapRequests.add(allowBootstrap)
                return true
            }
            override fun launch() { launches++ }
        }
        val epoch = UUID.randomUUID().toString()
        val state = ChromiumProfileWindow(wire, epoch)
        val scope = "a".repeat(64)
        val profileId = UUID.randomUUID().toString()
        val proxySecret = UUID.randomUUID().toString()
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(context.cacheDir, "unused-profile")

        assertTrue(state.attach(WindowBinding(
            4, scope, profileId, directory, "{}",
            ProxyConfig(ProxyScheme.SOCKS5, "127.0.0.1", 1080u, "device-fixture", proxySecret),
        )))
        val (activationMethod, activation) = calls.single()
        assertEquals(0, launches)
        assertEquals("activate", activationMethod)
        assertEquals(setOf(
            "hostEpoch", "generation", "scope", "proxyScheme", "proxyHost", "proxyPort", "proxyUsername", "proxyPassword",
        ), activation.keySet())
        assertEquals(scope, activation.getString("scope"))
        assertEquals(epoch, activation.getString("hostEpoch"))
        assertEquals(4L, activation.getLong("generation"))
        assertEquals("socks5", activation.getString("proxyScheme"))
        assertEquals("127.0.0.1", activation.getString("proxyHost"))
        assertEquals(1080, activation.getInt("proxyPort"))
        assertEquals("device-fixture", activation.getString("proxyUsername"))
        assertTrue(proxySecret == activation.getString("proxyPassword"))

        state.launch()
        assertEquals(1, launches)
        state.detach(4)
        val (retirementMethod, retirement) = calls.last()
        assertEquals("deactivate", retirementMethod)
        assertEquals(setOf("hostEpoch", "generation"), retirement.keySet())
        assertEquals(epoch, retirement.getString("hostEpoch"))
        assertEquals(4L, retirement.getLong("generation"))

        assertTrue(state.attach(WindowBinding(5, scope, profileId, directory, "{}", null)))
        assertEquals(setOf("hostEpoch", "generation", "scope"), calls.last().second.keySet())
        state.detach(5, allowBootstrap = true)
        assertEquals(listOf(true, false, true, true), bootstrapRequests)
    }

    @Test
    fun realPackageWithoutProtectedAuthorityCannotReceiveOrLaunch() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val wire = AndroidChromiumTransport(context, context.packageName)
        val error = runCatching { wire.call("activate", Bundle(), allowBootstrap = true) }.exceptionOrNull()
        assertTrue(error is SdkException.Unavailable)
        assertThrows(SdkException.Unavailable::class.java) { wire.launch() }
    }
}
