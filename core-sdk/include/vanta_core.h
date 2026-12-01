#ifndef VANTA_CORE_H
#define VANTA_CORE_H
#include <stdint.h>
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
};
uint32_t vanta_core_abi_version(void);
/* Inputs are 16 ASCII bytes or NULL for an open bound. Output is 16 bytes, no NUL. */
int32_t vanta_core_rank_between(const uint8_t *left, const uint8_t *right, uint8_t out[16]);
#ifdef __cplusplus
}
#endif
#endif
