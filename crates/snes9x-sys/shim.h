/*
 * Force-included (-include) into every Snes9x source file, and seen by
 * bindgen through wrapper.h.
 *
 * Snes9x prints to stdout in a few places that run on every ROM load (e.g.
 * memmap.cpp's "Map_LoROMMap"), which would corrupt the terminal emuneko
 * draws on. Route printf/puts through functions that drop the text, or send
 * it to stderr when EMUNEKO_SNES9X_LOG is set. The system headers come first,
 * so their declarations are untouched; later includes of <cstdio> only
 * re-declare names (`using ::emuneko_snes9x_printf`) we declare here.
 */
#ifndef EMUNEKO_SNES9X_SHIM_H
#define EMUNEKO_SNES9X_SHIM_H

#ifdef __cplusplus
#include <cstdio>
#include <cstdarg>
extern "C" {
#else
#include <stdio.h>
#include <stdarg.h>
#endif

int emuneko_snes9x_printf(const char *fmt, ...);
int emuneko_snes9x_puts(const char *s);

#ifdef __cplusplus
}
#endif

#ifndef EMUNEKO_SNES9X_SHIM_IMPL
#define printf emuneko_snes9x_printf
#define puts emuneko_snes9x_puts
#endif

#endif
