# X-Pro2 5.11 emulator bring-up notes

Working notes for opening the Fujifilm X-Pro2 (X-Processor Pro) in the
native emulator: how a stock boot assembles, what the loader-start
application plan is, why the flash capture endpoint had to be declared, and
what the static-analysis record still lacks. Written against commit
`6b471d111` ("X-Pro2 5.11: declare the loader's flash capture endpoint",
branch `xpro2-capture-endpoint`; this branch stacks on it).

Everything here was established by running the emulator and reading the
implementation, not from upstream documentation.

## 1. How an X-Processor Pro camera opens

Four layers assemble a camera (crates/emulator-camera/README.md):

    catalog/soc/xpp          processor facts (cores, blocks, boot ROM behavior)
    catalog/bodies/xpro2     the body's hardware: device overrides, controls,
                             resting inputs (hardware.reset_inputs)
    catalog/firmware/xpro2/5.11   program facts: identity, start, located
                             addresses, generated records
    the camera description   the choices of one open: settings, cards, plan

Code path for a CLI `boot --camera`:

1. `emulator-camera/src/open.rs:plan` resolves the description: the body and
   firmware select a firmware, the firmware's run configuration
   (`configurations/emulator/xpro2-511/run.json`, overlays under
   `overlays/`) adds session defaults, and
   `emulator-boot::startup_path` picks the startup path. For `xpp` this is
   `StartupPath::Application`.
2. For the application path, `open.rs:681` refuses unless either the
   firmware has a generated application-startup record or the description
   names an `application_plan` file. X-Pro2 5.11 has neither in the catalog
   (see §7), so the plan must be supplied.
3. `emulator-boot/src/application.rs:open` reads the plan, hashes every
   image against its declared SHA-256, then `xpp_session`
   (`application.rs:1135`) calls `emulator-boot/src/xpp.rs::assemble` with
   the resolved configuration and builds the board
   (`emulator-xpp/src/board.rs::build_at_epoch`).
4. The assembly (`xpp.rs::nodes`, ~line 1200) turns the catalog's register
   maps plus the body's `reset_inputs` into device nodes: GPIO, clocks,
   reset gates, flash (+ its capture endpoint), SD hosts, timers, ADC,
   input-capture banks, and the rest.

## 2. The X-Pro2 5.11 update layout (FWUP0008.DAT)

Verified against `catalog/firmware/xpro2/5.11/`:

| Region | DAT offset | Encoding | Notes |
| --- | --- | --- | --- |
| NOR contents | 604 (0x25c) | inverted (XOR 0xff) | 64 MiB window at 0xf0000000 |
| Stage-2 loader | 131676 | inverted | 256 KiB, linked at 0, entry 0x100 |
| loader handoff block | - | - | at 0x1ac28, 1472 bytes (see body.json) |

The same layout is used by the other X-Processor Pro bodies (the GFX 50R
generator `scripts/emulator/gfx50r_application_plan.py` works from the same
offsets). Digest cross-checks that were run during bring-up:

- flash control (first 32 KiB): `c739fbee…` — matches
  `catalog/firmware/xpro2/5.11/flash.generated.json` `control.sha256`
- loader image: `77895318…` — matches
  `research/xpro2/data/resident-plan.json` (the PR #429 handoff)

## 3. The loader-start application plan

Two plan flavors exist for `xpp`:

**Kernel-entry** (what `application-startup.generated.json` encodes, see
`crates/catalog/src/application_startup.rs`): the images the stock loader
places, the entry registers per core, the loader's boot-information block,
and the NOR contents. The emulator *replaces* the loader with these facts:
it places the images, fills the handoff block, and starts each core at the
kernel entry. X-T20 2.11's catalog record is the format reference (entry
`Pc 0x57b80`, `Pstate 0xd3`, `R0/R1`, handoff at `0x9000000`).

**Loader-start** (the `plan.json` used here, after the GFX 50R script):
the emulator maps the NOR, places the loader image at 0, and starts core 0
at the loader entry (`0x100`) — the stock loader then runs and does its own
work. Fields:

```json
{
  "configuration_id": "xpro2-511",
  "flash": "flash.bin",
  "images": [{"address": 0, "file": "loader.bin", "sha256": "..."},
             {"address": 4194304, "file": "stub.bin", "sha256": "..."}],
  "board": {"kind": "xpp",
            "registers": [[["Pc", 256], ["Pstate", 211]],
                          [["Pc", 4194304], ["Pstate", 211]]]}
}
```

