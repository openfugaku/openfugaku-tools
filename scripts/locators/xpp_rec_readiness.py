"""Port an X-Processor Pro rec-readiness record to another firmware by code.

    python3 scripts/locators/xpp_rec_readiness.py BODY VERSION UPDATE.DAT \
        --reference REFERENCE_BODY REFERENCE_VERSION REFERENCE_UPDATE.DAT [--check]

A rec-readiness record names four state words (UI mode, pending mode, system
mode, menu flag) and two stock routines whose bytes must stay intact. X-Pro2
5.11 is built from the same source as X-T20 2.11: the routines are the same
instructions at other addresses and the state words sit in the same structures
at other addresses. So the locator reads the reference firmware's checked-in
record and finds each fact again in the target by code:

- an identity routine is the one place in the target whose instructions equal
  the reference routine's once MOVW/MOVT immediates, branch offsets and
  PC-relative literal offsets are masked out;
- a state word is the address that the reference's accesses to it compute in
  the target. Every load or store in the reference whose address resolves to
  the word (base from MOVW/MOVT or a literal, plus an immediate or a MOVW-built
  register offset) is matched, with the twelve instructions before it and
  every immediate and offset masked, to the one place in the target with the
  same instructions; the address that place computes is a vote. Accesses whose
  masked window occurs more than once in the target do not vote. With every
  offset masked, a window can also match code that reads a neighbouring field,
  so the word is the address named by at least nine votes in ten; a weaker
  majority stops the locator. The dissenting votes are printed.

The UI and system mode values at REC, the settle time and the word widths are
the reference's: the ported code compares the same values.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
With --check the record is compared with the checked-in file instead of
written. Ported from X-T20 2.11 it reproduces the X-T20 2.11 record itself
byte for byte.
"""

import argparse
import hashlib
import json
import struct
import sys
from collections import Counter
from collections.abc import Iterator
from pathlib import Path
from typing import Any, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import imm12, movw_value
from xpp_image import ROOT, Image, firmware_id

SCHEMA = "https://fujimod.com/schemas/rec-readiness.generated.schema.json"
WORDS = ("ui_mode", "pending_mode", "system_mode", "menu_active")
WINDOW = 12
MASK = 0xFFFFFFFF


def is_transfer(word: int) -> bool:
    """LDR/STR/LDRB/STRB, immediate or register offset."""
    return (word >> 26) & 3 == 1 and word >> 28 != 0xF


def is_halfword(word: int) -> bool:
    """LDRH/STRH/LDRSB/LDRSH/LDRD/STRD."""
    return word & 0x0E000090 == 0x00000090 and (word >> 5) & 3 != 0


def fingerprint(word: int) -> int:
    """The instruction with every address-like immediate masked out."""
    if word & 0x0FB00000 == 0x03000000:  # movw / movt
        return word & 0xFFF0F000
    if (word >> 25) & 7 == 5:  # b / bl
        return word & 0xFF000000
    if is_transfer(word) and not word & (1 << 25):
        return word & 0xFFFFF000
    if is_halfword(word) and word & (1 << 22):
        return word & 0xFFFFF0F0
    if word & 0x0FE00000 in (0x02800000, 0x02400000):  # add / sub immediate
        return word & 0xFFFFF000
    return word


def packed(data: bytes) -> bytes:
    count = len(data) // 4
    return struct.pack(
        f"<{count}I", *map(fingerprint, struct.unpack_from(f"<{count}I", data))
    )


class Code:
    """One image's units with their masked fingerprints, for searching."""

    def __init__(self, image: Image) -> None:
        self.image = image
        self.units = [(base, data, packed(data)) for base, data in image.units]

    def places(self, needle: bytes, limit: int = 2) -> list[int]:
        found = []
        for base, _, prints in self.units:
            index = prints.find(needle)
            while index >= 0:
                if index % 4 == 0:
                    found.append(base + index)
                    if len(found) >= limit:
                        return found
                index = prints.find(needle, index + 1)
        return found


