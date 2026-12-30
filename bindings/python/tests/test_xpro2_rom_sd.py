"""X-Pro2 5.11: the camera's own boot ROM starts the SD boot v1 card on the native XPP graph.

`FUJIMOD_XPRO2_ROM` names the 32 KiB boot ROM read from an X-Pro2 at
0xfff00000 (the X-T2 4.41 ROM, SHA-256 below). `FUJIMOD_FIRMWARE_LIBRARY` holds
the X-Pro2 5.11 update, from which the test builds the SD boot v1 card with
`recovery.build`. Without either the tests skip; neither input is in Git.

Addresses: the reset gates with the boot selector at +0 (0xfff0a000), power
control, DRAM controller, GPIO, SD channel 0 and its update port, the memory
ports, the serial-flash controller, its DMA and aperture, serial port 2, the
clocks, ADC and interval timer come from `catalog/soc/xpp/blocks`; the GIC from
the SoC's configuration base. The low-memory remap word (0xff000000), the bus
ports (0xff242000..0xff248000) and the on-chip RAM page (0xfff0d000) are not in
the XPP catalog; they come from the GFX 50R wiring in `test_xpp_rom_sd.py`, and
the X-Pro2 ROM writes the remap word and keeps its stack in that page. The
512 MiB of DRAM is a test choice: the X-Pro2's installed capacity is unknown.

The boot node holds the selector at 0 (card) while both chord contacts, the rear
command dial press (`controls-gpio-0-13`) and Fn (`controls-gpio-0-14`), are
held, and at 0x18 otherwise. That law is this test's declaration, not a
measurement: the ROM reads the selector once and never reads a GPIO input word.
"""

import hashlib
import json
import os
from pathlib import Path
from typing import Any

import pytest
from fujimod import recovery
from fujimod._native import emulator as native

ROM_PATH = os.environ.get("FUJIMOD_XPRO2_ROM")
LIBRARY = os.environ.get("FUJIMOD_FIRMWARE_LIBRARY")
ROM_SHA256 = "632445259ac679bf36281ea3f707b127759e0802bd507ba2b8d5b926492fd59f"
FIRMWARE = "xpro2-511"
CATALOG = Path(__file__).resolve().parents[3] / "catalog"

RAM = 0x20000000
ROM_BASE = 0xFFF00000
ROM_SIZE = 0x8000
SRAM = 0xFFF0D000
CBAR = 0xFFFF0000
SELECTOR = 0xFFF0A000
POWER = 0xFFF10000
DDR = 0xFFF0E000
REMAP = 0xFF000000
GPIO = 0xFFF0C000
SD = 0xFFF92000
FLASH = 0xFFF14000
FLASH_DMA = 0xFFF18000
APERTURE = 0xF0000000
APERTURE_SIZE = 0x8000000
SERIAL2 = 0xFFF2A000
BUS = list(range(0xFF242000, 0xFF249000, 0x1000))
PORTS = [0xFF142000, 0xFF143000, 0xFF147000, 0xFF148000]
# Blocks the card loader touches before it waits for the sub-CPU; unmodeled
# here (clocks, ADC, interval timer).
LOADER_WINDOWS = [0xFFF0B000, 0xFFF19000, 0xFFF1A000]
CHORD = ["rear_command_dial.press", "movie_record_button"]
NOR_ENTRY = APERTURE + 0x10


def catalog(path: str) -> dict[str, Any]:
    return json.loads((CATALOG / path).read_text())


@pytest.fixture(scope="module")
def inputs() -> dict[str, bytes]:
    if not ROM_PATH or not LIBRARY:
        pytest.skip("needs FUJIMOD_XPRO2_ROM and FUJIMOD_FIRMWARE_LIBRARY")
    rom = Path(ROM_PATH).read_bytes()
    assert hashlib.sha256(rom).hexdigest() == ROM_SHA256
    record = Path(LIBRARY) / "firmware/xpro2/5.11/firmware.json"
    if not record.is_file():
        pytest.skip("the firmware library holds no X-Pro2 5.11 update")
    update = (
        Path(LIBRARY) / json.loads(record.read_text())["source"]["path"]
    ).read_bytes()
    card = recovery.build(FIRMWARE, update, startup=True)
    flash = catalog("firmware/xpro2/5.11/application-startup.generated.json")["flash"]
    nor = bytes(
        byte ^ 0xFF
        for byte in update[flash["dat_offset"] : flash["dat_offset"] + flash["size"]]
    )
    assert hashlib.sha256(nor).hexdigest() == flash["sha256"]
    return {
        "rom": rom,
        "nor": nor,
        **{name: card[name] for name in ("ffsys.bin", "ffboot.bin")},
    }


