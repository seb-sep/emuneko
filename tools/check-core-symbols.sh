#!/bin/sh
# Fail if two libretro core archives define the same global symbol.
#
# libretro cores export the same names (retro_run, retro_get_system_info,
# often log_cb, option_defs_us, ...), and Apple's linker silently takes
# whichever it loads first, so two cores in one binary would be one core
# driving the other's game. libretro-build prefixes the API functions and
# each core's `extra_renames`; this checks that nothing else collides,
# including libretro-common helpers a core bundles (filestream_open,
# path_basename, ...).
#
# Usage: tools/check-core-symbols.sh [target-dir]   (default: target)
# Run after building: it looks at the *-sys crates' newest build outputs.

set -eu

target="${1:-target}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The newest out/ with archives for each core crate (a target dir keeps older
# builds, and newer Cargo nests `<crate>/<hash>/out` instead of `<crate>-<hash>/out`).
cores=""
for crate in snes9x-sys beetle-psx-sys libretro-fake; do
    a="$(ls -t "$target"/*/build/"$crate"/*/out/*.a "$target"/*/build/"$crate"-*/out/*.a 2>/dev/null | head -n 1 || true)"
    [ -n "$a" ] && cores="$cores $crate:$(dirname "$a")"
done
[ -n "$cores" ] || { echo "no core builds under $target/*/build" >&2; exit 2; }

n=0
for entry in $cores; do
    dir="${entry#*:}"
    for a in "$dir"/*.a; do
        [ -e "$a" ] || continue
        n=$((n + 1))
        # Defined globals only (T, D, S, B, R, ...); strip a leading
        # underscore so macOS and Linux names agree. One list per archive:
        # a core's own archives never share a symbol (the link would
        # fail), and libretro-fake's three cores must not either.
        nm -g --defined-only "$a" 2>/dev/null \
            | awk 'NF == 3 { print $3 }' | sed 's/^_//' | sort -u > "$tmp/$n"
    done
    echo "${entry%%:*}: $dir"
done

# Symbols defined by more than one archive.
dups="$(cat "$tmp"/* | sort | uniq -d)"
if [ -n "$dups" ]; then
    echo "global symbols defined by more than one core:" >&2
    echo "$dups" | sed 's/^/  /' >&2
    exit 1
fi
echo "no shared global symbols ($n archives)"
