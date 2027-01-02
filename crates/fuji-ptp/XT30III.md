# X-T30 III custom slots

The X-T30 III profile reads C1–C7 and all 23 bank properties in USB mode 6.
Selecting a bank through `D18C` moves the editing cursor. It covers firmware
1.10 only and exposes no live writes. As with the other profiles, the
application must qualify the exact body, save recovery data and explicitly
authorize changes.

## Read map

- Dynamic Range includes Auto (`FFFF`), 100, 200 and 400. Priority accepts
  0, 1, 2 and Auto (`8000`).
- All 14 white balance modes, including White Priority, Ambience Priority and
  Custom 1–3. A custom slot number alone cannot transfer its calibration.
- Image Size uses codes 1–9. The camera refused the 4:3 and 5:4 codes that the
  X-T50 map lists (`201C`).
- All 20 film simulations, and Color Space including Adobe RGB (2).
- Both monochrome axes use menu steps times ten: +5 WC read as 50 and −3 MG as −30.
- Smooth Skin (`D198`) read 1 on all seven banks. This body has a Portrait
  Enhancer menu setting instead, so the value stays opaque.

## Writes enabled

Film Simulation comes first, then Image Quality, Grain, both chrome effects,
WB shifts, Highlight, Shadow, Color, Sharpness and Noise Reduction. The common
prerequisites apply: Highlight and Shadow require Priority OFF. Color and both
chrome effects require a color film. Chrome under ACROS was not tested here.

| Read-only field                           | Reason                                                                                                     |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| Monochrome WC and MG                      | The camera refused `D193` writes (`201C`), even its current value on a monochrome bank. MG was not tested. |
| Smooth Skin                               | Meaning and writes are not established.                                                                    |
| WB mode and Kelvin                        | Shifts are stored per mode. Recovery can only see the active pair.                                         |
| Dynamic Range and Priority                | Accepted on C1, but the bank ISO dependency reported for the [X-T50](XT50.md) was not surveyed.            |
| Image Size and Clarity                    | Accepted on C1, but the X-T50's Sports Finder and JPEG/HEIF dependencies were not surveyed.                |
| Lens Modulation Optimizer and Color Space | Accepted on C1, but the bank profile cannot check the lens and format dependencies.                        |

## Evidence

An owner measured one X-T30 III on firmware 1.10 in November 2026, using a
separate PTP client ([fujicli](https://github.com/karaolidis/fujicli)). This SDK
has not been run against the camera.

- All 23 properties answered with two bytes on C1–C7.
- Each value in the maps above was written to C1 and read back equal, except
  both monochrome axes and Smooth Skin. Kelvin was sampled at 11 values
  from 2500 to 10000. The steps between them are not individually verified.
- A settings backup was taken after each accepted value. Changing the film
  changed only the film, the remembered Monochrome or ACROS variant and the
  checksum. Toning was 0 at the time, so a toning reset would not have shown.
- After the sweep C1 was restored, and the backup matched the original byte for byte.
- Grain OFF read back as 6. Writing Weak Small and then OFF restored that
  state. The remembered Large state (7) was not observed. Recovery assumes the
  X-T50 behavior there and reports an error if the readback differs.

`tests/xt30iii.rs` and the shared settings tests use synthetic inputs.
