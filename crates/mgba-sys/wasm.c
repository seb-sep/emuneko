// What mGBA's "Generic" platform (the wasm32 build) leaves out: its POSIX
// and Windows ports provide these.
#include <mgba-util/memory.h>
#include <mgba-util/vfs.h>

#include <stdlib.h>

void* anonymousMemoryMap(size_t size) {
	return calloc(1, size);
}

void mappedMemoryFree(void* memory, size_t size) {
	(void) size;
	free(memory);
}

// No filesystem: opening a path always fails. (emuneko hands mGBA ROMs and
// saves as in-memory or Rust-backed VFiles, never paths.)
struct VFile* VFileOpenFD(const char* path, int flags) {
	(void) path;
	(void) flags;
	return NULL;
}
