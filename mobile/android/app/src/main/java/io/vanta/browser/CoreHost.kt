package io.vanta.browser

import uniffi.vanta_core.CoreClient
import uniffi.vanta_core.NetworkStateProvider
import uniffi.vanta_core.SdkConfig
import uniffi.vanta_core.SecureStorageProvider
import uniffi.vanta_core.SyncEventListener
import uniffi.vanta_core.`init` as openCore

/** Implemented by the app process. Marshal UI callbacks to Android's main looper. */
interface CoreHost : SecureStorageProvider, SyncEventListener, NetworkStateProvider

suspend fun connectCore(config: SdkConfig, host: CoreHost): CoreClient =
    openCore(config, host, host, host)