def accesses(image: Image, base: int, data: bytes) -> Iterator[tuple[int, int]]:
    """Yield (address, effective address) for every load or store whose
    address the preceding constant-building instructions determine."""
    count = len(data) // 4
    words = cast(tuple[int, ...], struct.unpack_from(f"<{count}I", data))
    known: dict[int, int] = {}
    for index, word in enumerate(words):
        pc = base + 4 * index
        rd = (word >> 12) & 0xF
        rn = (word >> 16) & 0xF
        if word >> 28 == 0xF:
            known.clear()
            continue
        if word & 0x0FF00000 == 0x03000000:  # movw
            known[rd] = movw_value(word)
            continue
        if word & 0x0FF00000 == 0x03400000:  # movt
            if rd in known:
                known[rd] = (known[rd] & 0xFFFF) | (movw_value(word) << 16)
            continue
        if word & 0x0FE00000 in (0x02800000, 0x02400000) and rn in known:
            offset = imm12(word)
            add = word & 0x0FE00000 == 0x02800000
            known[rd] = (known[rn] + (offset if add else -offset)) & MASK
            continue
        if word & 0x0FFF0FF0 == 0x01A00000:  # mov rd, rm
            if word & 0xF in known:
                known[rd] = known[word & 0xF]
            else:
                known.pop(rd, None)
            continue
        if is_transfer(word) or is_halfword(word):
            load = bool(word & (1 << 20))
            up = bool(word & (1 << 23))
            if is_transfer(word):
                register = bool(word & (1 << 25))
                if register and (word >> 4) & 0xFF:
                    offset = None  # shifted register offset
                elif register:
                    offset = known.get(word & 0xF)
                else:
                    offset = word & 0xFFF
            elif word & (1 << 22):
                offset = ((word >> 4) & 0xF0) | (word & 0xF)
            else:
                offset = known.get(word & 0xF)
            if rn == 15 and load and is_transfer(word) and not word & (1 << 25):
                assert offset is not None
                literal = (pc + 8 + (offset if up else -offset)) & MASK
                if image.mapped(literal) and image.mapped(literal + 3):
                    known[rd] = image.word(literal)
                else:
                    known.pop(rd, None)
                continue
            if rn in known and offset is not None and word & (1 << 24):
                yield pc, (known[rn] + (offset if up else -offset)) & MASK
            if word & (1 << 21) or not word & (1 << 24):
                known.pop(rn, None)
            if load:
                known.pop(rd, None)
            continue
        if (word >> 25) & 7 == 5 or word & 0x0FFFFFF0 == 0x012FFF10:
            known.clear()  # a branch, a call or bx
            continue
        if (word >> 25) & 7 == 4:  # ldm / stm
            if word & (1 << 20):
                known.clear()
            continue
        if (word >> 26) & 3 == 0:
            opcode = (word >> 21) & 0xF
            if not 8 <= opcode <= 11 or not word & (1 << 20):
                known.pop(rd, None)  # a data-processing result, not a compare


def resolve(code: Code, place: int) -> int | None:
    """The effective address the access at the end of the window computes."""
    start = place - 4 * WINDOW
    base, data = code.image.unit(start)
    window = data[start - base : place - base + 4]
    for pc, address in accesses(code.image, start, window):
        if pc == place:
            return address
    return None


def port_word(reference: Code, target: Code, word: dict[str, int]) -> int:
    low = word["address"]
    high = low + word["bytes"]
    votes: Counter[int] = Counter()
    for base, data, prints in reference.units:
        for pc, address in accesses(reference.image, base, data):
            if not low <= address < high or pc - 4 * WINDOW < base:
                continue
            offset = pc - base
            needle = prints[offset - 4 * WINDOW : offset + 4]
            places = target.places(needle)
            if len(places) != 1:
                continue
            place = places[0] + 4 * WINDOW
            computed = resolve(target, place)
            if computed is not None:
                votes[computed - (address - low)] += 1
    if not votes:
        raise SystemExit(f"no access to {low:#x} has one place in the target")
    named = ", ".join(f"{a:#x} ({n})" for a, n in votes.most_common())
    (address, count), total = votes.most_common(1)[0], sum(votes.values())
    if 10 * count < 9 * total:
        raise SystemExit(f"accesses to {low:#x} disagree in the target: {named}")
    print(f"{low:#x} -> {named}", file=sys.stderr)
    return address


def port_check(
    reference: Code, target: Code, check: dict[str, Any]
) -> dict[str, object]:
    address, size = check["address"], check["size"]
    base, data = reference.image.unit(address)
    needle = packed(data[address - base : address - base + size - size % 4])
    places = target.places(needle)
    if len(places) != 1:
        raise SystemExit(f"routine {address:#x} has {len(places)} places in the target")
    found = places[0]
    print(f"{address:#x} -> {found:#x} ({size} bytes)", file=sys.stderr)
    return {
        "address": found,
        "size": size,
        "sha256": hashlib.sha256(target.image.read(found, size)).hexdigest(),
    }


def verified(image: Image, body: str, version: str) -> tuple[str, Path]:
    identity = firmware_id(body, version)
    folder = ROOT / "catalog/firmware" / body / version
    firmware = json.loads((folder / "firmware.json").read_text())
    if firmware["id"] != identity or firmware["update"]["sha256"] != image.sha256:
        raise SystemExit(f"update does not match the {identity} firmware record")
    return identity, folder


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument(
        "--reference", nargs=3, required=True, metavar=("BODY", "VERSION", "UPDATE")
    )
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    reference_image = Image(Path(arguments.reference[2]))
    _, reference_folder = verified(reference_image, *arguments.reference[:2])
    source = json.loads((reference_folder / "rec-readiness.generated.json").read_text())
    image = Image(arguments.update)
    identity, folder = verified(image, arguments.body, arguments.version)
    reference, target = Code(reference_image), Code(image)
    record = {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{identity}-rec-readiness",
        "firmware_id": identity,
        "firmware_sha256": image.sha256,
    }
    for name in WORDS:
        record[name] = {
            "address": port_word(reference, target, source[name]),
            "bytes": source[name]["bytes"],
        }
    for name in ("rec_ui_mode", "rec_system_mode", "settle_milliseconds"):
        record[name] = source[name]
    record["identity_checks"] = [
        port_check(reference, target, check) for check in source["identity_checks"]
    ]
    text = json.dumps(record, indent=2) + "\n"
    path = folder / "rec-readiness.generated.json"
    if arguments.check:
        if not path.exists() or path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
