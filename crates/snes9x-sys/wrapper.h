// What bindgen sees: the libretro API Snes9x's libretro/libretro.cpp
// implements, plus our C shim (shim.h, shim.c).
#include "libretro.h"
#include "shim.h"

// shim.c: a retro_log_printf_t that follows EMUNEKO_SNES9X_LOG.
void emuneko_snes9x_log(enum retro_log_level level, const char *fmt, ...);
