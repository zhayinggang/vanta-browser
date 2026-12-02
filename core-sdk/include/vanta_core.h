#ifndef VANTA_CORE_H
#define VANTA_CORE_H
#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define VANTA_CALL __cdecl
#else
#define VANTA_CALL
#endif
#ifdef __cplusplus
extern "C" {
#endif
enum vanta_status {
    VANTA_OK = 0,
    VANTA_NETWORK_OFFLINE = 1,
    VANTA_HTTP_TIMEOUT = 2,
    VANTA_UNAUTHORIZED = 3,
    VANTA_REFRESH_TOKEN_REVOKED = 4,
    VANTA_VERSION_CONFLICT = 5,
    VANTA_STORAGE_IO_ERROR = 6,
    VANTA_CRYPTO_ERROR = 7,
    VANTA_INVALID_ARGUMENT = 8,
    VANTA_NOT_READY = 9,
    VANTA_CLOSED = 10,
    VANTA_INTERNAL = 11,
    VANTA_SNAPSHOT_REQUIRED = 12,
    VANTA_INVALID_TREE = 13,
    VANTA_UNAVAILABLE = 14,
    VANTA_FORBIDDEN = 15,
    VANTA_NOT_FOUND = 16,
    VANTA_ALREADY_EXISTS = 17,
    VANTA_CANCELLED = 18,
};
uint32_t VANTA_CALL vanta_core_abi_version(void);
/* Inputs are 16 ASCII bytes or NULL for an open bound. Output is 16 bytes, no NUL. */
int32_t VANTA_CALL vanta_core_rank_between(const uint8_t *left, const uint8_t *right, uint8_t out[16]);

typedef struct VantaClient VantaClient;
typedef struct { const uint8_t *ptr; size_t len; } VantaView;
typedef struct { uint8_t *ptr; size_t len; } VantaBuffer;
typedef void (VANTA_CALL *VantaDone)(void *ctx, int32_t code, VantaView result);
typedef void (VANTA_CALL *VantaOpened)(void *ctx, int32_t code, VantaClient *client);

/*
 * Set abi_version to 1 and struct_size to sizeof(VantaHostV1). A larger
 * struct is accepted. All hooks except on_event are required. Hooks run on
 * SDK threads and must be thread-safe. Keep ctx alive until drained returns
 * or a failed opened callback returns. Hooks may run during asynchronous open.
 * get_secret uses {NULL,0} for a missing value. A successful non-NULL value
 * stays valid through release_secret, which is called exactly once.
 * set_secret copies the borrowed bytes into the platform credential store
 * before returning. Return VANTA_OK on success and an error code on failure.
 * is_online returns 0 or 1. on_event receives borrowed UTF-8 JSON.
 */
typedef struct {
    uint32_t abi_version, struct_size;
    void *ctx;
    int32_t (VANTA_CALL *get_secret)(void *ctx, VantaView key, VantaView *value);
    void (VANTA_CALL *release_secret)(void *ctx, VantaView value);
    int32_t (VANTA_CALL *set_secret)(void *ctx, VantaView key, VantaView value);
    int32_t (VANTA_CALL *delete_secret)(void *ctx, VantaView key);
    uint8_t (VANTA_CALL *is_online)(void *ctx);
    void (VANTA_CALL *on_event)(void *ctx, VantaView event_json);
} VantaHostV1;

/*
 * VANTA_OK means accepted and exactly one callback follows on an SDK
 * thread. A synchronous error means no callback. Pointer and JSON shape
 * errors are synchronous. SDK validation and I/O failures complete through
 * the callback. Initialize callback contexts before calling. Open copies
 * the host table and config before returning. Config JSON has api_origin (HTTPS),
 * database_path (absolute), device_id, and optional root_certificate_pem.
 * opened transfers one owned client on success. Errors return a NULL client.
 */
int32_t VANTA_CALL vanta_open(VantaView config_json, const VantaHostV1 *host,
                             VantaOpened opened, void *ctx);

/*
 * Requests use UTF-8 {"method":"snake_case","params":{...}} with the SDK
 * field names. Methods without parameters also accept omitted/null params.
 *   {"method":"get_valid_access_token"}
 *   {"method":"logout","params":{"clear_local_data":false}}
 *   {"method":"enqueue_local_ops","params":{"scope_id":"<uuid>","ops":[]}}
 *
 * Requests are copied before returning. Success returns JSON, including
 * "null" for void. Errors return {NULL,0}. Result and event views have no
 * terminator and are valid only during the callback. Copy a view to keep it.
 * Credentials and runtime proxy data are for the trusted native host only.
 * Event names are auth_state_changed (state), bookmarks_applied (scope_id,
 * delta), and sync_status_changed (status). Auth state has kind signed_out,
 * active (with session), or revoked.
 */
int32_t VANTA_CALL vanta_submit(VantaClient *client, VantaView request_json,
                               VantaDone done, void *ctx);
int32_t VANTA_CALL vanta_submit_cancellable(VantaClient *client, VantaView request_json,
                                           VantaDone done, void *ctx, uint64_t *request_id);

/*
 * A successful cancel makes this request complete with VANTA_CANCELLED.
 * Requests already completing, cancelled, or unknown return VANTA_NOT_FOUND.
 * Cancellation does not undo a committed write or a shared token rotation.
 */
int32_t VANTA_CALL vanta_cancel(VantaClient *client, uint64_t request_id);

/*
 * Serialize handle use with close. On VANTA_OK close consumes the handle.
 * Stop using it as soon as close is accepted. Pending requests complete
 * before drained. Requests interrupted by close complete with VANTA_CLOSED.
 * No other callbacks occur after drained begins. Call close once and never
 * block inside a callback waiting for another callback or close.
 */
int32_t VANTA_CALL vanta_close(VantaClient *client, VantaDone drained, void *ctx);

/*
 * Copy a borrowed view into a zero-initialized output buffer. Use the SDK
 * release function on the same buffer, which clears its fields and accepts
 * a zero-initialized buffer or NULL. Keep the allocation fields unmodified.
 */
int32_t VANTA_CALL vanta_buffer_copy(VantaView source, VantaBuffer *out);
void VANTA_CALL vanta_buffer_free(VantaBuffer *buffer);
#ifdef __cplusplus
}
#endif
#endif
