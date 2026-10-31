// Layout probe: compiled with the exact defines and include paths cmake used
// for libmgba (read from flags.make), and compared at runtime against the
// layout bindgen produced (mgba_sys::check_layout). Catches the class of bug
// where a -D flag that changes struct layout reaches the C build but not
// bindgen, which silently shifts the mCore vtable.
#include <stddef.h>
#include "wrapper.h"

const size_t emuneko_mgba_layout[] = {
	sizeof(struct mCore),
	offsetof(struct mCore, board),
	offsetof(struct mCore, opts),
	offsetof(struct mCore, init),
	offsetof(struct mCore, deinit),
	offsetof(struct mCore, setVideoBuffer),
	offsetof(struct mCore, setAudioBufferSize),
	offsetof(struct mCore, getAudioChannel),
	offsetof(struct mCore, reset),
	offsetof(struct mCore, runFrame),
	offsetof(struct mCore, setKeys),
	offsetof(struct mCore, loadROM),
	offsetof(struct mCore, loadSave),
	offsetof(struct mCore, loadBIOS),
	offsetof(struct mCore, config),
	sizeof(struct GBA),
	offsetof(struct GBA, memory),
	offsetof(struct GBA, audio),
	offsetof(struct GBAMemory, savedata),
	offsetof(struct GBASavedata, type),
	offsetof(struct GBAAudio, sampleInterval),
};
const size_t emuneko_mgba_layout_len = sizeof(emuneko_mgba_layout) / sizeof(emuneko_mgba_layout[0]);
