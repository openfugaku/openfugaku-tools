# X-Pro2 5.11: SD boot v1 with the stock firmware in the emulator

This note records how the stock X-Pro2 5.11 firmware starts from an SD boot v1
card in the emulator. It follows the X-T20 2.11 card start, which the progress
page grades for `sd-boot-v1-stock-boots-in-emulator`. The maintainers' pipeline
sets that grade. This note gives the evidence and what is still missing; it
does not claim the stage.

## The X-T20 precedent

- The X-T20 card start ran on the XPP graph board once the body declared the
  NOR identification byte and the SoC declared the memory port blocks (#111,
  commit `6f128981d`). The resident `ffboot.bin` runs its own stage 2, which
  reads the NOR identification (`0x9f`, Micron `0x20`) and writes those blocks.
- No boot ROM runs. Neither body has a catalog boot ROM (`boot_rom: null` on
  both progress pages); the start enters the card image at its entry, where the
  ROM's card load would hand over.
- The X-T20 body declares its SD boot chord (`boot.sd`: front command dial press
  and DELETE). A battery-pulled sweep on a real X-T20 found it (`d15675e4f`). A
  November regeneration of the progress pages (`0cf2359c5`) named "no `boot.sd`
  chord" as the missing fact for the X-T20 at that time.

The X-Pro2 already has the first two: `catalog/bodies/xpro2/body.json` declares
NOR identification `[32]`, and the memory port blocks belong to the shared XPP
SoC. The X-Pro2 recovery recipe is complete (`missing: []`, packaging
`ffsys.bin` + `ffboot.bin`, updater facts). Its `sd_boot_combination` is `null`
because `catalog/bodies/xpro2/controls.json` has no `boot.sd` chord.

## Card

```sh
fujimod-sd-card sd-boot-v1-startup xpro2-511 FWUP0008.DAT CARD
```

| File           | Size       | SHA-256                                                            |
| -------------- | ---------- | ------------------------------------------------------------------ |
| `ffsys.bin`    | 2,048      | `946ba2b364ed81d1e66eb7f19e3da8ef5d39038079ae1d0eba5910d47511198d` |
| `ffboot.bin`   | 40,235,008 | `0dd75e04f98e4684265dab935994e3e8c028e857f9031cfebe91db87d6feb289` |
| `FWUP0008.DAT` | 53,543,908 | the catalog update                                                 |

`ffboot.bin` is the resident RAM image: the loader at address 0, the preloaded
sections and the recipe's edits (preloaded section table, the cold reset mode
kept, the installed-flash signature probe skipped, Agate's preload helper).
The X-T20 2.11 card from `FWUP0013.DAT` has `ffboot.bin`
`938a1440...79a4bf8` (45,481,984 bytes) and the same `ffsys.bin` hash as its
recipe header.

## Start

An application startup plan stands in for the ROM's card load: `ffboot.bin` at
the packaging load address (0), both cores reset at the entry (0) in SVC mode
with interrupts masked (`Pstate` `0x1d3`), the installed firmware in the NOR
(the update's inverted contents from DAT offset `0x25c`, as the catalog start
uses), and the three card files on the card in slot 1 (`0xfff92000`). The
loader's reset path sorts the cores by MPIDR. The CLI takes such a plan as
`application_plan`:

```json
{
  "configuration_id": "xpro2-511",
  "flash": "nor.bin",
  "images": [{ "address": 0, "file": "CARD/ffboot.bin", "sha256": "0dd75e04..." }],
  "card_files": {
    "ffsys.bin": "CARD/ffsys.bin",
    "ffboot.bin": "CARD/ffboot.bin",
    "FWUP0008.DAT": "CARD/FWUP0008.DAT"
  },
  "board": {
    "kind": "xpp",
    "registers": [
      [
        ["Pc", 0],
        ["Pstate", 467]
      ],
      [
        ["Pc", 0],
        ["Pstate", 467]
      ]
    ],
    "assets": {
      "xt20-211-statistics-window": "configurations/emulator/assets/xt20-211-statistics-window.bin"
    }
  }
}
```

