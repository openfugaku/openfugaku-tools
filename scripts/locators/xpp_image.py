"""The X-Processor Pro application image an update loads, for locators.

Every X-Processor Pro update (X-T2, X-T20, X-Pro2, X-H1, GFX 50S and 50R
alike) carries one stage-2 section table at NOR 0x120000, the update's bytes
after DAT offset 0x25c inverted. Its first word points at 9-word rows

    index, address, size, end, bss, nor_offset, nor_span, flags, compressed

(the pointer is the RAM copy's: the page loads at that pointer less 0x40),
ending at index 0xff, and its second at the overlay table, whose second and
third words are the overlay bank's base and size. Compressed rows are
method-4 streams. `Image` decodes every loaded row and the overlay bank and
answers reads by guest address, so a locator can anchor on what the firmware
itself contains (scripts/locators/xpp_application_startup.py reads the same
table for the startup record).
"""

import hashlib
import struct
import subprocess
from pathlib import Path
from typing import cast

ROOT = Path(__file__).resolve().parents[2]
DECOMPRESS = ROOT / "target/release/fujimod-decompress"
NOR_OFFSET = 0x25C
TABLE = 0x120000
ROWS_IN_PAGE = 0x40
ROW_WORDS = 9
END_ROW = 0xFF


def firmware_id(body: str, version: str) -> str:
    """The catalog identity of a body's firmware version (xt20, 2.11 -> xt20-211)."""
    return f"{body}-{version.replace('.', '')}"


class Image:
    """The decoded images of one update, addressed as the kernel sees them."""

    def __init__(self, update: Path, decompress: Path = DECOMPRESS) -> None:
        dat = update.read_bytes()
        self.sha256 = hashlib.sha256(dat).hexdigest()
        nor = bytes(byte ^ 0xFF for byte in dat[NOR_OFFSET:])
        rows_pointer, overlay_pointer = cast(
            tuple[int, int], struct.unpack_from("<2I", nor, TABLE)
        )
        page = rows_pointer - ROWS_IN_PAGE

        def table(pointer: int) -> int:
            if not page <= pointer < page + 0x400:
                raise SystemExit(
                    f"table pointer {pointer:#x} is outside the table page"
                )
            return TABLE + pointer - page

        self.units: list[tuple[int, bytes]] = []
        # Every non-empty section row (index, address, size, end, bss, nor_offset,
        # span, flags, compressed) and the overlay bank's (base, size), for locators
        # that need where memory is laid out, not only what it holds.
        self.rows: list[tuple[int, ...]] = []
        self.bank: tuple[int, int] | None = None
        bank_source = None
        offset = table(rows_pointer)
        while True:
            row = struct.unpack_from(f"<{ROW_WORDS}I", nor, offset)
            offset += 4 * ROW_WORDS
            index, address, size, _, _, nor_offset, span, _, compressed = row
            if index == END_ROW:
                break
            if size == 0:
                continue
            self.rows.append(row)
            if address == 0:
                bank_source = nor_offset
                continue
            if compressed:
                result = subprocess.run(
                    [decompress],
                    input=nor[nor_offset : nor_offset + span],
                    capture_output=True,
                    check=False,
                )
                if result.returncode != 0:
                    raise SystemExit(
                        f"method-4 stream refused: {result.stderr.decode().strip()}"
                    )
                self.units.append((address, result.stdout))
            else:
                self.units.append((address, nor[nor_offset : nor_offset + size]))
        if bank_source is not None:
            base, size = struct.unpack_from("<2I", nor, table(overlay_pointer) + 4)
            self.bank = (base, size)
            self.units.append((base, nor[bank_source : bank_source + size]))

    def unit(self, address: int) -> tuple[int, bytes]:
        for base, data in self.units:
            if base <= address < base + len(data):
                return base, data
        raise KeyError(f"{address:#x} is in no loaded image")

    def read(self, address: int, size: int) -> bytes:
        base, data = self.unit(address)
        if address + size > base + len(data):
            raise KeyError(f"{address:#x}+{size:#x} leaves its image")
        return data[address - base : address - base + size]

    def word(self, address: int) -> int:
        return struct.unpack("<I", self.read(address, 4))[0]

    def mapped(self, address: int) -> bool:
        try:
            self.unit(address)
        except KeyError:
            return False
        return True

    def cstring(self, address: int, limit: int = 256) -> str | None:
        """The NUL-terminated printable ASCII string at `address`, if any."""
        try:
            base, data = self.unit(address)
        except KeyError:
            return None
        start = address - base
        end = data.find(b"\0", start, start + limit)
        if end <= start:
            return None
        text = data[start:end]
        if not all(0x20 <= byte < 0x7F for byte in text):
            return None
        return text.decode()

    def find_all(self, needle: bytes, align: int = 1) -> list[int]:
        found = []
        for base, data in self.units:
            index = data.find(needle)
            while index >= 0:
                if (base + index) % align == 0:
                    found.append(base + index)
                index = data.find(needle, index + 1)
        return found

    def strings(self, text: str) -> list[int]:
        """Every NUL-terminated occurrence of `text` that starts a string."""
        return [
            address
            for address in self.find_all(text.encode() + b"\0")
            if not self.mapped(address - 1) or self.read(address - 1, 1) == b"\0"
        ]
