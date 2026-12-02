#define _POSIX_C_SOURCE 200809L
#include "vanta_core.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#define HOST_PLATFORM "windows"
static SRWLOCK mutex = SRWLOCK_INIT;
static CONDITION_VARIABLE changed = CONDITION_VARIABLE_INIT;
static void enter(void) { AcquireSRWLockExclusive(&mutex); }
static void leave(void) { ReleaseSRWLockExclusive(&mutex); }
static void wake(void) { WakeAllConditionVariable(&changed); }
static void wait_changed(void) {
    assert(SleepConditionVariableSRW(&changed, &mutex, 8000, 0));
}
#else
#include <pthread.h>
#include <time.h>
#define HOST_PLATFORM "macos"
static pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;
static void enter(void) { assert(pthread_mutex_lock(&mutex) == 0); }
static void leave(void) { assert(pthread_mutex_unlock(&mutex) == 0); }
static void wake(void) { assert(pthread_cond_broadcast(&changed) == 0); }
static void wait_changed(void) {
    struct timespec deadline;
    assert(clock_gettime(CLOCK_REALTIME, &deadline) == 0);
    deadline.tv_sec += 8;
    assert(pthread_cond_timedwait(&changed, &mutex, &deadline) == 0);
}
#endif

#define DEVICE "10000000-0000-4000-8000-000000000001"
#define SCOPE "20000000-0000-4000-8000-000000000001"
#define BAR "20000000-0000-4000-8000-000000000002"
#define OTHER "20000000-0000-4000-8000-000000000003"
#define BOOKMARK "20000000-0000-4000-8000-000000000004"
#define SCOPE_FIELD "\"scope_id\":\"" SCOPE "\""
#define NODE_TAIL ",\"is_deleted\":false,\"version\":0,\"created_at_ms\":0,\"updated_at_ms\":0}"
static const char access_token[] = "{\"method\":\"get_valid_access_token\",\"params\":{}}";
static const char tree[] = "{\"method\":\"get_bookmark_tree\",\"params\":{" SCOPE_FIELD "}}";

typedef struct {
    char key[256];
    uint8_t *bytes;
    size_t len;
} Secret;

typedef struct {
    Secret entries[4];
    int borrowed, released;
} Vault;

typedef struct {
    Vault *vault;
    int alive, online, hold_auth, auth_entered, auth_left, signed_out, applied, status;
} Host;

typedef struct {
    int calls, code, hold;
    VantaClient *client;
    VantaBuffer copy;
    Host *closing;
} Completion;

static int copied_results, freed_results;

static VantaView view(const char *text) {
    VantaView value = {(const uint8_t *)text, strlen(text)};
    return value;
}

static int contains(VantaView value, const char *substring) {
    size_t width = strlen(substring);
    for (size_t i = 0; width <= value.len && i <= value.len - width; ++i) {
        if (memcmp(value.ptr + i, substring, width) == 0) return 1;
    }
    return 0;
}

static void wait_for(const int *count, int minimum) {
    enter();
    while (*count < minimum) wait_changed();
    leave();
}

static uint8_t *duplicate(VantaView bytes) {
    uint8_t *copy = malloc(bytes.len);
    assert(copy && bytes.len);
    memcpy(copy, bytes.ptr, bytes.len);
    return copy;
}

static Secret *secret(Vault *vault, VantaView key, int create) {
    Secret *unused = NULL;
    assert(key.len < sizeof(vault->entries[0].key));
    for (size_t i = 0; i < sizeof(vault->entries) / sizeof(vault->entries[0]); ++i) {
        Secret *entry = &vault->entries[i];
        if (!entry->bytes) unused = entry;
        else if (strlen(entry->key) == key.len && memcmp(entry->key, key.ptr, key.len) == 0)
            return entry;
    }
    if (!create) return NULL;
    assert(unused);
    memcpy(unused->key, key.ptr, key.len);
    unused->key[key.len] = '\0';
    return unused;
}

static int32_t get_secret(void *ctx, VantaView key, VantaView *value) {
    Host *host = ctx;
    enter();
    assert(host->alive && value->ptr == NULL && value->len == 0);
    Secret *entry = secret(host->vault, key, 0);
    if (entry) {
        VantaView stored = {entry->bytes, entry->len};
        value->ptr = duplicate(stored);
        value->len = stored.len;
        ++host->vault->borrowed;
    }
    leave();
    return VANTA_OK;
}

