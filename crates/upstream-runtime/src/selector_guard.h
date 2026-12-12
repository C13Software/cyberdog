/* CyberDog compatibility extension for legacy bundled attribute selectors. */
#ifndef CYBERDOG_SELECTOR_GUARD_H
#define CYBERDOG_SELECTOR_GUARD_H
#include "fixscript.h"
int cyberdog_try_register_selector(Heap *heap, const char *name, NativeFunc function, void *data);
#endif
