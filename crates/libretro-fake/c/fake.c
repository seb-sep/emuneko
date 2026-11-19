/*
 * A tiny libretro core for testing emuneko's libretro frontend and the
 * symbol prefixing (libretro-build): built several times from this file,
 * with different prefixes, names and pixel formats (FAKE_NAME,
 * FAKE_FORMAT), and linked into one test binary.
 *
 * It draws a 4x2 frame whose first pixel encodes the held buttons (read
 * through the bitmask query, and bit by bit, which must agree), with
 * padding after each row; changes its timing on the first frame; sends one
 * duplicate (null) frame; counts frames in 8 bytes of save memory; asks
 * the environment for most of what the frontend answers; and exposes what
 * it learned through its "system RAM" region (see src/lib.rs's `Debug`).
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "libretro.h"

static retro_environment_t env;
static retro_video_refresh_t video;
static retro_audio_sample_t audio1;
static retro_audio_sample_batch_t audio_n;
static retro_input_poll_t poll_input;
static retro_input_state_t input;

struct debug {
    char option[16];
    char sysdir[64];
    char savedir[64];
    int32_t disc_index;
    int32_t ejected;
    uint32_t frames;
    uint32_t mask;
    uint32_t mask_bits;
    uint32_t quirks;
    int32_t bitmasks;
    int32_t can_dupe;
    int32_t game_size;
    int32_t resets;
    int32_t hw_render_refused;
};
static struct debug dbg;
static uint8_t sram[8];

#define W 4
#define H 2
#define PITCH_PAD 8

static bool set_eject_state(bool e) {
    dbg.ejected = e;
    return true;
}
static bool get_eject_state(void) { return dbg.ejected; }
static unsigned get_image_index(void) { return dbg.disc_index; }
static bool set_image_index(unsigned i) {
    if (!dbg.ejected || i >= 3)
        return false;
    dbg.disc_index = i;
    return true;
}
static unsigned get_num_images(void) { return 3; }
static bool replace_image_index(unsigned i, const struct retro_game_info *g) {
    (void)i;
    (void)g;
    return false;
}
static bool add_image_index(void) { return false; }

void retro_set_environment(retro_environment_t cb) { env = cb; }
void retro_set_video_refresh(retro_video_refresh_t cb) { video = cb; }
void retro_set_audio_sample(retro_audio_sample_t cb) { audio1 = cb; }
void retro_set_audio_sample_batch(retro_audio_sample_batch_t cb) { audio_n = cb; }
void retro_set_input_poll(retro_input_poll_t cb) { poll_input = cb; }
void retro_set_input_state(retro_input_state_t cb) { input = cb; }

void retro_init(void) {
    memset(&dbg, 0, sizeof dbg);
    memset(sram, 0, sizeof sram);
}
void retro_deinit(void) {}
unsigned retro_api_version(void) { return RETRO_API_VERSION; }

void retro_get_system_info(struct retro_system_info *info) {
    memset(info, 0, sizeof *info);
    info->library_name = FAKE_NAME;
    info->library_version = "0.1";
    info->valid_extensions = "bin";
    info->need_fullpath = false;
    info->block_extract = false;
}

void retro_get_system_av_info(struct retro_system_av_info *info) {
    memset(info, 0, sizeof *info);
    info->geometry.base_width = W;
    info->geometry.base_height = H;
    info->geometry.max_width = 2 * W;
    info->geometry.max_height = 2 * H;
    info->timing.fps = 60.0;
    info->timing.sample_rate = 44100.0;
}

void retro_set_controller_port_device(unsigned port, unsigned device) {
    (void)port;
    (void)device;
}
void retro_reset(void) { dbg.resets++; }

bool retro_load_game(const struct retro_game_info *game) {
    if (!game || !game->data || game->size == 0)
        return false;
    dbg.game_size = (int32_t)game->size;
    enum retro_pixel_format f = FAKE_FORMAT;
    if (!env(RETRO_ENVIRONMENT_SET_PIXEL_FORMAT, &f))
        return false;
    bool dupe = false;
    env(RETRO_ENVIRONMENT_GET_CAN_DUPE, &dupe);
    dbg.can_dupe = dupe;
    dbg.bitmasks = env(RETRO_ENVIRONMENT_GET_INPUT_BITMASKS, NULL);
    struct retro_variable v = {"fake_option", NULL};
    if (env(RETRO_ENVIRONMENT_GET_VARIABLE, &v) && v.value)
        strncpy(dbg.option, v.value, sizeof dbg.option - 1);
    const char *dir = NULL;
    if (env(RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY, &dir) && dir)
        strncpy(dbg.sysdir, dir, sizeof dbg.sysdir - 1);
    dir = NULL;
    if (env(RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY, &dir) && dir)
        strncpy(dbg.savedir, dir, sizeof dbg.savedir - 1);
    uint64_t quirks = RETRO_SERIALIZATION_QUIRK_MUST_INITIALIZE;
    env(RETRO_ENVIRONMENT_SET_SERIALIZATION_QUIRKS, &quirks);
    dbg.quirks = (uint32_t)quirks;
    struct retro_disk_control_ext_callback dc;
    memset(&dc, 0, sizeof dc);
    dc.set_eject_state = set_eject_state;
    dc.get_eject_state = get_eject_state;
    dc.get_image_index = get_image_index;
    dc.set_image_index = set_image_index;
    dc.get_num_images = get_num_images;
    dc.replace_image_index = replace_image_index;
    dc.add_image_index = add_image_index;
    env(RETRO_ENVIRONMENT_SET_DISK_CONTROL_EXT_INTERFACE, &dc);
    struct retro_hw_render_callback hw;
    memset(&hw, 0, sizeof hw);
    dbg.hw_render_refused = !env(RETRO_ENVIRONMENT_SET_HW_RENDER, &hw);
    struct retro_log_callback lc;
    if (env(RETRO_ENVIRONMENT_GET_LOG_INTERFACE, &lc) && lc.log)
        lc.log(RETRO_LOG_ERROR, "%s loaded %d bytes\n", FAKE_NAME, (int)game->size);
    printf("%s: stdout noise that must not reach the terminal\n", FAKE_NAME);
    return true;
}

bool retro_load_game_special(unsigned type, const struct retro_game_info *info, size_t n) {
    (void)type;
    (void)info;
    (void)n;
    return false;
}
void retro_unload_game(void) {}
unsigned retro_get_region(void) { return RETRO_REGION_NTSC; }

static void pixel(uint8_t *dst, unsigned r, unsigned g, unsigned b) {
#if FAKE_FORMAT == 1
    uint32_t px = 0xFF000000u | r << 16 | g << 8 | b;
    memcpy(dst, &px, 4);
#elif FAKE_FORMAT == 2
    uint16_t px = (uint16_t)((r >> 3) << 11 | (g >> 2) << 5 | (b >> 3));
    memcpy(dst, &px, 2);
#else
    uint16_t px = (uint16_t)(0x8000 | (r >> 3) << 10 | (g >> 3) << 5 | (b >> 3));
    memcpy(dst, &px, 2);
#endif
}

void retro_run(void) {
    poll_input();
    uint32_t mask = 0, bits = 0;
    if (dbg.bitmasks)
        mask = (uint32_t)input(0, RETRO_DEVICE_JOYPAD, 0, RETRO_DEVICE_ID_JOYPAD_MASK) & 0xFFFF;
    for (unsigned i = 0; i < 16; i++)
        if (input(0, RETRO_DEVICE_JOYPAD, 0, i))
            bits |= 1u << i;
    dbg.mask = mask;
    dbg.mask_bits = bits;

    if (dbg.frames == 0) {
        struct retro_system_av_info av;
        retro_get_system_av_info(&av);
        av.timing.fps = 30.0;
        av.timing.sample_rate = 22050.0;
        env(RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO, &av);
    }

    sram[0]++;

    audio1(100, -100);
    int16_t batch[6] = {1, 2, 3, 4, 5, 6};
    audio_n(batch, 3);

    if (dbg.frames == 3) {
        video(NULL, W, H, 0); /* a duplicate frame */
    } else {
        enum { BPP = FAKE_FORMAT == 1 ? 4 : 2, PITCH = W * BPP + PITCH_PAD };
        static uint8_t frame[PITCH * H];
        memset(frame, 0xAA, sizeof frame);
        for (unsigned i = 0; i < W * H; i++) {
            unsigned r = 30 * i, g = 255 - 30 * i, b = 10 * i;
            if (i == 0) {
                r = bits & 0xFF;
                g = bits >> 8;
                b = 0x40;
            }
            pixel(frame + (i / W) * PITCH + (i % W) * BPP, r, g, b);
        }
        video(frame, W, H, PITCH);
    }
    dbg.frames++;
}

