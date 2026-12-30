# X-Pro2 5.11: memory for mods and the mod target

This note records what the X-Pro2 5.11 update reserves in DRAM, where it came
from, and what still keeps the `mod-target` step from running. Addresses are
X-Pro2 5.11 unless an X-T20 2.11 or X-T2 4.41 address is named.

## The record and its generator

`catalog/firmware/xpro2/5.11/memory-reservations.generated.json` is written by
[`scripts/locators/xpp_memory_reservations.py`](../../scripts/locators/xpp_memory_reservations.py):

```sh
python3 scripts/locators/xpp_memory_reservations.py xpro2 5.11 FWUP0008.DAT [--check]
python3 scripts/locators/xpp_memory_reservations.py xt20 2.11 FWUP0013.DAT --compare
python3 scripts/locators/xpp_memory_reservations.py xt2 4.41 FWUP0010.DAT --compare
```

`--compare` treats the X-T20 and X-T2 records, written by the maintainers'
locator, as references: the script reproduces each range they locate and
their `dram_size`. Unit tests on a synthetic update are in
`scripts/locators/test_xpp_memory_reservations.py`.

| Reservation      | Range                    | Source                                                                                                                                                                                                                        |
| ---------------- | ------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `font_library`   | `0x6f0000` + `0x90330`   | Font table `0x221097c`: `FONT_ICON.FDL` (`0x9032e` bytes) loads at `0x6f0000`, the start of section row 2 (`0x90330` bytes).                                                                                                  |
| `language_fonts` | `0x790000` + `0x160000`  | The seven other `FONT_*.FDL` files load at `0x790000`. The NOR load table at `0xe03a20` (rows `nor_offset, 64 KiB blocks, address`, loader `0xb94fec`) has seven rows to `0x790000`; the largest is `0x2130000`, 0x16 blocks. |
| `configuration`  | `0x2668000` + `0x420000` | `0xb94e18` stores `0x2668000` in `cfgdata_location` `0xea7eb8`, and `0xb94e8c` clears `0x420000` bytes there. The mirror starts above the overlay bank (`0x1fb8000` + `0x6a7000`), so no section's bss covers it.             |
| `dram_size`      | 1 GiB                    | The body's `dram_bytes` (below).                                                                                                                                                                                              |

The REC snapshot corroborates each range. `0x6f0000` + `0x90330` equals section
row 2 byte for byte. `0x790000` holds NOR `0x2530000` (4 blocks, the Latin
font, English UI), and the bank above it is zero. `[0xea7eb8]` is `0x2668000`,
as on the physical camera ([service-ram-vs-emulator.md](service-ram-vs-emulator.md)).

The X-T20 and X-T2 do not store a constant mirror address, so the script
records `configuration` as a locator failure on them. Their records keep their
own shape; only the X-Pro2 record is regenerated.

## DRAM size

`catalog/bodies/xpro2/body.json` now declares `dram_bytes` = 1 GiB. Its basis
uses the same kind of firmware evidence as the X-T2's, and a camera read
(below) confirms it:

- `0xba9620` gives `0x1263000`..`0x3fffffff` attribute 3. That is the X-T2 4.41
  instruction sequence at `0xcf8200` and the X-T20 2.11 sequence at `0xceb5b8`.
  Attribute 3 is also what `0xba95c0` and `0xba95f0` give section 5's
  read-write data and bss (`0xe1e000`..`0x1263000`).
- The translation table the stock code builds at `0x108000` (emulator, REC;
  read on a camera too, see below)
  maps `0x0`..`0x3fffffff` as cacheable normal memory and `0x40000000`..`0x7fffffff`
  as non-cacheable identity supersections. X-H1 2.15 has the same layout, and
  its body record cites a hardware probe that shows the second window aliasing
  the same 1 GiB.
- At REC the firmware has written buffers up to `0x3f590000`.

### On the camera

On 2026-12-21 a real X-Pro2 5.11 was read in service mode. The only write was
the RAM read gate, configuration RAM byte `0xF7` = 1.

- **The camera's own table at `0x108000`** (16 KiB, 4096 first-level entries):
  - 16 page-table entries cover the first 80 MiB, interleaved with identity
    sections (`0x100000`..`0x4ffffff`).
  - Identity supersections follow: `0x05000000`..`0x3fffffff` cacheable
    (descriptor `0x05054c16`), `0x40000000`..`0x7fffffff` non-cacheable
    (`0x40059c12`), `0x80000000`..`0xbfffffff` cacheable,
    `0xc0000000`..`0xefffffff` non-cacheable, and `0xf0000000`..`0xffffffff`
    device memory.
  - This is the layout the emulator builds at REC.
