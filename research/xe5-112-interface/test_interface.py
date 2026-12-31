"""Checks that need no camera and no firmware. The build tests need ld.lld and clang with the AArch64 target."""

import hashlib
import json
import lzma
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
import zlib

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import build  # noqa: E402
import icons  # noqa: E402
import images  # noqa: E402
import mark  # noqa: E402
import menu  # noqa: E402
import names  # noqa: E402

LLD = shutil.which("ld.lld") or ""
CLANG = build.find_clang()


class IconTests(unittest.TestCase):
    def test_drawings_stay_inside_the_grid(self) -> None:
        for name, (drawing, _) in icons.ICONS.items():
            for command in drawing:
                if command == icons.FINE:
                    continue
                with self.subTest(icon=name, command=command):
                    self.assertTrue(all(0 <= value <= 24 for value in command[1:]))

    def test_no_image_number_has_two_drawings(self) -> None:
        numbers = [number for _, images in icons.ICONS.values() for number in images]
        self.assertEqual(len(numbers), len(set(numbers)))


class ImageTests(unittest.TestCase):
    def test_categories_stay_inside_the_grid(self) -> None:
        margin = images.LINE / 2
        for name, drawing in images.CATEGORIES.items():
            for command in drawing:
                with self.subTest(category=name, command=command):
                    inside = (margin <= value <= 48 - margin for value in command[1:])
                    self.assertTrue(all(inside))

    def test_no_image_number_is_used_twice(self) -> None:
        for ours in (images.IMAGES, images.PAGE_IMAGES):
            numbers = [number for _, number, *_ in ours]
            self.assertEqual(len(numbers), len(set(numbers)))

    def test_the_mark_fills_its_image(self) -> None:
        for width, outlines in (
            (mark.LARGE_WIDTH, mark.LARGE),
            (mark.SMALL_WIDTH, mark.SMALL),
        ):
            values = [command[1:] for path in outlines for command in path]
            across = [x for value in values for x in value[::2]]
            down = [y for value in values for y in value[1::2]]
            self.assertEqual((min(across), max(across)), (0, width))
            self.assertEqual((min(down), max(down)), (0, mark.HEIGHT))


class CompilerTests(unittest.TestCase):
    def test_a_clang_without_the_target_is_passed_over(self) -> None:
        with tempfile.TemporaryDirectory() as name:
            directory = pathlib.Path(name)
            for part, target in (("first", "wasm32"), ("second", "aarch64")):
                clang = directory / part / "clang"
                clang.parent.mkdir()
                clang.write_text(
                    f"#!/bin/sh\necho '  Registered Targets:'\necho '    {target} - x'\n"
                )
                clang.chmod(0o755)
            first, second = str(directory / "first"), str(directory / "second")
            both = os.pathsep.join((first, second))
            with unittest.mock.patch.dict(os.environ, {"PATH": both}):
                self.assertEqual(build.find_clang(), str(directory / "second/clang"))
            with unittest.mock.patch.dict(os.environ, {"PATH": first}):
                self.assertEqual(build.find_clang(), "")


class PackTests(unittest.TestCase):
    def test_marker_and_stream(self) -> None:
        part = bytearray(bytes(range(200)) + bytes(56)) * 3
        unpacked, stream = build.pack([part, part[256:]])
        marked = bytes(part[:-4]) + build.MARKER
        self.assertEqual(unpacked, marked + marked[256:])
        decoder = lzma.LZMADecompressor(
            format=lzma.FORMAT_RAW, filters=[build.LZMA_FILTER]
        )
        self.assertEqual(
            decoder.decompress(stream, len(unpacked)), build.absolute(unpacked)
        )

    def test_calls_of_one_function_become_the_same_word(self) -> None:
        calls = struct.pack("<4I", 0x94000010, 0xD503201F, 0x9400000E, 0x97FFFFFD)
        self.assertEqual(
            struct.unpack("<4I", build.absolute(calls)),
            (0x94000010, 0xD503201F, 0x94000010, 0x94000000),
        )

    def test_addresses_in_one_page_become_the_same_word(self) -> None:
        # adrp x0 to the third page of the data: from its first and from its second page
        code = struct.pack("<1025I", 0xD0000000, *[0xD503201F] * 1023, 0xB0000000)
        words = struct.unpack("<1025I", build.absolute(code))
        self.assertEqual((words[0], words[-1]), (0xD0000000, 0xD0000000))

    def test_constants_without_room_for_the_marker_are_refused(self) -> None:
        for constants in (bytearray(255), bytearray(b"\1" * 256)):
            with self.assertRaises(SystemExit):
                build.pack([bytearray(256), constants])


