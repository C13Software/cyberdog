/* CyberDog compatibility header for the unchanged FixBrowser sources.
 * crypto.c includes unistd.h unconditionally, but its Windows implementation
 * uses CryptoAPI and does not call POSIX file APIs. MSVC provides its native
 * file descriptors in io.h instead of shipping unistd.h.
 */
#ifndef CYBERDOG_WINDOWS_UNISTD_H
#define CYBERDOG_WINDOWS_UNISTD_H
#include <io.h>
#endif
