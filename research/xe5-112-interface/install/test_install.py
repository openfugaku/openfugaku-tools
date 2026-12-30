"""Checks of the installing card that need no camera and no firmware. Those that build need clang and ld.lld."""

import pathlib
import random
import re
import shutil
import struct
import sys
import tempfile
import unittest
import unittest.mock
import zlib

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import build as interface  # noqa: E402
import cards  # noqa: E402

LLD = shutil.which("ld.lld") or ""
CLANG = interface.find_clang()
STUB = random.Random(1).randbytes(168)
NAME_ROOM = 8 + cards.NAME_SIZE


def stand_in() -> bytes:
    """As long as the starter, with its two checksums and the words that change, but without its code."""
    starter = bytearray(cards.LOADER_AT + 0x6DB8)
    constants = cards.LOADER_AT + cards.CONSTANTS
    struct.pack_into("<Q", starter, constants + 0xE0, cards.HEAD_SUM)
    struct.pack_into("<Q", starter, constants + 0x100, cards.STOCK_SUM)
    for offset, old, _ in cards.CHANGES:
        struct.pack_into("<I", starter, cards.LOADER_AT + offset, old)
    return bytes(starter)


class FlashTests(unittest.TestCase):
    def test_the_hook_only_clears_bits(self) -> None:
        self.assertEqual(cards.NEW_WORD & ~cards.OLD_WORD, 0)

    def test_the_checksum_needs_no_firmware(self) -> None:
        """For any setup with the stock word and a blank end, not only for Fujifilm's."""
        setup = bytearray(random.Random(2).randbytes(cards.SETUP_SIZE))
        tail = cards.TAIL - cards.SETUP_AT
        setup[tail:] = b"\xff" * (len(setup) - tail)
        hook, stub = cards.HOOK - cards.SETUP_AT, cards.STUB - cards.SETUP_AT
        struct.pack_into("<I", setup, hook, cards.OLD_WORD)
        before = zlib.crc32(setup)
        struct.pack_into("<I", setup, hook, cards.NEW_WORD)
        setup[stub : stub + len(STUB)] = STUB
        change = cards.installed_sum(STUB) ^ cards.STOCK_SUM
        self.assertEqual(zlib.crc32(setup), before ^ change)

    def test_a_damaged_file_changes_the_sum(self) -> None:
        content = random.Random(3).randbytes(4096)
        for at in (0, 1000, 4095):
            damaged = bytearray(content)
            damaged[at] ^= 1
            self.assertNotEqual(
                cards.rotating_sum(content), cards.rotating_sum(bytes(damaged))
            )

    def test_only_an_interface_that_fits_is_stored(self) -> None:
        stored = cards.store(b"FMSDB2" + bytes(95), "", 1)
        self.assertEqual(struct.unpack_from("<2I", stored), (cards.STORE_MARK, 104))
        for wrong in (bytes(100), b"FMSDB2" + bytes(cards.COPY_SIZE - 16)):
            with self.assertRaises(SystemExit):
                cards.store(wrong, "", 1)

    def test_the_name_lies_behind_the_program(self) -> None:
        """The start in the flash reads the head and the program only, so both stay as they are without a name."""
        program = b"FMSDB2" + bytes(98)
        plain = cards.store(program, "", 0x10000)
        named = cards.store(program, "Bird mode", 0x10000)
        self.assertEqual(len(plain), 16 + len(program))
        self.assertEqual(named[: len(plain)], plain)
        mark, total, name = struct.unpack("<2I20s", named[len(plain) :])
        self.assertEqual(mark, cards.NAME_MARK)
        self.assertEqual(total, struct.unpack_from("<I", plain, 8)[0])
        self.assertEqual(name, b"Bird mode" + bytes(11))

    def test_only_a_name_that_the_page_can_show_is_stored(self) -> None:
        program = b"FMSDB2" + bytes(98)
        cards.store(program, "x" * cards.NAME_SIZE, 1)
        for wrong in ("x" * (cards.NAME_SIZE + 1), " x", "x\n", "\u20ac"):
            with self.subTest(name=wrong), self.assertRaises(SystemExit):
                cards.store(program, wrong, 1)
        room = cards.COPY_SIZE - 16
        cards.store(b"FMSDB2".ljust(room, b"\0"), "", 1)
        with self.assertRaises(SystemExit):
            cards.store(b"FMSDB2".ljust(room, b"\0"), "x", 1)

    def test_a_version_is_three_numbers(self) -> None:
        self.assertEqual(cards.number("1.1.10"), 0x1010A)
        for wrong in ("1.1", "1.1.256", "1.1.x", "v1.1.1"):
            with self.subTest(version=wrong), self.assertRaises(ValueError):
                cards.number(wrong)

    def test_another_starter_is_refused(self) -> None:
        cards.check_starter(stand_in())
        with self.assertRaises(SystemExit):
            cards.check_starter(bytes(len(stand_in())))


