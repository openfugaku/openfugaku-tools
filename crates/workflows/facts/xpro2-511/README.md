# X-Pro2 5.11: memory capture in service mode

Facts and a runner to read the X-Pro2's RAM through the service session
(`04cb:ff80`), so the facts a full `service-workflow.generated.json` still lacks
(configuration RAM view address, state words, callback table, output state; issue
321 lists the same gaps for the X-T2) can be located in a real dump.

The only camera write is one configuration **RAM** byte, `0xF7` (the debug gate),
and only if it reads 0. It is lost when the battery is removed. The reset guard
(`0xA3`), stored settings, flash, callbacks and the USB output state are never
touched, and no exit, reset or power command is sent. This is the
`service_capture` workflow, not Dev Tools' "Dump memory", which also arms the reset
guard and needs the facts this capture exists to find.

## Files

| File                                    | Written by                                                                                                                                                                                  |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `service-capture.inputs.json`           | by hand: identity and entry the camera reports, the gate, the anchors, and where each came from (`basis`)                                                                                   |
| `service-capture.generated.json`        | `scripts/locators/xpp_service_capture.py`                                                                                                                                                   |
| `service-capture-ranges.generated.json` | the same script: the memory the update itself lays out                                                                                                                                      |
| `service-capture-reads.json`            | by hand: which of those ranges the camera read completely, and where a read stopped; `scripts/locators/xpp_state.py` keeps only these in `catalog/firmware/xpro2/5.11/state.generated.json` |

Regenerate (or `--check`) with the X-Pro2 5.11 update `FWUP0008.DAT`
(SHA-256 `6f9792e5…61dc54d`) and `fujimod-decompress`
(`cargo build --release -p fujimod-firmware`):

```sh
python3 scripts/locators/xpp_service_capture.py \
  crates/workflows/facts/xpro2-511/service-capture.inputs.json FWUP0008.DAT \
  crates/workflows/facts/xpro2-511 [--check]
```

## Build and run (macOS)

```sh
cargo build --release -p fujimod-workflows --features service-capture \
  --example service_capture_run
R=target/release/examples/service_capture_run
F=crates/workflows/facts/xpro2-511

# 1. Offline review: no device is opened. Prints the plan and the ranges.
$R $F/service-capture.generated.json $F/service-capture-ranges.generated.json /tmp/x --group runtime

# 2. Live. Camera in service mode (focus stick up + shutter fully pressed at
#    power-on), connected by USB, no other tool holding it.
$R $F/service-capture.generated.json $F/service-capture-ranges.generated.json \
  ~/xpro2-dump --group runtime --execute --allow-ram-gate-write
```

`--group runtime` reads the configuration mirror and the zero-filled data of every
loaded image (16.5 MB: where state words, slots and callback tables live). `--group
image` reads the loaded images themselves (23 MB), which the update already
contains: it is only worth it to see what the running camera changed. `--only
bss-5,configuration-mirror` picks ranges by name. Each range goes to `NAME.bin`;
`manifest.json` lists the address, size, SHA-256 and seconds of every finished one.
The first failure stops the run; nothing is retried.

**Afterwards, always:** remove the battery, disconnect USB, reinsert the battery.
Exit from service mode is only by battery removal.

## Full-size test against the emulator

`service_capture_emulated` runs the same capture loop as the real runner (it is the
same source file) against a modelled service camera whose memory is a snapshot of the
`xpro2` emulator at REC. It exercises the whole host side at full size: ff80 framing,
the gate write, the code checks, every read, the files and the manifest.

```sh
cargo run --release -p fujimod-workflows --features service-capture --example service_capture_emulated -- \
  $F/service-capture.generated.json $F/service-capture-ranges.generated.json MEMORY_DIR /tmp/emu-dump
```

`MEMORY_DIR` holds one `NAME.bin` per range, cut from an emulator snapshot (a local
step: the snapshot is not in git). `--camera gate-ignored` and `--camera stall=0xADDR`
model a camera that keeps the gate closed or hangs on a read.

