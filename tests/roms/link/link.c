/* Link cable test: two GBAs in multiplayer mode swap ROUNDS words. Player 1
 * (the parent) sends 0xA000|k and starts each transfer; player 2 sends
 * 0xB000|k. Both check they got the other's word, in order. Shares the save
 * ROMs' report block: id is the player number mGBA assigned (SIOCNT bits
 * 4-5), boots_after the transfers done, fail_addr the round that failed. */
#include "../saves/common.h"

#define SIOMULTI ((vu16 *)0x04000120)
#define SIOCNT (*(vu16 *)0x04000128)
#define SIOMLT_SEND (*(vu16 *)0x0400012A)
#define RCNT (*(vu16 *)0x04000134)
#define VCOUNT (*(vu16 *)0x04000006)

#define MULTI_115200 0x2003 /* multiplayer mode, 115200 baud */
#define NORMAL32_INTERNAL 0x1001 /* 32-bit normal mode, internal clock */
#define SIO_CHILD 0x0004
#define SIO_READY 0x0008
#define SIO_BUSY 0x0080
#define ROUNDS 8
#define PARENT_WORD(k) (0xA000u | (k))
#define CHILD_WORD(k) (0xB000u | (k))

static void wait_frames(int n) {
	while (n--) {
		while (VCOUNT >= 160) {}
		while (VCOUNT < 160) {}
	}
}

int main(void) {
	begin(KIND_LINK);
	RCNT = 0;
#ifdef PARENT_LATE
	/* The parent switches to multiplayer this many frames after the child,
	 * waiting in 32-bit normal mode (as games probing for other link
	 * hardware do), so the child gets cycles both from the parent and its
	 * own while it's alone in multiplayer mode. */
	if (!(SIOCNT & SIO_CHILD)) {
		SIOCNT = NORMAL32_INTERNAL;
		wait_frames(PARENT_LATE);
	}
#endif
	SIOCNT = MULTI_115200;
	step(STEP_LINK_READY);
	uint32_t polls = 0;
	while (!(SIOCNT & SIO_READY)) polls++;
	step(STEP_LINK_XFER);
#ifdef BURST
	/* Transfers back to back, as a game's link code does: the parent
	 * starts the next one as soon as the last ends; the child just answers. */
	if (SIOCNT & SIO_CHILD) {
		SIOMLT_SEND = CHILD_WORD(0);
		pass(0);
	}
	for (uint32_t k = 0; k < BURST; k++) {
		SIOMLT_SEND = PARENT_WORD(k & 0xFFF);
		SIOCNT = MULTI_115200 | SIO_BUSY;
		while (SIOCNT & SIO_BUSY) polls++;
		CHECK(k, SIOMULTI[1], CHILD_WORD(0));
	}
	REPORT->busy_polls = polls;
	pass(BURST);
#endif
	if (!(SIOCNT & SIO_CHILD)) {
		/* Give the child time to put up its word before each transfer. */
		wait_frames(10);
		for (uint32_t k = 0; k < ROUNDS; k++) {
			SIOMLT_SEND = PARENT_WORD(k);
			SIOCNT = MULTI_115200 | SIO_BUSY;
			while (SIOCNT & SIO_BUSY) polls++;
			CHECK(k, SIOMULTI[0], PARENT_WORD(k));
			CHECK(k, SIOMULTI[1], CHILD_WORD(k));
			REPORT->boots_after = k + 1;
			wait_frames(2);
		}
	} else {
		for (uint32_t k = 0; k < ROUNDS; k++) {
			SIOMLT_SEND = CHILD_WORD(k);
			/* SIOMULTI0 only takes the parent's word when a transfer ends. */
			while (SIOMULTI[0] != PARENT_WORD(k)) polls++;
			CHECK(k, SIOMULTI[1], CHILD_WORD(k));
			REPORT->boots_after = k + 1;
		}
	}
	REPORT->id = (SIOCNT >> 4) & 3;
	REPORT->busy_polls = polls;
	pass(ROUNDS);
}
