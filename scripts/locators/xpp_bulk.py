"""Port an X-Processor Pro bulk record to another firmware by code.

    python3 scripts/locators/xpp_bulk.py BODY VERSION UPDATE.DAT \
        --reference BODY VERSION UPDATE.DAT [--reference ...] [--check]

A bulk record names the E1 transfer buffer the stock diagnostic query (tag
0x133) publishes, and the stock routines whose bytes must stay intact while
the buffer is read. X-Processor Pro firmwares are built from one source: the
routines are the same instructions at other addresses and the buffer is the
same buffer at another address. So the locator reads each reference
firmware's checked-in record and finds every fact again in the target by its
bytes, without interpreting the routines:

- A code check is the one place in the target whose instructions equal the
  reference routine's once MOVW/MOVT immediates, branch offsets and literal
  offsets are masked (scripts/locators/xpp_rec_readiness.py). A routine whose
  masked bytes occur more than once in the reference is matched together with
  its neighbouring instructions, grown until they occur once. When those
  neighbours differ in the target, the routine's exact places in the target
  are scored by how many 4-instruction pieces of the reference's 512 bytes
  around it they share; the best must score more than twice the next. A
  routine with no exact place is matched by its 8-instruction pieces: each
  piece found once in the target votes for where the routine starts; the
  place named by most votes must be the only one and agree on at least nine
  instructions in ten.
- The buffer is ported from a constant: some reference check builds the
  reference window (base + data offset) with a MOVW/MOVT pair. The target
  routine, aligned instruction by instruction, builds the target window with
  the instruction pair at the same place; the base is that value less the
  data offset. Every reference pair that builds the window must agree.
- Checks come from the first reference that names them, in that reference's
  order, then the names only a later reference has.

The query reply, tag, data offset, capacities, probes and scopes are the
reference's, moved with the window. `query_base`, the first field of the
query reply, is the reference's when the reference answers a value other than
its base (X-T2 4.41, X-T20 2.11 and GFX 50R 3.11 answer 0) and the ported base
otherwise. A physical X-Pro2 5.11 in service mode answered the query with base
0 and capacity 0x80020 (research/xpro2/usb-service-entry.md). Product and
internal version are the target's row in catalog/firmware-versions.generated.json.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
With --check the record is compared with the checked-in file instead of
written. Ported from itself, X-T20 2.11 and X-T2 4.41 reproduce their own
records byte for byte, and ported from X-T20 2.11, GFX 50R 3.11 reproduces
its record. X-Pro2 5.11 is ported from X-T20 2.11, with the flash aperture
translation check from X-T2 4.41:

    python3 scripts/locators/xpp_bulk.py xpro2 5.11 FWUP0008.DAT \
        --reference xt20 2.11 XT20.DAT --reference xt2 4.41 XT2.DAT
"""

import argparse
import hashlib
import json
import struct
import sys
from collections import Counter
from pathlib import Path
from typing import TypedDict

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import movw_value
from xpp_image import ROOT, Image
from xpp_rec_readiness import Code, packed, verified


class CodeCheck(TypedDict):
    name: str
    address: int
    size: int
    sha256: str


SEED = 8
CONTEXT = 0x200
AGREEMENT = 0.9


def masked_words(data: bytes) -> list[int]:
    return [int(word) for word in struct.unpack(f"<{len(data) // 4}I", packed(data))]


def unique_window(code: Code, address: int, size: int) -> tuple[int, bytes] | None:
    """The smallest masked window around the routine that occurs once in its own
    image, as (offset of the routine in the window, window bytes)."""
    base, data = code.image.unit(address)
    start, end = address - base, address - base + size
    for grow in range(0, CONTEXT + 4, 4):
        for before, after in ((grow, grow), (grow, 0), (0, grow)):
            low, high = start - before, end + after
            if low < 0 or high > len(data):
                continue
            needle = packed(data[low:high])
            if len(code.places(needle)) == 1:
                return before, needle
    return None


def voted(reference: Code, target: Code, address: int, size: int) -> int | None:
    """Where the routine starts in the target, from its 8-instruction pieces."""
    words = masked_words(reference.image.read(address, size))
    votes: Counter[int] = Counter()
    for index in range(0, len(words) - SEED + 1, SEED):
        piece = struct.pack(f"<{SEED}I", *words[index : index + SEED])
        places = target.places(piece)
        if len(places) == 1:
            votes[places[0] - 4 * index] += 1
    if not votes:
        return None
    ranked = votes.most_common(2)
    if len(ranked) > 1 and ranked[1][1] == ranked[0][1]:
        return None
    place = ranked[0][0]
    if not target.image.mapped(place) or not target.image.mapped(place + size - 1):
        return None
    found = masked_words(target.image.read(place, size))
    agree = sum(a == b for a, b in zip(words, found, strict=True))
    return place if agree >= AGREEMENT * len(words) else None


def pieces(code: Code, low: int, high: int) -> set[bytes]:
    """Every 4-instruction masked piece in [low, high) of one image."""
    base, data = code.image.unit(low)
    low, high = max(low - base, 0), min(high - base, len(data))
    words = masked_words(data[low - low % 4 : high - high % 4])
    return {struct.pack("<4I", *words[i : i + 4]) for i in range(len(words) - 3)}


