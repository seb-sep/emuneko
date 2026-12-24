// Minimal C shim over upstream melonDS's static `core` library.
//
// Exposes an opaque `MelonNds` handle (no process-wide emulator globals) and
// implements `melonDS::Platform` with standard C++ synchronization primitives
// and no host filesystem access.

#include <chrono>
#include <condition_variable>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <thread>

#include "Args.h"
#include "FreeBIOS.h"
#include "NDS.h"
#include "NDSCart.h"
#include "Platform.h"
#include "Savestate.h"
#include "SPI_Firmware.h"

using namespace melonDS;

struct MelonNds {
    std::unique_ptr<NDS> nds;
    std::string rom_name;
    bool save_dirty = false;
    bool stopped = false;
};

// --------------------------------------------------------------------------
// melonDS::Platform implementation
// --------------------------------------------------------------------------

namespace melonDS::Platform {

void SignalStop(StopReason /*reason*/, void* userdata) {
    if (auto* ctx = static_cast<MelonNds*>(userdata)) {
        ctx->stopped = true;
    }
}

struct FileHandle {};

std::string GetLocalFilePath(const std::string& filename) { return filename; }
FileHandle* OpenFile(const std::string&, FileMode) { return nullptr; }
FileHandle* OpenLocalFile(const std::string&, FileMode) { return nullptr; }
bool FileExists(const std::string&) { return false; }
bool LocalFileExists(const std::string&) { return false; }
bool CheckFileWritable(const std::string&) { return false; }
bool CheckLocalFileWritable(const std::string&) { return false; }
bool CloseFile(FileHandle*) { return false; }
bool IsEndOfFile(FileHandle*) { return true; }
bool FileReadLine(char*, int, FileHandle*) { return false; }
u64 FilePosition(FileHandle*) { return 0; }
bool FileSeek(FileHandle*, s64, FileSeekOrigin) { return false; }
void FileRewind(FileHandle*) {}
u64 FileRead(void*, u64, u64, FileHandle*) { return 0; }
bool FileFlush(FileHandle*) { return false; }
u64 FileWrite(const void*, u64, u64, FileHandle*) { return 0; }
u64 FileWriteFormatted(FileHandle*, const char*, ...) { return 0; }
u64 FileLength(FileHandle*) { return 0; }

void Log(LogLevel /*level*/, const char* fmt, ...) {
    static const bool enabled = std::getenv("EMUNEKO_MELONDS_LOG") != nullptr;
    if (!enabled || fmt == nullptr) return;
    va_list args;
    va_start(args, fmt);
    std::fprintf(stderr, "[melonDS] ");
    std::vfprintf(stderr, fmt, args);
    va_end(args);
}

struct Thread {
    std::thread t;
    explicit Thread(std::function<void()> fn) : t(std::move(fn)) {}
};

Thread* Thread_Create(std::function<void()> func) {
    return new Thread(std::move(func));
}

void Thread_Free(Thread* thread) {
    if (!thread) return;
    if (thread->t.joinable()) thread->t.join();
    delete thread;
}

void Thread_Wait(Thread* thread) {
    if (thread && thread->t.joinable()) thread->t.join();
}

struct Semaphore {
    std::mutex mtx;
    std::condition_variable cv;
    int count = 0;
};

Semaphore* Semaphore_Create() { return new Semaphore(); }
void Semaphore_Free(Semaphore* sema) { delete sema; }

void Semaphore_Reset(Semaphore* sema) {
    if (!sema) return;
    std::lock_guard<std::mutex> lock(sema->mtx);
    sema->count = 0;
}

void Semaphore_Wait(Semaphore* sema) {
    if (!sema) return;
    std::unique_lock<std::mutex> lock(sema->mtx);
    sema->cv.wait(lock, [&] { return sema->count > 0; });
    --sema->count;
}

bool Semaphore_TryWait(Semaphore* sema, int timeout_ms) {
    if (!sema) return false;
    std::unique_lock<std::mutex> lock(sema->mtx);
    if (timeout_ms <= 0) {
        if (sema->count <= 0) return false;
        --sema->count;
        return true;
    }
    if (!sema->cv.wait_for(lock, std::chrono::milliseconds(timeout_ms),
                           [&] { return sema->count > 0; })) {
        return false;
    }
    --sema->count;
    return true;
}

void Semaphore_Post(Semaphore* sema, int count) {
    if (!sema || count <= 0) return;
    {
        std::lock_guard<std::mutex> lock(sema->mtx);
        sema->count += count;
    }
    if (count == 1) {
        sema->cv.notify_one();
    } else {
        sema->cv.notify_all();
    }
}

struct Mutex {
    std::mutex mtx;
};

Mutex* Mutex_Create() { return new Mutex(); }
void Mutex_Free(Mutex* mutex) { delete mutex; }
void Mutex_Lock(Mutex* mutex) { if (mutex) mutex->mtx.lock(); }
void Mutex_Unlock(Mutex* mutex) { if (mutex) mutex->mtx.unlock(); }
bool Mutex_TryLock(Mutex* mutex) { return mutex && mutex->mtx.try_lock(); }

void Sleep(u64 usecs) {
    std::this_thread::sleep_for(std::chrono::microseconds(usecs));
}

u64 GetMSCount() {
    using namespace std::chrono;
    return static_cast<u64>(
        duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count());
}

u64 GetUSCount() {
    using namespace std::chrono;
    return static_cast<u64>(
        duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count());
}

void WriteNDSSave(const u8* /*savedata*/, u32 /*savelen*/, u32 /*writeoffset*/,
                  u32 /*writelen*/, void* userdata) {
    if (auto* ctx = static_cast<MelonNds*>(userdata)) {
        ctx->save_dirty = true;
    }
}

void WriteGBASave(const u8*, u32, u32, u32, void*) {}
void WriteFirmware(const Firmware&, u32, u32, void*) {}
void WriteDateTime(int, int, int, int, int, int, void*) {}

void MP_Begin(void*) {}
void MP_End(void*) {}
int MP_SendPacket(u8*, int, u64, void*) { return 0; }
int MP_RecvPacket(u8*, u64*, void*) { return 0; }
int MP_SendCmd(u8*, int, u64, void*) { return 0; }
int MP_SendReply(u8*, int, u64, u16, void*) { return 0; }
int MP_SendAck(u8*, int, u64, void*) { return 0; }
int MP_RecvHostPacket(u8*, u64*, void*) { return 0; }
u16 MP_RecvReplies(u8*, u64, u16, void*) { return 0; }

int Net_SendPacket(u8*, int, void*) { return 0; }
int Net_RecvPacket(u8*, void*) { return 0; }

void Camera_Start(int, void*) {}
void Camera_Stop(int, void*) {}
void Camera_CaptureFrame(int, u32*, int, int, bool, void*) {}

void Mic_Start(void*) {}
void Mic_Stop(void*) {}
int Mic_ReadInput(s16*, int, void*) { return 0; }

struct AACDecoder {};
AACDecoder* AAC_Init() { return nullptr; }
void AAC_DeInit(AACDecoder*) {}
bool AAC_Configure(AACDecoder*, int, int) { return false; }
bool AAC_DecodeFrame(AACDecoder*, const void*, int, void*, int) { return false; }

bool Addon_KeyDown(KeyType, void*) { return false; }
void Addon_RumbleStart(u32, void*) {}
void Addon_RumbleStop(void*) {}
float Addon_MotionQuery(MotionQueryType, void*) { return 0.0f; }

struct DynamicLibrary {};
DynamicLibrary* DynamicLibrary_Load(const char*) { return nullptr; }
void DynamicLibrary_Unload(DynamicLibrary*) {}
void* DynamicLibrary_LoadFunction(DynamicLibrary*, const char*) { return nullptr; }

}  // namespace melonDS::Platform

