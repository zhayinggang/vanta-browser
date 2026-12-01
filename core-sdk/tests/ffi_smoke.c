#include "vanta_core.h"
#include <assert.h>
#include <stddef.h>
#include <string.h>
int main(void) {
    uint8_t mid[16], left[16], right[16];
    assert(vanta_core_abi_version() == 1);
    assert(vanta_core_rank_between(NULL, NULL, mid) == VANTA_OK);
    assert(vanta_core_rank_between(NULL, mid, left) == VANTA_OK);
    assert(vanta_core_rank_between(mid, NULL, right) == VANTA_OK);
    assert(memcmp(left, mid, 16) < 0 && memcmp(mid, right, 16) < 0);
    memcpy(left, right, 16);
    assert(vanta_core_rank_between(mid, mid, right) == VANTA_VERSION_CONFLICT);
    assert(memcmp(left, right, 16) == 0);
    assert(vanta_core_rank_between(NULL, NULL, NULL) == VANTA_INVALID_ARGUMENT);
    return 0;
}