def by_neighbours(reference: Code, target: Code, address: int, size: int) -> int | None:
    """Among the target places of the routine's exact bytes, the one whose
    neighbouring instructions share the most pieces with the reference's."""
    base, data = reference.image.unit(address)
    needle = packed(data[address - base : address - base + size])
    places = target.places(needle, limit=16)
    if len(places) < 2:
        return None
    around = pieces(reference, address - CONTEXT, address) | pieces(
        reference, address + size, address + size + CONTEXT
    )
    scores = sorted(
        (
            len(
                around
                & (
                    pieces(target, place - CONTEXT, place)
                    | pieces(target, place + size, place + size + CONTEXT)
                )
            ),
            place,
        )
        for place in places
    )
    (second, _), (best, place) = scores[-2], scores[-1]
    return place if best > 2 * second else None


def locate(reference: Code, target: Code, check: CodeCheck) -> int:
    address, size = check["address"], check["size"]
    window = unique_window(reference, address, size)
    if window is not None:
        before, needle = window
        places = target.places(needle)
        if len(places) == 1:
            return places[0] + before
    place = by_neighbours(reference, target, address, size)
    if place is None:
        place = voted(reference, target, address, size)
    if place is None:
        raise SystemExit(
            f"{check['name']} ({address:#x}) has no one place in the target"
        )
    return place


def built_constants(data: bytes) -> dict[int, int]:
    """Instruction index of each MOVT -> the value its MOVW/MOVT pair builds."""
    words = struct.unpack(f"<{len(data) // 4}I", data)
    known: dict[int, int] = {}
    built = {}
    for index, word in enumerate(words):
        rd = (word >> 12) & 0xF
        if word & 0x0FF00000 == 0x03000000:
            known[rd] = movw_value(word)
        elif word & 0x0FF00000 == 0x03400000 and rd in known:
            built[index] = (known[rd] & 0xFFFF) | (movw_value(word) << 16)
    return built


def port_window(pairs: list[tuple[bytes, bytes]], window: int) -> int:
    """The target value built where the reference builds `window`."""
    found = set()
    for reference, target in pairs:
        if len(reference) != len(target):
            continue
        ours = built_constants(target)
        same = masked_words(reference) == masked_words(target)
        for index, value in built_constants(reference).items():
            if value != window or index not in ours:
                continue
            aligned = same or (
                masked_words(reference[4 * index - 4 : 4 * index + 4])
                == masked_words(target[4 * index - 4 : 4 * index + 4])
            )
            if aligned:
                found.add(ours[index])
    if len(found) != 1:
        raise SystemExit(f"window {window:#x} ports to {sorted(map(hex, found))}")
    return found.pop()


def identity(firmware: str) -> tuple[str, str]:
    versions = json.loads(
        (ROOT / "catalog/firmware-versions.generated.json").read_text()
    )
    rows = [row for row in versions["releases"] if row["firmware_id"] == firmware]
    if len(rows) != 1:
        raise SystemExit(f"{firmware} has no firmware-versions row")
    return str(rows[0]["product"]), str(rows[0]["internal_version"])


def moved(address: int, old: int, new: int) -> int:
    return address - old + new


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument(
        "--reference",
        nargs=3,
        action="append",
        required=True,
        metavar=("BODY", "VERSION", "UPDATE"),
    )
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    image = Image(arguments.update)
    firmware, folder = verified(image, arguments.body, arguments.version)
    target = Code(image)
    references = []
    for body, version, update in arguments.reference:
        reference_image = Image(Path(update))
        _, reference_folder = verified(reference_image, body, version)
        record = json.loads((reference_folder / "bulk.generated.json").read_text())
        references.append((Code(reference_image), record))
    first = references[0][1]
    source = first["source"]
    if source["mechanism"] != "direct_query" or first["mapped_probe"] is not None:
        raise SystemExit("only a direct-query reference without a mapped probe ports")
    checks = []
    pairs = []
    for code, record in references:
        for check in record["code_checks"]:
            if any(check["name"] == done["name"] for done in checks):
                continue
            place = locate(code, target, check)
            print(
                f"{check['name']}: {check['address']:#x} -> {place:#x}", file=sys.stderr
            )
            size = check["size"]
            found = image.read(place, size)
            checks.append({
                "name": check["name"],
                "address": place,
                "size": size,
                "sha256": hashlib.sha256(found).hexdigest(),
            })
            if record is first:
                pairs.append((code.image.read(check["address"], size), found))
    offset = source["data_offset"]
    reference_window = first["window"]["address"]
    if reference_window != source["base"] + offset:
        raise SystemExit("the reference window is not its base plus the data offset")
    window = port_window(pairs, reference_window)
    base = window - offset
    print(f"window: {reference_window:#x} -> {window:#x}", file=sys.stderr)
    product, internal_version = identity(firmware)
    record = {}
    for key, value in first.items():
        record[key] = value
    record.update({
        "id": f"{firmware}-bulk",
        "firmware_id": firmware,
        "product": product,
        "internal_version": internal_version,
    })
    record["source"] = dict(source)
    record["source"]["base"] = base
    if source["query_base"] == source["base"]:
        record["source"]["query_base"] = base
    record["window"] = {"address": window, "size": first["window"]["size"]}
    record["code_checks"] = checks
    record["probes"] = [
        {
            "address": moved(probe["address"], reference_window, window),
            "size": probe["size"],
        }
        for probe in first["probes"]
    ]
    record["scopes"] = [
        {
            **scope,
            "ranges": [
                {**part, "address": moved(part["address"], reference_window, window)}
                for part in scope["ranges"]
            ],
        }
        for scope in first["scopes"]
    ]
    text = json.dumps(record, indent=2) + "\n"
    path = folder / "bulk.generated.json"
    if arguments.check:
        if not path.exists() or path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
