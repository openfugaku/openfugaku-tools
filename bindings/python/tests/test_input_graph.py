"""The input graph a host compiles physical controls from names every node they drive."""

import json
import struct
from typing import cast

from fujimod._native import emulator as _native
from fujimod.emulator import Asset, Board, Definition, Image, make_board

from .test_emulator import _execution_graph


def lens_mount_board() -> Board:
    """The X-E2S lens mount, with its GPIO and interrupt controller and no lens fitted."""
    prepared = json.loads(_native.prepare_configuration("xe2s-111", []))
    nodes = {node["name"]: node for node in prepared["devices"]["nodes"]}
    program = struct.pack("<I", 0xEAFFFFFE)
    asset = Asset("program", len(program))
    graph = _execution_graph()
    windows = [
        window
        for name in ("irq0", "serial_gpio", "lens")
        for window in nodes[name]["windows"]
    ]
    graph["peripherals"] = [
        dict(
            core=0,
            address=window["base"],
            physical=window["base"],
            size=window["size"],
        )
        for window in windows
    ]
    return make_board(
        Definition(
            execution=graph,
            devices=dict(
                schema=1,
                boot_entry="loader",
                wires=prepared["devices"]["wires"],
                nodes=[nodes[name] for name in ("irq0", "serial_gpio", "lens")],
            ),
            assets=(asset,),
            images=(Image(asset.id, 0x10000, core=0),),
            quantum=1000,
        ),
        {asset.id: program},
    )


def test_the_input_graph_names_the_mount_that_carries_the_aperture_ring() -> None:
    machine = lens_mount_board()
    graph = json.loads(machine.native.input_graph())
    nodes = cast(list[dict[str, dict[str, object]]], graph["devices"]["nodes"])
    kinds = {str(node["name"]): node["model"]["kind"] for node in nodes}
    assert kinds == {"serial_gpio": "gpio", "lens": "x-mount-lens"}
