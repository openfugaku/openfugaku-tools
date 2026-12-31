"""Checks of the parts that an app sends (parts.py), and that receive.c and update.h agree with them."""

import pathlib
import random
import re
import struct
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import parts  # noqa: E402
from install import cards  # noqa: E402

NEW = random.Random(1).randbytes(90_940)
SIZES = (168 + 70_356, 168 + 63_188)


def backup(size: int, seed: int = 2) -> bytes:
    """As long as a settings file and with a right sum, but without a camera's content."""
    settings = bytearray(random.Random(seed).randbytes(size))
    settings[168 + parts.ANSWER_AT : 168 + parts.ANSWER_AT + 16] = bytes(16)
    total = parts.settings_sum(bytes(settings))
    struct.pack_into("<I", settings, 168 + parts.SUM_AT, total)
    return bytes(settings)


def constant(source: str, name: str) -> int:
    (value,) = re.findall(rf"#define {name} (\w+)", source)
    return int(value, 0)


class PartTests(unittest.TestCase):
    def test_no_part_passes_as_settings(self) -> None:
        """A camera without the receiver must refuse it, so the sum is never right."""
        for size in SIZES:
            settings = backup(size)
            for file in (
                parts.question(settings, NEW),
                parts.part(settings, NEW, 0, 0x8000),
            ):
                (stored,) = struct.unpack_from("<I", file, 168 + parts.SUM_AT)
                self.assertNotEqual(stored, parts.settings_sum(file))
                self.assertEqual(len(file), size)
                self.assertEqual(file[:168], settings[:168])

    def test_the_parts_make_up_the_file(self) -> None:
        for size in (0x1000, 0x4000, 0x8000, 0x10000):
            found = bytearray(len(NEW))
            for at in range(0, len(NEW), size):
                file = parts.part(backup(SIZES[0]), NEW, at, size)[168:]
                mark, _, whole, total, place, length, own = struct.unpack_from(
                    "<7I", file
                )
                content = file[parts.PART_HEAD : parts.PART_HEAD + length]
                self.assertEqual((mark, whole, place), (parts.PART_MARK, len(NEW), at))
                self.assertEqual(total, parts.rotating_sum(NEW))
                self.assertEqual(own, parts.rotating_sum(content))
                found[place : place + length] = content
            self.assertEqual(bytes(found), NEW)

    def test_what_the_camera_would_refuse_is_not_made(self) -> None:
        settings = backup(SIZES[1])
        for at, size in ((4, 0x1000), (0, 0x1004), (0, 2), (0, 0x10000)):
            with self.subTest(at=at, size=size), self.assertRaises(ValueError):
                parts.part(settings, NEW, at, size)
        with self.assertRaises(ValueError):
            parts.part(settings, bytes(parts.LARGEST + 4), 0, 0x1000)

    def test_an_answer_can_be_read_and_taken_out_again(self) -> None:
        settings = backup(SIZES[0])
        self.assertIsNone(parts.answer(settings))
        answered = bytearray(settings)
        word = 0x010201 | (128 | 1) << 24
        struct.pack_into(
            "<4I", answered, 168 + parts.ANSWER_AT, parts.ANSWER_MARK, word, 7, 0b1011
        )
        total = parts.settings_sum(bytes(answered))
        struct.pack_into("<I", answered, 168 + parts.SUM_AT, total)
        answer = parts.answer(bytes(answered))
        assert answer
        self.assertEqual(answer[:4], ("1.2.1", "offered", ["damaged"], 7))
        self.assertEqual(answer.missing(5 * 4096), [2 * 4096, 4 * 4096])
        self.assertEqual(parts.without_answer(bytes(answered)), settings)


class ReceiverTests(unittest.TestCase):
    source = (HERE / "receive.c").read_text()

    def test_both_sides_use_the_same_numbers(self) -> None:
        for name in ("PART_MARK", "ANSWER_MARK", "PART_HEAD", "SUM_AT", "ANSWER_AT"):
            with self.subTest(name=name):
                self.assertEqual(constant(self.source, name), getattr(parts, name))
        self.assertEqual(parts.LARGEST, cards.COPY_SIZE)
        self.assertEqual(constant(self.source, "LEAST_SIZE"), SIZES[1] - 168)
        reasons = re.findall(
            r"(NOT_IN_THE_FLASH|NO_ROOM|OTHER_START|DAMAGED) = (\d+)", self.source
        )
        found = {int(value): name.replace("_", " ").lower() for name, value in reasons}
        self.assertEqual(found, {**parts.AGAINST, 16: "not in the flash"})

    def test_the_states_have_the_same_order(self) -> None:
        (names,) = re.findall(
            r"enum \{ (NO_UPDATE[^}]*) \}", (HERE / "receive.h").read_text()
        )
        states = [name.strip().replace("_", " ").lower() for name in names.split(",")]
        self.assertEqual(states, ["no update", *parts.STATES[1:]])

    def test_the_answer_lies_behind_the_names_of_the_recipes(self) -> None:
        """photo.h keeps them in the same settings, 8 bytes further on in the camera's memory."""
        source = (HERE / "photo.h").read_text()
        (names,) = re.findall(r"\(SETTINGS \+ (\d+)\)", source)
        self.assertEqual(parts.ANSWER_AT + 8, int(names) + 4 + 3 * 32)


class PageTests(unittest.TestCase):
    def test_every_line_fits_a_text_slot(self) -> None:
        source = (HERE / "update.h").read_text()
        start = source.index("PAGES[]")
        lines = re.findall(
            r'"((?:[^"\\]|\\.)*)"', source[start : source.index("};", start)]
        )
        self.assertGreater(len(lines), 20)
        for line in lines:
            with self.subTest(line=line):
                self.assertLessEqual(len(re.sub(r"\\\d{3}", "x", line)), 32)


if __name__ == "__main__":
    unittest.main()