Result with all 14 ranges (39.9 MB): 160 801 memory reads of at most 248 bytes, 14
device-info pairs, 15 configuration reads and exactly one write (`RAM[0xf7] <- 1`); every
dumped range is identical to the emulator's memory; the camera model recorded no unmapped
read and no oversized read. With the gate ignored, the run writes once, sees the mismatch and
stops. With a hung read it stops at the first timeout and keeps the finished ranges.

This does **not** test the camera. The model is written from the disassembly and from
your camera's log (reads of 256 bytes served, memory reads refused while the gate is
closed); the emulator has no USB, so the service session itself is still unproven.

## What is and is not established

Established from the update (the generator refuses if an anchor's instructions
differ): the configuration reader `0xb94684` loads the mirror pointer from
`0xea7eb8`; the mirror is `0x2668000`, `0x420000` bytes (the routine at `0xb94e0c` stores it and then clears that many bytes; the configuration capacity your camera reported in its log is the same); the
CMD dispatcher `0xadf3c8` refuses while configuration byte `0xF7` is 0 and calls
through the slots `0xe82144` and `0xe82140`. Every range lies inside an image,
its zero-filled data or the mirror, all memory the firmware owns after boot.

Corroborated in the emulator at REC (`xpro2` 5.11, 14 s guest): the two code
checks read back equal to the update; `[0xea7eb8] = 0x2668000`; the mirror holds
`0xAA55` at `0x202`, `02 45` at `0x204`, 0 at `0xF7`; every loaded image is in RAM
where the update puts it.

## On a real X-Pro2 (2026-12-20)

The same capture loop, built to wasm, ran over WebUSB from Chrome on a Mac
against a physical X-Pro2 5.11 in service mode (`04cb:ff80`):

- The gate write, the code checks and 248-byte reads all passed.
- These ranges read completely, each matching the SHA-256 in its manifest:
  `configuration-mirror` (45 s), `bss-0`, `bss-3`, `bss-4`, `bss-6` (69 s), and
  `bss-5` from `0xe34000` up to `0xfe6000` (`0x1b2000` bytes). Throughput was
  about 100 KB/s.
- **The read at `0xfe6000`, inside `bss-5`, never completed.** The USB transfer
  timed out and the camera stopped answering until its battery was removed. The
  whole of `bss-5` is therefore not mapped on the camera. The run that avoided
  that page completed. The rest of `bss-5` (`0xfe6000`-`0x1263000`) was not probed.
- `[0xea7eb8] = 0x2668000`, as in the emulator. The mirror holds `0xAA55` at
  `0x202` and `02 45` at `0x204`; `0xF7` reads 1 after the gate write; the reset
  guard `0xA3` reads 0, untouched.
- The slots `0xe82144` and `0xe82140` read **0** in service mode too, after the
  service session opened. So the console or USB initialization does not fill
  them by the time the session opens.

The dumps contain the body's identity and stay with the owner, outside the
repository.

Not established:

- **Service entry.** The chord, `04cb:ff80`, the product and version strings and
  `0xF7 = 0` come from a physical X-Pro2 5.11. The application-profile emulator
  now enumerates USB, but holding the chord still boots to REC and enumerates
  as `04cb:02cb`. The descriptor path that returns `0xff80` is identified in
  `research/xpro2/usb-service-entry.md`; the boot condition that selects it is
  not.
- **Whether 256-byte reads work**, as on the X-T2. 248 bytes work on the X-Pro2.
- **Where the unmapped part of `bss-5` ends**, and whether any other range has
  unmapped pages: `image-*` and `overlay-bank` were not read. A read of an
  unmapped address hangs the session; remove the battery if that happens.
- **What fills the slots `0xe82144`/`0xe82140`.** They are zero at REC in the
  emulator and in service mode on the camera.
