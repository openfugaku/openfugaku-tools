"""Locate the profile bytes an X-Processor Pro firmware takes from its configuration.

    python3 scripts/locators/xpp_settings_profile.py BODY VERSION UPDATE.DAT \
        [--check | --compare]

A new X-Processor Pro profile is not only the stock defaults image. The
profile loader copies the defaults and then overwrites some fields with values
it reads from the configuration store (language, image size, file and folder
prefixes, wireless name...); the custom-settings loader does the same in each
custom page; the record writer stamps version bytes after the defaults. The
settings record keeps those as `profile.derived_fields` and as main record
`fields`.

The locator finds the routines from the addresses the checked-in record
already names and runs them (scripts/locators/xpp_arm.py) instead of reading
offsets out of a disassembly:

- The profile loader is the routine that builds both the header address and
  the main defaults address. Every call it makes is skipped and logged; the
  callee it calls with the most different r0 values is the configuration
  reader, which answers from a probe configuration. The copy whose source is
  the main defaults gives the defaults' RAM address, so a RAM store maps to a
  record offset.
- The custom loader is the routine that builds the custom defaults address and
  copies it, run the same way.
- Each configuration byte a loader reads is set to every value 0..255 in turn,
  the others staying zero. A profile byte that follows the value is a
  `bank_copy` (consecutive bytes merge); one that changes otherwise is a
  `bank_map` whose `otherwise` is its most common answer. A profile byte that
  follows two configuration bytes, or is stored on some paths only, stops the
  locator.
- The writer is the routine that copies the main defaults' RAM to the record
  buffer. Its own byte stores after the defaults are the stamp field. It
  leaves the rest up to the parity as the buffer holds it: a new record holds
  the byte the initializer fills it with (the routine that builds the defaults
  address, fills a whole record with one byte and copies the defaults into
  it), so the field is that fill. Routines that store into those bytes later
  are named in the field's basis; their values are the running camera's, not
  fixed. X-Pro2 5.11 records from a used camera hold such values at
  +0xf58..+0xf77 (research/xpro2/service-ram-vs-emulator.md).

The derived fields and the main record fields from the end of the defaults to
the parity are replaced; the rest of the record is kept. Requires
fujimod-decompress (cargo build --release -p fujimod-firmware). --check
compares with the checked-in file. --compare instead compares the bytes both
records give for every value of every configuration byte read, and for the
writer's range: on X-T20 2.11 they agree with the checked-in record, which
lists the language map's 1 -> 1 row and keeps the erased +0xf7a/+0xf7b as a
derived fill rather than a field.
"""

import argparse
import json
import sys
from collections import Counter
from collections.abc import Callable
from pathlib import Path
from typing import Any, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import (
    STACK,
    Cpu,
    Unsupported,
    function_start,
    imm12,
    movw_movt_sites,
    movw_value,
)
from xpp_image import ROOT, Image
from xpp_settings import record_folder, verified

ERASED = 0xFF
LIMIT = 50_000
ROUTINE_LIMIT = 0x2000


class Run:
    """One run of a routine with every call skipped and logged."""

    def __init__(
        self,
        image: Image,
        start: int,
        reader: int | None = None,
        bank: dict[int, int] | None = None,
    ) -> None:
        self.calls: list[tuple[int, int, int, int]] = []
        self.reads: list[int] = []
        self.sources: dict[int, int] = {}
        bank = bank or {}
        image_load = Cpu.load

        def call(cpu: Cpu, target: int) -> int:
            self.calls.append((target, cpu.r[0], cpu.r[1], cpu.r[2]))
            if target == reader:
                self.reads.append(cpu.r[0])
                return bank.get(cpu.r[0], 0)
            return 0

        run = self

        class Traced(Cpu):
            def load(self, address: int, size: int) -> int:
                value = image_load(self, address, size)
                if size == 1 and address not in self.ram and image.mapped(address):
                    run.last_load = address
                return value

            def store(self, address: int, value: int, size: int) -> None:
                super().store(address, value, size)
                last = run.last_load
                if (
                    size == 1
                    and last is not None
                    and image.read(last, 1)[0] == value & 0xFF
                ):
                    run.sources[address] = last
                run.last_load = None

        self.last_load: int | None = None
        cpu = Traced(image, calls=call, unmapped=ERASED)
        cpu.call(start, 0, limit=LIMIT)
        self.stores = {
            address: byte
            for address, byte in cpu.ram.items()
            if not STACK - 0x10000 <= address < STACK + 0x100
        }

    def copy_destination(
        self, source: int, size: int | None = None, reader: int | None = None
    ) -> int | None:
        found = {
            destination
            for target, destination, origin, length in self.calls
            if target != reader
            and origin == source
            and (size is None or length == size)
        }
        if len(found) > 1:
            sys.exit(f"several copies of {source:#x}")
        return found.pop() if found else None


