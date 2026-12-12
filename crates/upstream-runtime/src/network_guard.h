/* CyberDog network guards around the unmodified FixScript IO runtime. */
#ifndef CYBERDOG_NETWORK_GUARD_H
#define CYBERDOG_NETWORK_GUARD_H

#include <stddef.h>
#include "fixscript.h"

/* Call after fixio_register_functions and register_script_functions. Native
 * callbacks cyberdog_approve_host#1 and cyberdog_network_check#0 must report
 * denied/cancelled operations through their FixScript error value. */
void cyberdog_install_network_guards(Heap *heap, size_t max_bytes, int timeout_ms);
void cyberdog_network_begin(Heap *heap, size_t max_bytes, int timeout_ms);

#if !defined(_WIN32) && !defined(__wasm__)
#include <sys/socket.h>
/* Compile only fixio.c with connect=cyberdog_guarded_connect. Other code,
 * including this implementation, continues to call the real system connect. */
int cyberdog_guarded_connect(int fd, const struct sockaddr *address, socklen_t length);
#endif

#endif
