# X-E5 1.12: a calm interface of its own, run from the SD card

This directory replaces what the X-E5 draws on its LCD and in its viewfinder:
the menus, the live view, playback, the film dial, the quick menu and the
splash screen. The camera's own 1.12 firmware keeps running underneath. The
interface is a RAM patch for an SD start, and nothing here writes the camera's
internal flash. It is a research contribution: readable sources, their build,
its checks, and the facts they rely on. It is not an installable modification.

No Fujifilm firmware, ready-made card file, photograph or camera data is
included. You supply Fujifilm's own update file. The build reads no firmware,
and the card builder checks every word it replaces.

> **Do not turn this into an update file.** It was only ever started from an SD
> card. That says nothing about safety in internal flash.

## What it does

- **Menus:** the categories are words in one row at the top, the selected one
  in gold. Below are six large rows with their values. An arrow marks each row
  that leads deeper. Down at the last row goes on to the next category.
- **Live view:** shutter speed, aperture, ISO and an exposure scale in one bar
  below the picture; film simulation, image quality and battery above it. The
  information display, the level and the grid follow the same style.
- **Playback:** the exposure data at the same places as in the live view, and
  redrawn histogram and information pages.
- **Film dial and other wheels:** a plain list instead of the painted
  canisters.
- **Viewfinder:** the same design in its own proportions.
- **Transitions:** a short cross-fade everywhere, without sideways motion.
- **Type and icons:** [Geist](https://github.com/vercel/geist-font) with its
  own anti-aliased renderer, and line icons drawn for this interface. Characters
  that Geist lacks, such as Japanese, are still drawn by the firmware.

It changes no setting and adds none. Every value, limit and side effect is the
firmware's.

## Build it

You need Python 3.11 or later, clang with the AArch64 target and `ld.lld`. From the
repository root, with your own X-E5 1.12 `FWUP0036.DAT` (SHA-256
`0982ffa51332e148134df378ecd3e485e798eeb4ce91738509bfa0b6629e1e52`):

```sh
python3 research/xe5-112-interface/build.py build/xe5-interface
cargo run --release -p fujimod-recovery --bin fujimod-sd-card -- \
    sd-boot-v1-startup xe5-112 FWUP0036.DAT build/xe5-card \
    --ram-patches build/xe5-interface/interface.json
```

`build.py` writes 52 changed words and one 68 KB payload. Another compiler
gives another payload, so these hashes hold only for Apple clang 21.0.0 with
LLD 23.1.4:

| File              | Bytes         | SHA-256                                                            |
| ----------------- | ------------- | ------------------------------------------------------------------ |
| `interface.bin`   | 69,120        | `2ae38a9f400e7645d99d9f6f280601595a87911e74aae212b0bcf8fa2c4a6a80` |
| `ffboot.bin`      | 1,031,775,232 | `a7f93e16862d3d841b3a90ffe067781f34df3e69817afe4f6abe4cd17034935f` |
| `marble_init.bin` | 230,912       | `c8819b7fa4329117ef5af5cd7bc00391ef87abeb6bb766ce2669230cd72bd9fb` |

Copy the files from `build/xe5-card` to a FAT32 card. Unplug USB, remove and
refit the battery with the card inserted, hold both dials pressed and switch
on. Starting normally, without the dials, runs the camera's own firmware. If
the card's firmware hangs, remove the battery.

## Tested on a camera

One X-E5 with factory 1.12 firmware, on 2026-12-27:

- Two **earlier builds** of this interface started from the card in about 10
  seconds. The menus, the live view and, in the second one, the splash screen
  worked.
- The faults seen there are fixed here: old and new elements on top of each
  other in playback, an element that flashed up after focusing, and confusing
  navigation on sub pages.

**Not tested on a camera:** this revision. It has run in this repository's
emulator only, from a true cold start and in English and German. The viewfinder
design, the playback pages, the cross-fades and the packed data are therefore
unproven on hardware. Also untested anywhere: movie recording, a full
session of shooting, other languages, and lenses other than the emulated ones.
Do not rely on this for photographs that matter.

## Known limits

- Waking from power-off without the dials starts the camera's own firmware.
- Capitals are turned into normal spelling by word lists (`names.json`), which
  exist for English and German.
- Some rarely used pages keep parts of the firmware's look: the colour setting
  of the screens, the footer of the focus area page, and the tone curve.
- The histogram colours are the firmware's.

## Findings that apply to other X-E5 work

**The images are loaded again at start-up.** The section with the icons and
painted pictures, `0x681000..0xf2c7d8`, is read from internal flash after the SD
start (`0x15b7a10`). Whatever a card puts there is lost. An early build kept its
data there and passed every run from a saved state, but not a cold start. This
interface packs its type, icons and texts with LZMA in the free area below and
unpacks them at the first drawing over a film canister it does not draw. It
checks a sum and a marker. If that fails, the camera shows its usual interface
in the changed colours.

**Free area.** `0xf2d000..0xf41000` is zero in the RAM image and code there ran
on the camera. The ranges `0x6d000..0x81000` and `0xfa2000..0xfd9000` are zero
in the image too, but the camera uses the first and start-up clears the second.

**The timer frequency is not set.** After an SD start `cntfrq_el0` is 0 and the
counter runs at 9.66 MHz. The emulator's `unicorn` engine shows the same; the
`hypervisor` engine counts at 24 MHz with the register set.

**One function draws everything.** `0x6094410` gets each element, 0x68 bytes:

| Offset           | Meaning                                                      |
| ---------------- | ------------------------------------------------------------ |
| `+0x08`          | image or text number, `0xff000000` for a rectangle           |
| `+0x10`          | pointer to a string                                          |
| `+0x18`          | kind: 13 image or rectangle, 14 full screen, 15 and up texts |
| `+0x1c`, `+0x1e` | position                                                     |
| `+0x24`, `+0x26` | width and height                                             |
| `+0x48`          | layer; 1 is in front                                         |
| `+0x4c`          | opacity, blue, green, red                                    |

Text is measured at `0x64f921c` and drawn into a buffer at `0x64f92fc`. The
focus frame has its own path, `0x64f4dfc`.

**Menu state.** The structure at `0x263ef30` holds the page (`[2]`), the row
(`[3]`), the visible row (`[4]`) and the rows scrolled away (`[6]`). Opening a
page (`0x2dd4c9c`) asks `0x303d07c` for the row remembered for it; the answer
`0x7ffffffe` means none.

**Keys.** `0x15fcf20`, called from `0x30f91dc`, gets each key: 60 up, 62 right,
64 down, 66 left, plus `0x400` while held and `0x800` when released.

## Files

| File                                          | Contents                                            |
| --------------------------------------------- | --------------------------------------------------- |
| `build.py`                                    | hooks, palette, two-pass link, the patch            |
| `entry.S`, `menu.c`                           | entries from the firmware, menu, keys               |
| `list.h`, `values.h`, `sliders.h`, `wheels.h` | rows, their values, and the choices                 |
| `photo.h`, `info.h`, `quick.h`                | live view, information display, quick menu          |
| `playback.h`, `film.h`, `fade.h`              | playback, films and splash screen, transitions      |
| `text.c`, `font.py`, `font.generated.h`       | the type renderer and its outlines                  |
| `icons.py`, `images.py`, `names.py`           | generators for icons, image numbers and word lists  |
| `unpack.c`, `interface.ld`                    | LZMA and the memory layout                          |

The splash screen says FUREZ, the name of the project this comes from. It is
drawn in `film.h`.

## Check it

```sh
python3 research/xe5-112-interface/test_interface.py
```

The tests need no firmware. Those that build are skipped without clang and
`ld.lld`. The check of `font.generated.h` needs fontTools and
`Geist-variable.ttf` (SHA-256
`73894e0448cae90a92b6c2f8732b7bb9acb7b94c418bff559dad4a18e1de9659`) beside it.

`build.py --log` adds a ring of the last keys and pages at `0xf40e80`, for the
emulator's memory dumps.

## Credit

Geist is by the Geist Project Authors, under the SIL Open Font License 1.1
([`Geist-OFL.txt`](Geist-OFL.txt)); `font.generated.h` contains its outlines and
stays under that license.
