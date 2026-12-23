# X-Pro2 5.11: stage 2 handoff and the power-on service chord

Firmware: `FWUP0008.DAT` SHA-256 `6f9792e53a776ee116732a6df4425b0f5393ad2f53655f573924afe9c61dc54d`.
Stage 2 is linked at 0 and stored at NOR `0x20000` in the inverted update.
Application addresses are the running firmware's. Kernel is loaded at `0x40000`.

## Answer

Stage 2 records the service chord only as raw GPIO input words in the loader
handoff. It does not decode `8DIR_U` + shutter `S1`/`S2` into a service flag,
and it does not write a dedicated chord byte.

The copied handoff lives at `0x7f3dc` after kernel `0x58b54`. The GPIO
snapshot occupies `+0x00` through `+0x3c` (bank `n` at `+4*n`). With the
declared resting words, a held chord would leave:

- bank 0 (`+0x00`, copy `0x7f3dc`): bits 0 and 1 low, `0xe4f7` -> `0xe4f4`
- bank 13 (`+0x34`, copy `0x7f410`): bit 3 low, `0x279` -> `0x271`

No application or kernel reader of those snapshot words was found on the
USB-mode path. The USB-mode byte `0x1b28ee4` is written from the start
argument of `0x14050ac`, which takes the selector already stored at
`0x18e3740`. The handoff field the application reads for boot media is
`+0x5bc`, and that byte is not the chord.

The application-profile start leaves the snapshot zero. That start also
skips stage 2. Holding the chord still enumerates `04cb:02cb` with mode
byte 2, so a missing stage-2 decode is not by itself the observed failure:
the later USB boot path re-reads live GPIO into the same snapshot words.

## 1. What stage 2 `0xa734` decides

`0xa734` returns a boot-media byte `0`, `1`, `2` or `3`. It does not read
GPIO.

Evidence:

- `0xa748` loads the cached byte at `0xe908`. If that byte is not `0xff`,
  `0xa734` returns it unchanged.
- Otherwise it programs clocks through `0xa290` (`0xfff0b080` / `0xfff0b06c`),
  pinmux through `0x7af0`, and a controller at `0xfff14000` through `0xb454`.
- Each probe ends in `0xa1b4`, which reads the flash window at `0xf0000000`
  and accepts the signature `0xffffffff`, `0`, `0x55555555`, `0xaaaaaaaa`,
  then a `0xf0f0f0f0` run. That is media identification, not a key scan.
- Return mapping observed in the function:
  - first probe pair succeeds -> `3` (`0xa7bc`)
  - second probe succeeds -> `1` (`0xa7fc`)
  - third probe pair succeeds -> `2` (`0xa864`)
  - otherwise -> `0` (`0xa8a0`)
- `0xa8b0` stores the result at `0x16bdc` and returns it.

The only stage-2 store of that byte into the handoff is in the caller
`0x434`: at `0x480` it calls `0xa734` and stores the returned value at
handoff `0x1ac28 + 0x5bc`.

So handoff `+0x5bc` is the boot-media byte. A normal NOR boot is expected
to leave `2` there; that matches the later application reader, not a
service chord.

## 2. Whether stage 2 samples the service chord

The chord contacts are GPIO bank 0 pins 0 and 1 (`S1`/`S2`, active low)
and bank 13 pins 3-6 (`8DIR_*`, active low). `8DIR_U` is bank 13 pin 3.

### Snapshot write

Stage 2 `0xeb0` initializes the GPIO banks, then at `0xfe8` calls
`0x7220(5, bank)` for banks `0..15` and stores each input word into the
handoff. The destination pointer starts at `0x1ac24` and moves forward 4 bytes
before each store, so the first word lands at `0x1ac28`.

`0x7220` case 5 builds `0xfff0c014 + (bank << 6)`, the GPIO input register
(`base 0xfff0c000`, input at `+0x14`). Case 5 is the input word.