```sh
fujimod-emulator boot --seconds 22 --output OUT \
  --camera '{"body":"xpro2","firmware":"5.11","firmware_files":{"update":"FWUP0008.DAT"},"application_plan":"plan.json"}' \
  --actions '[{"at_ms":5000,"press":{"control":"DISP_B","hold_ms":300}},{"at_ms":9000,"press":{"control":"DISP_B","hold_ms":300}}]'
```

The integration test
[`xpro2_sd_boot_v1.rs`](../../crates/fujimod-camera/tests/integration/xpro2_sd_boot_v1.rs)
builds the card with `fujimod-recovery`, writes this plan and runs the same
start. It needs `FUJIMOD_FIRMWARE_LIBRARY` with X-Pro2 5.11 and skips without
it. Here it passed in 68 s:

```sh
FUJIMOD_FIRMWARE_LIBRARY=LIBRARY cargo test --locked --release -p fujimod-camera \
  --test integration xpro2_sd_boot_v1
```

With the two presses removed it fails at the UI mode check (5, the START MENU,
instead of 3).

## Results (2026-12-21)

| Body, card                  | First frame (guest) | Without input | After DISP/BACK ×2 (5 s, 9 s) |
| --------------------------- | ------------------- | ------------- | ----------------------------- |
| X-T20 2.11, `FWUP0013.DAT`  | 2.37 s              | START MENU    | REC, live view, P mode        |
| X-Pro2 5.11, `FWUP0008.DAT` | 2.21 s              | START MENU    | REC, live view, cards 1 and 2 |

The NOR holds no camera settings, so the stock first start asks for the
language, then shows "date and time cleared". DISP/BACK ("later") skips both.
At 14 s guest the X-Pro2 REC readiness words read UI mode 3 (REC), no pending
mode, no menu, and both identity checks (`0xb94708`+36, `0x1567678`+180) hold.
The X-T20 card reads the same with its own record. A 22 s X-Pro2 run took
77 s of wall time on a loaded host.

The run report's `shooting_screen` stays empty because the system mode reads 6,
not the record's 1. The stock catalog start of the X-Pro2 without settings,
with the same two presses, also reads 6, as does the X-T20 card start. The 6
comes from skipping the first start, not from the card.

### Settings are not carried into a card start