// --------------------------------------------------------------------------
// C API
// --------------------------------------------------------------------------

extern "C" {

MelonNds* melonds_create(const uint8_t* rom, uint32_t rom_len, const char* rom_name,
                         const uint8_t* save, uint32_t save_len, double sample_rate) {
    if (!rom || rom_len == 0) return nullptr;

    auto ctx = std::make_unique<MelonNds>();
    ctx->rom_name = rom_name ? rom_name : "";

    NDSCart::NDSCartArgs cart_args{};
    if (save && save_len > 0) {
        cart_args.SRAM = std::make_unique<u8[]>(save_len);
        std::memcpy(cart_args.SRAM.get(), save, save_len);
        cart_args.SRAMLength = save_len;
    }

    auto cart = NDSCart::ParseROM(rom, rom_len, ctx.get(), std::move(cart_args));
    if (!cart) return nullptr;

    NDSArgs args{};
    args.JIT = std::nullopt;
    args.OutputSampleRate = sample_rate > 0.0 ? sample_rate : 48000.0;

    ctx->nds = std::make_unique<NDS>(std::move(args), ctx.get());
    ctx->nds->SetNDSCart(std::move(cart));
    ctx->nds->Reset();
    ctx->nds->SetupDirectBoot(ctx->rom_name);
    ctx->nds->Start();
    ctx->nds->SetKeyMask(0xFFF);
    return ctx.release();
}

void melonds_destroy(MelonNds* ctx) {
    if (!ctx) return;
    if (ctx->nds) ctx->nds->Stop();
    delete ctx;
}

void melonds_reset(MelonNds* ctx) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->Reset();
    ctx->nds->SetupDirectBoot(ctx->rom_name);
    ctx->nds->Start();
    ctx->stopped = false;
}