That loop is the only stage-2 path that reads bank 0 and bank 13 as whole
input words and writes them into the handoff. After the store, stage 2
never reloads those snapshot words. Every later stage-2 reference to the
handoff at `0x1ac28` writes or reads `+0x140`, `+0x144`, `+0x14e`,
`+0x154`/`+0x156`/`+0x157`, `+0x1b0`, `+0x5bc`, or the progress records at
`+0x40`.

When the chord is held, stage 2 therefore stores the pressed levels in
`+0x00` and `+0x34`. It does not convert them into a service value.

### Pin reads that are not the chord

Stage 2 `0x7588` is the live pin reader (`0x7220` case 5, then a bit
test). Direct calls use:

| Call             | Pin id    | Meaning       |
| ---------------- | --------- | ------------- |
| `0x7ec`          | `0x1000e` | bank 1 pin 14 |
| `0x808`, `0x84c` | `0xb`     | bank 0 pin 11 |
| `0x860`          | `0xe0001` | bank 14 pin 1 |
| `0x870`          | `0xe0000` | bank 14 pin 0 |
| `0x880`, `0x890` | `0xb0000` | bank 11 pin 0 |
| `0x8a4`          | `0xb0002` | bank 11 pin 2 |
| `0x18f8`         | `0x1000e` | bank 1 pin 14 |

None of those ids is bank 0 pin 0/1 or bank 13 pin 3-6.

The table at `0xddc4` contains kind-4 rows whose `+0xc` fields are `0` and
`1`, but `0x17b8` treats kind 4 as an index into a caller array, not as a
GPIO pin. The only caller of that evaluator is `0x18c0`, and it asks for
row ids `0x15`, `9`, `8`, `0xf`, `0x13` and `0x12`. It does not ask for
the shutter rows. Kind-2 GPIO rows in that table are pins `0xb`,
`0xa0004`, `0xa0008`, `0xf`, `0x10008`, `0x10007`, `0xd`, `0xe`,
`0x20004`, `0x20002`, `0x70004` and `0x70003`. Bank 13 pins 3-6 are
absent.

`0x18c0` builds a cause nibble from those row results and from pin
`0x1000e`. `0x748` stores that cause at handoff `+0x140`. The declared
application-profile value `16` is bit 4 of that cause, not a chord flag.

### `0x9214` is not the GPIO bank reader

`0x9214` takes an index `0..15`, forms `(0x0fff1a10 + index) << 4`, and
reads that word. Index 0 is `0xfff1a100`, inside the interval-timer block
at `0xfff1a000`. Callers use it as a timestamp or poll:

- `0xe00` / `0xe64`: stamp progress records written into the handoff at
  `+0x40` and `+0xc0`
- `0x10d4` / `0x113c`: wait until the channel reads non-zero
- `0x1b74` / `0x1bd4`: ADC/status capture

The GPIO bank reader is `0x7220`.

## 3. Kernel copy and every copied-handoff reader

Kernel entry `0x57978` keeps the handoff pointer in `r8`. Core 0 branches
from `0x57ab0` to `0x58b54` with `r0 = r7` and `r1 = r8`.

`0x58b54`:

- stores `r0` at `0x7f3d8`
- if `r1 != 0`, copies `0x5c0` bytes from `r1` to `0x7f3dc`

Kernel `0x58bc4` later loads `0x7f3d8` and calls it if non-zero. That word
is the kernel argument saved beside the copy, not a chord flag. No other
kernel code in the `0x40000` image builds the address `0x7f3dc` or `0x7f3d8`.

Every confirmed place where the application builds the address `0x7f3dc`:

| Site                     | What it reads or writes                | USB-mode role                                                              |
| ------------------------ | -------------------------------------- | -------------------------------------------------------------------------- |
| `0xb0bba4`               | snapshot word `bank`                   | GPIO helper; no USB caller found                                           |
| `0xb0bbcc`               | snapshot pin bit                       | callers `0xb2de30`, `0xb48d7c`, `0xb48edc`, `0xb48f60` (key/power helpers) |
| `0xb2dd4c`               | `+0x140` power-on cause                | copies cause to `0xe86f28`                                                 |
| `0xb4217c`               | `+0x1b0`                               | copies a flag, then may clear `+0x1b0`                                     |
| `0xb95308`               | `+0x5bc` boot-media byte               | `0xb0ed54` stores it at `0xe82eb5` and programs the matching media path    |
| `0xb9a8f8`               | `+0x190` ADC sample                    | scaled comparison                                                          |
| `0xba5b94` / `0xba5cf0`  | progress records at `+0x40` / `+0xc0`  | looks for the `STDE` marker                                                |
| `0xba99a0` .. `0xba9be0` | `+0x144`, `+0x148`, `+0x154`..`+0x157` | backup/RTC block                                                           |
| `0xbbcf64`               | `+0x1b4`                               | byte copied onward                                                         |

`0xb95308` is reached from `0xb952ec`, called at `0xba9650` during
application bring-up. It consumes the boot-media byte. It does not read
the GPIO snapshot.

USB-range code does not construct `0x7f3dc`. The nearby boot function
`0x155f570` loads the literal `0x7f3d8` at `0x155fa40` and then
**overwrites** the 16 snapshot words at `0x7f3dc` with live GPIO input
reads (`0xb0bf2c` case 5, same registers stage 2 used). After that it
reads live pin `0` (`S1`) through `0xb0c294` at `0x155f998`. That is a
live sample, not a handoff-field test.

`0xb0c294` is the live pin reader. The input poll `0xb48270` uses it for
`0xd0003`..`0xd0006`. Those live reads are the application key scan; they
are not loads from `0x7f3dc`.

USB identity selection, as already established, uses mode byte
`0x1b28ee4` and selector `0x18e3740`. `0x14050ac` stores its mode
argument at `0x1b289ec+0x4f8` = `0x1b28ee4`. `0x1403e8c` does the same
from `0x18e3740`. Mode 3 starts at `0x1562fc0`; mode 2 starts at
`0x156343c`. None of those sites load `0x7f3dc` or `+0x5bc`.

## 4. Is a handoff field the missing service flag?

No decoded service flag was found.

What the handoff does carry:

- `+0x00` / `+0x34`: raw GPIO snapshot, including the chord levels if
  stage 2 ran with the chord held
- `+0x5bc`: boot-media byte from `0xa734` (`0`/`1`/`2`/`3`)
- `+0x140`: power-on cause from `0x18c0`
- `+0x188`: ADC samples
- `+0x40` / `+0xc0`: progress records stamped by `0x9214`

What was not seen:

- a stage-2 compare of bank 0 bits 0-1 with bank 13 pins 3-6
- a handoff store whose value means "service"
- an application USB-mode reader of the snapshot or of `+0x5bc`

The application-profile declared handoff zeros the snapshot. That start
also never runs stage 2. The later boot function `0x155f570` replaces the
snapshot with live GPIO, and the observed chord boot still starts USB
mode 2. So the missing service entry is not explained by a handoff field
that this pass saw written as a chord flag and then read before USB
start.

## Next experiment

Run a start that actually executes stage 2, with `8DIR_U`+`S1`+`S2` held
from power-on, and dump two windows:

1. At kernel entry, handoff `0x1ac28`: bank 0 word at `+0x00` and bank 13
   word at `+0x34`. Expect `0xe4f4` and `0x271` if the snapshot is the
   resting words with those bits cleared. Also read `+0x5bc` and confirm
   it is the media byte `2`, not a chord value.
2. After `0x155f91c`, the copied snapshot at `0x7f3dc` / `0x7f410`, then
   the USB mode byte `0x1b28ee4` and selector `0x18e3740` at the first
   `0x14050ac` call.

If step 1 shows the chord in the snapshot and step 2 still starts mode 2,
the service choice is later than the handoff. If step 1 does not show
those bits, stage 2 sampled GPIO before the contacts were visible, and
the next place to watch is the live `S1` read at `0x155f998` together
with the `8DIR_U` poll at `0xb48270`.