- **The `0x40000000` window**: 64 bytes read at `0x40b94684` have SHA-256
  `a7cabb08…`. That equals the stock code at `0xb94684` in the 5.11 image.

The first 1 GiB therefore repeats at `0x40000000` on this body, which bounds the
decoded RAM at 1 GiB. The firmware's buffers up to `0x3f590000` put it at 1 GiB.
The RAM chips themselves were not identified. The firmware's `dram_address_space`
(1 GiB) still sizes emulated DRAM, so emulation is unchanged.

## Heaps: why `main_heap` and `graphics_heap` stay unavailable

The X-Processor Pro kernel is ThreadX behind a µITRON layer (`cre_mpl`
`0x4b944`, `acre_mpl` `0x49c7c`, `get_mpl` `0x4e934`; pool table `0x79ea4`, at
most 16 pools, `[0x5b998]`). At REC there are three byte pools (ThreadX id
`'BYTE'`):

| Pool       | Area                    | Created by               | Use                                                                           |
| ---------- | ----------------------- | ------------------------ | ----------------------------------------------------------------------------- |
| `uiSYSM`   | `0x16c014` + `0x1000`   | `0x5593c`                | kernel objects (`0x558bc`)                                                    |
| `uiMPL001` | `0x102782c` + `0x6c000` | `0xba1538` (static area) | per-task mailboxes `0xba0a00`, and all 116 fixed-size pools `uiMPFnnn` at REC |
| `uiMPL002` | `0xf5d214` + `0x95400`  | `0xba1584` (static area) | message storage `0xb9fd74`                                                    |

The init routine `0xba14b4` creates both static pools, and `0xba90dc` calls it
just after clearing section 5's bss. Both pools lie inside that bss
(`0xe34000`..`0x1263000`), so mod memory already avoids them. Wi-Fi creates a
1 MiB pool at `0x1e1ec70` (bss of section 6) only when it starts (`0x24dd204`).

None of these is clearly what the other processors' records call `main_heap`
or `graphics_heap`. The maintainers' definition is not public, so the record
keeps both as locator failures and gives the reason. Other candidates seen at
REC:

- `0x2bfe000` + `0x100000`, cleared by the UI font engine's start
  (`0x21de52c`), with a `0x52000` arena at `0x2cac000` inside it. EXR II and
  X-Processor 5 records call a 1 MiB range at a `...fe000`/`...9e000` address
  `font_library`. The XPP records use that name for `FONT_ICON.FDL`, so this
  range has no name in the schema yet.
- Demand-load windows filled from the same NOR load tables: `0x630000` +
  `0x40000` and `0x8f0000` + `0x60000`. These lie outside every section and are
  overwritten whenever the firmware loads into them.

Mods should avoid these ranges until they have names.

## Mod target: what is missing

The progress steps `mod-target`, `mod-build` and `mod-effect` are graded by
the maintainers' private pipeline. The mod sources and their build (the
excluded `mods/` paths) are not in this repository. A contributor cannot
generate a mod target. The pipeline's own status for the X-Pro2 is
in `catalog/generation.generated.json`, unchanged on current upstream.
Its `facts` table, the "Function index built and facts located" analysis
(13 of 23), is unavailable. The X-T20's is available:

| Locator                                                                                   | Pipeline reason                                                 | Note                                                                                                                                                                                                                                                                                                        |
| ----------------------------------------------------------------------------------------- | --------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ui_mode`, `ui_modes`, `remote_menu`                                                      | `0xabbc3c`: UI mode family lacks its expected current-mode load | X-Pro2 `0xabbc3c` reads the UI mode byte `0x10a7fbc` (the `rec-readiness` record's `ui_mode`) and refuses when byte `0x10a8339` is 1, then tests `(mode & 0xfd) == 4`. X-T20 `0xbf02d8` reads `0x11cf044` and also allows modes 3 and 5. The routine exists, but in a variant the verifier does not accept. |
| `menu_cursor`                                                                             | `menu_cursor_set_node`: 0 candidates                            | not investigated                                                                                                                                                                                                                                                                                            |
| `framebuffer`                                                                             | static inspection cannot confirm a live framebuffer             | needs a runtime scanout fact                                                                                                                                                                                                                                                                                |
| `ff80_limits`, `usb_normal_ids`, `app80`, `service_entry`, `debug_enable`, `service_exit` | service-mode and USB command locators                           | out of scope for this work                                                                                                                                                                                                                                                                                  |

`progress`, `first-start` and `controls` also report "No catalog firmware and
body record is published". The X-Pro2 records exist on this branch, so the
pipeline has not run on them yet.

So `mod-target` needs the maintainers' facts locators to accept the X-Pro2
variants above. `mod-effect` needs a built mod. Neither can be produced from
this repository. The memory record above is the input those steps consume
once the facts exist.
