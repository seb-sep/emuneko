/* SRAM 32K: a boot counter plus a 32K pattern, verified on the next boot. */
#include "common.h"

#define SRAM ((vu8 *)0x0E000000)
#define SIZE 0x8000u
#define HDR 8u

static int has_magic(void) {
	return SRAM[4] == 'E' && SRAM[5] == 'M' && SRAM[6] == 'U' && SRAM[7] == 'S';
}

int main(void) {
	begin(KIND_SRAM);
	int fresh = !has_magic();
	uint32_t c = fresh ? 0 : SRAM[0] | SRAM[1] << 8 | SRAM[2] << 16 | (uint32_t)SRAM[3] << 24;
	REPORT->boots_before = c;
	step(STEP_VERIFY_OLD);
	for (uint32_t i = fresh ? 0 : HDR; i < SIZE; i++) CHECK(i, SRAM[i], fresh ? 0xFF : pattern(c, i));
	uint32_t n = c + 1;
	step(STEP_PROGRAM);
	for (uint32_t i = HDR; i < SIZE; i++) SRAM[i] = pattern(n, i);
	for (int b = 0; b < 4; b++) SRAM[b] = (uint8_t)(n >> (8 * b));
	SRAM[4] = 'E', SRAM[5] = 'M', SRAM[6] = 'U', SRAM[7] = 'S';
	step(STEP_VERIFY_NEW);
	for (uint32_t i = HDR; i < SIZE; i++) CHECK(i, SRAM[i], pattern(n, i));
	CHECK(0, SRAM[0] | SRAM[1] << 8 | SRAM[2] << 16 | (uint32_t)SRAM[3] << 24, n);
	pass(n);
}
