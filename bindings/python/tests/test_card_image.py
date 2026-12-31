"""A medium exported as a raw image reloads with the same sectors and file tree."""

import json
from pathlib import Path

import pytest
from fujimod.emulator.media import format_card, load_card_image, write_card_image

SECTORS = 0x800000


@pytest.mark.parametrize("filesystem", ["fat32", "exfat"])
def test_export_reload_round_trip(tmp_path: Path, filesystem: str) -> None:
    medium = format_card(
        [("A/HELLO.TXT", b"hello")], sectors=SECTORS, filesystem=filesystem
    )
    medium.write_sectors(1 << 20, b"\x5a" * 1024)
    image = tmp_path / "card.img"
    report = write_card_image(medium, image)
    assert report["bytes"] == SECTORS * 512 == image.stat().st_size
    reloaded, loaded = load_card_image(image, sectors=SECTORS)
    assert reloaded.sparse_sectors() == medium.sparse_sectors()
    assert loaded["nonzero_sectors"] == report["nonzero_sectors"]
    assert reloaded.read("A/HELLO.TXT") == b"hello"
    assert json.loads(reloaded.tree()) == json.loads(medium.tree())


@pytest.mark.parametrize("filesystem", ["fat32", "exfat"])
def test_a_range_of_a_file_reads_without_the_rest(filesystem: str) -> None:
    content = bytes(range(256)) * 1200
    medium = format_card(
        [("A/DATA.BIN", content)], sectors=SECTORS, filesystem=filesystem
    )
    assert medium.read_range("A/DATA.BIN", 70001, 40000) == content[70001:110001]
    assert medium.read_range("A/DATA.BIN", len(content) - 1, 1) == content[-1:]
    with pytest.raises(RuntimeError, match="outside the file"):
        medium.read_range("A/DATA.BIN", len(content), 1)


def test_export_never_replaces_an_existing_image(tmp_path: Path) -> None:
    medium = format_card(sectors=SECTORS)
    image = tmp_path / "card.img"
    write_card_image(medium, image)
    with pytest.raises(FileExistsError):
        write_card_image(medium, image)
