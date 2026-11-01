// The whole C side of the web POC: a handful of flat functions over mGBA's
// GBA core, so the Rust app needs no bindings. One core at a time.
//
// Built with exactly the defines mGBA's own sources got (build.rs copies
// them). Don't include <mgba/flags.h>: mGBA's sources don't, and it changes
// struct layouts (e.g. MINIMAL_CORE drops mCore.inputMap).
#include <mgba/core/blip_buf.h>
#include <mgba/core/core.h>
#include <mgba/core/log.h>
#include <mgba/gba/core.h>
#include <mgba-util/memory.h>
#include <mgba-util/vfs.h>

#include <stdlib.h>
#include <string.h>

#define WIDTH 240
#define HEIGHT 160

static struct mCore* core;
static color_t* video;
static void* rom;

// mGBA prints to stdout without a logger; drop everything.
static void quiet(struct mLogger* logger, int category, enum mLogLevel level, const char* format, va_list args) {
	(void) logger; (void) category; (void) level; (void) format; (void) args;
}
static struct mLogger logger = { .log = quiet };

// mGBA's POSIX/Windows ports provide these; a "Generic" build doesn't.
void* anonymousMemoryMap(size_t size) {
	return calloc(1, size);
}

void mappedMemoryFree(void* memory, size_t size) {
	(void) size;
	free(memory);
}

// No filesystem in the browser: opening a path always fails.
struct VFile* VFileOpenFD(const char* path, int flags) {
	(void) path;
	(void) flags;
	return NULL;
}

void emu_unload(void) {
	if (core) {
		core->deinit(core);
		core = NULL;
	}
	free(video);
	video = NULL;
	free(rom);
	rom = NULL;
}

// Copy the ROM in, power on, with audio resampled to `sample_rate` Hz.
// 0 on success.
int emu_load(const void* data, size_t size, double sample_rate) {
	emu_unload();
	mLogSetDefaultLogger(&logger);

	rom = malloc(size);
	video = calloc(WIDTH * HEIGHT, sizeof(color_t));
	if (!rom || !video) {
		emu_unload();
		return 1;
	}
	memcpy(rom, data, size);

	core = GBACoreCreate();
	if (!core || !core->init(core)) {
		free(core);
		core = NULL;
		emu_unload();
		return 2;
	}
	mCoreInitConfig(core, NULL);
	core->setVideoBuffer(core, video, WIDTH);
	core->setAudioBufferSize(core, 2048);
	blip_set_rates(core->getAudioChannel(core, 0), core->frequency(core), sample_rate);
	blip_set_rates(core->getAudioChannel(core, 1), core->frequency(core), sample_rate);

	// VFileFromMemory doesn't copy; `rom` outlives the core.
	struct VFile* vf = VFileFromMemory(rom, size);
	if (!vf || !core->loadROM(core, vf)) {
		emu_unload();
		return 3;
	}
	// No save file: mGBA keeps the save in memory only.
	core->reset(core);
	return 0;
}

// Run one frame with `keys` held (GBA KEYINPUT bit order: A, B, Select,
// Start, Right, Left, Up, Down, R, L).
void emu_run_frame(uint32_t keys) {
	core->setKeys(core, keys);
	core->runFrame(core);
}

// Move up to `max` stereo frames of audio (interleaved L, R) into `out`;
// returns how many. Call after every frame: the buffer holds only a few.
int emu_read_audio(int16_t* out, int max) {
	struct blip_t* left = core->getAudioChannel(core, 0);
	struct blip_t* right = core->getAudioChannel(core, 1);
	int n = blip_samples_avail(left);
	if (n > max) {
		n = max;
	}
	blip_read_samples(left, out, n, 1);
	blip_read_samples(right, out + 1, n, 1);
	return n;
}

// 240x160 pixels, XBGR8: R, G, B, X bytes in memory.
const color_t* emu_video(void) {
	return video;
}