void melonds_set_keys(MelonNds* ctx, uint32_t mask) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->SetKeyMask(mask);
}

void melonds_touch(MelonNds* ctx, uint16_t x, uint16_t y) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->TouchScreen(x, y);
}

void melonds_release_touch(MelonNds* ctx) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->ReleaseScreen();
}

void melonds_set_lid_closed(MelonNds* ctx, bool closed) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->SetLidClosed(closed);
}

void melonds_set_sample_rate(MelonNds* ctx, double rate) {
    if (!ctx || !ctx->nds || rate <= 0.0) return;
    ctx->nds->SPU.SetOutputSampleRate(rate);
}

void melonds_run_frame(MelonNds* ctx) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->RunFrame();
}

bool melonds_get_framebuffers(MelonNds* ctx, const uint32_t** top, const uint32_t** bottom) {
    if (!ctx || !ctx->nds) return false;
    void* t = nullptr;
    void* b = nullptr;
    if (!ctx->nds->GPU.GetFramebuffers(&t, &b) || !t || !b) return false;
    *top = static_cast<const uint32_t*>(t);
    *bottom = static_cast<const uint32_t*>(b);
    return true;
}

int melonds_read_audio(MelonNds* ctx, int16_t* buf, int max_samples) {
    if (!ctx || !ctx->nds || !buf || max_samples <= 0) return 0;
    return ctx->nds->SPU.ReadOutput(buf, max_samples);
}

void melonds_drain_audio(MelonNds* ctx) {
    if (!ctx || !ctx->nds) return;
    ctx->nds->SPU.DrainOutput();
}

const uint8_t* melonds_save_data(const MelonNds* ctx, uint32_t* len) {
    if (!ctx || !ctx->nds) {
        if (len) *len = 0;
        return nullptr;
    }
    const u32 n = ctx->nds->GetNDSSaveLength();
    const u8* p = ctx->nds->GetNDSSave();
    if (len) *len = (p && n > 0) ? n : 0;
    return (p && n > 0) ? p : nullptr;
}

bool melonds_take_save_dirty(MelonNds* ctx) {
    if (!ctx) return false;
    bool d = ctx->save_dirty;
    ctx->save_dirty = false;
    return d;
}

uint8_t* melonds_snapshot(MelonNds* ctx, uint32_t* len) {
    if (len) *len = 0;
    if (!ctx || !ctx->nds) return nullptr;
    Savestate state{};
    if (!ctx->nds->DoSavestate(&state) || state.Error) return nullptr;
    u32 n = state.Length();
    if (n == 0) return nullptr;
    auto* out = static_cast<uint8_t*>(std::malloc(n));
    if (!out) return nullptr;
    std::memcpy(out, state.Buffer(), n);
    if (len) *len = n;
    return out;
}

void melonds_free_buf(uint8_t* ptr) {
    std::free(ptr);
}

bool melonds_restore(MelonNds* ctx, const uint8_t* data, uint32_t len) {
    if (!ctx || !ctx->nds || !data || len == 0) return false;
    // Savestate takes a non-const void* even when loading (`save = false`).
    Savestate state(const_cast<uint8_t*>(data), len, false);
    if (state.Error) return false;
    return ctx->nds->DoSavestate(&state) && !state.Error;
}

}  // extern "C"