class PageTests(unittest.TestCase):
    def test_the_version_is_newer_than_those_known_by_their_sum(self) -> None:
        source = (HERE / "install.c").read_text()
        (sums,) = re.findall(r"SUMS\[\] = \{([^}]*)\}", source)
        self.assertGreater(cards.version(), 0x10100 + len(sums.split(",")))

    def test_every_line_fits_a_text_slot(self) -> None:
        source = (HERE / "install.c").read_text()
        start = source.index("PAGES[]")
        lines = re.findall(
            r'"((?:[^"\\]|\\.)*)"',
            source[start : source.index("static char* add", start)],
        )
        self.assertGreater(len(lines), 5)
        for line in lines:
            with self.subTest(line=line):
                length = len(re.sub(r"\\\d{3}", "x", line))
                if "%" in line:
                    length += cards.NAME_SIZE - 1
                self.assertLessEqual(length, 32)


@unittest.skipUnless(CLANG and LLD, "needs clang and ld.lld")
class CardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.directory = pathlib.Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.directory)
        # Another clang than Apple's 21 makes the interface a little longer than the place in the flash. That is no
        # fault of the card, so these checks allow it; building a real card with it still stops.
        interface.build(cls.directory / "own", CLANG, LLD, small=True)
        size = (cls.directory / "own/FUJIMOD.BIN").stat().st_size + 16 + NAME_ROOM
        if cards.COPY_SIZE < size <= cards.COPY_SIZE + 4096:
            print(
                f"with this clang the interface is {size - cards.COPY_SIZE} bytes too long"
            )
            longer = unittest.mock.patch.object(
                cards, "COPY_SIZE", cards.COPY_SIZE + 4096
            )
            longer.start()
            cls.addClassCleanup(longer.stop)
        cards.build(stand_in(), cls.directory / "a", CLANG, LLD)

    def read(self, name: str) -> bytes:
        return (self.directory / "a" / name).read_bytes()

    def test_the_card_to_try_runs_the_same_interface(self) -> None:
        stored = self.read("install/FUREZ.BIN")
        program = self.read("try/FUJIMOD.BIN")
        self.assertEqual(stored, cards.store(program, "FUREZ", cards.version()))
        mark, size, total, version = struct.unpack_from("<4I", stored)
        self.assertEqual((mark, size), (cards.STORE_MARK, len(program)))
        self.assertEqual(version, cards.version())
        self.assertEqual(total, cards.rotating_sum(program))

    def test_the_interface_is_the_one_from_its_own_build(self) -> None:
        own = (self.directory / "own/FUJIMOD.BIN").read_bytes()
        self.assertEqual(own, self.read("try/FUJIMOD.BIN"))

    def test_the_starter_changes_only_its_two_words(self) -> None:
        before, after = stand_in(), self.read("install/marble_init.bin")
        self.assertEqual(after, self.read("try/marble_init.bin"))
        changed = {at & ~3 for at in range(len(before)) if before[at] != after[at]}
        words = {cards.LOADER_AT + offset for offset, *_ in cards.CHANGES}
        self.assertEqual(changed, words)
        for offset, *_ in cards.CHANGES:
            at = cards.LOADER_AT + offset
            (word,) = struct.unpack_from("<I", after, at)
            target = at + 4 * (word & 0x3FFFFFF)
            self.assertEqual(word >> 26, 5)
            self.assertTrue(len(before) <= target < len(after))

    def test_the_flash_parts_lie_in_blank_space(self) -> None:
        block, stub = self.read("parts/block.bin"), self.read("parts/stub.bin")
        self.assertLessEqual(cards.STUB + len(stub), cards.TAIL + 0x400)
        self.assertLessEqual(cards.BLOCK + len(block), cards.BLOCK_END)
        mark, size, total, _ = struct.unpack_from("<4I", block)
        self.assertEqual((mark, size), (cards.BLOCK_MARK, len(block) - 16))
        self.assertEqual(total, cards.rotating_sum(block[16:]))


if __name__ == "__main__":
    unittest.main()
