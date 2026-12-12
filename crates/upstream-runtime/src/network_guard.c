/*
 * CyberDog network guards. This adapter leaves the upstream HTTP, TLS, POST,
 * binary stream, and duplicate-header implementations unchanged. It places
 * host policy and resource bounds at the native IO boundary instead.
 */
#include "network_guard.h"

#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <fcntl.h>
#include <poll.h>
#include <unistd.h>
#endif

#define NETWORK_DEFAULT_TIMEOUT_MS 30000
#define NETWORK_POLL_SLICE_MS 100
#define NETWORK_DEFAULT_LIMIT (2U * 1024U * 1024U)

typedef struct NetworkGuard {
    Heap *heap;
    NativeFunc open;
    NativeFunc read;
    NativeFunc write;
    NativeFunc copy_bytes;
    void *open_data;
    void *read_data;
    void *write_data;
    void *copy_bytes_data;
    size_t wire_bytes;
    size_t decoded_bytes;
    size_t max_bytes;
    uint64_t deadline_ms;
} NetworkGuard;

static volatile int guard_key;
#if defined(_MSC_VER)
__declspec(thread) static NetworkGuard *connecting_guard;
#else
static _Thread_local NetworkGuard *connecting_guard;
#endif

static uint64_t clock_ms(void)
{
#ifdef _WIN32
    return (uint64_t)GetTickCount64();
#else
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) return 0;
    return (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
#endif
}

static Value failure(Heap *heap, Value *error, const char *message)
{
    *error = fixscript_create_error_string(heap, message);
    return fixscript_int(0);
}

static int checkpoint(NetworkGuard *guard, Value *error)
{
    void *callback_data = NULL;
    NativeFunc callback;
    if (!guard) return 0;
    if (clock_ms() >= guard->deadline_ms) {
        failure(guard->heap, error, "script network deadline exceeded");
        return 0;
    }
    callback = fixscript_get_native_func(guard->heap, "cyberdog_network_check#0", &callback_data);
    if (!callback) {
        failure(guard->heap, error, "script network cancellation callback is not configured");
        return 0;
    }
    callback(guard->heap, error, 0, NULL, callback_data);
    return !error->value;
}

static int approve_host(NetworkGuard *guard, Value host, Value *error)
{
    void *callback_data = NULL;
    NativeFunc callback;
    if (!checkpoint(guard, error)) return 0;
    callback = fixscript_get_native_func(guard->heap, "cyberdog_approve_host#1", &callback_data);
    if (!callback) {
        failure(guard->heap, error, "script network host policy is not configured");
        return 0;
    }
    callback(guard->heap, error, 1, &host, callback_data);
    return !error->value;
}

static Value guarded_open(Heap *heap, Value *error, int count, Value *params, void *data)
{
    NetworkGuard *guard = data;
    NetworkGuard *previous;
    Value result;
    if (!guard || !guard->open) return failure(heap, error, "script network guard is unavailable");
    if (count != 2) return failure(heap, error, "invalid TCP open arguments");
    if (!approve_host(guard, params[0], error)) return fixscript_int(0);
    previous = connecting_guard;
    connecting_guard = guard;
    result = guard->open(heap, error, count, params, guard->open_data);
    connecting_guard = previous;
    /* This also turns an original generic connect failure into the specific
     * cancellation/deadline error when the bounded connect was interrupted. */
    {
        Value after = fixscript_int(0);
        if (!checkpoint(guard, &after)) *error = after;
    }
    return result;
}

