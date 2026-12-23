"""A read watch is armed once and hands its recorded loads to the host."""

import pytest

from fujimod.emulator import Xp4Definition, make_board


def test_read_watch_arms_once_and_starts_empty() -> None:
    board = make_board(
        Xp4Definition(
            options={
                "ram_size": 65536,
                "cores": 1,
                "discovery": False,
                "cbar": 0xFFFF0000,
            }
        ),
        {},
    )
    try:
        with pytest.raises(Exception, match="empty or overflows"):
            board.native.read_watch_begin([(0x1000, 0)])
        board.native.read_watch_begin([(0x1000, 0x10)])
        assert board.native.read_watch_take() == {"records": [], "dropped": 0}
        with pytest.raises(Exception, match="already armed"):
            board.native.read_watch_begin([(0x2000, 4)])
    finally:
        board.close()