class PaletteTests(unittest.TestCase):
    def test_words(self) -> None:
        words = {word["address"]: word for word in build.palette_words(build.COLORS)}
        self.assertEqual(len(words), 3 * len(build.COLORS))
        gold = words[build.PALETTES[0] + 4 * 47]
        self.assertEqual((gold["old"], gold["new"]), (0x640010B9, 0x646AA8C9))
        self.assertEqual(words[build.PALETTES[2] + 4 * 47]["new"], 0x644A768D)


class NameTests(unittest.TestCase):
    words = json.loads((HERE / "names.json").read_text())

    def test_functions_are_a_table_by_image_number(self) -> None:
        header = names.header(self.words)
        first = min(int(image, 16) for image, _, _ in self.words["functions"])
        self.assertIn(f"#define FUNCTION_FIRST {first:#x}\n", header)
        table = header.split("FUNCTION_TEXT[]={")[1].split("}")[0].split(",")
        for image, text, name in self.words["functions"]:
            with self.subTest(function=name):
                self.assertEqual(table[int(image, 16) - first], text)

    def test_ranges_do_not_overlap(self) -> None:
        for key in names.LISTS.values():
            end = 0
            for row in sorted(self.words[key], key=lambda row: int(row["first"], 16)):
                with self.subTest(list=key, first=row["first"]):
                    self.assertGreaterEqual(int(row["first"], 16), end)
                    end = int(row["first"], 16) + len(row["names"])

    def test_names_too_long_for_a_text_are_refused(self) -> None:
        words = self.words | {"german_text": {"X": "x" * (names.LONGEST + 1)}}
        with self.assertRaises(SystemExit):
            names.header(words)

    def test_german_names_are_found_by_the_checksum_of_the_text(self) -> None:
        """The way plain_german in menu.c goes through the table."""
        texts = self.words["german_text"]
        steps, found = names.german_table(texts)
        for text, name in texts.items():
            key = place = 0
            for place in range(len(texts)):
                key += int.from_bytes(steps[3 * place : 3 * place + 3], "little")
                if key >= names.checksum(text):
                    break
            with self.subTest(text=text):
                self.assertEqual(key, names.checksum(text))
                self.assertEqual(found.split("\n")[place], name)

    def test_texts_with_the_same_checksum_are_refused(self) -> None:
        with (
            unittest.mock.patch.object(names, "checksum", return_value=1),
            self.assertRaises(SystemExit),
        ):
            names.german_table({"A": "a", "B": "b"})

    def test_longer_german_entries_come_first(self) -> None:
        """The interface takes the first entry that fits the beginning of a name."""
        german = names.header(self.words).split('GERMAN[]="')[1].split('";')[0]
        keys = [line.split("=")[0] for line in german.split("\\n")]
        self.assertEqual(keys, sorted(keys, key=len, reverse=True))


class SmallWordTests(unittest.TestCase):
    """SMALL in menu.c: the words that stay lower case in German titles."""

    # Each of them is a noun in a text of the firmware or begins a sentence there: "Nach dem Abkühlen der Kamera",
    # "Schwenken, Neigen und Verfolgen", "Fest auf ... eingestellt", "Deaktivieren Sie ...", "Einige Bilder ...".
    CAPITALIZED = {"ABKÜHLEN", "DEAKTIVIEREN", "EINIGE", "FEST", "NEIGEN", "VERFOLGEN"}

    def setUp(self) -> None:
        source = (HERE / "menu.c").read_text()
        start = source.index("static const char SMALL[] =")
        parts = re.findall(r'"([^"]*)"', source[start : source.index(";", start)])
        text = re.sub(
            r"\\([0-7]{3})", lambda code: chr(int(code[1], 8)), "".join(parts)
        )
        self.assertTrue(
            text.startswith(" ") and text.endswith(" ")
        )  # in_list() looks for a blank on each side
        self.words = text.split()

    def test_words_that_need_a_capital_are_left_out(self) -> None:
        self.assertEqual(self.CAPITALIZED & set(self.words), set())

    def test_every_word_is_in_capitals_and_there_once(self) -> None:
        self.assertEqual([word for word in self.words if word != word.upper()], [])
        self.assertEqual(len(self.words), len(set(self.words)))


