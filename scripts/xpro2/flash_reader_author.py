"""Author the X-Pro2 flash-reader helper (A32) and its build artifacts.

The helper implements the runtime contract pinned by crates/workflows
src/flash/xpp.rs `read_chunk` / `execute_command`:

    flash_reader            entry, called through the published service slot
    flash_reader_request    16 B: {op=1, source, size, destination} u32 LE
    flash_reader_result     24 B: {magic=1, status, calls, source, size, destination}

On entry it increments result.calls, echoes {source,size,destination} from
the request into the result, calls the stock reader

    flash_read_wait(r0=destination, r1=source, r2=size, r3=1)  @ 11597724

stores the returned status into result.status, writes result.magic = 1 and
returns 0 to the dispatcher. Callee-saved registers are preserved.

Usage: uv run --with keystone-engine --with capstone python <this> --base 0x0E40000 --stock-reader 11597724
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys

import capstone
from keystone import KS_ARCH_ARM, KS_MODE_ARM, Ks

STOCK_READER = 11597724  # 0xb0f79c flash_read_wait, from the corpus


def source(base: int, request: int, result: int, reader: int) -> str:
    """A32 source with absolute addresses baked in (movw/movt idiom)."""
    def words(address: int) -> str:
        return f"#0x{address & 0xFFFF:04x}"
    def hi(address: int) -> str:
        return f"#0x{address >> 16:04x}"
    return f"""
    push    {{r4, r5, r6, r7, lr}}
    movw    r4, {words(request)}
    movt    r4, {hi(request)}
    movw    r5, {words(result)}
    movt    r5, {hi(result)}
    ldr     r0, [r5, #8]
    add     r0, r0, #1
    str     r0, [r5, #8]
    ldr     r0, [r4, #4]
    str     r0, [r5, #12]
    ldr     r0, [r4, #8]
    str     r0, [r5, #16]
    ldr     r0, [r4, #12]
    str     r0, [r5, #20]
    ldr     r0, [r4, #12]
    ldr     r1, [r4, #4]
    ldr     r2, [r4, #8]
    mov     r3, #1
    movw    r6, {words(reader)}
    movt    r6, {hi(reader)}
    blx     r6
    str     r0, [r5, #4]
    mov     r0, #1
    str     r0, [r5, #0]
    mov     r0, #0
    pop     {{r4, r5, r6, r7, pc}}
"""


def build(base: int, reader: int = STOCK_READER) -> dict:
    entry = base
    request = base + 0x80
    result = request + 16
    asm = source(base, request, result, reader)
    ks = Ks(KS_ARCH_ARM, KS_MODE_ARM)
    code, _count = ks.asm(asm, addr=entry)
    image = bytes(code) + bytes(request - (entry + len(code)))  # pad to request
    image += bytes(16)  # request object, zeroed
    image += bytes(24)  # result object, zeroed
    md = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_ARM)
    decoded = list(md.disasm(image[: len(code)], entry))
    return {
        "base": base,
        "entry": entry,
        "entry_size": len(code),
        "request": request,
        "result": result,
        "image": image,
        "image_sha256": hashlib.sha256(image).hexdigest(),
        "decoded": [(hex(i.address), i.mnemonic, i.op_str) for i in decoded],
        "asm": asm,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", type=lambda s: int(s, 0), default=0x0E40000)
    parser.add_argument("--stock-reader", type=lambda s: int(s, 0), default=STOCK_READER)
    args = parser.parse_args()
    built = build(args.base, args.stock_reader)
    print(f"base          {built['base']:#x}")
    print(f"entry         {built['entry']:#x} size {built['entry_size']}")
    print(f"request       {built['request']:#x} (16 B)")
    print(f"result        {built['result']:#x} (24 B)")
    print(f"image         {len(built['image'])} bytes sha256 {built['image_sha256']}")
    print("decoded:")
    for row in built["decoded"]:
        print(f"   {row[0]}: {row[1]} {row[2]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())