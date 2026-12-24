#!/bin/sh
# Rebuild ../../assets/sd-boot-v1-xt1-first-stage.generated.{bin,json}. TC is the toolchain prefix.
set -eu
cd "$(dirname "$0")"
TC=${TC:-arm-none-eabi-}
OUT=../../assets/sd-boot-v1-xt1-first-stage.generated
SIZE=30670848 # ffmain.bin of X-T1 5.52
ELF=$(mktemp)
trap 'rm -f "$ELF"' EXIT
"${TC}gcc" -mcpu=cortex-r4 -mthumb -mfloat-abi=soft -Os -ffreestanding -fno-builtin \
	-fno-tree-loop-distribute-patterns -nostdlib -Wall -Wextra -Werror \
	-DIMAGE_SIZE=${SIZE}u -DIMAGE_CRC=0x35a1c94fu \
	-T link.ld -Wl,--no-warn-rwx-segments -Wl,--build-id=none -o "$ELF" start.S first_stage.c
"${TC}objcopy" -O binary "$ELF" "$OUT.bin"
chmod 644 "$OUT.bin"
# GCC compares the running CRC before its final inversion, so the program holds the complement.
printf '{\n  "schema": 1,\n  "image_size": %d,\n  "crc32_complement_placeholder": %d\n}\n' \
	"$SIZE" $((0x35a1c94f ^ 0xffffffff)) > "$OUT.json"
