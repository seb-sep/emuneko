#!/bin/sh
# Rebuild the link cable test ROM, with the save ROMs' startup code, linker
# script, header tool and report block (../saves). Needs what they need (see
# ../saves/build.sh); `cargo test` uses the committed .gba.
set -eu
cd "$(dirname "$0")"
S=../saves
BIN="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
CFLAGS="--target=armv4t-none-eabi -mcpu=arm7tdmi -marm -O2 -ffreestanding -nostdlib -fno-builtin -Wall -Wextra -Werror"
clang --target=armv4t-none-eabi -mcpu=arm7tdmi -c "$S/crt0.s" -o "$T/crt0.o"
# name title game-code [defines...]
rom() {
  name=$1 title=$2 code=$3
  shift 3
  clang $CFLAGS "$@" -c link.c -o "$T/$name.o"
  "$BIN/rust-lld" -flavor gnu -T "$S/link.ld" "$T/crt0.o" "$T/$name.o" -o "$T/$name.elf"
  "$BIN/rust-objcopy" -O binary "$T/$name.elf" "$T/$name.bin"
  python3 "$S/mkrom.py" "$T/$name.bin" "$name.gba" "$title" "$code"
}

rom link LINKCABLE ZLKE
rom link_burst LINKBURST ZLBE -DBURST=300
rom link_late LINKLATE ZLLE -DPARENT_LATE=120 -DBURST=300