def board(
    inputs: dict[str, bytes],
    *,
    held: list[str],
    released_selector: int = 0x18,
    nor: str | None = None,
    sub_cpu: list[tuple[int, int]] | None = None,
    rom: bool = True,
    strict: bool = False,
) -> native.Board:
    """The X-Pro2 graph from reset; `nor` is None, "aperture" or "controller"."""

    def views(rows: list[tuple[int, int, int, int]]) -> list[dict[str, int]]:
        return [
            dict(address=address, physical=physical, size=size, permissions=permissions)
            for address, physical, size, permissions in rows
        ]

    def cores(mappings: list[dict[str, int]]) -> list[dict[str, int]]:
        return [dict(mapping, core=core) for core in range(2) for mapping in mappings]

    low_rom = views([(0, ROM_BASE, ROM_SIZE, 5)])
    low_ram = views([(0, 0, ROM_SIZE, 7)])
    fixed = views([
        (ROM_SIZE, ROM_SIZE, RAM - ROM_SIZE, 7),
        (0x40000000, 0, RAM, 7),
        (ROM_BASE, ROM_BASE, ROM_SIZE, 5),
        (SRAM, SRAM, 0x1000, 7),
    ])
    ram = [
        dict(base=0, size=RAM),
        dict(base=ROM_BASE, size=ROM_SIZE),
        dict(base=SRAM, size=0x1000),
    ]
    windows = [
        SELECTOR,
        POWER,
        DDR,
        REMAP,
        *BUS,
        *PORTS,
        SD,
        GPIO,
        CBAR + 0x1000,
        CBAR + 0x2000,
    ]
    if nor == "aperture":
        # A read-only view of the installed NOR: enough to follow the ROM's
        # jump into it, not a flash controller model.
        fixed += views([(APERTURE, APERTURE, APERTURE_SIZE, 5)])
        ram.append(dict(base=APERTURE, size=APERTURE_SIZE))
        windows += [FLASH, 0xFFF0B000]
    elif nor == "controller":
        windows += [FLASH, FLASH_DMA, *LOADER_WINDOWS]
    if sub_cpu is not None:
        windows.append(SERIAL2)
    low_rom_bus = [dict(mapping, permissions=1) for mapping in low_rom]
    low_ram_bus = [dict(mapping, permissions=3) for mapping in low_ram]
    start = (
        [[{"Arm32": {"R": 15}}, ROM_BASE]]
        if rom
        else [[{"Arm32": {"R": 15}}, 0], [{"Arm32": "Cpsr"}, 0x1D3]]
    )
    execution = dict(
        processors=[
            dict(model="cortex-a7", registers=start, released=True) for _ in range(2)
        ],
        ram=ram,
        mappings=cores((low_rom if rom else low_ram) + fixed),
        dma_mappings=(low_rom_bus if rom else low_ram_bus)
        + [dict(mapping, permissions=mapping["permissions"] & 3) for mapping in fixed],
        decoders=[
            dict(
                initial=0 if rom else 1,
                choices=[
                    dict(processors=cores(low_rom), dma=low_rom_bus),
                    dict(processors=cores(low_ram), dma=low_ram_bus),
                ],
            )
        ],
        peripherals=[
            dict(core=core, address=base, physical=base, size=0x1000)
            for core in range(2)
            for base in windows
        ]
        + (
            [
                dict(core=core, address=APERTURE, physical=APERTURE, size=APERTURE_SIZE)
                for core in range(2)
            ]
            if nor == "controller"
            else []
        ),
        instructions_per_tick=[1, 1],
    )
    sd = catalog("soc/xpp/blocks/sd0.json")["device"]
    nodes: list[dict[str, object]] = [
        dict(
            name="boot",
            model=dict(
                kind="boot",
                keys=CHORD,
                options=dict(
                    selector_base=SELECTOR,
                    clock_base=POWER,
                    ddr_base=DDR,
                    remap_base=REMAP,
                    bus_bases=BUS,
                    memory_port_bases=PORTS,
                    decoder=0,
                    normal_selector=released_selector,
                    card_selector=0,
                    settle_ticks=2,
                    refresh_level=0,
                ),
            ),
        ),
        dict(
            name="gpio",
            model=dict(
                kind="gpio", base=GPIO, options=dict(input_levels=[0xFFFF] * 16)
            ),
        ),
        dict(
            name="sd",
            model=dict(
                kind="sd",
                options=dict(
                    base=SD,
                    register_offset=sd["register_offset"],
                    update_offset=sd["update_offset"],
                    transfer_ticks=16,
                    clock_ticks=2,
                    reset_ticks=2,
                    rca=1,
                    ram_bytes=RAM,
                ),
                format=dict(
                    sectors=0x800000,
                    max_dirty_sectors=524288,
                    partition_start=2048,
                    sectors_per_cluster=64,
                    label="RECOVERY",
                    read_only_files=[],
                ),
                files={name: name for name in ("ffsys.bin", "ffboot.bin")},
            ),
        ),
    ]
    if nor == "controller":
        nodes.append(
            dict(
                name="flash",
                model=dict(
                    kind="flash",
                    controller=FLASH,
                    aperture=APERTURE,
                    size=APERTURE_SIZE,
                    asset="flash",
                    irq=35,
                    dma=FLASH_DMA,
                    irq_routes=list(range(207, 215)),
                    setup_ticks=16,
                    bytes_per_tick=16,
                    transfer_ticks=1,
                    nor=[
                        dict(
                            chip_select=0,
                            options=dict(
                                enhanced_volatile_reset=255,
                                identification=[32],
                                write_ticks=16,
                            ),
                            array=dict(
                                erase_ticks=4096, page_bytes=256, page_ticks=512
                            ),
                        )
                    ],
                ),
            )
        )
    if sub_cpu is not None:
        clock = catalog("bodies/xpro2/body.json")["hardware"]["reset_inputs"][
            "sub_cpu"
        ]["clock"]
        nodes.append(
            dict(
                name="serial2",
                model=dict(
                    kind="serial-port",
                    base=SERIAL2,
                    peer=dict(
                        kind="registers",
                        registers=sub_cpu,
                        clock={
                            key: value for key, value in clock.items() if key != "basis"
                        },
                    ),
                ),
            )
        )
    devices = dict(
        kind="xpp",
        cpus=[
            dict(mpidr=0x80000000 | core, configuration_base=CBAR, cycles_per_tick=64)
            for core in range(2)
        ],
        gic=dict(distributor=CBAR + 0x1000, cpu_interface=CBAR + 0x2000, lines=512),
        nodes=nodes,
    )
    assets = {name: inputs[name] for name in ("ffsys.bin", "ffboot.bin")}
    if nor == "controller":
        assets["flash"] = inputs["nor"]
    result = native.Board(
        json.dumps(execution),
        json.dumps(devices),
        "{}",
        assets,
        {},
        execution_mode="strict" if strict else "discovery",
    )
    result.physical_write(ROM_BASE, inputs["rom"])
    if nor == "aperture":
        result.physical_write(APERTURE, inputs["nor"])
    if not rom:
        result.physical_write(0, inputs["ffboot.bin"])
    for key in CHORD:
        result.input_level(key, key in held)
    return result


