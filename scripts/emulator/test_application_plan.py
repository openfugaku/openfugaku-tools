import hashlib
import json
import struct
from pathlib import Path

import application_plan
import pytest

# Real loaders have 0x100; another value shows that the script reads it.
ENTRY = 0x140


def update(header: int, order: tuple[int, int]) -> bytes:
    """A made-up update: a header, then the inverted flash with a loader in it."""
    flash = bytearray(b"\xff" * 0x70000)
    struct.pack_into("<4I", flash, 0, 0xFFFFFFFF, 0, *order)
    struct.pack_into("<9I", flash, 0x20000, *[0xE59FF018] * 8, ENTRY)
    return b"\x04" * header + bytes(byte ^ 0xFF for byte in flash)


XPP = update(0x25C, (0x55555555, 0xAAAAAAAA))
XP4 = update(0x274, (0xAAAAAAAA, 0x55555555))
NO_LOADER = XP4[:0x20000] + bytes(0x50000)


@pytest.fixture(autouse=True)
def catalog(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def write(path: str, record: object) -> None:
        file = tmp_path / "catalog" / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(json.dumps(record))

    for soc, cores in (("xpp", 2), ("xp4", 4), ("xp5", 6)):
        write(f"soc/{soc}/soc.json", {"processors": [{}] * cores})
    for body, soc, start, data in (
        ("old", "xpp", {"kind": "loader"}, XPP),
        ("new", "xp4", {"kind": "loader"}, XP4),
        ("odd", "xp4", {"kind": "loader"}, NO_LOADER),
        ("undeclared", "xp4", None, XP4),
        ("newest", "xp5", {"kind": "loader"}, XP4),
    ):
        write(f"bodies/{body}/body.json", {"soc_id": soc})
        firmware = {
            "id": f"{body}-100",
            "body_id": body,
            "update": {"sha256": hashlib.sha256(data).hexdigest()},
        }
        write(
            f"firmware/{body}/1.00/firmware.json",
            firmware if start is None else firmware | {"start": start},
        )
    monkeypatch.setattr(application_plan, "CATALOG", tmp_path / "catalog")


@pytest.mark.parametrize(
    ("firmware_id", "data", "header", "kind", "cores"),
    [("old-100", XPP, 0x25C, "xpp", 2), ("new-100", XP4, 0x274, "xp4", 4)],
)
def test_plan_takes_flash_loader_and_cores_from_the_firmware(
    tmp_path: Path, firmware_id: str, data: bytes, header: int, kind: str, cores: int
) -> None:
    out = tmp_path / "plan"
    application_plan.build(firmware_id, data, out)
    plan = json.loads((out / "plan.json").read_text())
    flash = (out / plan["flash"]).read_bytes()
    assert flash == bytes(byte ^ 0xFF for byte in data[header:])
    loader, stub = plan["images"]
    assert loader["address"] == 0
    assert (out / loader["file"]).read_bytes() == flash[0x20000:0x60000]
    for image in plan["images"]:
        content = (out / image["file"]).read_bytes()
        assert hashlib.sha256(content).hexdigest() == image["sha256"]
    assert (out / stub["file"]).read_bytes().endswith(struct.pack("<I", ENTRY))
    assert plan["configuration_id"] == firmware_id
    assert plan["board"]["kind"] == kind
    programs = [dict(core)["Pc"] for core in plan["board"]["registers"]]
    assert programs == [ENTRY] + [stub["address"]] * (cores - 1)


@pytest.mark.parametrize(
    ("firmware_id", "data", "message"),
    [
        ("none-100", XP4, "the catalog has no firmware none-100"),
        ("newest-100", XP4, "newest-100 has no loader start"),
        ("undeclared-100", XP4, "undeclared-100 has no loader start"),
        ("new-100", XPP, "not the new-100 update"),
        ("odd-100", NO_LOADER, "no loader at flash 0x20000"),
        ("new-100", None, "No such file or directory"),
    ],
)
def test_refusal_names_the_reason_and_writes_nothing(
    tmp_path: Path, firmware_id: str, data: bytes | None, message: str
) -> None:
    file = tmp_path / "update.DAT"
    if data is not None:
        file.write_bytes(data)
    out = tmp_path / "plan"
    with pytest.raises(SystemExit, match=message):
        application_plan.main(["application_plan.py", firmware_id, str(file), str(out)])
    assert not out.exists()