The stock catalog start installs settings in the NOR journal and writes the
16-byte profile header into the synthesized loader handoff (`+0x148`) and the
sub-CPU registers `0x50`..`0x5f`. In the card start the card's own loader builds
the handoff at `0x1ac28` (its first words are the GPIO input levels) and leaves
`+0x148` zero. The 5.11 settings-header reader takes the handoff copy on its
first read, so a trial that placed the profile in the NOR journal and the
sub-CPU registers still showed START MENU. That trial was not kept. Where a
real camera's loader gets the header is answered in
[The X-Pro2's own boot ROM](#the-x-pro2s-own-boot-rom-2026-12-22) below.

## On a real camera (2026-12-22)

The card above, without `FWUP0008.DAT`, was tried on a real X-Pro2 5.11
(boot ROM SHA-256 `632445…`, the X-T2 4.41 ROM). The card was 32 GB or
smaller and formatted in the camera; it was in slot 1. Before each try, the
power switch was OFF, the battery was removed and reinserted, and the USB
cable was unplugged. The buttons were held while the switch was turned on.

| Card in slot 1           | Held at power-on                                                                 | Result                                                                                   |
| ------------------------ | -------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| `ffsys.bin`+`ffboot.bin` | rear dial press + Fn (top)                                                       | Black for about 15 s, card lamp off, then the shooting screen with a white parallelogram |
| none                     | rear dial press + Fn (top)                                                       | Normal start                                                                             |
| `ffsys.bin` only         | rear dial press + Fn (top)                                                       | Stays black; the battery was removed                                                     |
| `ffsys.bin`+`ffboot.bin` | rear dial press + DRIVE/Delete, VIEW MODE, AE-L, AF-L, Q, PLAY, front dial press | Normal start                                                                             |
| `ffsys.bin`+`ffboot.bin` | DISP/BACK                                                                        | FIRMWARE UPGRADE screen (`boot.firmware_update`); the battery was removed                |

The ROM takes the card path only with rear dial press + Fn. With `ffsys.bin`
alone it never returns to the installed firmware. With both files it waits
about as long as reading the 40 MB `ffboot.bin` takes, and the camera then
runs. So the running firmware is the card image, not a fallback to flash. A
first sweep with the USB cable plugged in started normally with every chord,
including this one: `usb: false` matters.

The catalog wires the two buttons to the pins the X-T2 uses: the rear dial
press is `controls-gpio-0-13` and the top Fn button (`movie_record_button`,
key `FUNCTION`) is `controls-gpio-0-14`, the X-T2 `fn1_button` and X-T20
`delete_button` pin. The chord for `catalog/bodies/xpro2/controls.json`
would be:

```json
"sd": {
  "usb": false,
  "hold": [{ "id": "rear_command_dial.press" }, { "id": "movie_record_button" }]
}
```

It is not added here: `recipes_match_catalog_identities_and_generation`
requires `catalog/recovery/recipes.generated.json` to carry the same chord,
and that file's generator is not in the repository.

The camera reached the shooting screen without the first-start screens the
emulator shows, so on hardware the card start does receive the settings
header. After the card starts, the owner's settings, date and time were
unchanged on the next normal start. The white parallelogram is not explained
yet.

## The X-Pro2's own boot ROM (2026-12-22)

The 32 KiB boot ROM read from the camera (SHA-256 `632445…`) now runs in the
emulator. It reaches the card above on a reduced native XPP graph in
[`test_xpro2_rom_sd.py`](../../bindings/python/tests/test_xpro2_rom_sd.py).
The graph has both Cortex-A7 cores, the GIC, the boot node (reset gates, power
control, DRAM controller, low-memory remap), GPIO, and SD channel 0 with the
card. Where a test needs them, it adds the serial-flash controller with the
installed NOR and serial port 2 with the sub-CPU registers. The graph has no
display, so there are no screenshots.

The addresses come from `catalog/soc/xpp/blocks`:

- reset gates `0xfff0a000`, with the boot selector at +0;
- power control `0xfff10000`;
- DRAM controller `0xfff0e000`;
- GPIO `0xfff0c000`;
- SD channel 0 `0xfff92000` (SDHCI bank +0x200, update port +0x10);
- memory ports `0xff142000`, `0xff143000`, `0xff147000`, `0xff148000`;
- serial-flash controller `0xfff14000`, its DMA `0xfff18000` and the aperture
  `0xf0000000`;
- serial port 2 `0xfff2a000`.

The low-memory remap word `0xff000000`, the bus ports
`0xff242000`..`0xff248000` and the on-chip RAM page `0xfff0d000` are not in the
XPP catalog. They come from the GFX 50R wiring in
[`test_xpp_rom_sd.py`](../../bindings/python/tests/test_xpp_rom_sd.py). The
X-Pro2 ROM writes the remap word and keeps its stacks in that page. The 512 MiB
of DRAM is a choice of the test.

### The boot selector

The ROM reads reset-gates +0 once, about 70 ticks after reset, and branches on
bits 3 and 4:

| Selector         | Card in slot 1                            | ROM                                                                                                                                       |
| ---------------- | ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| 0 or 4           | `ffsys.bin`+`ffboot.bin`                  | Reads the card, jumps to 0 after 16.3 M instructions on core 0; the bytes at 0 are `ffboot.bin` (`0dd75e04…`)                             |
| 0                | `ffsys.bin` only, `ffboot.bin` only, none | Releases the power hold (`0xfff10004` bit 0)                                                                                              |
| 0                | slot empty                                | Waits with no timeout for SDHCI present-state bit 16 (card inserted); still waiting after 150 M instructions                              |
| 0x18, 0x10, 0x08 | any                                       | Programs the flash controller, reads the first 16 bytes of the NOR, remaps and jumps to `0xf0000010` after 227 instructions; no SD access |
| 0x1c             | any                                       | A third path (an access at `0xf8108054`), not followed                                                                                    |

The ROM reads no GPIO input word: the banks are at +0x40·n, with the inputs at
+0x14. Its only access to the GPIO block is one write to +0x28c. So the
emulator cannot show that pins 0-13 and 0-14 are what the ROM samples. The
test board declares the selector as 0 while both chord contacts are held and
0x18 otherwise. Two buttons for the two bits that must both be low fits the
chord found on the camera, but which button drives which bit is unknown.

The empty slot does not match the camera. Given selector 0 and no card, the ROM
never returns, yet the camera with the chord held and no card started normally.
So on the camera the selector does not read 0 when slot 1 is empty: card
presence takes part outside the ROM, in the wiring or through the sub-CPU. The
declared selector law is incomplete there.

### What the ROM leaves for the card loader

At the jump to 0:

- DRAM holds `ffboot.bin` at 0 and nothing else.
- Low memory is remapped to DRAM (remap word 1).
- SCTLR has the MMU, caches and branch prediction off.
- Core 0 is in SVC mode with IRQ and FIQ masked, r1 = `0xff000000` and sp in
  the on-chip RAM page.
- The on-chip RAM page holds 896 non-zero bytes, the ROM's stacks and data.
  Nothing in the first 1.1 MiB of the card loader's code forms an address in
  that page.
- Core 1 has enabled its GIC CPU interface and waits in the ROM (WFI). On a
  software-generated interrupt it acknowledges it and jumps to 0.
- The ROM has programmed the DRAM controller (385 writes, after reading
  `ffsys.bin`, the card's DDR header), power control, the SD controller and
  reset-gate words +0x08, +0x70 and +0xd0.

Core 0 of the card loader zero-fills the handoff at `0x1ac28`, including
+0x148 (`loader_offset`). It then copies the 16 GPIO input words and wakes
core 1. Core 1 reads sub-CPU registers 0x50..0x5f (`profile_header`) over serial
port 2 and stores them at +0x148..+0x157. With a synthetic pattern in those
registers, the pattern is in the handoff after the ROM start. When both cores
start at 0, as in the application plan above, core 1 stores the bytes within
about 22 k instructions, and core 0's fill, about 77 k instructions in, wipes
them.

This explains the difference from the camera, as far as the loader goes. The
ROM passes no settings itself. It holds core 1 until the handoff has been
cleared, so the sub-CPU's header survives. The ROM-less start loses the header
even when the sub-CPU holds one (the trial above), and the firmware then takes
the first-start screens. The full board was not run from the ROM.

```sh
FUJIMOD_XPRO2_ROM=ROM.bin FUJIMOD_FIRMWARE_LIBRARY=LIBRARY \
  uv run --locked pytest bindings/python/tests/test_xpro2_rom_sd.py
```

The 8 tests passed in 17 s. Without either variable they skip.

## What remains

- **`boot.sd` chord.** Found on hardware (above): rear dial press + Fn, USB
  unplugged, slot 1. It still needs declaring in `controls.json` together with a
  regenerated recovery recipe.
- **Boot ROM.** The camera's ROM runs through the card load on a reduced graph
  (above). The application start still skips it. The full X-Pro2 board has no
  ROM mapping, low-memory decoder or boot node. The boot node's reset gates,
  power control and DRAM controller overlap blocks the board already models on
  their own. The catalog ROM record (64 KiB, issue #355) is unchanged.
- **REC with settings** needs core 1 to wait until core 0 has cleared the
  handoff, as it does behind the ROM. The header comes from sub-CPU registers
  0x50..0x5f.

## Local evidence

Screenshots and plans stay with the owner, outside Git: `runs/sd-boot-v1/` in
the local firmware workspace (`xpro2-511-card-start-menu.png`,
`xpro2-511-card-date-cleared.png`, `xpro2-511-card-rec.png`,
`xt20-211-card-start-menu.png`, `xt20-211-card-rec.png`, both plans and the
plan writer `make_plan.py`). The boot ROM runs of
this note and their traces are in `runs/rom-sd/`.
