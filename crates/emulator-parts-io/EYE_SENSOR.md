# Eye sensor

A body with an electronic viewfinder has a proximity sensor beside the
eyepiece. The firmware uses it to move its output between the rear screen and
the finder. This page says how the emulator models that sensor, how a caller
puts an eye to the finder, and what each body needs to get it.

## The device

On the XP5 bodies the eye sensor is a light and proximity sensor on control
bus 1 (I2C) at address `0x39`, with one interrupt line to the interrupt
controller. The model is `tmd2772::Proximity` (`src/tmd2772.rs`, part kind
`tmd2772-proximity`): the AMS TMD2772 register map, with the proximity ADC,
its low and high thresholds, the persistence counter, the interrupt flag and
the command that clears it. The part number is not confirmed on any body; the
register use is what the firmware writes and reads.

The sensor has two forms:

| Wiring in the body record                       | Model                                                                                                               |
| ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Bus target only                                 | Answers its identity, keeps written configuration, reports a valid sample of 0 and never interrupts. No eye, ever.  |
| Bus target and an interrupt (a body connection) | Converts the external sample on the datasheet's cycle, compares it with the programmed thresholds, raises the line. |

The model follows [program-independent emulation](../emulator/PROGRAM_INDEPENDENCE.md).
It consumes its own register accesses over the bus, virtual time (the
conversion cycle the guest programs) and one external input, the raw
proximity sample. It knows nothing about the firmware that reads it. Which
display the firmware then drives is the firmware's own work: its writes to
the display controller and the two panels' serial ports.

## The input

The eye is an external input, a raw 10-bit proximity count. The body's
controls document names it as the control `eye_sensor` with two positions:

| Position | Sample | Meaning                 |
| -------- | ------ | ----------------------- |
| `away`   | 0      | Nothing at the eyepiece |
| `near`   | 1023   | An eye at the eyepiece  |

The two samples are the ends of the ADC range, declared, not measured on a
camera. The firmware's thresholds lie between them.

A caller sets the position like any other switch:

- **Timed, in a run**: an action
  `{"at_ms": 12000, "set": {"control": "eye_sensor", "position": "near"}}`
  (`fujimod-emulator boot --actions`, schema
  `catalog/schemas/emulator-actions.generated.schema.json`). The alias `eye`
  names the same control.
- **At run time**: the session's control API (`camera_controls` lists the
  control and its positions, `camera_control` sets one; Python and the
  desktop panel use the same switch panel).

The position is part of the switch panel's state, so checkpoints keep it.
No environment variable is read.

## Defaults

The position at power-on is `away`. A run that never sets the control sees
no eye.

Wiring the interrupt changes what the sensor would answer even with the eye
away: the status register reports a valid sample only after the first
conversion has finished, instead of at once, and the sample is refreshed on
the cycle the guest programs. A firmware that polled the status would see
that. So a body that gains the interrupt is compared before and after on a run
that never sets the control, and the result is recorded with the change.

## Bodies

| Body                                 | Bus target | Interrupt | `eye_sensor` control |
| ------------------------------------ | ---------- | --------- | -------------------- |
| X-H2S, X-S20, X-T5                   | `0x39`     | line 122  | yes                  |
| X-E5, X100VI                         | `0x39`     | line 122  | yes                  |
| X-H2, X-T50                          | `0x39`     | not wired | no                   |
| GFX100 II, GFX100RF, X-M5, X-T30 III | none       | not wired | no                   |

Adding a body that has the bus target takes two catalog entries and a drawing.
A body without it also needs the part and its bus wiring first.

1. In `catalog/bodies/BODY/body.json`, a connection of kind `sensor` with the
   serial signal (bus, address) and the interrupt signal (controller, line).
   The board gives the bus target that interrupt line.
2. In `catalog/bodies/BODY/controls.json`, the control `eye_sensor` with the
   positions `away` and `near`, connected to that connection.
3. In `apps/web/src/ui/camera-views/rear.ts`, the sensor window drawn as the part
   `eye_sensor`. `apps/web/tests/camera-views.test.ts` fails without it.

Tests that list the bodies: `emulator-boot`
`xp5::manifest::tests::proximity_sensor_raises_its_body_interrupt` and
`emulator-xp5-board`
`panel::tests::bodies_with_an_eye_control_declare_its_two_poses`.

## X-E5

How the sensor reaches the X-E5's firmware, from the hardware side:

- Bus and address: the firmware's control-bus client table lists address
  `0x39` on bus 1, the same row the X-T5 has.
- Interrupt: the firmware's interrupt table has line 122 as an external
  input, as on the X-T5.
- Register use: in a stock start the firmware writes the sensor's enable
  register to power on, proximity on and proximity interrupt on, sets the high
  threshold to 656 with a persistence of one sample, and then waits. It does
  not poll the sample. So the eye arrives as that interrupt, and nothing else.
- No field of the power controller's messages and no GPIO level carries the
  eye. The power controller model is not involved.

Before this, the X-E5 record wired the bus target without the interrupt. The
firmware programmed the sensor as above and the line never rose: no eye, ever.

### What the firmware does with it

Measured on stock X-E5 1.12 in the emulator (Unicorn, bars picture, setup
done, VIEW MODE at its default), with
`eye_sensor` set to `near` at 14.0 s and `away` at 22.0 s. All of it is read
from hardware state, none from firmware state:

| Observation                                                     | No eye (30 s) | Near at 14 s, away at 22 s           |
| --------------------------------------------------------------- | ------------- | ------------------------------------ |
| Display output mode (frames of the display controller's output) | 720x480       | 720x480, 1024x768, 720x480 again     |
| Serial transfers to the finder panel (select GPIO 12.10)        | 0             | 42                                   |
| Sensor after the run: high threshold, interrupt                 | 656, low      | 656, low (re-armed for the next eye) |

1024x768 is the output mode the firmware also uses when VIEW MODE is set to
EVF ONLY from the menu. In that mode the frames hold the finder's shooting
screen with live view over the whole frame; after the eye leaves they hold the
rear screen's again.

### Runs that never set the control

Nothing changes. The same stock start, 20 s under the exact execution policy,
with and without the interrupt wired: every core's instruction count is the
same and all 203 display frames are the same, bit for bit. The firmware does
not read the sensor's status or sample while it waits, so the two forms of
the sensor are indistinguishable to it until the line rises. Start-up is
therefore unchanged too.

Plan:

| Step | What                                                                                                                           | State                                          |
| ---- | ------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------- |
| E1   | Find the device and its wiring                                                                                                 | done                                           |
| E2   | Wire the interrupt and add the control to the X-E5 record; default `away`                                                      | done                                           |
| E3   | Timed actions and the run-time control API reach it (the shared switch panel; nothing X-E5-specific)                           | done                                           |
| E4   | Emulator check: eye near moves the stock output to the finder, eye away moves it back, seen at the display controller's output | done, by hand; no automated firmware run in CI |

Limits: emulator only. The two sample levels, the part number and the
interrupt line are not compared with a camera.
