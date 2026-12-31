"""Synthetic tests; no camera or firmware input is required."""

import struct
import unittest

import x100v_arm as arm
import x100v_icons as icons
import x100v_wide as wide

ICON = 0x100


def one_icon(steps: int) -> tuple[bytes, list[icons.Path]]:
    """Return an image holding one icon whose path has `steps` commands."""
    path: icons.Path = [(icons.MOVE, (0.0, 0.0))]
    path += [(icons.LINE, (float(step), 1.0)) for step in range(1, steps)]
    block = icons.BLOCK + bytes(20) + struct.pack("<2I", 1, 8) + b"\x02\0\0\0"
    block += struct.pack("<2f", 0, 0)
    template = bytes(ICON) + b"GVFF" + bytes(28) + block + b"GVFF"
    return template, [path]


class ArmTests(unittest.TestCase):
    def test_known_encodings(self) -> None:
        self.assertEqual(arm.movw(4, 6240), 0xE3014860)
        self.assertEqual(arm.load_byte(12, 11, -42), 0xE55BC02A)
        self.assertEqual(arm.store(1, 3, 0x14), 0xE5831014)
        self.assertEqual(arm.branch(0x1000, 0x1008), 0xEA000000)
        self.assertEqual(arm.branch(0x1000, 0x1000, link=True), 0xEBFFFFFE)

    def test_branch_reach_is_checked(self) -> None:
        arm.branch(wide.MENU_CODE, wide.MENU_CODE - 0x1FFFFF8)
        for target in (wide.CODE, wide.MENU_CODE + 2):
            with self.subTest(target=target), self.assertRaises(ValueError):
                arm.branch(wide.MENU_CODE, target)

    def test_labels_resolve_both_ways(self) -> None:
        code = arm.assemble(0, ["top", (arm.NE, "end"), (arm.ALWAYS, "top"), "end"])
        self.assertEqual(struct.unpack("<2I", code), (0x1A000000, 0xEAFFFFFD))


class IconTests(unittest.TestCase):
    def test_every_command_count_keeps_at_least_one_padding_byte(self) -> None:
        for steps in range(2, 10):
            image, paths = one_icon(steps)
            packed = icons.pack(image, ICON, paths)
            copy = bytes(ICON) + packed + b"GVFF"
            _, commands, values = icons.blocks(copy, ICON)[-1]
            with self.subTest(steps=steps):
                self.assertEqual(icons.split(commands, values), paths)
                padding = len(packed) - 64 - len(commands) - 4 * len(values)
                self.assertIn(padding, (1, 2, 3, 4))

    def test_orientation_reverses_only_when_needed(self) -> None:
        square = icons.polygon((0, 0), (1, 0), (1, 1), (0, 1))
        self.assertIs(icons.oriented(square, solid=True), square)
        turned = icons.oriented(square, solid=False)
        self.assertEqual(turned[0][1], turned[-1][1])
        self.assertIs(icons.oriented(turned, solid=False), turned)


class WideTests(unittest.TestCase):
    def test_crops_are_centred_and_close_to_65_24(self) -> None:
        for width, height, narrow, skipped in wide.CROPS:
            with self.subTest(width=width):
                self.assertEqual(2 * skipped + narrow, height)
                self.assertEqual(narrow % 32, 0)
                self.assertEqual(skipped % 4, 0)
                self.assertAlmostEqual(width / narrow, 65 / 24, delta=0.01)

    def test_narrowed_layout_keeps_the_picture_and_centre(self) -> None:
        stock = (900, 600, 900, 600, 0, 0, 47, 47, 0, 0, 900, 506, 0, 47)
        narrow = wide.narrowed(stock)
        self.assertEqual(narrow[:6], stock[:6])
        self.assertEqual((narrow[10], narrow[11]), (900, 332))
        self.assertEqual(narrow[6] + narrow[7] + narrow[11], 600)
        self.assertEqual(narrow[13], narrow[6])

    def test_other_layouts_are_refused(self) -> None:
        square = (900, 600, 900, 600, 0, 0, 0, 0, 150, 150, 600, 600, 150, 0)
        inconsistent = (900, 600, 900, 600, 0, 0, 47, 47, 0, 0, 900, 500, 0, 47)
        for layout in (square, inconsistent):
            with self.subTest(layout=layout), self.assertRaises(ValueError):
                wide.narrowed(layout)

    def test_builder_refuses_used_space_overlap_and_changed_code(self) -> None:
        build = wide.Builder(bytes(32) + b"\x01" + bytes(31), position=0)
        build.put(0, b"abcd")
        for action in (
            lambda: build.put(2, b"x"),
            lambda: build.fill(30, b"abcd", 64),
            lambda: build.fill(60, b"abcdefgh", 64),
            lambda: build.replace(8, 1, 2),
        ):
            with self.assertRaises(ValueError):
                action()
        self.assertEqual(build.image()[:4], b"abcd")


if __name__ == "__main__":
    unittest.main()
