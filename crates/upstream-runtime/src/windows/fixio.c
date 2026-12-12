/* CyberDog's MSVC adapter for the unchanged FixIO source. */
#define UNICODE
#define _UNICODE
#include <winsock2.h>
#include <mswsock.h>
#include <windows.h>
#include <stdarg.h>
#include <wchar.h>

/* MinGW provides snwprintf; MSVC uses _vsnwprintf_s. Keep the wide-string
 * formatting expected by FixIO and terminate even a truncated error message.
 */
static int cyberdog_snwprintf(wchar_t *buffer, size_t count,
                             const wchar_t *format, ...)
{
    if (count == 0) return -1;
    va_list arguments;
    va_start(arguments, format);
    int result = _vsnwprintf_s(buffer, count, _TRUNCATE, format, arguments);
    va_end(arguments);
    return result;
}
#define snwprintf cyberdog_snwprintf

/* FixIO 0.4 uses this name only in three process-handle sentinel expressions.
 * Give those expressions a HANDLE value; Windows SDK declarations above keep
 * the original numeric error code. This macro is local to this translation unit.
 */
#undef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE INVALID_HANDLE_VALUE
#include "../../vendor/fixio.c"
