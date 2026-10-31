/* EEPROM 512B (6-bit addresses) / 8K (14-bit), driven by DMA3 like
 * Nintendo's library: block 0 holds the counter and "EMUE", the other
 * blocks a pattern; the next boot verifies all of it. */
#include "common.h"

#ifndef ADDR_BITS
#define ADDR_BITS 6
#endif
#define BLOCKS (ADDR_BITS == 6 ? 64u : 1024u)
#define EEPROM ((vu16 *)0x0D000000)
#define POLL_LIMIT 0x100000u

#define DMA3SAD (*(vu32 *)0x040000D4)
#define DMA3DAD (*(vu32 *)0x040000D8)
#define DMA3CNT (*(vu32 *)0x040000DC)

static uint16_t bits[2 + ADDR_BITS + 64 + 1];

static void dma3(const volatile void *src, volatile void *dst, uint32_t halfwords) {
	DMA3SAD = (uint32_t)src;
	DMA3DAD = (uint32_t)dst;
	DMA3CNT = halfwords | 0x80000000u; /* enable, 16-bit, immediate */
	while (DMA3CNT & 0x80000000u) {}
}

static uint32_t put_addr(uint32_t k, uint32_t block) {
	for (int i = ADDR_BITS - 1; i >= 0; i--) bits[k++] = (block >> i) & 1;
	return k;
}

static void read_block(uint32_t block, uint8_t out[8]) {
	uint32_t k = 0;
	bits[k++] = 1;
	bits[k++] = 1;
	k = put_addr(k, block);
	bits[k++] = 0;
	dma3(bits, EEPROM, k);
	dma3(EEPROM, bits, 68); /* 4 junk bits, then 64 data bits */
	for (int i = 0; i < 8; i++) {
		uint8_t v = 0;
		for (int j = 0; j < 8; j++) v = (uint8_t)(v << 1 | (bits[4 + i * 8 + j] & 1));
		out[i] = v;
	}
}

static void write_block(uint32_t block, const uint8_t in[8]) {
	uint32_t k = 0;
	bits[k++] = 1;
	bits[k++] = 0;
	k = put_addr(k, block);
	for (int i = 0; i < 8; i++)
		for (int j = 7; j >= 0; j--) bits[k++] = (in[i] >> j) & 1;
	bits[k++] = 0;
	dma3(bits, EEPROM, k);
	/* Bit 0 reads 0 while the write settles, 1 when done. */
	for (uint32_t n = 0; n < POLL_LIMIT; n++) {
		if (EEPROM[0] & 1) return;
		REPORT->busy_polls++;
	}
	fail_at(block * 8, 0, 1);
}

static void expected(int fresh, uint32_t boot, uint32_t block, uint8_t out[8]) {
	for (uint32_t i = 0; i < 8; i++) {
		uint32_t a = block * 8 + i;
		if (fresh) out[i] = 0xFF;
		else if (a < 4) out[i] = (uint8_t)(boot >> (8 * a));
		else if (a < 8) out[i] = "EMUE"[a - 4];
		else out[i] = pattern(boot, a);
	}
}

static void verify(int fresh, uint32_t boot) {
	uint8_t got[8], want[8];
	for (uint32_t b = 0; b < BLOCKS; b++) {
		read_block(b, got);
		expected(fresh, boot, b, want);
		for (int i = 0; i < 8; i++) CHECK(b * 8 + i, got[i], want[i]);
	}
}

int main(void) {
	begin(ADDR_BITS == 6 ? KIND_EEPROM512 : KIND_EEPROM8K);
	uint8_t hdr[8];
	/* The last block first: with 14-bit addressing on an autodetected
	 * EEPROM, this makes mGBA grow the save to 8K before anything else. */
	read_block(BLOCKS - 1, hdr);
	read_block(0, hdr);
	int fresh = !(hdr[4] == 'E' && hdr[5] == 'M' && hdr[6] == 'U' && hdr[7] == 'E');
	uint32_t c = fresh ? 0 : hdr[0] | hdr[1] << 8 | hdr[2] << 16 | (uint32_t)hdr[3] << 24;
	REPORT->boots_before = c;
	step(STEP_VERIFY_OLD);
	verify(fresh, c);

	uint32_t n = c + 1;
	step(STEP_PROGRAM);
	uint8_t blk[8];
	for (uint32_t b = 0; b < BLOCKS; b++) {
		expected(0, n, b, blk);
		write_block(b, blk);
	}
	step(STEP_VERIFY_NEW);
	verify(0, n);
	pass(n);
}
