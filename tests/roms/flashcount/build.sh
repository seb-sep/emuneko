#!/bin/sh
# Rebuild flashcount_64k.gba and flashcount_128k.gba. Needs clang with the ARM
# target and rust-lld / rust-objcopy (from `rustup component add llvm-tools`),
# or any arm-none-eabi binutils.
set -eu
cd "$(dirname "$0")"
BIN="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin"
for n in 1 2; do
  clang --target=armv4t-none-eabi -c -Wa,--defsym,BANKS=$n flashcount.s -o /tmp/fc$n.o
  "$BIN/rust-lld" -flavor gnu -T link.ld /tmp/fc$n.o -o /tmp/fc$n.elf
  "$BIN/rust-objcopy" -O binary /tmp/fc$n.elf /tmp/fc$n.bin
done
python3 mkrom.py /tmp/fc1.bin flashcount_64k.gba FLASHCOUNT64 E
python3 mkrom.py /tmp/fc2.bin flashcount_128k.gba FLASHCNT128 F
