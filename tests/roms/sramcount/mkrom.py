#!/usr/bin/env python3
"""Build sramcount.sfc, a tiny SNES homebrew for emuneko's tests: a boot
counter in battery-backed SRAM, shown as the color of the screen's bottom
half (see README.md).

There's no assembler involved: the 65816 code below is hand-encoded, one
instruction per line, with a two-pass label fixup. LoROM, 32 KiB, 2 KiB SRAM.

usage: mkrom.py OUT.sfc
"""
import sys

ORG = 0x8000
BLUE = 0x7C00
# Bottom-half color for boot count & 3 (BGR555).
COLORS = [0x001F, 0x03E0, 0x03FF, 0x7C1F]  # red, green, yellow, magenta


def lo(v):
    return v & 0xFF


def hi(v):
    return (v >> 8) & 0xFF


def program():
    """(label or bytes) items; ("abs", label, extra) is a 16-bit address."""
    return [
        "reset",
        [0x78],                    # sei
        [0x18],                    # clc
        [0xFB],                    # xce            native mode
        [0xE2, 0x30],              # sep #$30       8-bit A, X, Y
        [0xA9, 0x80],              # lda #$80
        [0x8D, 0x00, 0x21],        # sta $2100      forced blank
        [0x9C, 0x00, 0x42],        # stz $4200      no NMI, no IRQ
        [0x9C, 0x0C, 0x42],        # stz $420C      HDMA off
        [0x9C, 0x2C, 0x21],        # stz $212C      no layers: backdrop only
        [0x9C, 0x2D, 0x21],        # stz $212D
        [0x9C, 0x30, 0x21],        # stz $2130      no color math
        [0x9C, 0x31, 0x21],        # stz $2131
        # SRAM $70:0000 = boot count, $70:0001 = $A5 once initialized.
        [0xAF, 0x01, 0x00, 0x70],  # lda $700001
        [0xC9, 0xA5],              # cmp #$A5
        [0xF0, 12],                # beq counted
        [0xA9, 0x00],              # lda #0
        [0x8F, 0x00, 0x00, 0x70],  # sta $700000
        [0xA9, 0xA5],              # lda #$A5
        [0x8F, 0x01, 0x00, 0x70],  # sta $700001
        "counted",
        [0xAF, 0x00, 0x00, 0x70],  # lda $700000
        [0x1A],                    # inc a
        [0x8F, 0x00, 0x00, 0x70],  # sta $700000
        [0x29, 0x03],              # and #3
        [0x0A],                    # asl a
        [0xAA],                    # tax            X = color offset
        # HDMA table at $00:0100 (WRAM): 112 lines blue, 112 lines
        # COLORS[count & 3], end. Each entry writes CGADD twice (0) and
        # CGDATA twice (the color): backdrop color per screen half.
        [0xA9, 0x70],              # lda #112
        [0x8D, 0x00, 0x01],        # sta $0100
        [0x8D, 0x05, 0x01],        # sta $0105
        [0x9C, 0x01, 0x01],        # stz $0101
        [0x9C, 0x02, 0x01],        # stz $0102
        [0x9C, 0x06, 0x01],        # stz $0106
        [0x9C, 0x07, 0x01],        # stz $0107
        [0x9C, 0x0A, 0x01],        # stz $010A
        [0xA9, lo(BLUE)],          # lda #<BLUE
        [0x8D, 0x03, 0x01],        # sta $0103
        [0xA9, hi(BLUE)],          # lda #>BLUE
        [0x8D, 0x04, 0x01],        # sta $0104
        [0xBD, ("abs", "colors", 0)],  # lda colors,x
        [0x8D, 0x08, 0x01],        # sta $0108
        [0xBD, ("abs", "colors", 1)],  # lda colors+1,x
        [0x8D, 0x09, 0x01],        # sta $0109
        # Backdrop (CGRAM 0) blue before HDMA's first write.
        [0x9C, 0x21, 0x21],        # stz $2121
        [0xA9, lo(BLUE)],          # lda #<BLUE
        [0x8D, 0x22, 0x21],        # sta $2122
        [0xA9, hi(BLUE)],          # lda #>BLUE
        [0x8D, 0x22, 0x21],        # sta $2122
        # HDMA channel 0: mode 3 (a, a, a+1, a+1) to $2121, table $00:0100.
        [0xA9, 0x03],              # lda #3
        [0x8D, 0x00, 0x43],        # sta $4300
        [0xA9, 0x21],              # lda #$21
        [0x8D, 0x01, 0x43],        # sta $4301
        [0x9C, 0x02, 0x43],        # stz $4302
        [0xA9, 0x01],              # lda #1
        [0x8D, 0x03, 0x43],        # sta $4303
        [0x9C, 0x04, 0x43],        # stz $4304
        [0xA9, 0x01],              # lda #1
        [0x8D, 0x0C, 0x42],        # sta $420C      HDMA channel 0 on
        [0xA9, 0x0F],              # lda #$0F
        [0x8D, 0x00, 0x21],        # sta $2100      display on, full brightness
        "loop",
        [0x80, 0xFE],              # bra loop
        "rti",
        [0x40],                    # rti
        "colors",
        [b for c in COLORS for b in (lo(c), hi(c))],
    ]


def assemble(items):
    labels, pc = {}, ORG
    for it in items:  # pass 1: addresses
        if isinstance(it, str):
            labels[it] = pc
        else:
            pc += sum(2 if isinstance(b, tuple) else 1 for b in it)
    out = bytearray()
    for it in items:  # pass 2: bytes
        if isinstance(it, str):
            continue
        for b in it:
            if isinstance(b, tuple):
                v = labels[b[1]] + b[2]
                out += bytes([lo(v), hi(v)])
            else:
                out.append(b)
    return out, labels


def main():
    code, labels = assemble(program())
    rom = bytearray(b"\xFF" * 0x8000)
    rom[: len(code)] = code
    h = 0x7FC0  # LoROM header ($00:FFC0)
    rom[h : h + 21] = b"EMUNEKO SRAMCOUNT".ljust(21)
    rom[h + 0x15] = 0x20  # LoROM, slow ROM
    rom[h + 0x16] = 0x02  # ROM + RAM + battery
    rom[h + 0x17] = 0x05  # ROM 32 KiB (2^5 KiB)
    rom[h + 0x18] = 0x01  # SRAM 2 KiB (2^1 KiB)
    rom[h + 0x19] = 0x01  # North America
    rom[h + 0x1A] = 0x00  # maker
    rom[h + 0x1B] = 0x00  # version
    rom[h + 0x1C : h + 0x20] = b"\xFF\xFF\x00\x00"  # checksum placeholder
    rti, reset = labels["rti"], labels["reset"]
    # Native vectors ($FFE4: COP, BRK, ABORT, NMI, -, IRQ), then emulation
    # ($FFF4: COP, -, ABORT, NMI, RESET, IRQ/BRK).
    for at in (0x7FE4, 0x7FE6, 0x7FE8, 0x7FEA, 0x7FEE, 0x7FF4, 0x7FF8, 0x7FFA, 0x7FFE):
        rom[at : at + 2] = bytes([lo(rti), hi(rti)])
    rom[0x7FFC:0x7FFE] = bytes([lo(reset), hi(reset)])
    s = sum(rom) & 0xFFFF
    rom[h + 0x1C : h + 0x20] = bytes([lo(s ^ 0xFFFF), hi(s ^ 0xFFFF), lo(s), hi(s)])
    open(sys.argv[1], "wb").write(rom)


main()
