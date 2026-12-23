# X-Pro2 5.11: real service-mode RAM against the emulator at REC

On 2026-12-20, the `service_capture` workflow read six ranges from a physical
X-Pro2 on firmware 5.11 in service mode (see
[`crates/workflows/facts/xpro2-511/README.md`](../../crates/workflows/facts/xpro2-511/README.md)).
The same ranges were cut from an `xpro2` emulator snapshot taken at REC
(16 s guest, `--save-snapshot`, no actions) and compared byte by byte.

The dumps hold the body's identity, the owner's lens serials and text, so they
stay with the owner. This note gives offsets and structure only.

The real camera was in service mode with configuration RAM byte `0xF7` set to 1;
the emulator was at REC. Some differences come from that alone.

## Per range

| Range                 | Address                  | Equal bytes | Zero (real / emulator) | Main differences                                                |
| --------------------- | ------------------------ | ----------- | ---------------------- | --------------------------------------------------------------- |
| configuration mirror  | `0x2668000` + `0x420000` | 90.6%       | 86.5% / 93.4%          | factory data past `+0x40000` (below)                            |
| bss-0                 | `0x5b9e0` + `0x23fc0`    | 99.4%       | 83.5% / 83.4%          | scattered; the boot handoff at `0x7f3dc`                        |
| bss-3                 | `0x97d1c0` + `0x37c80`   | 99.97%      | 99.9% / 99.9%          | one 0x48-byte block at `0x9b391c`                               |
| bss-4                 | `0x9fd1c0` + `0x37c80`   | 98.0%       | 98.0% / 99.9%          | two ~0xb98-byte buffers at `0xa21358` and `0xa2af98`, real only |
| bss-5 (to `0xfe6000`) | `0xe34000` + `0x1b2000`  | 81.6%       | 53.6% / 39.7%          | the settings store copy `0xea9080`-`0xf29080`                   |
| bss-6                 | `0x18e3000` + `0x6d5000` | 98.5%       | 99.8% / 98.4%          | live-view register lists at REC, emulator only                  |

## Confirmed on the camera

- `[0xea7eb8] = 0x2668000`; the mirror holds `0xAA55` at `0x202` and `02 45` at
  `0x204`; the flash-driver marker `[0xe82eb8] = 0x77666555`.
- **Registered-lens list `0xe7efc0`.** An eight-byte header ending in signature
  `0xabc123f9`, then `0x80`-byte entries, as the body's `registration` basis
  states. The camera lists six lenses. The body-version bytes at entry
  `+0x48/+0x49` read `02 45` in four entries and `02 44` in two: a lens keeps the
  version it was registered under, across firmware updates. The emulator's list
  is empty at REC.
- The settings store (main record marker `ff ff` at `+2`, writer stamp
  `05 11 02 45` at `+3960`) is kept in RAM at `0xea9080` in 4 KiB pages: 19
  record versions on the camera, two pages in the emulator.

## Contradicted

`catalog/firmware/xpro2/5.11/settings.generated.json` declares record bytes
`+3928`..`+3959` erased (`0xFF`). Every record on the camera has data there,
so the running firmware fills them after the update's defaults. The generated
record needs its generator, not a hand edit.

Resolved in `scripts/locators/xpp_settings_profile.py`: the `0xFF` is what a
new record carries (the stock initializer `0xb9a80c` fills the record with
`0xFF` before it copies the 3,668 bytes of defaults, and the writer leaves
those 32 bytes as they are). The camera's bytes are runtime values: `0xb9c34c`
stores a halfword at `+3928` before each write, which is why it differs in 18
of 19 records. The record keeps `0xFF` for a first record and names the
runtime store in its basis.

## Second capture (2026-12-22)

On 2026-12-22 the same body was read again through
`fujimod_workflows::state::dump` with
`catalog/firmware/xpro2/5.11/state.generated.json` (see
[`usb-service-entry.md`](usb-service-entry.md)). The six regions are the six
ranges above, with `bss-5` read to `0xfe6000` both times. The camera was
power-cycled (battery out) between the two captures, both were taken in service
mode with configuration RAM byte `0xF7` = 1, and settings were changed on the
camera between them.

Two emulator snapshots were taken with this branch's emulator
(`fujimod-emulator boot`, built with `--no-default-features`, `xpro2` 5.11,
no actions, `--save-snapshot`) at 16 s and 22 s of guest time. Both reach the
shooting screen at 10.7 s. The 16 s snapshot is byte-identical, in all six
ranges, to the one used above. Bytes that differ between the two snapshots are
counted as emulator-volatile.

Each byte falls in one of three classes:

- **equal**: both captures and the emulator agree;
- **stable gap**: the two captures agree and the emulator differs. These bytes
  survive a power cycle and other settings activity, so they are what the
  emulator does not model, or what differs between service mode and REC;
- **camera-volatile**: the two captures differ. These are live state, counters
  and logs; the emulator cannot be expected to match them.