static void release_secret(void *ctx, VantaView value) {
    Host *host = ctx;
    enter();
    assert(host->alive && value.ptr && value.len);
    free((void *)value.ptr);
    ++host->vault->released;
    leave();
}

static int32_t set_secret(void *ctx, VantaView key, VantaView value) {
    Host *host = ctx;
    enter();
    assert(host->alive);
    Secret *entry = secret(host->vault, key, 1);
    free(entry->bytes);
    entry->bytes = duplicate(value);
    entry->len = value.len;
    leave();
    return VANTA_OK;
}

static int32_t delete_secret(void *ctx, VantaView key) {
    Host *host = ctx;
    enter();
    assert(host->alive);
    Secret *entry = secret(host->vault, key, 0);
    if (entry) {
        free(entry->bytes);
        entry->bytes = NULL;
        entry->len = 0;
    }
    leave();
    return VANTA_OK;
}

static uint8_t is_online(void *ctx) {
    Host *host = ctx;
    enter();
    assert(host->alive);
    uint8_t online = (uint8_t)host->online;
    leave();
    return online;
}

static void event(void *ctx, VantaView payload) {
    Host *host = ctx;
    enter();
    assert(host->alive);
    if (contains(payload, "\"kind\":\"active\"")) {
        assert(contains(payload, "\"event\":\"auth_state_changed\""));
        assert(!contains(payload, "ffi-refresh"));
        ++host->auth_entered;
        wake();
        while (host->hold_auth) wait_changed();
        ++host->auth_left;
    } else if (contains(payload, "\"kind\":\"signed_out\"")) {
        ++host->signed_out;
    } else if (contains(payload, "\"event\":\"bookmarks_applied\"")) {
        assert(contains(payload, SCOPE) && contains(payload, "from the C host"));
        ++host->applied;
    } else if (contains(payload, "\"event\":\"sync_status_changed\"")) {
        ++host->status;
    } else {
        assert(0 && "unexpected host event");
    }
    wake();
    leave();
}

static void opened(void *ctx, int32_t code, VantaClient *client) {
    Completion *result = ctx;
    enter();
    assert(result->calls == 0 && ((code == VANTA_OK) == (client != NULL)));
    result->client = client;
    result->code = code;
    ++result->calls;
    wake();
    leave();
}

static void done(void *ctx, int32_t code, VantaView payload) {
    Completion *result = ctx;
    enter();
    assert(result->calls == 0);
    result->code = code;
    if (code == VANTA_OK) {
        assert(payload.ptr && payload.len);
        assert(vanta_buffer_copy(payload, &result->copy) == VANTA_OK);
        assert(result->copy.ptr != payload.ptr && result->copy.len == payload.len);
        ++copied_results;
    } else {
        assert(payload.ptr == NULL && payload.len == 0);
    }
    if (result->closing) {
        assert(!result->closing->hold_auth &&
               result->closing->auth_entered == result->closing->auth_left);
        result->closing->alive = 0;
    }
    ++result->calls;
    wake();
    while (result->hold) wait_changed();
    leave();
}

static void expect_done(Completion *result, int code, const char *content) {
    wait_for(&result->calls, 1);
    enter();
    assert(result->code == code);
    if (content) {
        VantaView payload = {result->copy.ptr, result->copy.len};
        assert(contains(payload, content));
    }
    if (result->copy.ptr) ++freed_results;
    vanta_buffer_free(&result->copy);
    assert(result->copy.ptr == NULL && result->copy.len == 0);
    vanta_buffer_free(&result->copy);
    leave();
}

static void call(VantaClient *client, const char *request, int code, const char *content) {
    Completion result = {0};
    assert(vanta_submit(client, view(request), done, &result) == VANTA_OK);
    expect_done(&result, code, content);
}

static VantaHostV1 hooks(Host *host) {
    VantaHostV1 result = {1, (uint32_t)sizeof(VantaHostV1), host, get_secret, release_secret,
                          set_secret, delete_secret, is_online, event};
    return result;
}

static VantaClient *open_client(const char *config, Host *host) {
    struct { VantaHostV1 v1; uint64_t extra; } table = {hooks(host), 0};
    table.v1.struct_size = (uint32_t)sizeof(table);
    Completion result = {0};
    VantaView input = view(config);
    uint8_t *copy = duplicate(input);
    input.ptr = copy;
    assert(vanta_open(input, &table.v1, opened, &result) == VANTA_OK);
    memset(&table, 0, sizeof(table));
    memset(copy, 0, input.len);
    free(copy);
    wait_for(&result.calls, 1);
    assert(result.code == VANTA_OK && result.client);
    return result.client;
}