class MenuTests(unittest.TestCase):
    def setUp(self) -> None:
        self.menu = json.loads((HERE / "menu.json").read_text())

    def refused(self, reason: str) -> None:
        with self.assertRaisesRegex(SystemExit, reason):
            menu.header(self.menu)

    def test_every_item_is_in_the_table(self) -> None:
        table = menu.header(self.menu).split("SIMPLE_ITEMS[]={")[1]
        for place, (key, page) in enumerate(self.menu["pages"].items()):
            for source, item, *_ in page["items"]:
                with self.subTest(page=key, item=item):
                    address = menu.SOURCES[key][source]
                    self.assertIn(f"{{{place},{address:#x},{item},{{", table)

    def test_a_page_with_too_many_rows_is_refused(self) -> None:
        items = self.menu["pages"]["focus"]["items"]
        items += items[:1] * (menu.ROWS + 1 - len(items))
        self.refused("focus: 9 rows")

    def test_the_switch_counts_as_a_row_of_setup(self) -> None:
        items = self.menu["pages"]["setup"]["items"]
        items += items[:1] * (menu.ROWS - len(items))
        self.refused("setup: 9 rows")

    def test_a_name_that_is_too_long_is_refused(self) -> None:
        self.menu["pages"]["image"]["items"][0][2] = "x" * (menu.LONGEST + 1)
        self.refused("longer than 31")

    def test_an_item_of_the_other_part_of_the_menu_is_refused(self) -> None:
        self.menu["pages"]["photo"]["items"][0][0] = "net"
        self.refused("photo takes items from")

    def test_a_missing_page_is_refused(self) -> None:
        del self.menu["pages"]["user"]
        self.refused("the pages of the simple menu are")


def branch_target(address: int, word: int) -> int:
    offset = word & 0x3FFFFFF
    return address + 4 * (offset - (1 << 26) if offset >> 25 else offset)