def entry(image: Image, site: int) -> int | None:
    """The routine around `site`: its first PUSH after the previous return,
    past any literal pool words; None for a site with no routine boundary
    before it (data that happens to hold the word)."""
    try:
        start = function_start(image, site)
    except SystemExit:
        return None
    for address in range(start, site, 4):
        if image.word(address) & 0xFFFF0000 == 0xE92D0000:
            return address
    return start


def functions_building(image: Image, *addresses: int) -> set[int]:
    sets = [
        {entry(image, site) for site in movw_movt_sites(image, address)} - {None}
        for address in addresses
    ]
    return cast(set[int], set.intersection(*sets))


def runs(image: Image, starts: set[int], reader: int | None = None) -> dict[int, Run]:
    done = {}
    for start in sorted(starts):
        try:
            done[start] = Run(image, start, reader)
        except Unsupported, KeyError:
            continue
    return done


def reader_of(run: Run) -> int:
    distinct: dict[int, set[int]] = {}
    for target, r0, _, _ in run.calls:
        distinct.setdefault(target, set()).add(r0)
    ranked = sorted(distinct.items(), key=lambda item: -len(item[1]))
    if not ranked or len(ranked[0][1]) < 4:
        sys.exit("the profile loader calls no configuration reader")
    if len(ranked) > 1 and len(ranked[1][1]) == len(ranked[0][1]):
        sys.exit("two callees could be the configuration reader")
    return ranked[0][0]


def derive(
    image: Image,
    start: int,
    reader: int,
    window: tuple[int, int, int, int],
    store: str,
    describe: Callable[[dict[str, Any], int], str],
) -> list[dict[str, Any]]:
    """Fields of one store that follow the configuration, by probing each byte."""
    ram, record_offset, size, base = window

    def record(address: int) -> int | None:
        offset = address - ram + record_offset
        return offset if 0 <= offset < size else None

    baseline = Run(image, start, reader)
    pending = sorted(set(baseline.reads))
    seen = set(pending)
    owner: dict[int, int] = {}
    answers: dict[int, list[int]] = {}
    while pending:
        offset = pending.pop(0)
        outputs = []
        for value in range(256):
            probe = Run(image, start, reader, {offset: value})
            for extra in set(probe.reads) - seen:
                seen.add(extra)
                pending.append(extra)
            outputs.append(probe.stores)
        addresses = set().union(*outputs)
        for address in sorted(addresses):
            if record(address) is None:
                continue
            column = [output.get(address) for output in outputs]
            if len(set(column)) == 1:
                continue
            if None in column:
                sys.exit(f"{start:#x} stores +{address - ram:#x} on some paths only")
            if address in owner and owner[address] != offset:
                sys.exit(
                    f"{start:#x}: +{address - ram:#x} follows configuration "
                    f"{owner[address]:#x} and {offset:#x}"
                )
            owner[address] = offset
            answers[address] = cast(list[int], column)
    fields: list[dict[str, Any]] = []
    for address in sorted(owner):
        offset, column = owner[address], answers[address]
        target = record(address)
        if column == list(range(256)):
            last = fields[-1] if fields else None
            if (
                last is not None
                and last["source"]["kind"] == "bank_copy"
                and last["offset"] + last["bytes"] == target
                and last["source"]["offset"] + last["bytes"] == offset
            ):
                last["bytes"] += 1
                continue
            fields.append({
                "store": store,
                "offset": target,
                "bytes": 1,
                "source": {"kind": "bank_copy", "offset": offset},
            })
            continue
        counts = Counter(column)
        otherwise = max(sorted(counts), key=lambda answer: counts[answer])
        fields.append({
            "store": store,
            "offset": target,
            "bytes": 1,
            "source": {
                "kind": "bank_map",
                "offset": offset,
                "mask": 0xFF,
                "values": [
                    {"input": value, "output": answer}
                    for value, answer in enumerate(column)
                    if answer != otherwise
                ],
                "otherwise": otherwise,
            },
        })
    for field in fields:
        field["basis"] = describe(field, field["offset"] - record_offset + ram - base)
    return fields


