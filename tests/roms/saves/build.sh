#!/bin/sh
# Rebuild the save test ROMs. Needs clang with the ARM target and rust-lld /
# rust-objcopy (from `rustup component add llvm-tools`). `cargo test` uses
# the committed .gba files and doesn't need any of this.
set -eu
cd "$(dirname "$0")"
BIN="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
CFLAGS="--target=armv4t-none-eabi -mcpu=arm7tdmi -marm -O2 -ffreestanding -nostdlib -fno-builtin -Wall -Wextra -Werror"
clang --target=armv4t-none-eabi -mcpu=arm7tdmi -c crt0.s -o "$T/crt0.o"

# name source title game-code [defines...]
rom() {
  name=$1 src=$2 title=$3 code=$4
  shift 4
  clang $CFLAGS "$@" -c "$src" -o "$T/$name.o"
  "$BIN/rust-lld" -flavor gnu -T link.ld "$T/crt0.o" "$T/$name.o" -o "$T/$name.elf"
  "$BIN/rust-objcopy" -O binary "$T/$name.elf" "$T/$name.bin"
  python3 mkrom.py "$T/$name.bin" "$name.gba" "$title" "$code"
}

rom sram sram.c SAVESRAM ZSSE '-DSAVEID="SRAM_V113"'
rom flash64 flash.c SAVEFLASH64 ZSFE -DBANKS=1 '-DSAVEID="FLASH512_V131"'
rom flash128 flash.c SAVEFLASH128 ZSGE -DBANKS=2 '-DSAVEID="FLASH1M_V103"'
rom flash128_nostr flash.c SAVEFLASHAUT ZSHE -DBANKS=2
rom eeprom512 eeprom.c SAVEEEP512 ZSIE -DADDR_BITS=6 '-DSAVEID="EEPROM_V124"'
rom eeprom8k eeprom.c SAVEEEP8K ZSJE -DADDR_BITS=14 '-DSAVEID="EEPROM_V124"'
rom eeprom8k_nostr eeprom.c SAVEEEPAUT ZSKE -DADDR_BITS=14