def run_to(
    board: native.Board, pcs: list[int], chunks: int, chunk: int = 100_000
) -> dict[tuple[int, int], int]:
    """Run until core 0 enters one of `pcs`; the instructions at each entry."""
    board.watch_pcs(pcs)
    reached: dict[tuple[int, int], int] = {}
    for _ in range(chunks):
        board.run(chunk, 1000, None, None)
        assert json.loads(board.failure()) is None
        reached = {
            (entry["core"], entry["pc"]): sum(entry["instructions"])
            for entry in json.loads(board.pc_entries())
        }
        if any(core == 0 for core, _ in reached):
            break
    return reached


def pc(board: native.Board, core: int) -> int:
    return board.reg_read(core, json.dumps({"Arm32": {"R": 15}}))


def test_the_rom_loads_the_card_when_the_chord_is_held(
    inputs: dict[str, bytes],
) -> None:
    first = board(inputs, held=CHORD, strict=True)
    first.transaction_watch_begin(
        [(SELECTOR, SELECTOR + 0x1000), (GPIO, GPIO + 0x400)], 1000
    )
    reached = run_to(first, [0], 300)
    handoff = reached[(0, 0)]
    accesses = json.loads(first.transaction_watch_end())["transactions"]
    in_rom = [row for row in accesses if ROM_BASE <= row["pc"] < ROM_BASE + ROM_SIZE]
    # The ROM reads the selector once and no GPIO input word (bank n at +0x40n+0x14).
    assert [
        (row["address"], row["value"])
        for row in in_rom
        if row["operation"] == "read" and row["address"] == SELECTOR
    ] == [(SELECTOR, 0)]
    assert not [
        row
        for row in in_rom
        if row["operation"] == "read"
        and GPIO <= row["address"] < GPIO + 0x400
        and row["address"] & 0x3F == 0x14
    ]

    # Replay to the handoff instruction, before the card image changes memory.
    replay = board(inputs, held=CHORD, strict=True)
    replay.run(handoff, 1000)
    assert json.loads(replay.failure()) is None
    ffboot = inputs["ffboot.bin"]
    assert bytes(replay.physical_read(0, len(ffboot))) == ffboot
    # Core 1 waits inside the ROM for core 0's wake-up.
    assert ROM_BASE <= pc(replay, 1) < ROM_BASE + ROM_SIZE


