package io.vanta.browser

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.PermissionInfo
import android.net.Uri
import android.os.Bundle
import android.os.RemoteException
import java.util.Locale
import java.util.UUID
import uniffi.vanta_core.SdkException

internal interface ChromiumTransport {
    fun call(method: String, parameters: Bundle): Boolean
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
        })

    override suspend fun detach(generation: Long) {
        transport.call("deactivate", request(generation))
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

    override fun call(method: String, parameters: Bundle): Boolean = checked {
        requireTrustedProvider()
        val resolver = app.contentResolver
        val provider = resolver.acquireUnstableContentProviderClient(uri) ?: throw SdkException.Unavailable()
        provider.use {
            // Pin a provider connection before sending proxy credentials.
            requireTrustedProvider()
            val reply = provider.call(method, null, parameters) ?: throw SdkException.Unavailable()
            reply.getBoolean("accepted", false)
        }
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
    } catch (_: RuntimeException) {
        throw SdkException.Unavailable()
    } catch (_: RemoteException) {
        throw SdkException.Unavailable()
    } catch (_: PackageManager.NameNotFoundException) {
        throw SdkException.Unavailable()
    }

    private companion object {
        const val PERMISSION = "io.vanta.browser.permission.CHROMIUM_CONTROL"
    }
}