- `flash.bin` = `invert(DAT[604:])` padded with 0xff to 64 MiB.
- `loader.bin` = `invert(DAT[131676 : +256 KiB])`.
- `stub.bin` (24 bytes at 0x800000) is a core-1 delay loop:
  `ldr r0,[pc,#8]; subs r0,r0,#1; bne -8; ldr pc,[pc]` with a 2,000,000
  iteration delay before jumping to the loader entry. Core 0 clears the
  loader's BSS, which holds the boot handoff core 1 fills in (including the
  power-on cause); started together, core 0 wipes what core 1 just wrote and
  the firmware powers itself off at its boot-reason check. The delay is an
  assumption, not a measurement.

A scratch generator that builds all of this from the update file:
`~/.hermes/cache/scratch/xpro2-boot/xpro2_application_plan.py`
(adapted from the GFX 50R script; asserts the full X-Pro2 update SHA-256).

## 4. The flash capture endpoint

The stock loader's PL330 DMA program for the NOR reads stores two words into
the **channel-2 transmit register** of the input-capture bank at
`0xfff2f000` (`capture0`, channel 2, offset +0x04 → `0xfff2f044`), then
polls the channel status word and waits for the bank's status line. This is
the handshake `crates/emulator-xpp/src/capture.rs` models ("the startup
worker stores two words to the channel's transmit register through the
PL330, polls the channel's status word and waits for the bank's status
line").

- Without a declared endpoint, the transmit page is unmapped, and the boot
  dies at the first flash DMA handshake:
  `no physical bus memory at 0xfff2f044`.
- The declaration lives in the body's `hardware.reset_inputs.capture`
  (`crates/catalog-run-inputs/src/hardware_inputs.rs:1926`,
  `CaptureInputs { base, channel, irq, completion_ticks, timing, basis }`).
  `xpp.rs:1302` passes it into the flash device model; `board.rs:1748`
  builds `Channel2` from it, registers the CPU-visible bank window, and
  pushes the `Transmit` port (`capture.rs:47`, a `pl330::Source` matching
  exactly the channel's transmit word) into the DMA source list. `A transmit
  word only produces a completion when its pair arrives,
  completion_ticks after the second` — the completion raises the bank's IRQ.
- Declared values for the X-Pro2: base `0xfff2f000`, channel 2, IRQ 90,
  completion_ticks 145 (a bracketed stand-in, not measured; IRQ and base
  agree with the PR #429 research profiles).

**The overlap.** The X-Pro2 SoC also declares `capture0` as an
`input_capture` block (`catalog/soc/xpp/blocks/capture0.json`), and the
body overrides it with the 5-channel bank device — so the assembly used to
emit a generic idle-bank node (`xpp.rs:1250`, kind `input-capture`, window
0x1000) *and* the flash capture endpoint registered `Channel2` (window
0x100) over the same page:
`overlapping physical device range 0xfff2f000..0xfff2f100`. A declared
endpoint owns its bank page — `Channel2` answers every word of the page the
idle bank did (poll/ack/status) plus the transmit handshake — so the
assembly now skips the idle bank node on that page
(`xpp.rs:1250`, regression test
`xpp::tests::xpro2_capture_endpoint_supersedes_the_idle_bank`).

## 5. The catalog is compiled into every binary

`crates/catalog/build.rs` packs `catalog/` into `bundled_catalog.zst` and
`crates/catalog/src/reference.rs:3813` loads it with `include_bytes!`.
Editing `catalog/*.json` on disk changes nothing in an already-built tool
until a rebuild; `mise run catalog-format` only rewrites canonical form.
This cost a debugging round during bring-up: two identical boot faults after
a body.json edit, until the CLI was rebuilt.

## 6. Where the boot stands

With the plan, the declared endpoint, and the assembly fix, the catalog path
boots the stock X-Pro2 5.11 loader to a **strict, complete boot**:

- exit 0; receipt: `counts_as_boot: true`, `failure: null`,
  `unmodeled: []` — zero unmodeled accesses
- ~229 M instructions core 0 / ~257 M core 1 over 2.16 guest-seconds,
  8.2 s wall (dynarmic, exact policy)
- `--screenshot` writes the guest LCD (960x640 RGBA)

Scratch artifacts: `~/.hermes/cache/scratch/xpro2-boot/` —
`camera-plan.json` (description), `xpro2_application_plan.py`,
`out/{plan,flash,loader,stub}.*`, `receipt.json`, `lcd-plan.png`.

What is *not* proven: timed `--actions` inputs (the X-Pro2 has no located
`control-ids`/`control-links`, so there is no catalog contact wiring), and
the kernel-entry application-startup record (§7).

## 6b. Custom firmware PoC (2026-12-20)

The plan's image gate makes a modified firmware provable: the boot refuses any
image whose bytes differ from the plan's declared SHA-256, so a strict
receipt over a hash-declared custom image is a boot of that image. Measured
with the raw, uncompressed stage-2 loader (`loader.bin`, the mod pipeline's
`FFBOOT` vehicle):

- built `scripts/emulator/xpro2_application_plan.py` (the same script
  family as the GFX 50R generator) — the outputs reproduce the handoff
  digests byte-exact (`loader 77895318f4a15178…`, flash control
  `c739fbeed409df7e…`);
- authored a custom `loader.bin`: a four-byte `FMOD` marker at `0x38000`,
  inside the loader image's tail 64 KiB of `0xff` padding (the executed code
  lives far below), with the plan's `sha256` updated to the patched image;
- **the custom firmware boots strict**: `counts_as_boot: true`,
  `failure: null`, `unmodeled: []`, 2.16 guest-seconds — and execution is
  provably untouched: per-core instruction counts byte-identical to the
  stock run (`[0, 0]` delta) and the rendered LCD PNG byte-identical
  (`5630b53dd4373cb9…`);
- **the gate is live and verifies the right bytes**: the same custom
  `loader.bin` under the stock plan hash is refused before any guest
  instruction (`loader.bin differs from its declared SHA-256`), so the
  strict receipt above ran the patched image, not the stock one.

The resident main image inside `flash.bin` stays compressed (method4), so
a loader patch is the byte-provable simplified path; patching the resident
image means re-encoding, which is the mod pipeline's own step. Emulator
verification never qualifies installation (§8 of the mod runbook).

## 7. Static-analysis gaps (the bring-up record)

The generated status record (`catalog/progress/xpro2/5.11`) and the
generation registry (`catalog/generation.generated.json:5891`) both say
what is missing. Available: bulk, flash, memory-reservations, settings,
ui_setting_names, versions. Unavailable, with the registry's reasons:

| Table / locator | Reason given |
| --- | --- |
| `controls` (control-ids) | resolved on this branch: `catalog/firmware/xpro2/5.11/control-ids.generated.json` + bindings + `control-links.json` all resolve (CI regen flips the registry) |
| `first-start` | no first-start record |
| `state` | resolved: the corpus locator (`a4635827f`) establishes the XPP extent — 32 KiB at 0xFFF00000, constant; sequential reads stop at 0xFFF08000 — and `catalog/firmware/xpro2/5.11/state.generated.json` carries the region (CI regen flips the registry) |
| `service` | no service-workflow locator for X-Processor Pro (family-wide) |
| `card-files` | no stock card-call mechanism for this processor (family-wide) |
| `facts` locators | ui_mode/ui_modes/remote_menu (`ui_hdmi_allowed_in_current_mode`, candidate `0xabbc3c`); menu_cursor (`menu_cursor_set_node`); ff80_limits (`usb_service_debug_dispatch`); usb_normal_ids (factory reader `0xb95938` lacks a bounded flash base); app80 (mailbox offset check); service_entry; debug_enable (63 candidates, none verified); service_exit.jig_deinit_link; framebuffer (needs runtime scanout) |

The kernel-entry facts for a real `application-startup.generated.json` are
already located in `catalog/bodies/xpro2/body.json`: stage 2 at `0x178`
passes the handoff block at `0x1ac28` (1472 bytes, power-on cause `+0x140`,
ten converted ADC samples from `+0x188`); kernel `0x58b54` copies `0x5c0`
bytes to `0x7f3dc`. X-T20 2.11's record is the format reference.

The machinery for all of this is `fujimod-corpus` (`crates/corpus`): the
`Index`/families API (exposed as `fujimod.corpus` in Python) that matches
functions across firmwares by normalized code, call sites and strings, so
located facts from one body seed candidates in another. X-T20 2.11 and
X-T2 4.41 (both 34/34 facts located) are the family references; their
updates are fetched and hash-verified under
`/var/home/night/Tools/tmp/fujimod-firmware-library/` for the corpus pass.

## 8. Next steps

1. Corpus pass: build the function `Index` over the X-T20, X-T2 and X-Pro2
   units; let the families seed the X-Pro2; work the locator list.
2. `control-ids` + `control-links` — unlocks timed `--actions` input on the
   booted camera (and the `menu` emulator milestone).
3. Kernel-entry `application-startup.generated.json` from the located facts
   (§7) — removes the scratch plan, and `catalog_plans`'s `Gap(PLAN)` entry
   for `xpro2-511` goes away with it.
4. Then the stale four (bulk, flash reader, state, settings) re-verify
   against the current catalog understanding.