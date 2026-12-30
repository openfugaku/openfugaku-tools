# X-Pro2 5.11 USB enumeration and service entry

Findings from the application-profile emulator and from `FWUP0008.DAT`
(SHA-256 `6f9792e53a776ee116732a6df4425b0f5393ad2f53655f573924afe9c61dc54d`).
Addresses are the running firmware's, except stage 2, which is linked at 0
and stored at NOR offset `0x20000` in the inverted update.

## What the emulator now does

An application-profile run can plug the USB cable and enumerate the port.
The X-Pro2 reaches REC, the DWC3 controller comes up, and a normal boot
enumerates as `04cb:02cb` (`USB PTP Camera`). A `ptp_session` action
then runs a whole read-only PTP session on that port (see
[Normal PTP session](#normal-ptp-session)).

Two emulator changes made that possible:

- Timer pulses whose GIC line is disabled are no longer timeline deadlines.
  X-Pro2 5.11 programs timer channel 13 for a 12-tick period and leaves IRQ
  61 disabled, which previously stalled guest time around 10.6 s.
- The USB node records the cable VBUS GPIO, and plugging the cable raises
  that contact together with the DWC3 link.

## Normal PTP session

Actions: cable at 5 s, `usb_enumerate` and `ptp_session` at 13.5 s, on a
15 s run (about 17 s of wall time). The client is `fujimod-ptp` over the
emulated bulk pair, in the order a desktop host opens a camera.

- Interface 0, class 6/1/1, bulk OUT `0x01`, bulk IN `0x81`, 512-byte
  packets; the interrupt endpoint `0x82` is not read.
- `GetDeviceInfo` before the session: PTP 1.00, vendor extension 6
  (`fujifilm.co.jp: 1.0; `), functional mode 0, `FUJIFILM` / `X-Pro2` /
  `5.11`, a serial number present.
- Operations: `1001`-`100d`, `100f`, `1014`-`1016`, `101b`, and the vendor
  ones `900c`, `900d`, `901d`, `9801`, `9802`, `9803`, `9805`. `900c`/`900d`
  are the operations X Acquire uses to send a firmware file, so even the
  normal identity takes firmware uploads. No capture operation is listed:
  this is the card-access mode, not tethering.
- Events `4002`-`4006`, `4008`, `4009`. Image formats `3801` (EXIF/JPEG)
  and `3808`; no capture formats.
- Properties and their values: `5001` (battery level) = `0a`, `d303` = `01`,
  `d406` = `01 00 00` (3 bytes), `d407` = `01 00 00 00`.
- One storage, `0x10000001`, type 4 (removable RAM), filesystem 3 (DCF), read-write,
  `External Memory`, for both card slots. Each slot is a virtual folder at
  the root: `SLOT 1`, then `SLOT 2` when a second card is present, each
  holding its own `DCIM` tree.
- `GetObjectInfo` answers for folders (format `3001`) and files.
  `GetObject` returned a 77,219-byte JPEG byte for byte (same SHA-256 as the
  card's file). `GetThumb` on that JPEG, which has no EXIF thumbnail,
  answers `0x2010` (no thumbnail present), as it should.
- `CloseSession` answers OK.

## PC connection modes and USB tether

SET UP > CONNECTION SETTING > PC CONNECTION MODE offers USB CARD READER
(the default, above), USB TETHER SHOOTING AUTO, USB TETHER SHOOTING FIXED,
WIRELESS TETHER SHOOTING FIXED (greyed out) and USB RAW CONV./BACKUP
RESTORE. Selected through the emulated menus, with the cable plugged in
afterwards:

- Both USB RAW CONV./BACKUP RESTORE and USB TETHER SHOOTING FIXED change
  the PTP identity: 27 operations (adding `100e` InitiateCapture, `1017`,
  `1018`, `101c`), events `4002`-`4005`, `400d`, `c006`, 168 properties
  (`5001`-`501c`, `d001`-`d01c`, `d100`-`d161`, `d200`-`d21b`, `d406`,
  `d407`), capture and image formats `3800`, `3801`, `b103`, and two
  storages: `0x10000001` "Still" and `0x10000002` "Live" (fixed RAM,
  generic hierarchical, read-only with deletion, no size).
- In RAW CONV./BACKUP RESTORE mode only 5 of the 168 properties answer
  GetDevicePropValue (`d208`, `d20b`, `d212`, `d406`, `d407`); the rest
  answer `0x200a`. In tether mode 42 answer, among them `5003` image size
  `6000x4000`, `d153` firmware `0x0511` and `d207` priority 1 (camera).
- `d16e` (USB mode) is not in the list, yet answers 5 in tether mode, as
  `fuji-ptp` expects.

A `ptp_tether` action runs `fuji-ptp`'s USB tether against the camera:
`Tether::usb` takes host priority (`d207` 1 → 2), inspects every control,
shoots once (half press `0x0200`, release `0x0304` through `d208` and
InitiateCapture), waits for the frame, saves it and returns priority. With
the focus selector on M, the whole exchange passes: 38 controls described,
31 writable; one frame pending 76 guest ms after the shot,
`DSCF0001.jpg`, JPEG, 6000×4000, 1,765,477 bytes, downloaded and deleted
from the Still storage. (In AF-S the emulated half press answers AF status
3, focus failed, and the shot stops there.)

The X-Pro2 departs from the PTP layouts `fujimod-ptp` and `fuji-ptp`
expected in two places, both fixed on this branch:

- It omits the form flag byte of every property descriptor without a form:
  `d153` arrives as `53d1 0400 00 0000 1105`, ending after its current value.
  Seven properties did that (`5011` clock, `d100`, `d153`, `d20b`, `d20d`,
  `d215`, `d216`), so `Property::read` refused them, which also stopped
  `Tether::inspect` over all controls and fujimod's clock reader.
  `Property::read` now reads a descriptor that ends after its current value
  as having no form.
- It fills AssociationType on tethered stills that are plain files, so
  `Tether::save` refused them as "expected a volatile still of known size".
  The emulated JPEG carries 7; a RAF from the real camera carries 1. PTP
  defines the field only for association objects, so `Tether::save` now
  identifies a folder by its format (`0x3001`) alone.

### On a real X-Pro2

A real X-Pro2 on firmware 5.11, in USB TETHER SHOOTING FIXED with the focus
selector on M, was driven over WebUSB from a Mac (Chrome) with
`fujimod-usb`, `fujimod-ptp` and `fuji-ptp` built to wasm. The camera
answered `04cb:02cb`, "FUJIFILM X-Pro2", firmware 5.11, 168 properties, USB
mode 5 (tether). The shot was taken in RAW.

| Step                               | Upstream main `767a0063b`                                                        | This branch `0e9b8b95f`     |
| ---------------------------------- | -------------------------------------------------------------------------------- | --------------------------- |
| Unreadable descriptors             | 7: `d100`, `d20d`, `d215`, `d216`, `5011`, `d153`, `d20b`, "dataset ended early" | 0                           |
| Controls described / writable      | 31 / 26                                                                          | 38 / 31                     |
| Host priority, shot, frame pending | yes                                                                              | yes                         |
| Pending frame                      | `DSCF0001.raf`, format `b103`, association type 1, 30,592,944 bytes              | same                        |
| Save                               | refused: association type 1                                                      | refused: association type 1 |
| Priority return                    | refused while the frame stayed on the camera                                     | same                        |

So the short descriptors are confirmed on hardware, and the emulator's
38/31 control count matches the camera exactly. The refused priority return
matches what `Tether::release` documents: the camera keeps priority while an
unsaved frame is pending.

With the format-only check (branch `24af8eb30`), three shots in a row all
passed, each taking priority, shooting, saving, deleting the frame from the
Still storage and returning priority:

| Image quality | Pending  | Frames saved                                                                       |
| ------------- | -------- | ---------------------------------------------------------------------------------- |
| RAW           | `[1]`    | `DSCF0001.raf`, `b103`, association type 1, 31,344,400 bytes                       |
| FINE          | `[2]`    | `DSCF0002.jpg`, `3801`, association type 7, 14,917,146 bytes                       |
| RAW+FINE      | `[3, 4]` | `DSCF0003.raf`, type 1, 31,664,624 bytes; `DSCF0004.jpg`, type 7, 14,900,989 bytes |

The camera marks a RAF with 1 and a JPEG with 7, so the emulator's JPEG
matched the hardware; only the RAF case had not been observed. A RAW+JPEG
pair arrives in a single pending list, RAF first.

## Other PTP features on a real X-Pro2

The same camera and WebUSB setup ran the `fuji-ptp` live view, telemetry,
AF, settings backup and media APIs from branch `de88c8350`, all read-only.

| Feature               | PC connection mode           | Result                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| --------------------- | ---------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Live view             | TETHER FIXED                 | Works. `InitiateOpenCapture`/`TerminateOpenCapture` advertised, `LiveViewSize` (`d174`) absent. Three 640×480 JPEG frames of about 18 KB, each with one preview object to release; priority returned.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Histogram `d22f`      | TETHER FIXED                 | Not offered: `GetDevicePropValue` answers `0x200a`, before and during live view.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| Battery `5001`        | TETHER FIXED                 | Advertised, but reading it answers `0x200a`. `BatteryLevel` and both `BatteryInfo` properties are absent.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Focus position `d171` | TETHER FIXED                 | Signed 16-bit, writable, with an enumeration of six zeros. Reads `-4` in M and 0 in AF-S, and 354 while a half press holds focus. DeviceInfo does not list it, so `Monitor` reports it as unsupported; DeviceInfo does not list `5007`, `500d`, `5010` and `5013` either.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Focus area `d395`     | TETHER FIXED                 | The whole descriptor is 5 bytes, `95 d3 01 ff ff`: the code, then `0xff01` where the data type belongs, and no values. The camera does not describe its AF area over USB.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Free buffer `d20e`    | TETHER FIXED                 | 20.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| AF cycle              | TETHER FIXED                 | `Tether::autofocus` fails: `InitiateCapture` after gesture `0x9100` (AF-S) or `0xa000` (M) answers `0x2002`, and so does the unlock. The gesture list `d208` offers `0x0104`, `0x0200`/`4`, `0x0304`, `0x0500`/`0x0c`, `0xa000`/`6`, `0x9000`/`2` and `0x9100`/`1`. The half press `0x0200`/`4` that the tether shot uses works: AF status `d209` (values 1 to 4) went to 2 on a subject and 3 on a blank wall. Right after it is released, `InitiateOpenCapture` and the priority write answer `0x2019`. After a failed focus (status 3), `InitiateOpenCapture` was accepted at the fourth try, 480 ms later; libgphoto2 also notes the busy state after status 3. In live view `InitiateCapture` answers `0x2002` after every advertised gesture tried: the half press, `0x9100`, `0x9000` and their unlocks `4`, `1` and `2`. The lens does not move. |
| Settings backup       | USB RAW CONV./BACKUP RESTORE | `backup::download` returns object 0: 5,628 bytes, model `X-Pro2`, the same format as X Acquire. `Inspector` decodes all seven slots. In TETHER FIXED it stops at the USB mode qualification, as designed.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Settings restore      | USB RAW CONV./BACKUP RESTORE | In a fresh session, the file downloaded seconds earlier was uploaded unchanged with `backup::restore`'s SendObjectInfo (1,076-byte ObjectInfo) and SendObject. The camera accepted both. Downloads 25 s later and after a power cycle were identical byte for byte.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| Card                  | RAW CONV.                    | Only the empty virtual storages "Still" and "Live".                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| Card                  | USB CARD READER              | One storage "External Memory" (type 4, FAT, 253 GB). `d16e` answers `0x200a`. A `GetObjectHandles` over the whole card (parent 0) ended after 26 s with a USB fault. Folder by folder, the root holds one folder per card slot ("SLOT 2"), then `DCIM`, then `151_FUJI` to `153_FUJI`; each folder listing answers in milliseconds. Listing the 287 RAFs of `153_FUJI` took 10 s, about 35 ms of `GetObjectInfo` per file. `media::raf_preview` read the embedded 1920×1280 JPEG (615,867 bytes) with partial reads.                                                                                                                                                                                                                                                                                                                                     |

So live view, the settings backup and the half press work on the X-Pro2
without changes. `Tether::autofocus` now uses the half press on the X-Pro2 in
AF-S and AF-C, outside live view. libgphoto2's `0x9100`/`1` was refused both
outside and during live view. During live view and in manual focus,
`autofocus` now refuses on the X-Pro2 without pressing anything. Whether a
tethered shot works during live view was not tried.

## The emulator against the real camera

A `ptp_checks` action (after `usb_enumerate`, and after `ptp_tether` when
both are given) runs the checks of the two tables above against the emulated
X-Pro2 5.11 in its current PC connection mode and prints one
`FUJIMOD ptp check` line per result. The modes are selected through the
emulated menus, as in [PC connection modes and USB
tether](#pc-connection-modes-and-usb-tether). The agreements are regression
tests in `crates/emulator-cli/tests/xpro2_ptp.rs`; they need the X-Pro2 5.11
update in `FUJIMOD_FIRMWARE_LIBRARY` and return early without it.

| Check                                   | Real X-Pro2 5.11                                                                                       | Emulated X-Pro2 5.11                                                                                                                                                   |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tether controls                         | 38 described, 31 writable                                                                              | Same.                                                                                                                                                                  |
| Tethered frames                         | RAF association type 1, JPEG association type 7                                                        | JPEG (FINE) association type 7. RAW not tried.                                                                                                                         |
| `d395` descriptor                       | `95 d3 01 ff ff`                                                                                       | Same.                                                                                                                                                                  |
| `5001` and `d22f` values in tether mode | `0x200a`                                                                                               | Same.                                                                                                                                                                  |
| `d16e` in USB CARD READER               | `0x200a`                                                                                               | Same.                                                                                                                                                                  |
| Card folders                            | Root: one folder per slot (`SLOT 2`), then `DCIM`, then the DCF folders                                | `SLOT 1/`, `DCIM/`, `100_FUJI/`, the file. An empty card lists nothing at the root.                                                                                    |
| Settings backup (RAW CONV.)             | Object 0, 5,628 bytes, model `X-Pro2`                                                                  | Same.                                                                                                                                                                  |
| Focus position `d171` in AF-S           | 0                                                                                                      | 0                                                                                                                                                                      |
| Half press in AF-S                      | AF status 2 on a subject, 3 on a blank wall; focus position 354 while held                             | AF status 3 on the flat stand-in picture and on `bars` in focus at 50% of the travel. The focus position stays 0.                                                      |
| After a failed focus                    | `InitiateOpenCapture` and the priority write answer `0x2019`; accepted at the fourth try, 480 ms later | `InitiateOpenCapture` answers `0x2019` about 30 times over about 150 guest ms, then accepts; returning priority while busy is refused.                                 |
| Live view                               | Three 640×480 JPEG frames of about 18 KB                                                               | `InitiateOpenCapture` is accepted, but no object appears in the Live storage within 2 guest seconds, and `TerminateOpenCapture` is never answered.                     |
| InitiateCapture during live view        | `0x2002` after `0x0200`, `0x9100`, `0x9000` and the unlocks 4, 1, 2                                    | `0x2002` after `0x0200`, 4 and 1. `0x9100` was accepted in M (the screen then shows movie standby, FHD 59.94) and left unanswered in AF-S; `0x9000` is never answered. |

### Where the emulator departs

- **Live view to the host.** During the attempt the firmware makes no access
  to the resizer (`0xfffc3000`) or the JPEG encoder: a checkpoint taken after
  it shows the encoder's run counter at 0. The run reports no unmodeled
  access. So the firmware waits for an event that no modeled device raises,
  before it scales or encodes a preview. The LCD's own live view keeps
  running. Which event it waits for is not located.
- **Gestures during live view.** The camera refused every gesture; the
  emulator accepts `0x9100` and switches to movie standby, and leaves `0x9000`
  unanswered. The X-Processor Pro movie pipeline is not modeled (the movie
  button records nothing either), and with no preview running the emulated
  camera is not in the camera's live view state, so these two answers cannot
  be compared until live view works.
- **Autofocus.** The emulated half press reports a failed focus without
  moving the lens, on any picture tried. That matches the camera only on a
  blank wall. The emulated lens reads F1.0, because the lens registration
  input is not placed (an emulator gap shared with the X-T20); whether that is
  why the focus does not move was not investigated.
- **Busy time.** The busy answers after a failed focus last about a third as
  long as on the camera. The emulated time comes from the run's clock, whose
  relation to the camera's timers is not calibrated.

Selecting a PC connection mode through the menus and plugging the cable takes
about 40 guest seconds (about 100 s of wall time on a desktop); a
`--save-snapshot` at that point and `--load-snapshot` runs speed up repeated
checks. An emulator fix made while writing these checks: a run's `usb` and
`usb_enumerate` actions now wake the run at their time. Before, without other
timed actions, both waited for the next status report and the enumeration
found the cable still disconnected.

## Service chord

The published chord is focus stick up (`8DIR_U`) plus shutter fully pressed
(`S2`) at power-on. Holding `8DIR_U`, `S1` and `S2` from 0 ms leaves those
contacts pressed in the GPIO input words at the end of a 16 s boot: bank 0
bits 0 and 1 low, bank 13 bit 3 low. The camera still reaches REC and
enumerates as `04cb:02cb`. Holding the selector `UP` instead of `8DIR_U`
does the same.

So the chord is electrically visible, and the application-profile start
still chooses the normal USB identity.

## How the firmware chooses the USB identity

The stock device descriptors at `0x18c6000` and `0x18c6014` already carry
product `0xff80`. On a normal enumeration the firmware returns the second
descriptor and patches `idVendor`, `idProduct`, `bcdDevice` and the string
indexes from configuration bytes. The observed normal descriptor was:

```
1201000200000040cb04cb02110500020301
```

`0x14011b8` returns the unpatched `0xff80` descriptor only when its mode
argument is 3. That argument is the byte at `0x18e3740`, copied from
`0x1b28ee4`. A normal boot leaves both bytes at 2.

Forcing those two bytes to 3 immediately before enumeration, after the
firmware had already started USB mode 2, changed the returned descriptors
to the service ones:

```
device         1201000200000040cb0480ff000100000001
configuration  09022700010100c0190904000003ff21ff00070501020002010705810200020007058203080004
```

That proves the descriptor path. It does not start a service session: the
firmware had already opened USB mode 2, and the service command slots were
not exercised.

USB mode 3 is started by `0x1562fc0`, which calls `0x14050ac` with mode 3.
USB mode 2 is started by `0x156343c` with mode 2. Those functions sit in
tables reached from the dispatcher `0x1561a14`. The event loop `0x1562f14`
reads a halfword at `0x1c0f050` and `0x15621c8` maps event codes onto
dispatcher indexes. At the 12 s enumeration of a chord boot that halfword
read `0x12ea`, which is a later event, not the boot-time choice.

## Two open tracks

1. **Stage 2 handoff.** The application-profile start begins at kernel
   entry `0x57978` and skips stage 2. Stage 2 passes handoff `0x1ac28` in
   r1; kernel `0x58b54` copies `0x5c0` bytes to `0x7f3dc`. The declared
   handoff fills the power-on cause at `+0x140` and ADC samples from
   `+0x188`. Stage 2 also writes a boot-media byte at `+0x5bc` from
   `0xa734`, and `0xb95308` reads that byte. The notes in
   [`notes/stage2-handoff.md`](notes/stage2-handoff.md) found that stage 2
   records the chord only as raw GPIO words and decodes no service flag.

2. **Boot USB-mode selector.** `0x155aa48` posts event `0x12dc` and
   `0x155aa80` posts event `0x12db`. Both sit in the table at `0x17dd8ac`.
   The condition that chooses the service start `0x1562fc0` rather than
   the normal start `0x156343c` is still open.

## Service-mode diagnostic query on a real X-Pro2

With the camera started in service mode, it enumerated as `04cb:ff80`.
Over the same WebUSB bridge, a session opened without a session ID read
DeviceInfo and sent the diagnostic query for tag `0x133`. Nothing was read
from or written to camera memory.

- Product `X-Pro2`, InternalVersion `2.45`.
- Query `0x133` answered fields `00000000 00080020 00000000 00000000`:
  base `0x0`, capacity `0x80020`.
- The session closed normally. The camera left service mode when its
  battery was removed.

`catalog/firmware/xpro2/5.11/bulk.generated.json` expects `query_base`
`0x4d41000` (81006592) with capacity `0x80020`. The capacity matches; the
base does not. The camera answers 0, the value the catalog already records
for X-T2 4.41, X-T20 2.11 and GFX 50R 3.11. A flash backup would stop at bulk qualification ("Bulk source or
capacity differs from the located facts") until that record had `query_base` 0.
`scripts/locators/xpp_bulk.py` now ports the record from the X-T20 2.11 one
(it reproduces the X-T20, X-T2 and GFX 50R records) and keeps the reference's
`query_base` 0; every code check and the base `0x4d41000` are unchanged.

On 2026-12-21 the same body was read again in service mode, through the
workflow crate's `BulkMapping` with this record (`query_base` 0). The only
camera write was the RAM read gate, configuration RAM byte `0xF7` = 1.

- Qualification passed in 49 ms: identity, stock code, query `0x133`, and the
  bulk/slow probes.
- Five E1 reads of the whole 512 KiB transfer buffer took 15 to 18 ms each:
  27.8 to 33.3 MiB/s, 31.4 MiB/s on average.
- Slow debug reads (248 bytes each) of 64 KiB of the same buffer took 525 ms,
  0.119 MiB/s. The 2026-12-20 RAM capture ran at the same rate.

The window is the transfer buffer only. Reading other RAM at this rate would
need a source override, which was not tried.

On 2026-12-22 the same body dumped its state through
`fujimod_workflows::state::dump` with this branch's
`catalog/firmware/xpro2/5.11/state.generated.json` and the same bulk record.
The only camera write was again configuration RAM byte `0xF7` = 1.

- The bulk path qualified, and all six regions were read: the configuration
  mirror (`0x2668000`, 4,325,376 bytes) and `bss-0`, `bss-3`, `bss-4`,
  `bss-5` and `bss-6`, 13,871,296 bytes in all.
- No region lies inside the transfer buffer window, so every region went
  through slow debug reads: 147 s, 0.090 MiB/s. `bss-5` was read to its end
  at `0xfe6000` without a hang.
- Against the 2026-12-20 capture of the same ranges (another session, other
  settings activity), 97.8 % (`bss-5`) to 100 % (`bss-3`, `bss-4`, `bss-6`) of
  the bytes are equal; the configuration mirror matches at 99.5 %.

The dumps hold the camera's identity and stay with its owner.

## Not yet done

- A boot that enumerates as `04cb:ff80` because the firmware itself chose
  service mode.
- Service commands `0x1a0002` and `0x200001` on that session.
- Filling the service command slots `0xe82144` and `0xe82140`, which stay
  zero in REC.
