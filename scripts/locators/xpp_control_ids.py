"""Write an X-Processor Pro control-ID record from an official update.

    python3 scripts/locators/xpp_control_ids.py BODY VERSION UPDATE.DAT [--check]

The images are decoded as `xpp_application_startup.py` decodes them (the
stage-2 section table; method-4 streams through fujimod-decompress). Every
firmware fact below is found from instructions and data, never from an
address written into this script.

Scanner table and stable-state reader
    The reader is the only 16-instruction routine of this shape:

        push {fp, lr}; add fp, sp, #4; bl LOOKUP; cmp r0, #0; blt
        movw/movt rB, BASE; rsb r0, r0, r0, lsl #3; add rB, rB, r0, lsl #2
        ldrb r0, [rB, #STABLE]; cmp r0, #PRESSED; movne r0, #RELEASED
        moveq r0, #1; pop {fp, pc}; mov r0, #0; pop {fp, pc}

    BASE is the scanner table, the row size is 7 x 4 = 28, STABLE the stable
    byte and PRESSED/RELEASED the reader's values. LOOKUP searches the table by
    physical key; its `add rX, rX, #STRIDE` and the `cmp rY, #COUNT` that
    follows bound the table. A row holds the physical key (u32 at +0), the
    predicate kind (byte +9), the source selector (u32 at +12) and the lower
    and upper operands (u16 at +16 and +18).

Debug-command vocabulary
    The debug transport's names are a table of 16-byte rows, a NUL-padded
    12-byte name and a u32 event, starting with EXE_M (event 1) and ending
    with an empty name and event 0xffffffff. The rows are kept in table order.

Physical key to UI event
    The scanner posts a key through a wrapper of this shape:

        push {fp, lr}; add fp, sp, #4; sub sp, sp, #N; bl TRANSLATE
        movw r3, #NONE; cmp r0, r3

    TRANSLATE either indexes a table of 6-byte rows (u16 key, u16 event, u16
    flag, ended by a zero row), which its movw/movt names (X-T20 2.11, X-T2
    4.41), or is a compiled switch (X-Pro2 5.11):

        sub rK, r0, #LOW; cmp rK, #SPAN; ldrls pc, [pc, rK, lsl #2]; b DEFAULT

    followed by SPAN + 1 case addresses. Each case loads the event into the
    result register with mov or movw and branches back; a case that is the
    default delivers nothing. For a switch the record's `address` is the jump
    table, `stride` is 4 (one case address per key) and `sha256` covers the
    jump table and the case code after it, up to the end of the highest case; its rows are the decoded (key, event) pairs in key order. The
    record's consumers use only the rows.

Located inputs
    Every scanner row becomes `row-N`, with the event its key translates to,
    or an undelivered row when the key has none. Its debug key is the
    vocabulary name of that event; when several names share the event, the
    name a body control binds, else none.

Claims and electrical records (joins with the body)
    These are read from `catalog/bodies/BODY/controls.json` and the body's
    `connections`:

    * A kind-1 row whose source channel is a declared single-channel ADC
      connection reads it through its configuration bands; a kind-2 row whose
      source (port << 16 | pin) is a declared single GPIO connection reads that
      contact, active at the row's upper operand.
    * Each debug-key binding of a control claims one row of its event. Rows
      that can be claimed are kind 1, kind 2, and kind 5 with a callback no
      other row shares; kind-4 (combined) rows and decoder rows sharing one
      callback cannot. A control with connections claims the candidate that
      reads one of them; otherwise a candidate whose translation flag marks it
      as the body's own key (flag 1) is preferred. When one candidate remains it
      is claimed (a pad direction claims as `control.direction`); otherwise the
      binding gets a `debug-EVENT` input with no scanner row, after the rows,
      in event order.

With --check the record is compared with the checked-in file instead of
written. On X-T2 4.41 the record is reproduced byte for byte. On X-T20 2.11
every firmware fact (scanner, reader, vocabulary, translation, every row's
event and witness) is reproduced; its checked-in claims and electrical records
predate its current body record and its hand-authored control-links.json, so
--check there reports only those join differences.
"""

