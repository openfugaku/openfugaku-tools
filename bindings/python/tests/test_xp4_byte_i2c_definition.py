"""An XP4 definition's byte I2C controllers come from FujiMod's catalog, from a processor record and a board."""

from typing import Any, cast

import pytest
from fujimod._native import emulator as native
from fujimod.emulator import catalog
from fujimod.emulator.board import xp4_byte_i2c_definition

Json = dict[str, Any]


def parts(configuration_id: str) -> tuple[Json, Json]:
    """The processor record and the body's board with the inputs it powers on with."""
    resolved = cast(Json, catalog.resolve_configuration(configuration_id))
    hardware = resolved["reference"]["body"]["hardware"]
    preset = resolved["configuration"].get("preset") or {}
    inputs = preset.get("power_on_inputs") or hardware.get("reset_inputs") or {}
    return resolved["reference"]["soc"], {**hardware["board"], **inputs}


def test_xt3_511_lists_its_one_fuel_gauge_and_its_touch_chip() -> None:
    gauge_bus, touch_bus = xp4_byte_i2c_definition(*parts("xt3-511"))
    assert (gauge_bus["base"], gauge_bus["irq"]) == (0xFFF3E000, 66)
    assert gauge_bus["profile"] == {
        "reset": {"ccr": 0, "adr": 0, "csr": 0, "fsr": 0},
        "byte_ticks": 16,
    }
    (gauge,) = cast(Json, gauge_bus["peer"])["Register"]
    assert gauge["address"] == 0x36 and gauge["registers"]["4"] == 0x60
    assert "command_byte" not in gauge
    touch = cast(Json, touch_bus["peer"])["Touch"]
    assert (touch_bus["base"], touch_bus["irq"]) == (0xFFF3F000, 67)
    assert touch["address"] == 0x55 and "basis" not in touch


def test_xs10_311_shares_bus_one_between_two_chips_one_taking_a_command_byte() -> None:
    (bus,) = xp4_byte_i2c_definition(*parts("xs10-311"))
    assert (bus["base"], bus["irq"]) == (0xFFF3E000, 66)
    gauge, proximity = cast(Json, bus["peer"])["Register"]
    assert gauge["address"] == 0x36 and gauge["registers"]["4"] == 0x47
    assert proximity["address"] == 0x39
    assert proximity["command_byte"] == {"clears": [[0xE5, 0x13, 0x20]]}


def test_xt30_201_has_its_fuel_gauge_and_eye_sensor_beside_its_touch_chip() -> None:
    eye_bus, touch_bus = xp4_byte_i2c_definition(*parts("xt30-201-boot"))
    assert (eye_bus["base"], eye_bus["irq"]) == (0xFFF3E000, 66)
    gauge, proximity = cast(Json, eye_bus["peer"])["Register"]
    assert gauge["address"] == 0x36 and gauge["registers"]["4"] == 0x60
    assert proximity["address"] == 0x39
    assert proximity["command_byte"] == {"clears": [[0xE5, 0x13, 0x20]]}
    assert {"19", "24", "25"} <= proximity["registers"].keys()
    assert (touch_bus["base"], touch_bus["irq"]) == (0xFFF3F000, 67)
    assert "Touch" in cast(Json, touch_bus["peer"])


def test_a_board_without_byte_i2c_inputs_has_no_controller() -> None:
    soc, board = parts("xs10-311")
    del board["byte_i2c_inputs"]
    assert xp4_byte_i2c_definition(soc, board) == []


def test_a_bus_without_its_controller_block_is_refused() -> None:
    soc, board = parts("xs10-311")
    board["byte_i2c_inputs"] = {"7": {"basis": "no such channel"}}
    with pytest.raises(native.NativeError, match="byte-i2c-7"):
        xp4_byte_i2c_definition(soc, board)
