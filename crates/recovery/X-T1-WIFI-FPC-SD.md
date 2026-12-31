# X-T1 SD boot recovery

How to bring back an X-T1 that no longer starts, by booting it from an SD card.
**This page is for the X-T1 only.**

The boot ROM can start the camera from a card, but it only looks at one SD port,
**SD0**. On the X-T1 that port is not the card slot: the UHS-II slot sits behind
a separate card controller, and SD0 goes to the **Wi-Fi module's 19-pin
connector**. A card in the slot therefore never boots the camera. A microSD
socket wired to the main-board side of the Wi-Fi connector does.

We recovered one X-T1 this way on 2026-12-24. A bad modified firmware had left it
with no LED and no jig mode. It booted stock 5.52 from the card, then installed
the official 5.52 update from its own slot. Read
[what was tested](#what-was-tested) before you rely on this.

## Pinout

![The 19 contacts in two rows, odd numbers above even, and the main-board test points they reach](x-t1-wifi-fpc.png)

Check that you count from the right end first. With power on, contacts 8, 18 and
19 carry 3.3 V. With the battery out, 12, 14 and 17 are connected to ground.

| Contact    | Signal                                                                         | microSD pin |
| ---------- | ------------------------------------------------------------------------------ | ----------- |
| 1, 3       | GND                                                                            |             |
| 2          | Fn1 button, pressed = low                                                      |             |
| 4          | LED on the Wi-Fi module                                                        |             |
| 5, 6       | Speaker                                                                        |             |
| 7          | Wi-Fi control. Reads as ground while the camera is on, but **is not a ground** |             |
| 8, 18, 19  | 3.3 V from the camera (VCC). Use it for measuring only                         |             |
| 9          | CMD                                                                            | 3           |
| 10         | DAT0                                                                           | 7           |
| 11         | DAT1                                                                           | 8           |
| 12, 14, 17 | GND                                                                            | 6           |
| 13         | CLK                                                                            | 5           |
| 15         | DAT3                                                                           | 2           |
| 16         | DAT2                                                                           | 1           |

We found the SD pins by recording the boot ROM's traffic and fixing the wiring
until every read had a valid checksum (CRC) on DAT0 and DAT2.

**All four data lines matter.** With two of them swapped, the card still answers,
and even the first, mostly empty sector can read correctly. The boot then fails
later.

## Wiring

**Take the battery out before you connect or disconnect anything**, and unplug the
Wi-Fi module, because it shares these lines. Then:

| Part                   | What to use                                                                                                                                   |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| **Wires**              | 1-2 cm from the test points to the socket, with ground next to CLK. 10 cm wires failed.                                                       |
| **CLK**                | 47 ohm in series, at the main-board end                                                                                                       |
| **CMD, DAT0-3**        | 10 kohm from each line to the card's 3.3 V                                                                                                    |
| **Card power** (pin 4) | A **separate 3.3 V supply** that shares ground with the camera. We used an RP2040 board. Powering the card from contact 8 caused read errors. |

It helps to watch CLK with a frequency counter, since its speed shows how far the
boot got: about **0.39 MHz** while the ROM sets up the card, **20 MHz** while it
reads `ffsys.bin`, then **11.8 MHz**. Connect that one probe only. Three or four
probes on CLK, CMD and DAT broke reads at 47 MHz.

## Starting

1. Format the microSD card as FAT32 and copy the files built by
   `sd-card-recovery-build xt1-552`.
2. Set the power switch to **OFF**. Connect contact 2 (Fn1) to ground and hold
   **AE-L**.
3. Insert the battery. The ROM checks both buttons at this moment, not when you
   move the switch.
4. When the green LED starts to blink, release AE-L and turn the switch **ON**.
   The camera starts after about 40 seconds.

The camera now runs from the card. To repair it for good, install the official
update:

1. Charge the battery fully.
2. Put `FWUP0005.DAT` on a card for the camera's **own slot**. Format that card in
   a camera: a 2 GB card formatted as FAT32 on a computer gave "card not
   initialized", while FAT16 worked.
3. Start from the microSD card again, but hold **DISP/BACK** while you turn the
   switch ON, until the update screen appears.
4. Afterwards, remove the microSD card and the connections to Fn1 and AE-L. Start
   the camera normally several times before you remove the wires.

## The first stage

`ffboot.bin` is a small loader (1 KB). It loads the firmware image, which is in
`ffmain.bin`.

The ROM could load the image itself, but it handles errors badly: one failed
32 KiB read makes it **start the 30 MB file over**, and after three failures it
powers off. The loader resets the SD controller and **retries only the failed
block**. If that does not help, it sets the card up again at a lower speed. Before
it starts the image, it checks the size and CRC-32.

It **never writes flash**, only RAM, the SD controller and the LED pins. The LED
shows what it is doing:

| LED                    | Meaning                                                         |
| ---------------------- | --------------------------------------------------------------- |
| Green, blinking        | Loading. The LED changes every 256 KiB                          |
| Green, steady          | Checking the image, then starting it                            |
| Red, 1 blink, repeated | `ffmain.bin` could not be opened                                |
| Red, 2 blinks          | `ffmain.bin` is empty or larger than 64 MiB                     |
| Red, 3 blinks          | One block failed 49 times                                       |
| Red, 8 blinks          | Wrong size or CRC-32. Copy all files again, from the same build |

The source is in [`loaders/xt1-first-stage`](loaders/xt1-first-stage). To rebuild
the checked-in binary, run `TC=arm-none-eabi- ./build.sh` there. We used GCC
16.1.0.

## Problems and causes

These can still happen, and depend on your card and wiring:

| What you see                                          | Cause and fix                                                                                                                                  |
| ----------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| CLK at 0.39 MHz for **about 1 second**, then nothing  | The card answered too slowly: the ROM waits only 0.12 s (ACMD41). Try again, or use another card.                                              |
| CLK at 0.39 MHz for **about 5 seconds**, then nothing | The card is stuck. Its separate supply keeps it on even without the battery. Remove the battery, the 3.3 V supply and the card for 30 seconds. |
| A short burst at **20 MHz**, then 0.39 MHz again      | A data line is loose or swapped.                                                                                                               |
| The **screen flickers** on a half-assembled camera    | Something covers the viewfinder's eye sensor. Press VIEW MODE until only the LCD is used.                                                      |

These are fixed in the current X-T1 card. They explain why it differs from the
stock files:

| What we saw                                      | Cause and fix                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| ------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Reading fails within **half a second at 47 MHz** | The card is only allowed 25 MHz, because the ROM never switches it to high speed (CMD6). The stock header (`+0x33c`) turns the clock divider off. We divide by 4, to 11.8 MHz. Dividing by 2 gives 23.6 MHz, which is also allowed, but it leaves little margin for hand-soldered wires and we did not try it. At 11.8 MHz the 30 MB image loads in about 22 seconds. A small file, such as the green LED card, can still get through by luck. |
| **Power drops** right after loading              | The firmware asks the power chip why it was started (`0x0086f560`) and turns itself off after a battery insertion (code `0x92` here). We report the power switch instead.                                                                                                                                                                                                                                                                      |
| **Green LED stays on, no screen**                | The startup lamp code at `0x00101000` is in memory that the kernel clears at boot (`0x000f26a0..0x00112694`, cleared by `0x000d1358`). The firmware jumped there later and hung. We keep only the lamp's first step, which runs before the kernel.                                                                                                                                                                                             |

## What was tested

**One camera**, with firmware 5.52. The three files built here are byte for byte
the ones that booted it several times and that it was updated from.

We also ran these files on the real boot ROM in an emulator. The image loads even
with injected SD errors, and the loader stops if `ffmain.bin` is missing or
damaged.

**Not tested:** we have not seen the red blinks on a camera, and we did not back up
the camera's own data in flash before the update.