size_t retro_serialize_size(void) { return 16; }

bool retro_serialize(void *data, size_t len) {
    if (len < 16 || dbg.frames < 2) /* RETRO_SERIALIZATION_QUIRK_MUST_INITIALIZE */
        return false;
    memcpy(data, sram, 8);
    memcpy((uint8_t *)data + 8, &dbg.frames, 4);
    memset((uint8_t *)data + 12, 0, 4);
    return true;
}

bool retro_unserialize(const void *data, size_t len) {
    if (len < 16)
        return false;
    memcpy(sram, data, 8);
    memcpy(&dbg.frames, (const uint8_t *)data + 8, 4);
    return true;
}

void retro_cheat_reset(void) {}
void retro_cheat_set(unsigned index, bool enabled, const char *code) {
    (void)index;
    (void)enabled;
    (void)code;
}

void *retro_get_memory_data(unsigned id) {
    if (id == RETRO_MEMORY_SAVE_RAM)
        return sram;
    if (id == RETRO_MEMORY_SYSTEM_RAM)
        return &dbg;
    return NULL;
}
size_t retro_get_memory_size(unsigned id) {
    if (id == RETRO_MEMORY_SAVE_RAM)
        return sizeof sram;
    if (id == RETRO_MEMORY_SYSTEM_RAM)
        return sizeof dbg;
    return 0;
}
