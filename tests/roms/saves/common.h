/* Shared code for the save test ROMs: the report block the cargo tests
 * read, the data pattern, and the pass/fail screen. Single translation unit
 * per ROM, so everything here is static. */
#include <stdint.h>

typedef volatile uint8_t vu8;
typedef volatile uint16_t vu16;
typedef volatile uint32_t vu32;

/* Machine-readable result, at the start of EWRAM. Keep in sync with
 * src/cores/gba/tests_roms.rs. */
struct report {
	uint32_t magic;        /* REPORT_MAGIC once main() starts */
	uint32_t kind;         /* which ROM (enum kind) */
	uint32_t state;        /* STATE_* */
	uint32_t boots_before; /* counter found in the save (0: fresh) */
	uint32_t boots_after;  /* counter written (boots_before + 1) */
	uint32_t fail_step;    /* STEP_* that failed */
	uint32_t fail_addr;    /* save offset that failed */
	uint32_t id;           /* flash: manufacturer | device << 8 */
	uint32_t busy_polls;   /* busy reads seen while polling flash/EEPROM */
	uint32_t step;         /* current STEP_* (progress) */
	uint32_t got;          /* value read at fail_addr */
	uint32_t want;         /* value expected at fail_addr */
};

#define REPORT ((volatile struct report *)0x02000000)
#define REPORT_MAGIC 0x54554D45u /* "EMUT" */

enum { STATE_RUNNING = 0, STATE_PASS = 1, STATE_FAIL = 2 };
enum { KIND_SRAM = 1, KIND_FLASH64, KIND_FLASH128, KIND_EEPROM512, KIND_EEPROM8K, KIND_LINK };
enum {
	STEP_START = 1,
	STEP_VERIFY_OLD,  /* the previous boot's data didn't read back */
	STEP_ID,          /* wrong flash chip ID */
	STEP_ERASE,       /* erase didn't finish or didn't leave 0xFF */
	STEP_PROGRAM,     /* a program/write didn't finish (busy timeout) */
	STEP_VERIFY_NEW,  /* this boot's data didn't read back */
	STEP_SECTOR,      /* sector erase touched the wrong bytes */
	STEP_DONE,
	STEP_LINK_READY,  /* link: waiting for every GBA to be in multiplayer mode */
	STEP_LINK_XFER,   /* link: a transfer didn't carry both words */
};

/* The data written on boot `boot` at save offset `i`. */
static inline uint8_t pattern(uint32_t boot, uint32_t i) {
	return (uint8_t)(i * 31u + boot * 17u + (i >> 8) * 7u);
}

/* clang may emit calls to these for struct copies or loops. */
void *memset(void *d, int c, unsigned n) {
	vu8 *p = d;
	while (n--) *p++ = (uint8_t)c;
	return d;
}
void *memcpy(void *d, const void *s, unsigned n) {
	vu8 *p = d;
	const uint8_t *q = s;
	while (n--) *p++ = *q++;
	return d;
}

#define DISPCNT (*(vu16 *)0x04000000)
#define VRAM ((vu16 *)0x06000000)
#define RGB(r, g, b) ((uint16_t)((r) | (g) << 5 | (b) << 10))

static void fill(uint16_t c) {
	vu32 *v = (vu32 *)VRAM;
	uint32_t c2 = c | (uint32_t)c << 16;
	for (int i = 0; i < 240 * 160 / 2; i++) v[i] = c2;
}

/* One white bar per boot (up to 40) across the top. */
static void bars(uint32_t n) {
	if (n > 40) n = 40;
	for (uint32_t b = 0; b < n; b++)
		for (int y = 8; y < 40; y++)
			for (int x = 0; x < 3; x++) VRAM[y * 240 + 4 + b * 6 + x] = RGB(31, 31, 31);
}

static void begin(uint32_t kind) {
	volatile struct report *r = REPORT;
	r->kind = kind;
	r->state = STATE_RUNNING;
	r->boots_before = r->boots_after = 0;
	r->fail_step = r->fail_addr = r->id = r->busy_polls = 0;
	r->got = r->want = 0;
	r->step = STEP_START;
	r->magic = REPORT_MAGIC;
	DISPCNT = 0x0403; /* mode 3, BG2 */
	fill(RGB(0, 0, 16)); /* blue: running */
}

static void step(uint32_t s) { REPORT->step = s; }

__attribute__((noreturn)) static void fail_at(uint32_t addr, uint32_t got, uint32_t want) {
	volatile struct report *r = REPORT;
	r->fail_step = r->step;
	r->fail_addr = addr;
	r->got = got;
	r->want = want;
	r->state = STATE_FAIL;
	fill(RGB(31, 0, 0)); /* red */
	for (;;) {}
}

__attribute__((noreturn)) static void pass(uint32_t boots) {
	REPORT->boots_after = boots;
	REPORT->step = STEP_DONE;
	REPORT->state = STATE_PASS;
	fill(RGB(0, 24, 0)); /* green */
	bars(boots);
	for (;;) {}
}

#define CHECK(addr, got, want)                                  \
	do {                                                         \
		uint32_t g_ = (got), w_ = (want);                        \
		if (g_ != w_) fail_at((addr), g_, w_);                   \
	} while (0)

/* The save library ID string, if this build has one (-DSAVEID="..."). */
#ifdef SAVEID
__attribute__((used, section(".saveid"), aligned(4))) static const char saveid[] = SAVEID;
#endif