@pytest.mark.parametrize(
    ("held", "released_selector"),
    [([], 0x18), (CHORD[:1], 0x18), (CHORD[1:], 0x18), ([], 0x10), ([], 0x08)],
    ids=["no-chord", "dial-only", "fn-only", "selector-0x10", "selector-0x08"],
)
def test_the_rom_starts_the_nor_unless_both_selector_bits_are_low(
    inputs: dict[str, bytes], held: list[str], released_selector: int
) -> None:
    rom = board(inputs, held=held, released_selector=released_selector, nor="aperture")
    rom.transaction_watch_begin([(SD, SD + 0x1000)], 1000)
    reached = run_to(rom, [0, NOR_ENTRY], 100, chunk=16)
    assert (0, NOR_ENTRY) in reached and (0, 0) not in reached
    assert json.loads(rom.transaction_watch_end())["transactions"] == []


@pytest.mark.parametrize("rom", [True, False], ids=["rom", "both-cores-at-zero"])
def test_the_card_loader_keeps_the_sub_cpu_header_only_after_the_rom(
    inputs: dict[str, bytes], rom: bool
) -> None:
    # The card loader copies sub-CPU registers from `profile_header` into the
    # handoff at `loader_offset`. A synthetic pattern stands in for a profile.
    sub_cpu = catalog("bodies/xpro2/body.json")["hardware"]["reset_inputs"]["sub_cpu"]
    first = sub_cpu["profile_header"]
    pattern = bytes(range(0xA0, 0xB0))
    registers = [(row["register"], row["value"]) for row in sub_cpu["registers"]]
    registers += [(first + index, value) for index, value in enumerate(pattern)]
    handoff = catalog("firmware/xpro2/5.11/application-startup.generated.json")[
        "loader_handoff"
    ]["address"]
    slot = (
        handoff
        + catalog("firmware/xpro2/5.11/settings.generated.json")["profile"][
            "loader_offset"
        ]
    )
    camera = board(inputs, held=CHORD, nor="controller", sub_cpu=registers, rom=rom)
    if rom:
        assert (0, 0) in run_to(camera, [0], 300)
    for _ in range(30):
        camera.run(100_000, 1000, None, None)
        assert json.loads(camera.failure()) is None
    # Without the ROM core 1 copies the header before core 0 clears the
    # handoff; with it core 1 waits in the ROM until core 0 wakes it.
    assert bytes(camera.physical_read(slot, len(pattern))) == (
        pattern if rom else bytes(len(pattern))
    )
