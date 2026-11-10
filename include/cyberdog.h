#ifndef CYBERDOG_H
#define CYBERDOG_H

/* C ABI around the CyberDog core. Strings from cyberdog_page_html are freed
 * with cyberdog_string_free. cyberdog_last_error is valid until the next call
 * on the same handle. */

typedef struct Cyberdog Cyberdog;

Cyberdog *cyberdog_open(void);
int cyberdog_navigate(Cyberdog *dog, const char *url);
char *cyberdog_page_html(Cyberdog *dog);
void cyberdog_string_free(char *text);
const char *cyberdog_last_error(Cyberdog *dog);
void cyberdog_shutdown(Cyberdog *dog);

#endif