import argparse
import hashlib
import json
import struct
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))
import xpp_application_startup as startup

ROOT = Path(__file__).resolve().parents[2]
SCHEMA = "https://fujimod.com/schemas/control-ids.schema.json"
DEBUG_ROW = 16
DEBUG_NAME = 12
DEBUG_END = 0xFFFFFFFF
FIRST_DEBUG_KEY = b"EXE_M".ljust(DEBUG_NAME, b"\0") + struct.pack("<I", 1)
TRANSLATION_ROW = 6
SWITCH_STRIDE = 4
ALWAYS = 0xE


class Memory:
    """Decoded images by load address."""

    def __init__(self, images: dict[int, bytes]) -> None:
        self.images = images

    def read(self, address: int, size: int) -> bytes:
        for base, data in self.images.items():
            if base <= address and address + size <= base + len(data):
                return data[address - base : address - base + size]
        raise KeyError(f"{address:#x}+{size:#x} is not in a decoded image")

    def word(self, address: int) -> int:
        return struct.unpack("<I", self.read(address, 4))[0]

    def code(self) -> Iterator[tuple[int, tuple[int, ...]]]:
        for base, data in self.images.items():
            count = len(data) // 4
            yield base, cast(tuple[int, ...], struct.unpack_from(f"<{count}I", data))


def decode_images(dat: bytes, tool: Path) -> dict[int, bytes]:
    nor = bytes(byte ^ 0xFF for byte in dat[startup.NOR_OFFSET :])
    images = {}
    for address, size, _, _, offset, span, _, compressed in startup.rows(nor):
        if address == 0 or size == 0:
            continue
        if compressed == 1:
            images[address] = startup.decompress(tool, nor[offset : offset + span])
        else:
            images[address] = nor[offset : offset + size]
    return images


def imm16(word: int) -> int:
    return ((word >> 16) & 0xF) << 12 | (word & 0xFFF)


def rotated(word: int) -> int:
    value, rotation = word & 0xFF, ((word >> 8) & 0xF) * 2
    return ((value >> rotation) | (value << (32 - rotation))) & 0xFFFFFFFF


def always(word: int) -> bool:
    return word >> 28 == ALWAYS


def movw(word: int) -> int | None:
    """Destination register of an unconditional movw."""
    if always(word) and word & 0x0FF00000 == 0x03000000:
        return (word >> 12) & 0xF
    return None


def movt(word: int, register: int) -> bool:
    return (
        always(word)
        and word & 0x0FF00000 == 0x03400000
        and (word >> 12) & 0xF == register
    )


def branch(address: int, word: int) -> int:
    offset = word & 0xFFFFFF
    if offset & 0x800000:
        offset -= 1 << 24
    return address + 8 + offset * 4


def scanner_reader(memory: Memory) -> dict[str, int]:
    found = []
    for base, words in memory.code():
        for i in range(len(words) - 16):
            w = words[i : i + 16]
            if w[0] != 0xE92D4800 or w[1] != 0xE28DB004 or w[2] >> 24 != 0xEB:
                continue
            if w[3] != 0xE3500000 or w[4] >> 24 != 0xBA:
                continue
            register = movw(w[5])
            if register is None or not movt(w[6], register):
                continue
            if w[7] != 0xE0600180 or w[8] != (
                0xE0800100 | register << 16 | register << 12
            ):
                continue
            if w[9] & 0xFFFFF000 != (0xE5D00000 | register << 16):
                continue
            if w[10] & 0xFFFFFF00 != 0xE3500000 or w[11] & 0xFFFFFF00 != 0x13A00000:
                continue
            if w[12] != 0x03A00001 or w[13] != 0xE8BD8800:
                continue
            if w[14] != 0xE3A00000 or w[15] != 0xE8BD8800:
                continue
            address = base + i * 4
            found.append({
                "address": address,
                "lookup": branch(address + 8, w[2]),
                "base": imm16(w[6]) << 16 | imm16(w[5]),
                "stable_offset": w[9] & 0xFFF,
                "pressed_value": w[10] & 0xFF,
                "released_value": w[11] & 0xFF,
                "row": 7 * 4,
            })
    if len(found) != 1:
        raise SystemExit(f"{len(found)} scanner state readers; expected one")
    return found[0]