static Value guarded_transfer(Heap *heap, Value *error, int count, Value *params,
                              NetworkGuard *guard, int writing)
{
    NativeFunc original;
    void *original_data;
    Value arguments[5];
    uint64_t requested_deadline;
    int requested_timeout;
    if (!guard) return failure(heap, error, "script network guard is unavailable");
    original = writing ? guard->write : guard->read;
    original_data = writing ? guard->write_data : guard->read_data;
    if (!original) return failure(heap, error, "script network IO is unavailable");
    if (count != 5) return failure(heap, error, "invalid TCP IO arguments");
    if (!checkpoint(guard, error)) return fixscript_int(0);
    /* Retain upstream validation for invalid buffers, ranges, and lengths. */
    if (params[3].value < 0) return original(heap, error, count, params, original_data);
    if (params[3].value == 0) return fixscript_int(0);
    if (guard->wire_bytes >= guard->max_bytes) return failure(heap, error, "script network transfer size limit exceeded");
    memcpy(arguments, params, sizeof(arguments));
    {
        size_t remaining = guard->max_bytes - guard->wire_bytes;
        if (writing && (size_t)arguments[3].value > remaining) {
            return failure(heap, error, "script network transfer size limit exceeded");
        }
        /* Reading one extra byte distinguishes an exact-size response from a
         * larger one without allowing a single unbounded native allocation. */
        if (!writing && (size_t)arguments[3].value > remaining + 1) {
            arguments[3] = fixscript_int((int)(remaining + 1));
        }
    }
    requested_timeout = fixscript_get_int(params[4]);
    requested_deadline = requested_timeout < 0 ? UINT64_MAX : clock_ms() + (uint64_t)requested_timeout;
    for (;;) {
        Value result;
        uint64_t now = clock_ms();
        uint64_t remaining;
        int timeout;
        if (!checkpoint(guard, error)) return fixscript_int(0);
        remaining = guard->deadline_ms > now ? guard->deadline_ms - now : 0;
        if (requested_deadline != UINT64_MAX) {
            uint64_t caller_remaining = requested_deadline > now ? requested_deadline - now : 0;
            if (caller_remaining < remaining) remaining = caller_remaining;
        }
        timeout = remaining > NETWORK_POLL_SLICE_MS ? NETWORK_POLL_SLICE_MS : (int)remaining;
        arguments[4] = fixscript_int(timeout);
        result = original(heap, error, count, arguments, original_data);
        if (error->value) return result;
        if (!checkpoint(guard, error)) return fixscript_int(0);
        if (result.value > 0) {
            size_t transferred = (size_t)result.value;
            if (transferred > guard->max_bytes - guard->wire_bytes) {
                return failure(heap, error, "script network transfer size limit exceeded");
            }
            guard->wire_bytes += transferred;
            return result;
        }
        if (result.value < 0 || requested_timeout == 0) return result;
        if (requested_deadline != UINT64_MAX && clock_ms() >= requested_deadline) return result;
        /* Preserve blocking read/write semantics while polling cancellation at
         * bounded intervals. Explicit finite user timeouts still return zero. */
    }
}

static Value guarded_read(Heap *heap, Value *error, int count, Value *params, void *data)
{
    return guarded_transfer(heap, error, count, params, data, 0);
}

static Value guarded_write(Heap *heap, Value *error, int count, Value *params, void *data)
{
    return guarded_transfer(heap, error, count, params, data, 1);
}

static Value guarded_copy_bytes(Heap *heap, Value *error, int count, Value *params, void *data)
{
    NetworkGuard *guard = data;
    Value result;
    size_t length;
    if (!guard || !guard->copy_bytes) return failure(heap, error, "script stream copy guard is unavailable");
    if (count != 6) return failure(heap, error, "invalid script stream copy arguments");
    if (!checkpoint(guard, error)) return fixscript_int(0);
    if (params[5].value < 0) return guard->copy_bytes(heap, error, count, params, guard->copy_bytes_data);
    length = (size_t)params[5].value;
    /* script_set_byte_array is the boundary at which decoded HTTP/TLS/gzip
     * bytes are copied into the untrusted fix-script heap. Bound that total
     * independently from the raw wire budget to stop compressed expansion. */
    if (length > guard->max_bytes - guard->decoded_bytes) {
        return failure(heap, error, "script response size limit exceeded");
    }
    result = guard->copy_bytes(heap, error, count, params, guard->copy_bytes_data);
    if (!error->value) guard->decoded_bytes += length;
    return result;
}

void cyberdog_network_begin(Heap *heap, size_t max_bytes, int timeout_ms)
{
    NetworkGuard *guard;
    fixscript_register_heap_key(&guard_key);
    guard = fixscript_get_heap_data(heap, guard_key);
    if (!guard) return;
    guard->wire_bytes = 0;
    guard->decoded_bytes = 0;
    guard->max_bytes = max_bytes ? max_bytes : NETWORK_DEFAULT_LIMIT;
    guard->deadline_ms = clock_ms() + (uint64_t)(timeout_ms > 0 ? timeout_ms : NETWORK_DEFAULT_TIMEOUT_MS);
}

