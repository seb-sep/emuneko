/* Flash 64K / 128K: chip ID, chip erase, byte program with busy polling,
 * sector erase, and (BANKS=2) bank switching. Each bank holds a header
 * (counter, "EMUF", bank number) in sector 0 and a pattern in sectors
 * 1-15; the next boot verifies all of it. */
#include "common.h"

#ifndef BANKS
#define BANKS 1
#endif

#define FL ((vu8 *)0x0E000000)
#define BANK_SIZE 0x10000u
#define SECTOR 0x1000u
#define POLL_LIMIT 0x40000u

static void cmd(uint8_t v) {
	FL[0x5555] = 0xAA;
	FL[0x2AAA] = 0x55;
	FL[0x5555] = v;
}

/* Poll until `addr` reads `want` (the chip returns other values while
 * busy); count the busy reads. */
static void wait_for(uint32_t addr, uint8_t want) {
	for (uint32_t n = 0; n < POLL_LIMIT; n++) {
		if (FL[addr] == want) return;
		REPORT->busy_polls++;
	}
	fail_at(addr, FL[addr], want);
}

static void bank(uint32_t b) {
#if BANKS == 2
	cmd(0xB0);
	FL[0] = (uint8_t)b;
#else
	(void)b;
#endif
}

static void program(uint32_t addr, uint8_t v) {
	cmd(0xA0);
	FL[addr] = v;
	wait_for(addr, v);
}

static void erase_chip(void) {
	cmd(0x80);
	cmd(0x10);
	wait_for(0, 0xFF);
}

static void erase_sector(uint32_t addr) {
	cmd(0x80);
	FL[0x5555] = 0xAA;
	FL[0x2AAA] = 0x55;
	FL[addr] = 0x30;
	wait_for(addr, 0xFF);
}

static uint8_t expected(int fresh, uint32_t boot, uint32_t b, uint32_t i) {
	if (fresh) return 0xFF;
	if (i < 4) return (uint8_t)(boot >> (8 * i));
	if (i < 8) return "EMUF"[i - 4];
	if (i == 8) return (uint8_t)b;
	if (i < SECTOR) return 0xFF;
	return pattern(boot + b * 0x55, i);
}

static void verify(int fresh, uint32_t boot) {
	for (uint32_t b = 0; b < BANKS; b++) {
		bank(b);
		for (uint32_t i = 0; i < BANK_SIZE; i++)
			CHECK(b * BANK_SIZE + i, FL[i], expected(fresh, boot, b, i));
	}
}

int main(void) {
	begin(BANKS == 2 ? KIND_FLASH128 : KIND_FLASH64);
	step(STEP_ID);
	cmd(0x90);
	uint32_t id = FL[0] | FL[1] << 8;
	cmd(0xF0);
	REPORT->id = id;
	/* 0x1B32 Panasonic 64K, 0x1362 Sanyo 128K (mGBA's chips). Without the
	 * ID string the type is autodetected as 64K until the bank switch. */
	if (id != 0x1B32 && id != 0x1362) fail_at(0, id, BANKS == 2 ? 0x1362 : 0x1B32);
	/* Bank 1 first: on an autodetected 64K chip this makes mGBA grow the
	 * save to 128K before anything is read. */
	bank(1);
	bank(0);

	int fresh = !(FL[4] == 'E' && FL[5] == 'M' && FL[6] == 'U' && FL[7] == 'F');
	uint32_t c = fresh ? 0 : FL[0] | FL[1] << 8 | FL[2] << 16 | (uint32_t)FL[3] << 24;
	REPORT->boots_before = c;
	step(STEP_VERIFY_OLD);
	verify(fresh, c);

	step(STEP_ERASE);
	erase_chip();
	verify(1, 0);

	uint32_t n = c + 1;
	step(STEP_PROGRAM);
	for (uint32_t b = 0; b < BANKS; b++) {
		bank(b);
		for (uint32_t i = 0; i < 9; i++) program(i, expected(0, n, b, i));
		for (uint32_t i = SECTOR; i < BANK_SIZE; i++) program(i, pattern(n + b * 0x55, i));
	}

	/* Erase the last sector of the last bank: only it may change. */
	step(STEP_SECTOR);
	uint32_t last = BANK_SIZE - SECTOR;
	erase_sector(last);
	for (uint32_t i = last; i < BANK_SIZE; i++) CHECK((BANKS - 1) * BANK_SIZE + i, FL[i], 0xFF);
	CHECK((BANKS - 1) * BANK_SIZE + last - 1, FL[last - 1], pattern(n + (BANKS - 1) * 0x55, last - 1));
	for (uint32_t i = last; i < BANK_SIZE; i++) program(i, pattern(n + (BANKS - 1) * 0x55, i));

	step(STEP_VERIFY_NEW);
	verify(0, n);
	pass(n);
}
