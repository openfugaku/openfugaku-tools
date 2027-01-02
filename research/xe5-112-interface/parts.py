"""The files that bring a new version into the camera without a card (receive.c), made as an app makes them.

  parts.py FUREZ.BIN SETTINGS.DAT DIRECTORY [--size 65536]

SETTINGS.DAT is a fresh backup from the camera, over USB or unpacked from Bluetooth. Its head stays as it is, so the
camera knows its own kind of file. The camera refuses every one of these files, as it has to, and keeps what is in it.
Send question.dat first and read a new backup: without an answer in it there is no receiver, and the rest is useless.
"""

import argparse
import pathlib
import struct
from typing import NamedTuple

HEAD = 168  # of a settings file, in front of what the camera checks
PART_MARK = 0x31505A46  # "FZP1"
ANSWER_MARK = 0x31415A46  # "FZA1"
PART_HEAD = 256
SUM_AT = 0x78
ANSWER_AT = 5896
BLOCK = 4096
LARGEST = 0x20000
SUMMED = (
    slice(0, 0xE968),
    slice(0xF6D4, 0x112D4),
)  # the second piece only if it is there
STATES = ("none", "offered", "writing", "written", "not written", "later", "seen")
AGAINST = {16: "not in the flash", 32: "no room", 64: "other start", 128: "damaged"}


class Answer(NamedTuple):
    version: str
    state: str
    against: list[str]
    total: int
    arrived: int

    def missing(self, size: int) -> list[int]:
        """The places of the 4-KB blocks that have not arrived."""
        return [
            at for at in range(0, size, BLOCK) if not self.arrived >> at // BLOCK & 1
        ]


def rotating_sum(content: bytes) -> int:
    total = 0
    for at in range(0, len(content), 4):
        word = int.from_bytes(content[at : at + 4], "little")
        total = ((total >> 1 | total << 31) + word) & 0xFFFFFFFF
    return total


def settings_sum(settings: bytes) -> int:
    payload = bytearray(settings[HEAD:])
    payload[SUM_AT : SUM_AT + 4] = bytes(4)
    first, second = SUMMED
    total = sum(payload[first])
    if len(payload) >= second.stop:
        total += sum(payload[second])
    return total & 0xFFFFFFFF


def part(settings: bytes, new: bytes, at: int, size: int, start: int = 0) -> bytes:
    """`size` bytes of the new version from `at` on, as a settings file with a wrong sum. Size 0 only asks."""
    content = new[at : at + size]
    if at % BLOCK or len(content) % 4 or not 64 <= len(new) <= LARGEST or len(new) % 4:
        raise ValueError("parts begin at a multiple of 4096 and hold whole words")
    if len(content) % BLOCK and at + len(content) != len(new):
        raise ValueError("only the last part may be shorter than a multiple of 4096")
    if HEAD + PART_HEAD + len(content) > len(settings):
        raise ValueError("the part is longer than the settings file")
    head = struct.pack(
        "<7I",
        PART_MARK,
        start,
        len(new),
        rotating_sum(new),
        at,
        len(content),
        rotating_sum(content),
    )
    result = bytearray(settings)
    result[HEAD : HEAD + PART_HEAD] = head.ljust(PART_HEAD, b"\0")
    result[HEAD + PART_HEAD : HEAD + PART_HEAD + len(content)] = content
    wrong = settings_sum(bytes(result)) ^ 0xFFFFFFFF
    struct.pack_into("<I", result, HEAD + SUM_AT, wrong)
    return bytes(result)


def question(settings: bytes, new: bytes) -> bytes:
    return part(settings, new, 0, 0)


def answer(settings: bytes) -> Answer | None:
    """What the camera says in a backup made after a question or a part."""
    mark, word, total, arrived = struct.unpack_from("<4I", settings, HEAD + ANSWER_AT)
    if mark != ANSWER_MARK:
        return None
    version = ".".join(str(word >> shift & 255) for shift in (16, 8, 0))
    against = [text for bit, text in AGAINST.items() if word >> 24 & bit]
    return Answer(version, STATES[word >> 24 & 7], against, total, arrived)


def without_answer(settings: bytes) -> bytes:
    """The backup as the firmware alone would have made it, for storing."""
    if not answer(settings):
        return settings
    result, at = bytearray(settings), HEAD + ANSWER_AT
    result[at : at + 16] = bytes(16)
    struct.pack_into("<I", result, HEAD + SUM_AT, settings_sum(bytes(result)))
    return bytes(result)


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("new", type=pathlib.Path)
    parser.add_argument("settings", type=pathlib.Path)
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--size", type=int, default=0x10000, help="of a part")
    options = parser.parse_args()
    new, settings = options.new.read_bytes(), options.settings.read_bytes()
    options.directory.mkdir(parents=True, exist_ok=True)
    (options.directory / "question.dat").write_bytes(question(settings, new))
    for index, at in enumerate(range(0, len(new), options.size), 1):
        content = part(settings, new, at, options.size)
        (options.directory / f"part{index:02d}.dat").write_bytes(content)


if __name__ == "__main__":
    main()
