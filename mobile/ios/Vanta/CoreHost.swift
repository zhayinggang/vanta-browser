import VantaCore

/// Implement the three generated host protocols in the application process.
public protocol CoreHost: SecureStorageProvider, SyncEventListener, NetworkStateProvider {}

public func connectCore(config: SdkConfig, host: any CoreHost) async throws -> CoreClient {
    try await VantaCore.`init`(config: config, storage: host, listener: host, network: host)
}
