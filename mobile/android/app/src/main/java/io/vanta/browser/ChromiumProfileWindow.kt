package io.vanta.browser

import android.content.ComponentName
import android.content.ContentProviderClient
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.pm.PermissionInfo
import android.net.Uri
import android.os.Bundle
import android.os.RemoteException
import java.util.Locale
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import uniffi.vanta_core.SdkException

internal interface ChromiumTransport {
    suspend fun call(method: String, parameters: Bundle, allowBootstrap: Boolean = false): Boolean
    fun launch()
    fun openLink(address: String) { throw SdkException.Unavailable() }
}

internal class ChromiumProfileWindow(
    private val transport: ChromiumTransport,
    private val hostEpoch: String = UUID.randomUUID().toString(),
) : ProfileWindow {
    override suspend fun attach(binding: WindowBinding): Boolean =
        transport.call("activate", request(binding.generation).apply {
            putString("scope", binding.scope)
            binding.proxy?.let { proxy ->
                putString("proxyScheme", proxy.scheme.name.lowercase(Locale.ROOT))
                putString("proxyHost", proxy.host)
                putInt("proxyPort", proxy.port.toInt())
                proxy.username?.let { putString("proxyUsername", it) }
                proxy.password?.let { putString("proxyPassword", it) }
            }
        }, allowBootstrap = true)

    override suspend fun detach(generation: Long, allowBootstrap: Boolean) {
        transport.call("deactivate", request(generation), allowBootstrap)
    }

    override fun launch() = transport.launch()
    override fun openLink(address: String) = transport.openLink(address)

    private fun request(generation: Long) = Bundle().apply {
        putString("hostEpoch", hostEpoch)
        putLong("generation", generation)
    }
}

internal class AndroidChromiumTransport(
    context: Context,
    private val browserPackage: String = "org.chromium.chrome",
) : ChromiumTransport {
    private val app = context.applicationContext
    private val authority = "$browserPackage.vanta.profile"
    private val uri = Uri.parse("content://$authority")

    override suspend fun call(method: String, parameters: Bundle, allowBootstrap: Boolean): Boolean {
        val provider = checked {
            requireTrustedProvider()
            if (allowBootstrap && isStopped()) null else acquireProvider()
        } ?: (if (allowBootstrap) bootstrapProvider() else null) ?: throw SdkException.Unavailable()

        return checked {
            provider.use {
                currentCoroutineContext().ensureActive()
                // Pin a provider connection before sending proxy credentials.
                requireTrustedProvider()
                val reply = it.call(method, null, parameters) ?: throw SdkException.Unavailable()
                reply.getBoolean("accepted", false)
            }
        }
    }

    private fun acquireProvider(): ContentProviderClient? =
        app.contentResolver.acquireUnstableContentProviderClient(uri)

    private fun isStopped(): Boolean =
        app.packageManager.getApplicationInfo(browserPackage, 0).flags and ApplicationInfo.FLAG_STOPPED != 0

    private suspend fun bootstrapProvider(): ContentProviderClient? {
        currentCoroutineContext().ensureActive()
        checked {
            requireTrustedProvider()
            val component = ComponentName(browserPackage, BOOTSTRAP_ACTIVITY)
            val activity = app.packageManager.getActivityInfo(component, 0)
            if (!activity.exported || activity.permission != PERMISSION) throw SdkException.Unavailable()
            // Start just the signed control process before opening any browsing profile.
            app.startActivity(Intent().setComponent(component).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        repeat(BOOTSTRAP_ATTEMPTS) {
            delay(BOOTSTRAP_INTERVAL_MS)
            val provider = checked {
                if (isStopped()) null else {
                    requireTrustedProvider()
                    acquireProvider()
                }
            }
            if (provider != null) return provider
        }
        return null
    }

    override fun launch() = checked {
        requireTrustedProvider()
        val component = app.packageManager.getLaunchIntentForPackage(browserPackage)?.component
        if (component?.packageName != browserPackage) throw SdkException.Unavailable()
        app.startActivity(Intent(Intent.ACTION_MAIN)
            .addCategory(Intent.CATEGORY_LAUNCHER)
            .setComponent(component)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    override fun openLink(address: String) = checked {
        requireTrustedProvider()
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(address))
            .addCategory(Intent.CATEGORY_BROWSABLE)
            .setPackage(browserPackage)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        app.startActivity(intent)
    }

    private fun requireTrustedProvider() {
        val packages = app.packageManager
        val provider = packages.resolveContentProvider(authority, 0)
        if (provider?.packageName != browserPackage || !provider.exported ||
            provider.readPermission != PERMISSION || provider.writePermission != PERMISSION ||
            packages.checkSignatures(app.packageName, browserPackage) != PackageManager.SIGNATURE_MATCH ||
            app.checkSelfPermission(PERMISSION) != PackageManager.PERMISSION_GRANTED ||
            packages.getPermissionInfo(PERMISSION, 0).protection != PermissionInfo.PROTECTION_SIGNATURE
        ) {
            throw SdkException.Unavailable()
        }
    }

    private inline fun <T> checked(operation: () -> T): T = try {
        operation()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (_: RuntimeException) {
        throw SdkException.Unavailable()
    } catch (_: RemoteException) {
        throw SdkException.Unavailable()
    } catch (_: PackageManager.NameNotFoundException) {
        throw SdkException.Unavailable()
    }

    private companion object {
        const val PERMISSION = "io.vanta.browser.permission.CHROMIUM_CONTROL"
        const val BOOTSTRAP_ACTIVITY = "org.chromium.chrome.browser.base.VantaAndroidProfileControl\$BootstrapActivity"
        const val BOOTSTRAP_ATTEMPTS = 40
        const val BOOTSTRAP_INTERVAL_MS = 100L
    }
}