def scanner_bounds(memory: Memory, lookup: int) -> tuple[int, int]:
    stride = count = None
    for offset in range(0, 0x100, 4):
        word = memory.word(lookup + offset)
        if word == 0xE12FFF1E:
            break
        if not always(word):
            continue
        # add rX, rX, #STRIDE steps the row pointer; a counter steps by one.
        if (
            stride is None
            and word & 0x0FF00000 == 0x02800000
            and (word >> 16) & 0xF == (word >> 12) & 0xF
            and rotated(word) >= 20
        ):
            stride = rotated(word)
        elif stride is not None and word & 0x0FF0F000 == 0x03500000:
            count = rotated(word)
            break
    if stride is None or count is None:
        raise SystemExit("scanner lookup has no row stride and count")
    return stride, count


def debug_vocabulary(memory: Memory) -> list[dict[str, Any]]:
    starts = [
        base + offset
        for base, data in memory.images.items()
        for offset in find_all(data, FIRST_DEBUG_KEY)
        if offset % 4 == 0
    ]
    if len(starts) != 1:
        raise SystemExit(f"{len(starts)} debug vocabularies; expected one")
    keys = []
    address = starts[0]
    while True:
        row = memory.read(address, DEBUG_ROW)
        name = row[:DEBUG_NAME].split(b"\0")[0]
        event = struct.unpack_from("<I", row, DEBUG_NAME)[0]
        if not name:
            if event != DEBUG_END:
                raise SystemExit(
                    f"debug vocabulary ends without its terminator at {address:#x}"
                )
            return keys
        keys.append({"name": name.decode("ascii"), "event": event})
        address += DEBUG_ROW


def find_all(data: bytes, pattern: bytes) -> Iterator[int]:
    offset = data.find(pattern)
    while offset >= 0:
        yield offset
        offset = data.find(pattern, offset + 1)


def translator(memory: Memory) -> tuple[int, int]:
    found = set()
    for base, words in memory.code():
        for i in range(len(words) - 6):
            w = words[i : i + 6]
            if w[0] != 0xE92D4800 or w[1] != 0xE28DB004:
                continue
            if w[2] & 0xFFFFF000 != 0xE24DD000 or w[3] >> 24 != 0xEB:
                continue
            if w[4] & 0xFFF0F000 != 0xE3003000 or w[5] != 0xE1500003:
                continue
            found.add((branch(base + (i + 3) * 4, w[3]), imm16(w[4])))
    if len(found) != 1:
        raise SystemExit(f"{len(found)} key-event post wrappers; expected one")
    return found.pop()


def table_rows(memory: Memory, address: int) -> list[tuple[int, int, int]] | None:
    rows: list[tuple[int, int, int]] = []
    keys: set[int] = set()
    try:
        for index in range(1024):
            key, event, flag = struct.unpack(
                "<3H", memory.read(address + TRANSLATION_ROW * index, TRANSLATION_ROW)
            )
            if key == event == flag == 0:
                return rows if len(rows) >= 16 else None
            if key == 0 or flag > 1 or key in keys:
                return None
            keys.add(key)
            rows.append((key, event, flag))
    except KeyError:
        return None
    return None


