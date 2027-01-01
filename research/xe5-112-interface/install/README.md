# Install the interface in an X-E5 1.12

This directory builds two small SD cards for people without a compiler or
Fujifilm's update file:

| Folder     | What it does                                                                                            |
| ---------- | ------------------------------------------------------------------------------------------------------- |
| `try/`     | runs the interface from the card and writes nothing                                                     |
| `install/` | shows a page that puts the interface into the camera's flash, updates it there or switches it off again |

Each holds `marble_init.bin`, `FUJIMOD.BIN` and `FUREZ.BIN`. The last one is the
interface itself and the same on both cards.

After installing, the camera starts the interface by itself, without a card and
without holding the dials. The firmware 1.12 in the camera stays and keeps
running underneath.

> **The second card writes to the camera's internal flash.** It is meant for the
> X-E5 with firmware 1.12 only, has run on very few cameras, and comes without
> any warranty. Try the first card before you use it. Fujifilm
> [states](https://www.fujifilm-x.com/global/news/important-notice-regarding-software-modification-tools/)
> that its own warranty may be void once other software is installed.

No Fujifilm firmware is included or needed. The starter reads the installed
firmware from the camera, and the checksum of the changed setup is computed from
Fujifilm's checksum and the changed bits alone.

## Build it

```sh
cargo run --release -p fujimod-recovery --bin fujimod-sd-card -- \
    sd-boot-v2 xe5-112 build/xe5-starter
python3 research/xe5-112-interface/install/cards.py \
    build/xe5-starter/marble_init.bin build/xe5-install
```

Part of the loader goes into the flash and checks the interface at every start.
`cards.py` therefore knows one loader by its addresses, the one of `17a70e7c`, and
refuses any other. The starter made with it has the SHA-256
`f5b70f5b2b743078d2ba6f89c5985cd5d27aafa1edeb1d4a117d27ca92b81638`. It reads
FAT32 and exFAT, so cards larger than 32 GB work as the camera formats them.

The compiler requirements and the way to start from a card are those of the
[interface](../README.md).

## What the page does

The page says what the card would install, by the name and the version in
`FUREZ.BIN`, and draws the keys that do something as buttons: MENU/OK filled, the
joystick outlined, each with its effect beside it. For an update it names both
versions, for example "From 1.1.12 to 1.2.0". If something else is installed, it
offers to replace it. The last line says what lies in the camera's memory. The
page is in German on a camera set to German, otherwise in English.

MENU/OK first only reads. The page compares the flash chip's geometry, the
header and the setup with firmware 1.12 and names what it found. Only a second
MENU/OK writes:

1. The interface goes to `0x60000`, the blank last 128 KB of the partition that
   holds the setup. If a longer program was there, its end stays behind and is not
   used.
2. The block goes to `0x2d000`: the checking part of the starter with
   [`start.S`](start.S) behind it, 22 KB. Its first word, the mark, comes last.
3. The stub ([`stub.S`](stub.S), 168 bytes) goes to `0x2c4c0`, into the blank end
   of the setup.
4. Once all of this has been read back and the setup without our bytes still has
   Fujifilm's checksum, one instruction at `0x2c364`, an `isb` before the setup
   jumps into the firmware, becomes a branch to the stub.

Steps 3 and 4 only clear bits. Nothing that the camera needs to start is ever
erased. Only an older interface or block is erased, in 4 KB pieces, and the
block's mark is cleared before that.

**At every start** the stub checks the block, and the block checks the
interface: its sums, the camera, and every word that it is going to change. If
anything is wrong, the camera starts as Fujifilm made it.

**Removing** clears the block's mark. The stub then does nothing, and the camera
starts as Fujifilm made it. This is one write without erasing. The other bytes
stay where they are and are not used.

**With the dials held the card always wins.** The starter normally accepts
Fujifilm's setup only. [`starter.S`](starter.S) lets it go on if the setup is
Fujifilm's apart from the hook and the blank end, so that an install that was cut
off can be finished from the card, whatever was written last. The same file loads
`FUREZ.BIN` for the page.

**What the card cannot do.** It contains no setup and uses the one in the flash.
In the emulator, with the hook, the stub and the block all overwritten with
zeros, the camera no longer starts by itself. It still starts with both cards,
but the page cannot repair this, because zeros can only be erased. With the whole
setup from `0x2c000` zeroed, the cards do not start either. Installing and
removing never erase there.

## Updates without a card

From version 1.2 on, the interface takes a new `FUREZ.BIN` from an app, over USB or
Bluetooth, and shows a page like the one of this card
([how it works](../README.md#updates-without-a-card)). Only MENU/OK there writes,
and only the interface itself, at `0x60000`. The first install, the step from 1.1 to
1.2, and a later version with a new start block still need the card.

## Install a program of your own

The installer and the start in the flash do not depend on the interface. They
take any `FUJIMOD.BIN` for the X-E5 1.12 of up to 131,056 bytes, or 131,028 with a
name. Run yours from a card first (`try/`), then wrap it:

```sh
python3 research/xe5-112-interface/install/pack.py FUJIMOD.BIN FUREZ.BIN \
    --name "Bird mode" --version 1.0.0
```

Put the result on the `install/` card in place of its `FUREZ.BIN`. The page then
says "Install Bird mode", "Version 1.0.0". No compiler is needed.

`FUREZ.BIN` consists of little-endian words:

| Offset      | Content                                                                    |
| ----------- | -------------------------------------------------------------------------- |
| 0           | `FUZ1`                                                                     |
| 4           | length of the program, a multiple of 4                                     |
| 8           | rotating sum over the program (`rotating_sum` in [`cards.py`](cards.py))   |
| 12          | version, one byte for each number: 1.0.0 is `0x10000`                      |
| 16          | the program, a `FUJIMOD.BIN`                                               |
| 16 + length | optional: `NAME`, the same sum again, 20 bytes of Latin-1 filled with zero |
| behind that | optional: a second piece, see below                                        |

The name came with version 1.1.10. It lies behind the program because the start
in the flash expects the program at 16 and reads no further than its end. So the
start did not have to change, a file without a name still works, and an older
card installs a file with a name but does not show it. Without a name the page
says "Install this file".

The second piece came with version 1.2, because the interface had outgrown the free
memory that a `FUJIMOD.BIN` can fill. It starts with `FUZ2`, its length, its sum and a
zero, and [`piece.S`](piece.S) puts it to `0x1141000` before the program starts. A
program asks for its piece by repeating these 16 bytes at the end of its code. One
that does not ask starts as before, so your own program needs nothing of this. The
page puts a new start block into the camera together with the interface.

The first program made for this card by someone else is
[bird mode](https://github.com/Gilmargolin/xe5-bird-mode). Its author also asked
for the name.

## Error codes

| Error        | Meaning                                                        |
| ------------ | -------------------------------------------------------------- |
| 101–103      | not the expected flash driver or chip; nothing was written     |
| 104          | the flash header is not that of firmware 1.12; nothing written |
| 106          | `FUREZ.BIN` is missing or damaged; nothing written             |
| 201–299      | writing the interface; the hook was not touched                |
| 301–399      | writing the block; the hook was not touched                    |
| 401–499      | writing the stub or a check before or after the hook           |
| 600 and more | writing the hook                                               |
| 503–599      | removing                                                       |

The page of an update that an app has sent counts in the same way:

| Error        | Meaning                                                                       |
| ------------ | ----------------------------------------------------------------------------- |
| 101–115      | the memory does not hold the running version, or no room; nothing was written |
| 201–296, 299 | writing the interface; "Try again" writes all of it once more                 |
| 297          | the copy in memory was damaged; nothing was written, send it again            |
| 298          | the copy changed during writing; try again, or send it again                  |

## Tested

In this repository's emulator, each from a true cold start, with the flash
compared byte by byte afterwards:

- install on a factory 1.12 flash, start without a card, remove, start again,
  install again
- update from the interface versions 1.1.1 to 1.1.12, and with earlier builds of
  this card from 1.0 and 1.1
- install, update and remove from a 128 GB exFAT card
- finish an install that was cut off in the interface, the block, the stub, or
  the hook itself
- `FUREZ.BIN` missing and cut off, and everything already in place
- a setup with one foreign bit: the page does not appear, and the camera starts
  as if there were no card

On a camera, an X-E5 with firmware 1.12:

- On 2026-12-28 this install card, with the loader from before `17a70e7c`, updated
  the interface from version 1.1 to 1.1.1, then to 1.1.2, 1.1.3 and 1.1.5. The
  page reported "Installed" with the setup checksum `76210b67`, and the camera
  started the new version without card and dials.
- On 2026-12-29 it updated that camera from 1.1.5 to 1.1.6, for the first time with
  the present loader and from a FAT32 card. The camera starts 1.1.6 without a
  card. The updates from 1.1.6 to 1.1.7, to 1.1.8 and to 1.1.9 went the same way
  on that day, and those to 1.1.10 and 1.1.11 on 2026-12-30.
  On 2026-12-31 it installed 1.2.0, the first version in two pieces.
- The first install on that camera, version 1.0, and the update to 1.1 were
  written by an earlier page on a 1 GB card, with the same bytes at the same
  places.

- On 2026-12-30 the owner of a second X-E5 with firmware 1.12
  [reported](https://github.com/openfugaku/openfugaku-tools/issues/1526#issuecomment-8208064065)
  a first install with the card of version 1.1.8 and a `FUREZ.BIN` of their own.
  That camera starts without a card and without the dials, also after its
  automatic power-off. On 2026-12-31 they
  [updated their file](https://github.com/openfugaku/openfugaku-tools/issues/1526)
  with the same card from a 128 GB card the camera had formatted, so exFAT.
- **A black screen with the green lamp on** after a start from a card can mean that a
  file on the card is damaged. They found `ffboot.bin` stored wrongly twice, without
  an error on the computer. Read the files back after copying and compare them with
  `SHA256SUMS.txt`.

**Not tested on a camera:** this card with version 1.2.5, removing with this
card, and a Fujifilm firmware update with the interface installed. Remove it
before you update.

```sh
python3 research/xe5-112-interface/install/test_install.py
```
