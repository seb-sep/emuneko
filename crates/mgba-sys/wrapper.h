// Everything bindgen (and layout.c) sees. No <mgba/flags.h>: libmgba's own
// sources never include it, they get their configuration from cmake's -D
// flags, which build.rs passes here too. flags.h can disagree with them: on
// the "Generic" platform (wasm) it says MINIMAL_CORE, which drops a field
// from struct mCore that libmgba still has.
#include <mgba/core/core.h>
#include <mgba/core/config.h>
#include <mgba/core/log.h>
#include <mgba/core/blip_buf.h>
#include <mgba/gba/core.h>
#include <mgba-util/vfs.h>
#include <mgba/core/serialize.h>
// Internal headers: the save type (read back and forced), the audio sample
// interval, GBAIsROM/GBAIsBIOS. Not stable API; pinned with the submodule.
#include <mgba/internal/gba/gba.h>
#include <mgba/internal/gba/savedata.h>
// Cartridge overrides (tests force HW_RTC through GBAOverrideApply).
#include <mgba/internal/gba/overrides.h>
// The link cable: lockstep between cores in one process (GbaLink).
#include <mgba/core/lockstep.h>
#include <mgba/internal/gba/sio/lockstep.h>
