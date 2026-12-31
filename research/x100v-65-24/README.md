# X100V 3.01: a 65:24 image size, run from the SD card

This directory adds 65:24 as its own IMAGE SIZE choice, in L, M and S, to the
X100V's 3.01 firmware. The changed firmware starts from an SD card and nothing
here writes the camera's internal flash. It is a research contribution: a
readable patch builder, its checks, and the facts they rely on. It is not an
installable modification.

No Fujifilm firmware, ready-made card file, photograph or camera data is
included. You supply Fujifilm's own update file, and every input is checked by
hash.

> **Do not turn this into an update file.** The
> [x100v-xpan-research](https://github.com/tokim25/x100v-xpan-research) project
> reports that a persistent 3.01 update made from its own working SD changes
> left an X100V unresponsive until it was restored through boot-ROM recovery.
> Working from the SD card says nothing about safety in internal flash.

## What it does

| Size | Stock 16:9 | 65:24     |
| ---- | ---------- | --------- |
| L    | 6240×3512  | 6240×2304 |
| M    | 4416×2488  | 4416×1632 |
| S    | 3120×1760  | 3120×1152 |

- The Q menu and the full menu each list 15 sizes instead of 12, with new
  badges, labels and pixel sizes. The stock 12 are unchanged.
- The LCD, electronic viewfinder, optical viewfinder frame and focus points
  follow the 65:24 frame. Movies keep their normal shape.
- JPEGs are cropped before encoding, and EXIF records the cropped size. RAFs
  keep the full sensor area.
- Photos record the firmware as `Ver3.99`, so a file shows whether the card's
  firmware took it.

## Build it

From the repository root, with your own X100V 3.01 `FPUPDATE.DAT` (SHA-256
`18351a9a552c06ec9c70483abca1b74ab2a29fa139f19aef244e178045323591`):

```sh
cargo run -p fujimod-recovery --example xp4_fast_sd_card -- \
    x100v-301 FPUPDATE.DAT build/x100v-stock
python3 research/x100v-65-24/x100v_wide.py build/x100v-stock build/x100v-wide
```

The example selects `SdCardRead::Fast`, which `fujimod-sd-card` does not offer.
Files from `fujimod-sd-card sd-card-recovery-build x100v-301` work too, with a
slower start.

`x100v_wide.py` refuses any other input. It checks every instruction it
replaces and stops unless the finished image is the one tested on a camera:

| File         | Bytes      | SHA-256                                                            |
| ------------ | ---------- | ------------------------------------------------------------------ |
| `ffboot.bin` | 68,288,512 | `273e6e463097c81809e31073e7b0f08c248d981e57202efbcf500a9ab9f55cda` |
| `ffinit.bin` | 40,808     | `f02882ae1d4f7293359802498562a95959b1516e2d536fbfdadb49c15d629f88` |

The card must be FAT32 and hold only these two files beside the camera's own
folders. **Never put `FPUPDATE.DAT` on it.** Remove and refit the battery, hold
Fn1 on the top plate, press the rear command dial in, and switch on. Switching
on normally starts the camera's own firmware. If the card's firmware hangs,
remove the battery.

## Tested on a camera

One X100V with factory 3.01 firmware. This exact image started from the card
five times in a row with the 65:24 choices present each time. It differs from
the build before it only in how start-up sums the icons (see
[below](#findings-that-apply-to-other-x100v-work)). The rest was tested with
the three builds before it:

- Start from the card in about 12 seconds with the fast read, against about 80
  seconds with the boot ROM's read.
- JPEGs in L, M and S at the sizes above. Every file decoded completely.
- Bursts of five JPEGs and seven FINE+RAW pairs.
- Both menus, their labels, and custom settings.
- The narrow view on the LCD, and focus points inside it.
- Movie standby and recording in the normal shape, a 3840×2160 file, and a
  return to 65:24 afterwards.
- A normal start on the camera's own firmware after every session.

**Not tested:** long sessions, and starting a movie from a function button.
The electronic and optical viewfinder frames were checked in simulation and
not measured on the camera. Do not rely on this for photographs that matter.

## Known limits

- Waking from automatic power-off starts the camera's own firmware.
- 65:24 is stored as 16:9, so each start and each saved custom setting returns
  to 16:9. This is deliberate: stock firmware never meets an unknown value.
- The frames-left count is 16:9's, which is slightly low.
- Two-panel viewfinder layouts keep the 16:9 frame. Their panel sizes suggest
  the manual-focus dual display. Photos are still 65:24.
- In Arabic, Farsi and Hebrew the new rows are not mirrored.

## Findings that apply to other X100V work

**Icons and text are reloaded from internal flash.** On an SD start the
resident code sections stay as loaded, but the stock start-up reads
`0x1e0000..0x7a0000` (icons) and the text and font above it from internal flash
again. Anything placed there is lost. An early build kept its menu lists in the
icon area: every simulation passed and the camera froze when either menu
opened. Check memory as it is after start-up, not the card image. This patch
replaces the only icon reload, the call at `0x114f8e4`, with a routine that
sums the area and still reloads it if a single bit differs.

**Start-up code must not hold the processor.** The first version of that
routine summed all 5.9 MB in one go. It never failed on the camera, but the
same image crashed at `0x372d188` when started in this repository's emulator,
extended locally to start an X100V card image (not included here): the display
code read the settings pointer at `0x185a570` before it was set. There, stock firmware does the same if this step holds the processor for
20 ms before it first waits, and not for 10 ms; the sum took about 18 ms. A
delay of 200 ms after the stock reload, which waits for the flash, does no
harm. The camera's own limit is unknown. The routine now calls the firmware's
delay at `0x113cd20` for 1 ms before each 512 KiB.

**Free space that survives start-up.** These ranges are zero in the image, and
code and data placed there ran on the camera:

| Range                  | Contents                | Used here              |
| ---------------------- | ----------------------- | ---------------------- |
| `0x128fb20..0x1290000` | padding after code      | routines               |
| `0x14c1680..0x14c2000` | padding after constants | menu lists             |
| `0x3adb700..0x3adc000` | padding after menu code | the pixel-size routine |

Menu code near `0x3774000` cannot reach the first range: an A32 branch spans
32 MiB either way.

**Active settings.** They start at `0x1885a38`:

| Offset  | Meaning                           |
| ------- | --------------------------------- |
| `+0x00` | shooting mode; `0x2d` is movie    |
| `+0x6b` | size: L, M, S = 0, 1, 2           |
| `+0x70` | shape: 3:2 = 1, 16:9 = 2, 1:1 = 3 |

The mode is also `0x2d` while a movie started from a function button records;
the camera copies the still settings aside and restores them afterwards.
Setting `0x3bf` is IMAGE SIZE, whose values are `7 * size + shape`.

**The picture is masked, not resized.** Each 56-byte layout at `0x14b83b8`
gives a full picture box and its margins. Growing the margins masks the live
view without moving or scaling it.

**Icons need padding.** A drawing block's command bytes are always followed by
one to four padding bytes, so a multiple of four still gets four.

`x100v_wide.py` names each changed address and what it does.

## Check it

The checks run the camera's own routines under Unicorn and compare them with
the stock image. They take under a minute, and use only files built from the
update:

```sh
cargo run -p fujimod-recovery --bin fujimod-sd-card -- \
    sd-boot-v1-startup x100v-301 FPUPDATE.DAT build/x100v-startup
uv run --with unicorn research/x100v-65-24/check_x100v_wide.py \
    build/x100v-stock build/x100v-startup build/x100v-wide --omissions
```

The `sd-boot-v1-startup` directory is only a source of language texts here; do
not copy it to the card.

They cover start-up with intact and damaged icons, its pauses, every pair of
size choices, availability in random camera states, all layouts in still and
movie modes, the JPEG set-up and EXIF size, all 35 languages, and the camera's
icon reader.
`--omissions` puts back one stock instruction at a time and requires the checks
to notice. Simulation covers the routines it calls and nothing around them; the
menu freeze above is what that can miss.

`test_x100v_wide.py` needs no firmware and runs with the repository's tests.

## Credit

[x100v-xpan-research](https://github.com/tokim25/x100v-xpan-research) showed
65:24 JPEGs, a narrowed live view and the optical viewfinder's separate height
factor on an X100V before this work, and published the facts. Its code is not
used here. The startup files and the fast SD read come from this repository's
`fujimod-recovery` crate.