def loader_text(start: int, store: str) -> Callable[[dict[str, Any], int], str]:
    def describe(field: dict[str, Any], ram: int) -> str:
        source = field["source"]
        last = source["offset"] + field["bytes"] - 1
        span = (
            f"configuration byte {source['offset']:#x}"
            if field["bytes"] == 1
            else f"configuration bytes {source['offset']:#x}..{last:#x}"
        )
        verb = "copies" if source["kind"] == "bank_copy" else "maps"
        if store == "main":
            where = f"profile +{ram:#x}"
        else:
            where = f"custom page {ram // 0x100} +{ram % 0x100:#x}"
        return f"Stock loader {start:#x} {verb} {span} into {where}."

    return describe


def located(
    image: Image, record: dict[str, Any]
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    profile = record["profile"]
    header = profile["header"]["address"]
    main = profile["records"]["main"]
    custom = profile["records"]["custom"]
    loaders = runs(
        image, functions_building(image, header, main["defaults"]["address"])
    )
    if len(loaders) != 1:
        sys.exit(f"{len(loaders)} routines build the profile header and defaults")
    ((loader, first),) = loaders.items()
    reader = reader_of(first)
    defaults = first.copy_destination(
        main["defaults"]["address"], main["defaults"]["size"], reader
    )
    base = first.copy_destination(header, profile["header"]["size"], reader)
    if defaults is None or base is None:
        sys.exit(f"{loader:#x} does not copy the profile header and main defaults")
    derived = derive(
        image,
        loader,
        reader,
        (defaults, main["defaults_offset"], main["bytes"], base),
        "main",
        loader_text(loader, "main"),
    )
    customs = {}
    for start, run in runs(
        image,
        functions_building(image, custom["defaults"]["address"]),
        reader=reader,
    ).items():
        destination = run.copy_destination(custom["defaults"]["address"], 0x100, reader)
        if destination is not None and run.reads:
            customs[start] = destination
    if len(customs) != 1:
        sys.exit(
            f"{len(customs)} routines copy the custom defaults and read the configuration"
        )
    ((start, destination),) = customs.items()
    derived += derive(
        image,
        start,
        reader,
        (destination, custom["defaults_offset"], custom["bytes"], destination),
        "custom",
        loader_text(start, "custom"),
    )
    return derived, writer_fields(image, main, defaults)


def constant_calls(image: Image, start: int) -> list[tuple[int, list[int | None]]]:
    """Every BL from `start` to the routine's last return, with r0-r2 where the
    instructions before it set them to constants (MOV/MOVW/MOVT, ADD/SUB of an
    immediate, MOV of a register), read in address order."""
    calls = []
    known: dict[int, int] = {}
    for address in range(start, start + ROUTINE_LIMIT, 4):
        word = image.word(address)
        rd, rn = (word >> 12) & 0xF, (word >> 16) & 0xF
        if word == 0xE12FFF1E or word & 0xFFFF8000 == 0xE8BD8000:
            following = image.word(address + 4)
            if following & 0xFFFF0000 == 0xE92D0000:  # the next routine's push
                return calls
        if word & 0x0F000000 == 0x0B000000:  # bl
            offset = word & 0xFFFFFF
            offset -= (offset & 0x800000) << 1
            target = (address + 8 + 4 * offset) & 0xFFFFFFFF
            calls.append((target, [known.get(r) for r in range(3)]))
            for register in (0, 1, 2, 3, 12, 14):
                known.pop(register, None)
        elif word & 0x0FF00000 == 0x03000000:  # movw
            known[rd] = movw_value(word)
        elif word & 0x0FF00000 == 0x03400000:  # movt
            if rd in known:
                known[rd] = (known[rd] & 0xFFFF) | (movw_value(word) << 16)
        elif word & 0x0FEF0000 == 0x03A00000:  # mov immediate
            known[rd] = imm12(word)
        elif word & 0x0FE00000 in (0x02800000, 0x02400000) and rn in known:
            step = imm12(word) if word & 0x0FE00000 == 0x02800000 else -imm12(word)
            known[rd] = (known[rn] + step) & 0xFFFFFFFF
        elif word & 0x0FFF0FF0 == 0x01A00000 and word & 0xF in known:  # mov rd, rm
            known[rd] = known[word & 0xF]
        elif (word >> 26) & 3 == 0 or (word >> 26) & 3 == 1:
            known.pop(rd, None)  # any other data-processing result or load
    sys.exit(f"routine {start:#x} has no last return within {ROUTINE_LIMIT:#x} bytes")


def initializer(image: Image, main: dict[str, Any]) -> tuple[int, int]:
    """The routine that fills a new main record and copies the defaults into it,
    and the byte it fills with."""
    size, offset = main["defaults"]["size"], main["defaults_offset"]
    found = {}
    for start in functions_building(image, main["defaults"]["address"]):
        calls = [arguments for _, arguments in constant_calls(image, start)]
        copies = {
            r0 - offset
            for r0, r1, r2 in calls
            if r0 is not None and r1 == main["defaults"]["address"] and r2 == size
        }
        fills = {
            r1
            for r0, r1, r2 in calls
            if r0 in copies and r2 == main["bytes"] and r1 is not None and r1 < 0x100
        }
        if len(fills) == 1:
            found[start] = fills.pop()
    if len(found) != 1:
        sys.exit(f"{len(found)} routines fill a new record and copy the defaults")
    return found.popitem()


def runtime_stores(
    image: Image, buffer: int, low: int, high: int, writer: int
) -> dict[int, set[int]]:
    """Routines other than the writer that store into record +low..+high-1 of
    the writer's buffer, with the offsets they store."""
    stores: dict[int, set[int]] = {}
    entries = {entry(image, site) for site in movw_movt_sites(image, buffer)}
    starts = {start for start in entries if start is not None and start != writer}
    for start, run in runs(image, starts).items():
        offsets = {
            address - buffer for address in run.stores if low <= address - buffer < high
        }
        if offsets:
            stores[start] = offsets
    return stores


def writer_fields(
    image: Image, main: dict[str, Any], defaults: int
) -> list[dict[str, Any]]:
    size = main["defaults"]["size"]
    movw_r2 = 0xE3002000 | ((size >> 12) << 16) | (size & 0xFFF)
    starts = cast(
        set[int],
        {
            entry(image, site)
            for site in image.find_all(movw_r2.to_bytes(4, "little"), 4)
        }
        - {None},
    )
    end = main["defaults_offset"] + size
    writers = {}
    for start, run in runs(image, starts).items():
        copied = run.copy_destination(defaults, size)
        if copied is None:
            continue
        buffer = copied - main["defaults_offset"]
        stamped = {
            address - buffer: byte
            for address, byte in run.stores.items()
            if end <= address - buffer < main["parity_offset"]
        }
        if stamped:
            writers[start] = (run, buffer, stamped)
    if len(writers) != 1:
        sys.exit(f"{len(writers)} routines copy the profile and stamp the record")
    ((start, (run, buffer, stamped)),) = writers.items()
    fields = []
    offset = end
    while offset < main["parity_offset"]:
        stamp = offset in stamped
        run_end = offset
        while run_end < main["parity_offset"] and (run_end in stamped) == stamp:
            run_end += 1
        if stamp:
            sources = "/".join(
                f"{run.sources[buffer + o]:#x}" if buffer + o in run.sources else "?"
                for o in range(offset, run_end)
            )
            fields.append({
                "offset": offset,
                "bytes": [stamped[o] for o in range(offset, run_end)],
                "basis": (
                    f"Stock writer {start:#x} stamps version bytes from {sources} "
                    f"into main record +{offset:#x}..+{run_end - 1:#x}."
                ),
            })
        else:
            fill_start, fill = initializer(image, main)
            later = runtime_stores(image, buffer, offset, run_end, start)
            stored = "; ".join(
                f"{routine:#x} stores " + ", ".join(f"+{o:#x}" for o in sorted(offsets))
                for routine, offsets in sorted(later.items())
            )
            fields.append({
                "offset": offset,
                "bytes": [fill] * (run_end - offset),
                "basis": (
                    f"Stock initializer {fill_start:#x} fills a new record with "
                    f"{fill:#x} before it copies the defaults, and stock writer "
                    f"{start:#x} leaves +{offset:#x}..+{run_end - 1:#x} after the "
                    "defaults, so a first record carries the fill there. A used "
                    "record keeps what the running camera stored"
                    + (f" (stock {stored})." if stored else ".")
                ),
            })
        offset = run_end
    return fields


def merged(
    record: dict[str, Any], derived: list[dict[str, Any]], stamp: list[dict[str, Any]]
) -> dict[str, Any]:
    result = json.loads(json.dumps(record))
    profile = result["profile"]
    main = profile["records"]["main"]
    end = main["defaults_offset"] + main["defaults"]["size"]
    kept = [
        field
        for field in main["fields"]
        if field["offset"] + len(field["bytes"]) <= end
        or field["offset"] >= main["parity_offset"]
    ]
    main["fields"] = sorted(kept + stamp, key=lambda field: field["offset"])
    profile["derived_fields"] = derived
    return result


def evaluate(
    profile: dict[str, Any], configuration: dict[int, int]
) -> dict[tuple[str, int], int]:
    """(store, offset) -> byte for the derived fields and the writer's range."""
    main = profile["records"]["main"]
    end = main["defaults_offset"] + main["defaults"]["size"]
    out: dict[tuple[str, int], int] = {}
    for field in main["fields"]:
        for index, byte in enumerate(field["bytes"]):
            if end <= field["offset"] + index < main["parity_offset"]:
                out[("main", field["offset"] + index)] = byte
    for field in profile["derived_fields"]:
        source = field["source"]
        for index in range(field["bytes"]):
            key = (field["store"], field["offset"] + index)
            if source["kind"] == "fill":
                out[key] = source["value"]
            elif source["kind"] == "bank_copy":
                out[key] = configuration.get(source["offset"] + index, 0)
            elif source["kind"] == "bank_map":
                value = configuration.get(source["offset"], 0)
                answers = {row["input"]: row["output"] for row in source["values"]}
                out[key] = answers.get(value, source["otherwise"])
            else:
                sys.exit(f"cannot compare a {source['kind']} field")
    return out


def compare(checked: dict[str, Any], fresh: dict[str, Any]) -> None:
    offsets = set()
    for profile in (checked, fresh):
        for field in profile["derived_fields"]:
            if field["source"]["kind"] != "fill":
                offsets.update(
                    field["source"]["offset"] + index for index in range(field["bytes"])
                )
    probes = [{}] + [
        {offset: value} for offset in sorted(offsets) for value in range(256)
    ]
    for probe in probes:
        a, b = evaluate(checked, probe), evaluate(fresh, probe)
        if a != b:
            keys = sorted(key for key in set(a) | set(b) if a.get(key) != b.get(key))
            sys.exit(f"configuration {probe}: the records differ at {keys[:8]}")
    print(f"the checked-in and located records agree on {len(probes)} configurations")


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--compare", action="store_true")
    arguments = parser.parse_args()
    image = Image(arguments.update)
    record = verified(image, arguments.body, arguments.version)
    derived, stamp = located(image, record)
    result = merged(record, derived, stamp)
    for field in derived + stamp:
        print(field["basis"])
    if arguments.compare:
        compare(record["profile"], result["profile"])
        return
    text = json.dumps(result, indent=2) + "\n"
    path = record_folder(arguments.body, arguments.version) / "settings.generated.json"
    if arguments.check:
        if path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