def translation(
    memory: Memory, function: int, none: int
) -> tuple[dict[str, Any], dict[int, int]]:
    """The translation record and each key's flag (absent for a switch)."""
    words = [memory.word(function + 4 * i) for i in range(64)]
    for i, word in enumerate(words[:-4]):
        register = movw(word)
        if register is None:
            continue
        for j in range(i + 1, i + 4):
            if movt(words[j], register):
                address = imm16(words[j]) << 16 | imm16(word)
                rows = table_rows(memory, address)
                if rows:
                    size = TRANSLATION_ROW * (len(rows) + 1)
                    record = {
                        "address": address,
                        "stride": TRANSLATION_ROW,
                        "sha256": hashlib.sha256(
                            memory.read(address, size)
                        ).hexdigest(),
                        "rows": [
                            {"physical_key": key, "event": event}
                            for key, event, _ in rows
                        ],
                    }
                    return record, {key: flag for key, _, flag in rows}
                break
    for i, word in enumerate(words[:-3]):
        # sub rK, r0, #LOW; cmp rK, #SPAN; ldrls pc, [pc, rK, lsl #2]; b DEFAULT
        if not always(word) or word & 0x0FFF0000 != 0x02400000:
            continue
        register = (word >> 12) & 0xF
        low = rotated(word)
        compare, jump, default = words[i + 1], words[i + 2], words[i + 3]
        if compare & 0xFFFFF000 != (0xE3500000 | register << 16):
            continue
        if jump != (0x979FF100 | register):
            continue
        if default >> 24 != 0xEA:
            continue
        span = rotated(compare)
        table = function + 4 * (i + 4)
        fallback = branch(function + 4 * (i + 3), default)
        rows, first, last = switch_rows(memory, table, low, span, fallback, none)
        record = {
            "address": table,
            "stride": SWITCH_STRIDE,
            "sha256": hashlib.sha256(memory.read(table, last - table)).hexdigest(),
            "rows": [{"physical_key": key, "event": event} for key, event in rows],
        }
        return record, {}
    raise SystemExit("key translation is neither a row table nor a switch")


def switch_rows(
    memory: Memory, table: int, low: int, span: int, fallback: int, none: int
) -> tuple[list[tuple[int, int]], int, int]:
    # The default case loads NONE into the result register.
    result = movw(memory.word(fallback))
    if result is None or imm16(memory.word(fallback)) != none:
        raise SystemExit("switch default does not load the no-event value")
    rows: list[tuple[int, int]] = []
    cases: list[int] = []
    for index in range(span + 1):
        target = memory.word(table + 4 * index)
        cases.append(target)
        if target == fallback:
            continue
        event = None
        address = target
        for _ in range(16):
            word = memory.word(address)
            if not always(word):
                raise SystemExit(
                    f"switch case {low + index} at {target:#x} is conditional"
                )
            if word & 0x0F000000 == 0x0A000000:
                break
            if (word >> 12) & 0xF != result:
                pass
            elif word & 0x0FEF0000 == 0x03A00000:
                event = rotated(word)
            elif word & 0x0FF00000 == 0x03000000:
                event = imm16(word)
            address += 4
        else:
            raise SystemExit(
                f"switch case {low + index} at {target:#x} does not return"
            )
        if event is None:
            raise SystemExit(f"switch case {low + index} at {target:#x} loads no event")
        if event != none:
            rows.append((low + index, event))
    end = max(cases) + 8
    return rows, min(cases), end


def body_records(body_id: str) -> tuple[dict[str, Any], dict[str, Any]]:
    folder = ROOT / "catalog/bodies" / body_id
    body = json.loads((folder / "body.json").read_text())
    controls = json.loads((folder / "controls.json").read_text())
    return body, controls


def bindings(controls: dict[str, Any]) -> list[tuple[str, str]]:
    """(claim target, debug key) for every debug-key binding, without repeats."""
    found = []

    def visit(value: object, target: str) -> None:
        if isinstance(value, dict):
            if value.get("kind") == "scanner_row":
                raise SystemExit(
                    "scanner_row bindings are not supported by this locator"
                )
            if value.get("kind") == "debug_key" and "name" in value:
                if (target, value["name"]) not in found:
                    found.append((target, value["name"]))
                return
            for key, child in value.items():
                if key == "directions" and isinstance(child, dict):
                    for direction, binding in child.items():
                        visit(binding, f"{target.split('.')[0]}.{direction}")
                else:
                    visit(child, target)
        elif isinstance(value, list):
            for child in value:
                visit(child, target)

    for control_id, control in controls["controls"].items():
        visit(control.get("behavior"), control_id)
    return found


