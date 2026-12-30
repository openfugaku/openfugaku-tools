"""Wraps your own program for the installing card: its page then shows your name and version instead of FUREZ.

  pack.py PROGRAM FUREZ.BIN --name "Bird mode" --version 1.0.0

PROGRAM is a FUJIMOD.BIN that you have seen running from a card (`try/`). The result replaces FUREZ.BIN on the card
`install/`; the other two files stay as they are. No compiler is needed.
"""

import argparse
import pathlib

import cards


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("program", type=pathlib.Path)
    parser.add_argument("result", type=pathlib.Path)
    parser.add_argument("--name", required=True)
    parser.add_argument("--version", required=True)
    options = parser.parse_args()
    try:
        version = cards.number(options.version)
    except ValueError as error:
        parser.error(str(error))
    stored = cards.store(options.program.read_bytes(), options.name, version)
    options.result.write_bytes(stored)
    print(options.result, len(stored), "bytes")


if __name__ == "__main__":
    main()
