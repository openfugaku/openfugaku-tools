# Owner-reported bank profiles

The GFX100S **2.13** and X-M5 **1.30** profiles use the public
[zgrimz/fujifilm-ptp-reference](https://github.com/zgrimz/fujifilm-ptp-reference/tree/d78c79b7558169bace8cace483daf6975eb148aa)
at that exact revision. These are independent wire-map implementations from
published observations. They start without write qualification. The application
must qualify its camera, persist recovery data, review the diff and approve it.
SDK tests use synthetic values.

The [body reports](https://github.com/zgrimz/fujifilm-ptp-reference/blob/d78c79b7558169bace8cace483daf6975eb148aa/docs/07-cameras.md)
report six GFX100S banks (selecting seven fails) and four X-M5 banks (selecting
five fails). Both answer the bank block even when descriptors fail. Slot values
use two-byte little-endian encodings. The profiles expose bank properties only. GFX100S `D1A5` specifically
refuses writes, including its current value.

GFX100S values are restricted to the public September 2.13 bank passes and
accepted writes in the [sanitized packages](https://github.com/zgrimz/fujifilm-ptp-reference/tree/d78c79b7558169bace8cace483daf6975eb148aa/evidence),
plus the body's documented Strong priority value. The separate 1.32 package is
excluded. Image Size 14 maps to L 4:3 using the published static-analysis mapping.
No APS-C size enumeration is inherited. Menu toning endpoints ±18 do not prove
USB endpoint acceptance. Only observed 0/+2 WC and 0/−1 MG are exposed.
Remembered Kelvin 10000 under another WB mode is not an active Kelvin trial.

X-M5 has a published owner-report summary, without a sanitized transaction
package at this revision. The profile uses its explicitly menu-confirmed values
and grain probe. The report pools some tone values across both axes, so only
Highlight −0.5, explicitly identified in the encoding chapter, is included.
It does not give numeric WB shifts or the successful housekeeping values. Those
have no semantic mapping. All 23 properties remain in raw snapshots. REALA ACE is 20. The Film Simulation dial must be at **C** for a
bank's simulation to apply. The reported C1 was configured for stills. Movie
banks and the AUTO UPDATE CUSTOM SETTING state are unestablished.

Read domains retain observations whose writes are not enabled. The built-in
write order excludes WB mode/Kelvin (untracked per-mode shift state), DR and
priority (unknown bank ISO and state gates), Clarity, and Film Simulation
(which can reset other controls). Application qualification alone does not
remove these exclusions. Other settings still require the common dependency
checks and response/readback verification. A successful report from one bank
does not establish universal acceptance.

Both reports identify DR Auto as FFFF. GFX100S accepted DR400 on one bank and
refused it on others without recorded ISO. Its stored priority AUTO can appear
OFF at base ISO. X-M5 refused priority AUTO with 201C. No inferred ISO value,
threshold probe, or automatic USB mode change is used.

[Grain evidence](https://github.com/zgrimz/fujifilm-ptp-reference/blob/d78c79b7558169bace8cace483daf6975eb148aa/docs/03-encodings.md)
distinguishes writes 1–5 from Off readbacks 6/7. Direct 6/7 writes are refused.
Restoring remembered Small requires 2 then 1 and exact readback 6. Large requires
5 then 1 and exact readback 7. Writing 1 alone preserves the current size, which can differ from
the saved size. Recovery must verify the saved size on these bodies. See the shared settings restoration path.

## X100V 3.01

Unlike the two reports above, this profile is this crate's own direct USB
qualification, not a third-party report: a real X100V on firmware 3.01, slot
selection and reads across two live banks, plus a full 7-bank backup and a
verified write+readback test of ten settings on a third bank, immediately
restored and re-verified byte-identical against that backup. Bank access uses
`D18C` in USB mode 6, the same as the X-E5 profile. All 23 bank properties
answered `GetDevicePropValue`; `GetDevicePropDesc` returned `0x200A` for every
one of them regardless, so descriptor-first discovery does not work on this
body -- go straight to `GetDevicePropValue`.

Two corrections came out of the write test that neither public source used
elsewhere in this crate documents for this body: Highlight and Shadow only
ever accepted whole-step raw encodings (multiples of 10); half-step raw
values 15/5/−5 were all rejected with PTP `0x201C`. Separately, writing
Dynamic Range Priority to Weak made an immediately following Highlight write
fail with the same `0x201C` -- Priority Weak/Strong appears to take over the
tone curve on this body, matching the documented dependency this crate
already enforces generically (`Highlight`/`Shadow`/`DynamicRange` require
Priority `OFF`), now confirmed live rather than only documented.

Film Simulation is restricted to the three codes actually read or written
(Velvia, Classic Chrome, Classic Neg.); this body's own firmware has no
string tokens at all for the three XP5-only simulations (Eterna Bleach
Bypass, Nostalgic Neg., Reala Ace), a separate static-analysis finding, not
a USB refusal test. Smooth Skin (`0xD198`) is a genuine open anomaly: it is
absent from this camera's own `GetDeviceInfo` `DevicePropertiesSupported`
array (checked twice, independently), yet it still answers
`GetDevicePropValue` with a plausible value. No value is claimed for it
here pending further investigation. Grain Effect read back a sixth wire
value (6) on one bank outside the documented five-choice enum; its meaning
is unknown and it is not added to the write-order's allowed set. This body
is also deliberately excluded from `Snapshot::recipe`'s existing 6/7-reads-
as-OFF alias (added for X-T50/X-M5/GFX100S recovery): that alias is now
scoped to the bodies it was actually measured on, so this body's own
unresolved reading stays opaque instead of being silently reported as OFF.

The write order includes only the ten settings this crate's own test wrote
and read back: Film Simulation, Dynamic Range, Dynamic Range Priority, White
Balance, Highlight, Shadow, Color, Sharpness, Noise Reduction and Clarity.
Kelvin, both white-balance shifts, Grain, both Color Chrome settings and
both monochrome toning axes were read-confirmed on real hardware but never
write-tested here, so they are excluded from the write order, the same
read/write distinction the GFX100S and X-M5 profiles above draw.