static void allow_auth_events(Host *host) {
    enter();
    host->hold_auth = 0;
    wake();
    leave();
}

static void test_rank(void) {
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
}

int main(void) {
    char config[16384];
    size_t config_len = fread(config, 1, sizeof(config) - 1, stdin);
    assert(config_len > 0 && feof(stdin) && !ferror(stdin));
    config[config_len] = '\0';
    test_rank();
    VantaBuffer direct = {0};
    VantaView invalid_view = {NULL, 1};
    assert(vanta_buffer_copy(invalid_view, &direct) == VANTA_INVALID_ARGUMENT);
    assert(vanta_buffer_copy(view("first"), &direct) == VANTA_OK);
    assert(vanta_buffer_copy(view("second"), &direct) == VANTA_INVALID_ARGUMENT);
    assert(direct.len == 5 && memcmp(direct.ptr, "first", direct.len) == 0);
    vanta_buffer_free(&direct);
    assert(direct.ptr == NULL && direct.len == 0);
    Vault vault = {0};
    Host first = {.vault = &vault, .alive = 1, .online = 1, .hold_auth = 1};
    VantaHostV1 bad = hooks(&first);
    Completion rejected = {0};
    bad.struct_size = 8;
    assert(vanta_open(view(config), &bad, opened, &rejected) == VANTA_INVALID_ARGUMENT);
    VantaHostV1 good = hooks(&first);
    assert(vanta_open(view("!"), &good, opened, &rejected) == VANTA_INVALID_ARGUMENT);
    assert(rejected.calls == 0);
    assert(vanta_open(view("{\"api_origin\":\"http://localhost\",\"database_path\":\"/invalid\","
                           "\"device_id\":\"" DEVICE "\"}"), &good, opened, &rejected) == VANTA_OK);
    wait_for(&rejected.calls, 1);
    assert(rejected.code == VANTA_INVALID_ARGUMENT && rejected.client == NULL);

    VantaClient *client = open_client(config, &first);
    assert(vanta_close(client, NULL, NULL) == VANTA_INVALID_ARGUMENT);
    assert(vanta_submit(client, view("{\"method\":\"login_password\"}"), done, &rejected)
           == VANTA_INVALID_ARGUMENT);
    assert(vanta_submit(client, view(access_token), NULL, NULL) == VANTA_INVALID_ARGUMENT);
    assert(vanta_cancel(client, UINT64_MAX) == VANTA_NOT_FOUND);
    assert(rejected.calls == 1);
    call(client, access_token, VANTA_UNAUTHORIZED, NULL);
    call(client, "{\"method\":\"login_otp\",\"params\":{\"target\":\"ffi-user\",\"code\":\"12\","
                 "\"device_info\":{\"device_id\":\"" DEVICE "\",\"platform\":\"" HOST_PLATFORM "\"}}}",
         VANTA_INVALID_ARGUMENT, NULL);
    call(client, "{\"method\":\"set_app_foreground\",\"params\":{\"foreground\":false}}", 0, "null");

    char login[] = "{\"method\":\"login_password\",\"params\":{\"account\":\"ffi-user\","
                   "\"password\":\"ffi-password\",\"device_info\":{\"device_id\":\"" DEVICE
                   "\",\"platform\":\"" HOST_PLATFORM "\"}}}";
    Completion authenticated = {0};
    assert(vanta_submit(client, view(login), done, &authenticated) == VANTA_OK);
    memset(login, 0, sizeof(login));
    wait_for(&first.auth_entered, 1);

    Completion cancelled = {0};
    uint64_t request_id = 0;
    assert(vanta_submit_cancellable(client, view(access_token), done, &cancelled, &request_id) == 0);
    assert(request_id != 0 && vanta_cancel(client, request_id) == VANTA_OK);
    assert(vanta_cancel(client, request_id) == VANTA_NOT_FOUND);
    expect_done(&cancelled, VANTA_CANCELLED, NULL);
    allow_auth_events(&first);
    expect_done(&authenticated, VANTA_OK, "\"session_id\"");
    call(client, access_token, VANTA_OK, "\"ffi-access-2\"");

    call(client, "{\"method\":\"notify_network_changed\",\"params\":{\"online\":false}}", 0, "null");
    call(client, "{\"method\":\"set_app_foreground\",\"params\":{\"foreground\":true}}", 0, "null");
    call(client, "{\"method\":\"set_bookmark_scope\",\"params\":{" SCOPE_FIELD "}}", 0, "null");
    call(client, "{\"method\":\"stage_initial_bookmarks\",\"params\":{" SCOPE_FIELD ",\"local_tree\":["
                 "{\"node_uuid\":\"" BAR "\",\"parent_uuid\":null,\"root_kind\":\"bookmark_bar\","
                 "\"node_type\":\"folder\",\"title\":\"Bar\",\"url\":null,\"rank_key\":\"1000000000000000\""
                 NODE_TAIL ",{\"node_uuid\":\"" OTHER "\",\"parent_uuid\":null,\"root_kind\":\"other\","
                 "\"node_type\":\"folder\",\"title\":\"Other\",\"url\":null,\"rank_key\":\"2000000000000000\""
                 NODE_TAIL ",{\"node_uuid\":\"" BOOKMARK "\",\"parent_uuid\":\"" BAR
                 "\",\"root_kind\":null,\"node_type\":\"url\",\"title\":\"local\","
                 "\"url\":\"https://example.invalid\",\"rank_key\":\"1000000000000000\"" NODE_TAIL "]}}",
         VANTA_OK, "true");
    call(client, "{\"method\":\"enqueue_local_ops\",\"params\":{" SCOPE_FIELD ",\"ops\":["
                 "{\"op\":\"update\",\"node_uuid\":\"" BOOKMARK "\",\"title\":\"from the C host\","
                 "\"url\":\"https://example.invalid\"}]}}", VANTA_OK, "null");
    wait_for(&first.applied, 1);
    wait_for(&first.status, 1);

    Completion delivering = {.hold = 1};
    assert(vanta_submit(client, view(tree), done, &delivering) == VANTA_OK);
    wait_for(&delivering.calls, 1);
    Completion drained = {.closing = &first};
    assert(vanta_close(client, done, &drained) == VANTA_OK);
    enter();
    assert(drained.calls == 0);
    delivering.hold = 0;
    wake();
    leave();
    expect_done(&delivering, VANTA_OK, "from the C host");
    expect_done(&drained, VANTA_OK, "null");

    Host second = {.vault = &vault, .alive = 1, .hold_auth = 1};
    client = open_client(config, &second);
    wait_for(&second.auth_entered, 1);
    Completion interrupted = {0};
    Completion drained_again = {.closing = &second};
    assert(vanta_submit(client, view(access_token), done, &interrupted) == VANTA_OK);
    assert(vanta_close(client, done, &drained_again) == VANTA_OK);
    expect_done(&interrupted, VANTA_CLOSED, NULL);
    allow_auth_events(&second);
    expect_done(&drained_again, VANTA_OK, "null");

    Host third = {.vault = &vault, .alive = 1};
    client = open_client(config, &third);
    call(client, access_token, VANTA_OK, "\"ffi-access-2\"");
    call(client, tree, VANTA_OK, "from the C host");
    call(client, "{\"method\":\"set_app_foreground\",\"params\":{\"foreground\":false}}", 0, "null");
    call(client, "{\"method\":\"notify_network_changed\",\"params\":{\"online\":true}}", 0, "null");
    call(client, "{\"method\":\"logout\",\"params\":{\"clear_local_data\":true}}", 0, "null");
    wait_for(&third.signed_out, 1);
    call(client, access_token, VANTA_UNAUTHORIZED, NULL);
    Completion last = {.closing = &third};
    assert(vanta_close(client, done, &last) == VANTA_OK);
    expect_done(&last, VANTA_OK, "null");

    assert(vault.borrowed >= 4 && vault.borrowed == vault.released);
    assert(copied_results > 0 && copied_results == freed_results);
    int remaining = 0;
    for (size_t i = 0; i < sizeof(vault.entries) / sizeof(vault.entries[0]); ++i) {
        Secret *entry = &vault.entries[i];
        if (entry->bytes) {
            assert(strstr(entry->key, "/index") != NULL);
            free(entry->bytes);
            ++remaining;
        }
    }
    assert(remaining == 1);
    vanta_buffer_free(NULL);
    return 0;
}