@unittest.skipUnless(CLANG and LLD, "needs clang and ld.lld")
class BuildTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.directory = pathlib.Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.directory)
        cls.result = build.build(cls.directory / "a", CLANG, LLD)
        cls.patch = json.loads((cls.directory / "a/interface.json").read_text())

    def test_two_builds_are_equal(self) -> None:
        build.build(self.directory / "b", CLANG, LLD)
        for name in ("interface.json", "interface.bin"):
            with self.subTest(file=name):
                self.assertEqual(
                    (self.directory / "a" / name).read_bytes(),
                    (self.directory / "b" / name).read_bytes(),
                )

    def test_the_core_keeps_to_its_share_of_the_free_area(self) -> None:
        end = build.FREE_AREA + build.CORE_SIZE
        self.assertLessEqual(end, build.FREE_AREA_END)
        self.assertLessEqual(self.result["end"], end)
        self.assertLessEqual(build.FREE_AREA + self.result["code"], end)

    def test_the_core_ends_with_the_head_of_its_second_piece(self) -> None:
        core = (self.directory / "a/interface.bin").read_bytes()
        piece = (self.directory / "a/piece.bin").read_bytes()
        self.assertEqual(core[-16:], piece[:16])
        mark, size, total, zero = struct.unpack_from("<4I", piece)
        self.assertEqual((mark, size, zero), (build.PIECE_MARK, len(piece) - 16, 0))
        self.assertEqual(total, build.rotating_sum(piece[16:]))

    def test_both_pieces_lie_where_the_image_is_blank(self) -> None:
        places = [payload["address"] for payload in self.patch["payloads"]]
        self.assertEqual(places, [build.FREE_AREA, build.SLOT])
        for payload in self.patch["payloads"]:
            size = (self.directory / "a" / payload["file"]).stat().st_size
            blank = hashlib.sha256(bytes(size)).hexdigest()
            self.assertEqual(payload["replaces"], blank)

    def test_data_without_room_are_refused(self) -> None:
        words = (
            build.FREE_AREA_END - build.WORK_SIZE - build.FREE_AREA - build.CORE_SIZE
        )
        for section, room in (
            (".rodata.table", build.UNPACKED_SIZE),
            (".rodata.GERMAN", words),
        ):
            for size, fits in ((room - 0x100, True), (room, False)):
                directory = self.directory / f"data{section}-{size:x}"
                directory.mkdir()
                source = directory / "menu.S"
                source.write_text(
                    f"""
                    .section .text.start, "ax"
                    .global _start
                    _start: .quad table
                    .section {section}, "a"
                    table: .zero {size}
                    """
                )
                compiler = build.Compiler(CLANG, LLD, directory, log=False)
                objects = [compiler.compile(source)]
                with self.subTest(section=section, size=hex(size)):
                    if fits:
                        compiler.link(objects, inline=False)
                    else:
                        with self.assertRaises(subprocess.CalledProcessError):
                            compiler.link(objects, inline=False)

    def test_no_font_of_the_menu_reaches_our_places(self) -> None:
        # address, size in blocks of 128 KB, and where the font in them ends (0x65343E0 of the firmware), by font set
        first, block = 0x1061000, 0x20000
        fonts = [
            (3, 0x5E47E),
            (11, 0x13755F),
            (7, 0x91F97),
            (7, 0xCA205),
            (7, 0xD5EEA),
            (2, 0x30806),
            (1, 0x13212),
        ]
        word = build.FONT_BLOCKS
        self.assertEqual(word["address"], 0x1C96BB0 + 24 * 1 + 8)
        self.assertEqual(word["old"], fonts[1][0])
        self.assertIn(word, self.patch["words"])
        fonts[1] = (word["new"], fonts[1][1])
        for blocks, size in fonts:
            self.assertLessEqual(size, blocks * block)
            self.assertLessEqual(first + blocks * block, build.UNPACKED)
        self.assertEqual(build.UNPACKED + build.UNPACKED_SIZE, build.PROGRAM.start)
        # all but the one for traditional Chinese leave the second piece alone
        self.assertEqual(
            [
                i
                for i, (blocks, _) in enumerate(fonts)
                if first + blocks * block > build.SLOT
            ],
            [1],
        )

    def test_every_hook_leads_into_the_payload(self) -> None:
        words = {word["address"]: word for word in self.patch["words"]}
        self.assertEqual(len(words), len(self.patch["words"]))
        for address, *_ in build.ENTRIES + build.CALLS:
            with self.subTest(address=hex(address)):
                target = branch_target(address, words[address]["new"])
                self.assertTrue(
                    build.FREE_AREA <= target < build.FREE_AREA + self.result["code"]
                )

    def test_redirected_calls_name_their_stock_target(self) -> None:
        words = {word["address"]: word for word in self.patch["words"]}
        for address, stock, _ in build.CALLS:
            with self.subTest(address=hex(address)):
                self.assertEqual(branch_target(address, words[address]["old"]), stock)

    def test_page_pointers_lead_to_the_copies(self) -> None:
        words = {word["address"]: word for word in self.patch["words"]}
        for address, stock, _ in menu.pointers():
            with self.subTest(address=hex(address)):
                self.assertEqual(words[address]["old"], stock)
                new = words[address]["new"]
                self.assertTrue(build.FREE_AREA <= new < build.FREE_AREA_END)

    def test_the_copies_begin_as_the_firmware_has_them(self) -> None:
        """While the interface is off, the firmware uses these tables as if they were its own."""
        code = (self.directory / "a/interface.bin").read_bytes()
        words = {word["address"]: word for word in self.patch["words"]}
        root = words[0x19DFC38]["new"] - build.FREE_AREA
        for place, page in enumerate(menu.copied()):
            with self.subTest(page=hex(page.address)):
                (target,) = struct.unpack_from("<Q", code, root + 16 * place + 8)
                self.assertEqual(target, page.address)

    def test_the_log_build_leaves_room_for_the_log(self) -> None:
        result = build.build(self.directory / "log", CLANG, LLD, log=True)
        self.assertLessEqual(result["end"], build.KEY_LOG)


