// What mGBA's "Generic" platform (the wasm32 build) leaves out: its POSIX
// and Windows ports provide this. (Memory mapping it covers itself, with
// malloc, in src/util/memory.c.)
#include <mgba-util/vfs.h>

#include <stddef.h>

// No filesystem: opening a path always fails. (emuneko hands mGBA ROMs and
// saves as in-memory or Rust-backed VFiles, never paths.)
struct VFile* VFileOpenFD(const char* path, int flags) {
	(void) path;
	(void) flags;
	return NULL;
}

