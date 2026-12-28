"""Checks of the installing card that need no camera and no firmware. Those that build need clang and ld.lld."""

import importlib.util
import pathlib
import random
import re
import shutil
import struct
import sys
import tempfile
import unittest
import zlib

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import build as interface  # noqa: E402

spec = importlib.util.spec_from_file_location("install_build", HERE / "build.py")
if spec is None or spec.loader is None:
    raise ImportError("install/build.py")
build = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = build
spec.loader.exec_module(build)

LLD = shutil.which("ld.lld") or ""
CLANG = interface.find_clang()
STUB = random.Random(1).randbytes(168)


def stand_in() -> bytes:
    """As long as the starter, with its two checksums and the words that change, but without its code."""
    starter = bytearray(build.LOADER_AT + 0x6980)
    constants = build.LOADER_AT + build.CONSTANTS
    struct.pack_into("<Q", starter, constants + 0xE0, build.HEAD_SUM)
    struct.pack_into("<Q", starter, constants + 0x100, build.STOCK_SUM)
    for offset, old, _ in build.CHANGES:
        struct.pack_into("<I", starter, build.LOADER_AT + offset, old)
    return bytes(starter)


class FlashTests(unittest.TestCase):
    def test_the_hook_only_clears_bits(self) -> None:
        self.assertEqual(build.NEW_WORD & ~build.OLD_WORD, 0)

    def test_the_checksum_needs_no_firmware(self) -> None:
        """For any setup with the stock word and a blank end, not only for Fujifilm's."""
        setup = bytearray(random.Random(2).randbytes(build.SETUP_SIZE))
        tail = build.TAIL - build.SETUP_AT
        setup[tail:] = b"\xff" * (len(setup) - tail)
        hook, stub = build.HOOK - build.SETUP_AT, build.STUB - build.SETUP_AT
        struct.pack_into("<I", setup, hook, build.OLD_WORD)
        before = zlib.crc32(setup)
        struct.pack_into("<I", setup, hook, build.NEW_WORD)
        setup[stub : stub + len(STUB)] = STUB
        change = build.installed_sum(STUB) ^ build.STOCK_SUM
        self.assertEqual(zlib.crc32(setup), before ^ change)

    def test_a_damaged_file_changes_the_sum(self) -> None:
        content = random.Random(3).randbytes(4096)
        for at in (0, 1000, 4095):
            damaged = bytearray(content)
            damaged[at] ^= 1
            self.assertNotEqual(
                build.rotating_sum(content), build.rotating_sum(damaged)
            )

    def test_only_an_interface_that_fits_is_stored(self) -> None:
        stored = build.store(b"FMSDB2" + bytes(95))
        self.assertEqual(struct.unpack_from("<2I", stored), (build.STORE_MARK, 104))
        for wrong in (bytes(100), b"FMSDB2" + bytes(build.COPY_SIZE - 16)):
            with self.assertRaises(SystemExit):
                build.store(wrong)

    def test_another_starter_is_refused(self) -> None:
        build.check_starter(stand_in())
        with self.assertRaises(SystemExit):
            build.check_starter(bytes(len(stand_in())))


class PageTests(unittest.TestCase):
    def test_every_line_fits_a_text_slot(self) -> None:
        source = (HERE / "install.c").read_text()
        for name, end in (("PAGES[]", "static void show"), ("STORED[2]", "hex(z + 5")):
            start = source.index(name)
            lines = re.findall(
                r'"((?:[^"\\]|\\.)*)"', source[start : source.index(end, start)]
            )
            self.assertGreater(len(lines), 5)
            for line in lines:
                with self.subTest(line=line):
                    self.assertLessEqual(len(re.sub(r"\\\d{3}", "x", line)), 32)


@unittest.skipUnless(CLANG and LLD, "needs clang and ld.lld")
class CardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.directory = pathlib.Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.directory)
        build.build(stand_in(), cls.directory / "a", CLANG, LLD)

    def read(self, name: str) -> bytes:
        return (self.directory / "a" / name).read_bytes()

    def test_the_card_to_try_runs_the_same_interface(self) -> None:
        stored = self.read("install/FUREZ.BIN")
        self.assertEqual(stored[16:], self.read("try/FUJIMOD.BIN"))
        mark, size, total, _ = struct.unpack_from("<4I", stored)
        self.assertEqual((mark, size), (build.STORE_MARK, len(stored) - 16))
        self.assertEqual(total, build.rotating_sum(stored[16:]))

    def test_the_interface_is_the_one_from_its_own_build(self) -> None:
        interface.build(self.directory / "own", CLANG, LLD, small=True)
        own = (self.directory / "own/FUJIMOD.BIN").read_bytes()
        self.assertEqual(own, self.read("try/FUJIMOD.BIN"))

    def test_the_starter_changes_only_its_two_words(self) -> None:
        before, after = stand_in(), self.read("install/marble_init.bin")
        self.assertEqual(after, self.read("try/marble_init.bin"))
        changed = {at & ~3 for at in range(len(before)) if before[at] != after[at]}
        words = {build.LOADER_AT + offset for offset, *_ in build.CHANGES}
        self.assertEqual(changed, words)
        for offset, *_ in build.CHANGES:
            at = build.LOADER_AT + offset
            (word,) = struct.unpack_from("<I", after, at)
            target = at + 4 * (word & 0x3FFFFFF)
            self.assertEqual(word >> 26, 5)
            self.assertTrue(len(before) <= target < len(after))

    def test_the_flash_parts_lie_in_blank_space(self) -> None:
        block, stub = self.read("parts/block.bin"), self.read("parts/stub.bin")
        self.assertLessEqual(build.STUB + len(stub), build.TAIL + 0x400)
        self.assertLessEqual(build.BLOCK + len(block), build.BLOCK_END)
        mark, size, total, _ = struct.unpack_from("<4I", block)
        self.assertEqual((mark, size), (build.BLOCK_MARK, len(block) - 16))
        self.assertEqual(total, build.rotating_sum(block[16:]))


if __name__ == "__main__":
    unittest.main()