@unittest.skipUnless(CLANG and LLD, "needs clang and ld.lld")
class SmallCardTests(unittest.TestCase):
    """FUJIMOD.BIN as the SD boot v2 starter reads it: header, resident code, words."""

    @classmethod
    def setUpClass(cls) -> None:
        directory = pathlib.Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, directory)
        build.build(directory / "a", CLANG, LLD, small=True)
        cls.file = (directory / "a/FUJIMOD.BIN").read_bytes()
        cls.size, cls.code, cls.count, cls.flags = struct.unpack_from(
            "<4I", cls.file, 0x10
        )
        cls.words = cls.records(cls.file[0x48 + cls.code :])
        facts = "catalog/firmware/xe5/1.12/sd-boot-v2.generated.json"
        cls.facts = json.loads((HERE.parents[1] / facts).read_text())

    @staticmethod
    def records(table: bytes) -> list[tuple[int, int, int]]:
        return [struct.unpack_from("<3I", table, at) for at in range(0, len(table), 12)]

    def test_header(self) -> None:
        self.assertEqual(self.file[:12], b"FMSDB2\0\0\1\0\0\0")
        self.assertEqual(self.size, len(self.file))
        self.assertEqual(self.size, 0x48 + self.code + 12 * self.count)
        checksum = zlib.crc32(self.file[:12] + bytes(4) + self.file[16:])
        self.assertEqual(struct.unpack_from("<I", self.file, 12), (checksum,))
        name = self.file[0x28:0x48].rstrip(b"\0").decode()
        self.assertEqual(name, self.facts["firmware_id"])

    def test_the_code_and_the_word_list_fit_the_resident_region(self) -> None:
        region = self.facts["resident_region"]
        end = region["address"] + region["size"]
        self.assertEqual(end, build.RESIDENT_END)
        (address,) = struct.unpack_from("<Q", self.file, 0x20)
        self.assertGreaterEqual(address, region["address"])
        self.assertLessEqual(address + self.code, end - 12 * self.count - 31)

    def test_the_starter_changes_only_the_first_program_part(self) -> None:
        section = self.facts["section4"]
        start = section["load_address"]
        addresses = [address for address, _, _ in self.words]
        self.assertEqual(addresses, sorted(set(addresses)))
        self.assertGreaterEqual(addresses[0], start)
        self.assertLessEqual(addresses[-1], start + section["size"] - 4)

    def test_no_word_is_lost(self) -> None:
        late = 0
        for part in (build.MODULE, build.OVERLAY):
            wanted = [
                word["address"]
                for word in build.palette_words(build.COLORS)
                if word["address"] in part
            ]
            hooks = [*build.ENTRIES, *build.CALLS, *build.POINTERS, *build.LIMITS]
            wanted += [address for address, *_ in hooks if address in part]
            first = struct.pack("<I", min(wanted))
            at = self.file.index(first, 0x48)
            table = self.records(self.file[at : at + 12 * len(wanted)])
            self.assertEqual([address for address, _, _ in table], sorted(wanted))
            late += len(wanted)
        hooks = [*build.ENTRIES, *build.CALLS, *build.POINTERS, *build.LIMITS]
        hooks += build.LOADED
        self.assertIn(tuple(build.FONT_BLOCKS.values()), self.words)
        colors = len(build.PALETTES) * len(build.COLORS)
        self.assertEqual(late + self.count, 1 + len(hooks) + colors)


class GeneratedTests(unittest.TestCase):
    def test_font_table(self) -> None:
        """The checked-in table is current; needs fontTools and Geist-variable.ttf beside this file."""
        font = HERE / "Geist-variable.ttf"
        if not font.exists():
            self.skipTest("Geist-variable.ttf is not here")
        with tempfile.TemporaryDirectory() as directory:
            fresh = pathlib.Path(directory) / "font.generated.h"
            subprocess.run(
                [sys.executable, HERE / "font.py", font, fresh],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            self.assertEqual(fresh.read_text(), (HERE / "font.generated.h").read_text())


if __name__ == "__main__":
    unittest.main()