| Range                |          Equal |  Stable gap | Camera-volatile | Emulator-volatile |
| -------------------- | -------------: | ----------: | --------------: | ----------------: |
| configuration mirror |      3,898,918 |     403,870 |          22,588 |                 0 |
| bss-0                |        146,539 |         637 |             216 |               192 |
| bss-3                |        228,402 |          75 |               3 |                 0 |
| bss-4                |        223,958 |       4,519 |               3 |                 0 |
| bss-5                |      1,412,978 |     324,735 |          39,951 |             2,377 |
| bss-6                |      7,058,473 |     105,199 |             232 |            10,282 |
| **all**              | **12,969,268** | **839,035** |      **62,993** |        **12,851** |

Most differences from the first comparison are stable: of the bytes where the
three copies do not all agree, 93% are stable gaps. In the camera-volatile bytes
of the mirror and `bss-5`, the emulator equals the older capture 84% and 94% of
the time: these are areas the camera wrote between the captures, still empty in
the older capture and in the emulator.

### Where the stable gaps are

| Area                                              | Stable gap | Camera-volatile | What it is                                                                         |
| ------------------------------------------------- | ---------: | --------------: | ---------------------------------------------------------------------------------- |
| mirror `+0x0`-`+0x40000` (configuration window)   |      2,772 |               0 | factory configuration of this body; one byte is the capture's own `0xF7`           |
| mirror `+0x40000`-`+0x138000`                     |    290,616 |               0 | camera data where the emulator holds zeros                                         |
| mirror `+0x138000`-`+0x160000`                    |     66,375 |               0 | camera data where the emulator holds erased `0xFF`                                 |
| mirror `+0x160000`-`+0x1a0000`                    |     44,107 |          22,588 | camera data, plus a 32 KiB block at `+0x177e00` that grew between captures         |
| mirror `+0x1a0000`-end                            |          0 |               0 | zero everywhere                                                                    |
| `bss-0` below the handoff                         |        573 |             189 | scattered words                                                                    |
| `bss-0` boot handoff `0x7f3dc` (`0x5c0` bytes)    |         64 |              27 | stage 2's handoff (below)                                                          |
| `bss-3`                                           |         75 |               3 | small blocks, the same in `bss-4` at `+0x80000`                                    |
| `bss-4`                                           |      4,519 |               3 | two blocks `0xa21358` (`0xb98`) and `0xa2af98` (`0xb96`), camera only              |
| `bss-5` lens list `0xe7efc0`                      |      2,562 |               0 | six registered lenses on the camera, none in the emulator                          |
| `bss-5` `0xe7ffc8`-`0xea9080`                     |      4,835 |             193 | scattered                                                                          |
| `bss-5` settings flash copy `0xea9080`-`0xf29080` |    281,243 |          37,161 | the store's 128 pages (below)                                                      |
| `bss-5` `0xf29080`-`0xfe6000`                     |     35,832 |           2,588 | mostly blocks the emulator holds erased, near `0xf290c0` and `0xf4cb50`            |
| `bss-6`                                           |    105,199 |             232 | 69,924 bytes are twelve lists at a `0x2ee0` stride from `0x1a15b5d`, emulator only |

Largest single stable blocks:

| Address                                            |             Span |   Bytes differing | Camera / emulator    |
| -------------------------------------------------- | ---------------: | ----------------: | -------------------- |
| `0x274c400` (mirror `+0xe4400`)                    |        `0x24e98` |           143,531 | data / zero          |
| `0x2729100` (mirror `+0xc1100`)                    |         `0xf0a4` |            58,493 | data / zero          |
| `0xed9080` (settings pages 48-69)                  |        `0x15f40` |            88,896 | mostly zero / erased |
| `0xea907c` (settings pages 0-16)                   |        `0x11004` |            69,636 | mostly zero / erased |
| `0xeca07c` (settings pages 33-40)                  |         `0x8004` |            32,772 | mostly zero / erased |
| `0x27f9d00` (mirror `+0x191d00`)                   |         `0x4f06` |            20,167 | data / zero          |
| `0xef9080` (settings pages 80-84)                  |         `0x4680` |            17,278 | data / erased        |
| `0x27a8000`, `0x27b0000`, `0x27b8000`, `0x27c0000` |    `0x4018` each | about 16,400 each | data / erased        |
| `0x1a15b5d` + 12 × `0x2ee0`                        |    `0x2df3` each |        5,827 each | zero / data          |
| `0xa21358`, `0xa2af98`                             | `0xb98`, `0xb96` |      2,961, 1,484 | data / zero          |

### What the second capture settles

- **The configuration window does not change.** Not one byte of mirror
  `+0x0`-`+0x40000` differs between the captures. The 2,772 bytes are this
  body's factory data and the capture's own `0xF7`, as the first comparison
  assumed.
- **The rest of the mirror is static too, except one block.** The 401,098
  stable bytes from `+0x40000` to `+0x1a0000` are static data, probably factory
  or calibration data, that the emulator's flash does not have. At
  `+0x138000`-`+0x160000` the emulator copies erased flash, so it fills that
  block at REC as well; the camera's block has data. The only change between
  the captures is the 32 KiB at `+0x177e00`, which holds about six times as
  many non-zero bytes in the later capture: a record or log area the camera
  writes to.