def electrical(
    witness: dict[str, Any], connections: list[dict[str, Any]]
) -> dict[str, object] | None:
    kind, source = witness["input_kind"], witness["source"]
    for connection in connections:
        signals = connection.get("signals", [])
        if len(signals) != 1:
            continue
        signal = signals[0]
        if kind == "kind_1" and signal["kind"] == "adc" and signal["channel"] == source:
            return {
                "kind": "adc",
                "connection_id": connection["id"],
                "intervals": [
                    {
                        "kind": "configuration_u16",
                        "lower": witness["lower"],
                        "upper": witness["upper"],
                    }
                ],
                "callback": None,
                "expected_result": None,
            }
        if (
            kind == "kind_2"
            and signal["kind"] == "gpio"
            and (signal["port"] << 16 | signal["pin"]) == source
        ):
            return {
                "kind": "gpio",
                "connection_id": connection["id"],
                "expected_level": bool(witness["upper"]),
                "scanner": {"kind": "direct"},
            }
    return None


def locate(
    memory: Memory, firmware_id: str, body: dict[str, Any], controls: dict[str, Any]
) -> dict[str, object]:
    reader = scanner_reader(memory)
    stride, count = scanner_bounds(memory, reader["lookup"])
    if stride != reader["row"]:
        raise SystemExit(
            f"lookup stride {stride} differs from the reader's {reader['row']}"
        )
    table = memory.read(reader["base"], stride * count)
    vocabulary = debug_vocabulary(memory)
    function, none = translator(memory)
    record, flags = translation(memory, function, none)
    events = {row["physical_key"]: row["event"] for row in record["rows"]}

    names: dict[int, list[str]] = {}
    for key in vocabulary:
        names.setdefault(key["event"], []).append(key["name"])
    bound = bindings(controls)
    bound_names = {name for _, name in bound}

    def debug_key(event: int) -> str | None:
        candidates = names.get(event, [])
        if len(candidates) == 1:
            return candidates[0]
        chosen = [name for name in candidates if name in bound_names]
        return chosen[0] if len(chosen) == 1 else None

    connections = body.get("connections", [])
    rows, undelivered = [], []
    callbacks: dict[int, int] = {}
    for index in range(count):
        row = table[index * stride : (index + 1) * stride]
        witness = {
            "physical_key": struct.unpack_from("<I", row, 0)[0],
            "input_kind": f"kind_{row[9]}",
            "source": struct.unpack_from("<I", row, 12)[0],
            "lower": struct.unpack_from("<H", row, 16)[0],
            "upper": struct.unpack_from("<H", row, 18)[0],
        }
        if witness["input_kind"] == "kind_5":
            callbacks[witness["source"]] = callbacks.get(witness["source"], 0) + 1
        scanner = {"index": index, "witness": witness}
        event = events.get(witness["physical_key"])
        if event is None:
            undelivered.append(scanner)
            continue
        rows.append({
            "id": f"row-{index}",
            "event": event,
            "debug_key": debug_key(event),
            "target": {"kind": "unclaimed"},
            "scanner": scanner,
            "electrical": electrical(witness, connections),
        })

    def claimable(row: dict[str, Any]) -> bool:
        witness = row["scanner"]["witness"]
        kind = cast(str, witness["input_kind"])
        if kind in ("kind_1", "kind_2"):
            return True
        return kind == "kind_5" and callbacks[witness["source"]] == 1

    extra: list[dict[str, Any]] = []
    for target, name in bound:
        matches = [key["event"] for key in vocabulary if key["name"] == name]
        if len(matches) != 1:
            raise SystemExit(
                f"debug key {name} is bound but not uniquely in the vocabulary"
            )
        event = matches[0]
        control = controls["controls"][target.split(".")[0]]
        owned = set(control.get("connection_ids", []))
        candidates = [row for row in rows if row["event"] == event]
        if owned:
            candidates = [
                row
                for row in candidates
                if row["electrical"] and row["electrical"]["connection_id"] in owned
            ]
        elif flags:
            body_keys = [
                row
                for row in candidates
                if flags.get(row["scanner"]["witness"]["physical_key"]) == 1
            ]
            candidates = body_keys or candidates
        claim = {"kind": "control", "control_id": target}
        if len(candidates) == 1 and claimable(candidates[0]):
            candidates[0]["target"] = claim
            candidates[0]["debug_key"] = name
        else:
            extra.append({
                "id": f"debug-{event}",
                "event": event,
                "debug_key": name,
                "target": claim,
                "scanner": None,
                "electrical": None,
            })
    extra.sort(key=lambda entry: entry["event"])

    return {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{firmware_id}-control-ids",
        "firmware_id": firmware_id,
        "scanner": {
            "base": reader["base"],
            "count": count,
            "stride": stride,
            "lookup": reader["lookup"],
            "sha256": hashlib.sha256(table).hexdigest(),
        },
        "input_readers": {
            "calibration": None,
            "scanner": {
                "stable_offset": reader["stable_offset"],
                "stable_width": 1,
                "pressed_value": reader["pressed_value"],
                "released_value": reader["released_value"],
                "routine": {
                    "address": reader["address"],
                    "size": 64,
                    "sha256": hashlib.sha256(
                        memory.read(reader["address"], 64)
                    ).hexdigest(),
                },
            },
        },
        "native_key_names": None,
        "event_translation": record,
        "debug_keys": vocabulary,
        "inputs": rows + extra,
        "undelivered_rows": undelivered,
        "interfaces": {},
    }


