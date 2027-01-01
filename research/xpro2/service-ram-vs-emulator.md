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

## What the emulator lacks

1. **Factory configuration.** The first `0x40000` bytes of the mirror copy the
   NOR configuration window. 2,772 bytes differ, in 38 clusters: identity
   strings, `0x20b` (1 on the camera, 0 in the update), `0x102`
   (`cb 02` against `80 ff`, probably the USB product ID the normal descriptor
   is patched with, not verified), and calibration blocks around `0x1884`,
   `0x1c00`, `0x1d2a`, `0x2300`, `0x2440`, `0x2580`, `0x41e3`, `0x89f2`,
   `0x8a11`, `0x8aba` and a 2.5 KB table at `0x10856`.
2. **Mirror `+0x40000`-`+0x1a0000`.** About 1 MB of data on the camera where the
   emulator holds zeros, including sorted lists of 4-byte coordinates that look
   like sensor defect maps. From `+0x138000` to `+0x160000` the emulator holds
   `0xFF` (erased flash). Whether the camera loads these blocks only in service
   mode is not known.
3. **Settings store and lens list.** Seeding a settings record and the lens list
   from the camera's structure (film simulation, white balance, registered
   lenses) would bring the emulator's flash closer to a used camera. The
   camera's newest record has film simulation code 13 and white balance 2; the
   catalog's X-Pro2 settings only name Provia/Velvia and Auto, Daylight,
   Incandescent and Kelvin.
4. **Boot handoff `0x7f3dc`.** The camera's power-on cause is `0x21` (service
   chord held) against the emulator's synthetic `0x10`; stage 2 leaves boot
   records at `+0x0`-`+0xe0` that the synthetic handoff does not write.

Real-only trace buffers in bss-4 may be enabled by service mode or by
`0xF7 = 1`; that is not resolved.