- **The settings store keeps 118 of its 128 pages.** Page classes (record =
  marker `ff ff` at `+2` and writer stamp at `+3960`):

  |            | Records | Other data | Erased |
  | ---------- | ------: | ---------: | -----: |
  | 2026-12-20 |      19 |         53 |     56 |
  | 2026-12-22 |      27 |         54 |     47 |
  | emulator   |       1 |          1 |    126 |

  Between the captures the camera wrote eight record pages (99-106) and one
  other page (17); every other page is identical. The 53 "other" pages
  (0-16, 32-40, 48-69, 80-84) are not settings records; they are mostly zero
  with up to about 3,200 non-zero bytes each, and the emulator holds all but
  page 32 erased. Apart from erased pages, only page 96 (a record) and page 32
  have the same type in the emulator.

- **The lens list is identical** on both captures: the same header and the same
  six entries. Slots 6 to 19 read zero on the camera and `0xFF` in the
  emulator. The entries do not appear anywhere else in the captured RAM, so
  their flash copy is outside these ranges.
- **The boot handoff is mostly stable.** Of its `0x5c0` bytes, 64 are a stable
  gap and 27 are camera-volatile. Stable: the power-on cause `+0x140` (`0x21`
  on both, `0x10` in the emulator's model; its copy `0xe86f28` follows it), the
  boot-media byte `+0x5bc` (1 on both, 0 in the emulator), 17 of the GPIO
  snapshot's 19 non-zero bytes (`+0x0`-`+0x3c`) and 32 bytes of stage 2's
  progress records (`+0x40`-`+0x140`), which the emulator leaves zero because
  its start skips stage 2, and the ADC samples, whose model values differ from
  the camera's. Volatile: 13 bytes of the progress records, 4 bytes at
  `+0x14e`, and seven of the ten ADC samples at `+0x188` (live analog inputs).
- **The `bss-4` blocks are not a session log.** Both blocks are identical across
  the power cycle. Whatever fills them does so the same way at each start;
  whether only in service mode is still not known.
- **The `bss-6` lists are the emulator's.** The twelve `0x2ee0`-byte lists and
  most other `bss-6` differences are zero on the camera and filled in the
  emulator, which is at REC with live view running. 10,282 `bss-6` bytes also
  change between the two emulator snapshots.

## What the emulator lacks

Refined with the second capture. "Stable" means equal on both captures.

1. **Factory data in the mirror (stable, about 404 KB).** The configuration
   window's 2,771 factory bytes (identity strings, calibration blocks, `0x20b`,
   `0x102`) and 401,098 bytes from mirror `+0x40000` to `+0x1a0000`, including
   the sorted coordinate lists that look like sensor defect maps. They are
   body-specific and private, so a fix is a synthetic factory image declared as
   a camera input, not a copy of these dumps. Needs a new input; no hardware
   model.
2. **A used settings flash (stable pages, about 281 KB).** The camera's store
   holds 19 to 27 record pages and 53 to 54 pages of other data where the
   emulator has one record. The other pages are probably other stores sharing
   the settings flash; what they hold is not established. Seeding them needs a
   synthetic image of that flash area. The record pages are partly
   camera-volatile (new records each session), so only their layout, not their
   count, is a fair target.
3. **Registered lenses (stable).** The emulator's list is empty at REC. The
   `xpro2` body declares a registration asset (`xpro2-511-lens-registration`),
   but its basis in `catalog/bodies/xpro2/body.json` says it is placed with the
   user profile only, and the application-profile start used here leaves the
   list empty. Placing it in that start is the fix; the camera's six entries
   show the layout, not values to copy.
4. **Boot handoff (stable, 64 bytes).** One word can be seeded directly in
   `loader_handoff`: the boot-media byte `+0x5bc` = 1, seen on two cold starts
   of this body. Stage 2 picks that byte by probing the flash, not from keys, so
   it should be the same in a normal start.
   [`notes/stage2-handoff.md`](notes/stage2-handoff.md) expected 2 for a NOR
   start; the camera reads 1. The byte `0xe82eb5`, where that note says the
   application keeps it, reads 0 on both captures and in the emulator, so what
   the application does with the value is still open. The emulator's handoff
   comes from `catalog/firmware/xpro2/5.11/application-startup.generated.json`,
   not from `body.json` alone (a `body.json`-only change left the emulator's
   RAM unchanged), so the change goes through its generator. The power-on cause
   (`0x21`) was only seen with the service chord held and should not replace the
   modelled REC value. The GPIO snapshot and the progress records need stage 2
   to run, which the application-profile start bypasses.
5. **Not gaps.** The `bss-6` live-view lists (emulator at REC, camera in service
   mode), the record pages written between sessions, the mirror block at
   `+0x177e00`, and the handoff's timestamps and ADC samples are live state.
   The two `bss-4` blocks stay open: they are stable across power cycles and
   present only on the camera, and the captures cannot tell whether service
   mode or `0xF7` = 1 creates them.
