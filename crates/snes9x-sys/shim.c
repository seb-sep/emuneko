/* See shim.h. */
#define EMUNEKO_SNES9X_SHIM_IMPL
#include "shim.h"

#include <stdlib.h>

#include "libretro.h"

static int verbose(void) {
    static int v = -1;
    if (v < 0)
        v = getenv("EMUNEKO_SNES9X_LOG") != NULL;
    return v;
}

int emuneko_snes9x_printf(const char *fmt, ...) {
    if (!verbose())
        return 0;
    va_list ap;
    va_start(ap, fmt);
    fputs("[Snes9x] ", stderr);
    int n = vfprintf(stderr, fmt, ap);
    va_end(ap);
    return n;
}

int emuneko_snes9x_puts(const char *s) {
    if (!verbose())
        return 0;
    return fprintf(stderr, "[Snes9x] %s\n", s);
}

/* A retro_log_printf_t, for RETRO_ENVIRONMENT_GET_LOG_INTERFACE (Rust
 * can't define variadic functions). Warnings and errors only. */
void emuneko_snes9x_log(enum retro_log_level level, const char *fmt, ...) {
    if (!verbose() || level < RETRO_LOG_WARN)
        return;
    va_list ap;
    va_start(ap, fmt);
    fputs("[Snes9x] ", stderr);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
}