def differences(fresh: dict[str, Any], stored: dict[str, Any]) -> list[str]:
    found = [key for key in fresh if key != "inputs" and fresh[key] != stored.get(key)]
    stored_inputs = {entry["id"]: entry for entry in stored.get("inputs", [])}
    fresh_inputs = {entry["id"]: entry for entry in fresh["inputs"]}
    for identity in sorted(set(stored_inputs) | set(fresh_inputs)):
        a, b = fresh_inputs.get(identity), stored_inputs.get(identity)
        if a is None or b is None:
            found.append(f"inputs/{identity}: {'missing' if a is None else 'extra'}")
            continue
        for field in a:
            if a[field] != b.get(field):
                found.append(f"inputs/{identity}/{field}")
    return found


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument("--check", action="store_true")
    parser.add_argument(
        "--decompress",
        type=Path,
        default=ROOT / "target/release/fujimod-decompress",
        help="fujimod-decompress binary (cargo build --release -p fujimod-firmware)",
    )
    arguments = parser.parse_args()
    folder = ROOT / "catalog/firmware" / arguments.body / arguments.version
    firmware = json.loads((folder / "firmware.json").read_text())
    dat = arguments.update.read_bytes()
    if hashlib.sha256(dat).hexdigest() != firmware["update"]["sha256"]:
        raise SystemExit("update does not match the firmware record")
    body, controls = body_records(arguments.body)
    memory = Memory(decode_images(dat, arguments.decompress))
    record = locate(memory, firmware["id"], body, controls)
    text = json.dumps(record, indent=2) + "\n"
    target = folder / "control-ids.generated.json"
    if arguments.check:
        if target.read_text() == text:
            print(f"{target.relative_to(ROOT)} matches")
            return
        stored = json.loads(target.read_text())
        for difference in differences(record, stored):
            print(f"differs: {difference}")
        sys.exit(f"{target.relative_to(ROOT)} differs from a fresh generation")
    target.write_text(text)
    print(f"wrote {target.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