void cyberdog_install_network_guards(Heap *heap, size_t max_bytes, int timeout_ms)
{
    NetworkGuard *guard;
    fixscript_register_heap_key(&guard_key);
    guard = fixscript_get_heap_data(heap, guard_key);
    if (guard) { cyberdog_network_begin(heap, max_bytes, timeout_ms); return; }
    guard = calloc(1, sizeof(*guard));
    if (!guard) {
        fixscript_register_native_func(heap, "tcp_connection_open#2", guarded_open, NULL);
        fixscript_register_native_func(heap, "tcp_connection_read#5", guarded_read, NULL);
        fixscript_register_native_func(heap, "tcp_connection_write#5", guarded_write, NULL);
        return;
    }
    guard->heap = heap;
    guard->open = fixscript_get_native_func(heap, "tcp_connection_open#2", &guard->open_data);
    guard->read = fixscript_get_native_func(heap, "tcp_connection_read#5", &guard->read_data);
    guard->write = fixscript_get_native_func(heap, "tcp_connection_write#5", &guard->write_data);
    guard->copy_bytes = fixscript_get_native_func(heap, "script_set_byte_array#6", &guard->copy_bytes_data);
    if (fixscript_set_heap_data(heap, guard_key, guard, free) != FIXSCRIPT_SUCCESS) {
        free(guard);
        fixscript_register_native_func(heap, "tcp_connection_open#2", guarded_open, NULL);
        fixscript_register_native_func(heap, "tcp_connection_read#5", guarded_read, NULL);
        fixscript_register_native_func(heap, "tcp_connection_write#5", guarded_write, NULL);
        return;
    }
    fixscript_register_native_func(heap, "tcp_connection_open#2", guarded_open, guard);
    fixscript_register_native_func(heap, "tcp_connection_read#5", guarded_read, guard);
    fixscript_register_native_func(heap, "tcp_connection_write#5", guarded_write, guard);
    if (guard->copy_bytes) fixscript_register_native_func(heap, "script_set_byte_array#6", guarded_copy_bytes, guard);
    cyberdog_network_begin(heap, max_bytes, timeout_ms);
}

#if !defined(_WIN32) && !defined(__wasm__)
int cyberdog_guarded_connect(int fd, const struct sockaddr *address, socklen_t length)
{
    NetworkGuard *guard = connecting_guard;
    uint64_t deadline = guard ? guard->deadline_ms : clock_ms() + NETWORK_DEFAULT_TIMEOUT_MS;
    int flags = fcntl(fd, F_GETFL, 0);
    int result;
    int saved_errno;
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) return -1;
    result = connect(fd, address, length);
    if (result == 0) { fcntl(fd, F_SETFL, flags); return 0; }
    if (errno != EINPROGRESS && errno != EWOULDBLOCK) {
        saved_errno = errno; fcntl(fd, F_SETFL, flags); errno = saved_errno; return -1;
    }
    for (;;) {
        struct pollfd pending;
        uint64_t now = clock_ms();
        int socket_error = 0;
        socklen_t error_length = sizeof(socket_error);
        int timeout;
        if (guard) {
            Value error = fixscript_int(0);
            if (!checkpoint(guard, &error)) { saved_errno = ECANCELED; break; }
        }
        if (now >= deadline) { saved_errno = ETIMEDOUT; break; }
        timeout = deadline - now > NETWORK_POLL_SLICE_MS ? NETWORK_POLL_SLICE_MS : (int)(deadline - now);
        pending.fd = fd;
        pending.events = POLLOUT;
        pending.revents = 0;
        result = poll(&pending, 1, timeout);
        if (result < 0 && errno == EINTR) continue;
        if (result < 0) { saved_errno = errno; break; }
        if (result == 0) continue;
        if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &socket_error, &error_length) < 0) { saved_errno = errno; break; }
        if (socket_error) { saved_errno = socket_error; break; }
        fcntl(fd, F_SETFL, flags);
        return 0;
    }
    fcntl(fd, F_SETFL, flags);
    errno = saved_errno;
    return -1;
}
#endif
