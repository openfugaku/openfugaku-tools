# X-Pro2 5.11 static analysis: the key-scanner corpus pass

Working notes for the first static-analysis step on the Fujifilm X-Pro2
(X-Processor Pro): building a cross-firmware function corpus from the
catalog-verified updates, and using it to locate the X-Pro2 5.11
`control-ids` key-scanner facts by family matching against the sibling
firmwares X-T20 2.11 and X-T2 4.41. Written against commit `6969babe8`
("scripts/corpus: build a family index from catalog-verified updates",
branch `xpro2-capture-endpoint`).

Everything here was established by decoding the three updates through the
repo's own firmware binding and corpus index, not from upstream
documentation.

## 1. Why a corpus, and which firmwares

`catalog/firmware/xpro2/5.11/` holds bulk/flash/settings/state records but
none of the control documents (`control-ids`, `control-links`, …). The
X-T20 2.11 and X-T2 4.41 records are complete, and all three bodies sit on
the same `xpp` SoC (`catalog/soc/xpp/soc.json`: gfx50r, x100f, xe3, xh1,
xpro2, xt20, xt2) — same instruction set, same peripheral map, largely
shared vendor code. A cross-firmware function index turns "the X-T20's
located facts" into "the X-Pro2's located facts" through family matching.

`scripts/corpus/build_family_index.py` builds that index:

    uv run --locked python scripts/corpus/build_family_index.py \
        --library $FUJIMOD_FIRMWARE_LIBRARY \
        --update xpro2-511=firmware/FWUP0008.DAT \
        xt20-211 xt2-441 xpro2-511

Each firmware decodes through its recovery recipe
(`catalog/recovery/recipes.generated.json`) after its update file is checked
against the recipe's SHA-256. Function boundaries come from an A32 word
sweep (BL/BLX targets plus `STMDB sp!, {…lr}` prologue sites); only
sections whose BL targets stay at least half in-image are indexed as code.
Data sections float near two percent and index no functions.

Verified output: 152,184 functions over 92,966 families —
xpro2-511 49,607 / xt2-441 51,932 / xt20-211 50,645.

## 2. The scanner family

The X-T20's `control-ids.generated.json` names the facts to propagate:

- `scanner` — table at 0xf79c68, 79 rows, 28-byte stride, 7 words per row;
  word0 is the physical key id, the reader consumes a stable byte at offset
  21 (0x15) of each row (value 1 pressed, 0 released)
- `scanner.lookup` @ 0xc8bb64 — maps a key id to its row index
- `input_readers.scanner.routine` @ 0xc8e5bc — 64-byte routine: call the
  lookup, return the stable byte's press state

Family matching (seeded from the X-T20 record, candidates into xpro2-511):

| Routine | xt20-211 | xt2-441 | xpro2-511 | Grade |
| --- | --- | --- | --- | --- |
| scanner lookup | 0xc8bb64 | 0xc97d40 | 0xb46d90 | call-site |
| scanner reader | 0xc8e5bc | 0xc9?? | 0xb495a0 | identical |

The three lookups are byte-identical except two immediate pairs: the
`movw/movt` table base and the loop bound `cmp r2, #N`:

| Firmware | table base | `cmp r2, #` | scanner count |
| --- | --- | --- | --- |
| xt20-211 | 0xf79c68 | 0x4f | 79 |
| xt2-441 | 0xfa4d00 | 0x82 | 130 |
| xpro2-511 | 0xe29a98 | 0x67 | **103** |

The count is the loop bound, so the X-Pro2's count is located with the same
evidence as the X-T20's. The reader routines (`input_readers.scanner`) are
byte-identical modulo the table-base pair and one BL offset: same
`ldrb r5, [row, #0x15]`, same `cmp r5, #1` press test, 16 instructions,
64 bytes.

## 3. Located X-Pro2 5.11 key-scanner facts

Cross-checked against both references and the decode:

- `scanner.base` = 0xe29a98 (14850712) — the value every dispatch
  `movw/movt` pair loads
- `scanner.count` = 103 — `cmp r2, #0x67` in the family-5546 lookup
- `scanner.stride` = 28 — the lookup's `add r3, r3, #28` row advance, and
  the 7-word row structure matches the X-T20 row-for-row
- `scanner.lookup` = 0xb46d90 (11824528)
- `scanner.sha256` =
  `bf032b2f45f75186bf1fdebe1b501883ed3b77cb02118b9239dd416e397edaf` —
  SHA-256 of the first count*stride bytes, the same extent rule the X-T20
  (79*28) and X-T2 (130*28) records use
- `input_readers.scanner.routine` = 0xb495a0 (11834784), size 64, SHA-256
  `89c2b0ba69bfe72c9849615220c87335e7496492c6a9850092b25abd10acc8d6`
- `input_readers.scanner` semantics carry over unchanged:
  `stable_offset` 21, `stable_width` 1, `pressed_value` 1,
  `released_value` 0
- `input_readers.calibration` = null, as in both references

Key ids 2..127 with gaps (103 keys: 2-14, 20-31, 34, 37, 39-45, 51, 59-127),
so the X-Pro2 has ~30% more scan inputs than the X-T20 — the hybrid
viewfinder's extra switches.

## 4. The event translation: found — a compiled switch, not a table

The X-T20 record's `event_translation` (0xec6e10) maps physical keys to UI
events: 6-byte rows `[key u16][event u16][flags u16]`, flags ∈ {0, 1},
terminated by an all-zero row, and its `sha256` covers **rows + one
terminator row** (xt20: 167*6 = 1002 bytes; xt2: 163*6 = 978 — the extent
rule differs from the scanner's, which excludes its trailing data).

The X-Pro2 counterpart did not propagate, and the reason is now known:

- the two X-T20 readers of the event table (families 75499, 52380) nominate
  **no** xpro2-511 candidates at any grade, nor from X-T2 — the event
  dispatch code is generation-specific
- content search is dead: only 45 (key, event, flags) triples are stable
  across both references, and none of them cluster in the X-Pro2 image
- an all-alignment structure scan over every X-Pro2 unit (rows with key ≤
  255, flags ∈ {0, 1}, events drawn from the family event universe) finds
  one 27-row run at 0xd7fc89 — nothing references it from code

**The X-Pro2 compiles the translation as a jump-table switch.** The input
pipeline, walked from the dispatch to the UI:

| Stage | Address | Role |
| --- | --- | --- |
| poll loop | 0xb4859c (family 5573) | walks all 103 rows, splits on the row's kind byte (offset 9) and word1 flags |
| row handler | 0xb47224 (family 5551) | debounce (bytes +0x14/+0x16..+0x18), then `post(word0, state)` |
| shutter interlock | 0xb46ea0 (family 5549) | the word1-bit-8 debounced path; posts (key, state) plus a synthetic 0x12 "virtual full-press" id. Its hardcoded ids 0x39/0x83 miss the stock table (the lookup returns −1), and no stock row sets word1 bit 8 — dead code for the stock configuration |
| queue post | 0xb46e5c (family 5548) | appends `(id, state)` pairs to the ring at 0xe87988, index at 0xe87ad4 |
| drainer | 0xb47de8 (family 5563) | drains the queue into the processor, clears the index |
| processor | 0xb47d2c (family 5561) | special-cases ids 3, 0x81, 0xb, 8; forwards to the trampoline |
| trampoline | 0xb47ca4 (family 5560) | one-shot wake `cb(1,1)` gated by 0xe87a7c, then `cb(key, state)` through the callback cell at 0xe87acc |
| handler | 0xae11b8 | the registered callback: calls the translator, drops the result on the 0x2047 sentinel, else posts the event via 0xbbbfec |
| **translator** | **0xae08c0 (family 3404)** | **the switch: `sub r3, r0, #2; cmp r3, #0x7e; ldrls pc, [pc, r3, lsl #2]`** |

The callback registration chain: boot init 0xbbce64 loads 0xae11b8 into r0
and calls the registrar 0xb489d8, which stores it into 0xe87acc.

The switch: a 127-entry jump table at 0xae08d8 covers keys 2..0x80. Every
case is `mov/movw r4, #event; b 0xae1118`; keys 17, 18 and 19 share the
default case, which loads the **no-event sentinel 0x2047**. The shared tail
0xae1118 adds `| 0x800` for a release (state 0) and `| 0x400` for state 2
before returning. Two extra behaviors live in the band cases:

- keys 88..105 (`→ 0x301b..0x302c`) and 106..128 (`→ 0x5017..0x502d`)
  first store `1` into 0xe829e8 / 0xe829e9
- keys 106..128 return through 0xae117c, which suppresses a repeat event
  equal to the cached last event at 0xe22782 (equal → forced sentinel)
- the sentinel tail 0xae1144 special-cases keys 2 and 3 (press) into direct
  `0xba5d48(0x2f000000 / 0x2f010000)` calls

Extracted mapping (walks 29-31 of the scratch round log): 124 real rows,
keys 2..128 minus the three sentinel keys. Cross-validation against the
X-T20: **34 keys map to the same event at the same physical key** (2→7,
3→8, 8→6, 9→10, 13→48, 14→49, 20→1, 24..27→2..5, 41..43→23..25, …), the
shutter-speed band 68..86 reproduces the X-T20's 70..89 band shifted by two
key ids, and the ISO band 106..128 reproduces the X-T20's 108..140 range on
the same event values. The event vocabulary is the family's; only the
physical-key numbering is body-specific.

### 4.1 Representing a switch in the record — resolved

`EventTranslation` is now an untagged enum: the table shape (`EventTable`,
unchanged, all existing records load as before) and a new `EventSwitch`
carrying the translator routine identity (`AddressIdentity`), the jump-table
extent (`EventJumpTable`), and the same semantic rows. `ui_event` reads the
rows of either shape; validation checks both SHA-256s of a switch. The
schemas and the generated Python catalog types are regenerated. Located
identities (verified byte-for-byte):

- translator routine 0xae08c0..0xae11b8 (2296 bytes),
  sha256 `6d123afb0b0dae3e43e1e5d44fb4b5e32def7cd739b19f00c79df3993eb5727b`
- jump table 0xae08d8, 127 entries × 4 bytes (508 bytes, no terminator),
  sha256 `b9d35dd1238b9d3df4c5488f67745cb38c0539b640cdf29ee50936e8bbd2a520`

## 5. Deliverables and artifacts

- `catalog/firmware/xpro2/5.11/control-ids.generated.json` — the drafted
  record: the scanner (§3), the reader, the switch translation, 260 debug
  commands, 103 inputs (one per scanner row, 0 undelivered), validated by
  `xpro2_control_ids_translate_through_a_compiled_switch_and_validate`
  (crates/catalog-schemas/tests/catalog_schemas.rs)
- `scripts/corpus/build_family_index.py` — the committed, generic builder
  (recipe-driven decode, SHA-256 gate, A32 sweep, index build, optional
  store save)
- scratch (session-local): the built store (`corpus.sqlite`, loads via
  `fujimod.corpus.Index.open`), the walk scripts that produced the facts
  above, and `make_control_ids.py` — the generator that produced the record
  from the located identities
- this document

### 5.1 The debug vocabulary — located

The X-Pro2 keeps the EXR-era transport vocabulary: a 260-entry table at
[0x17df6d0, 0x17e0710), 16 bytes per command — NUL-padded name at +0, event
u16 LE at +12 — terminated by an empty 0xFFFF slot. (A second table follows
at 0x17e0710: OFF/ON and media/error commands, then a motor-command band
with 0xb001+ events — different dispatch, not part of this vocabulary.)

Cross-validation against the X-T20: every one of the 260 names appears in
the X-T20's 264-entry vocabulary (the four extras are its auto-mode lever:
RL_AUTO/RL_MANUAL, plus DRV-MOV and MET_CN), 181 (name, event) pairs are
identical, and the remainder keep their meanings on the X-Pro2's own event
numbering — e.g. EXE_M=1, POWER=6, but BARR_OP=8250 (0x203a), which is
exactly the switch's event for key 15. The transport injects the same UI
events the scanner's switch produces.

### 5.2 The witness bounds — derived and verified

The scanner witness fields follow one uniform rule, verified with zero
violations against both references (X-T20 2.11, X-T2 4.41):

- `input_kind` = `kind_(byte 9 of word 2)` — the stock table uses kinds
  0, 1, 2, 4 and 5; the poll loop skips kind-3 rows and gates kind-4 (the
  shutter pair) on the stable byte
- `source` = word 3
- `lower` = word 4 & 0xFFFF, `upper` = word 4 >> 16

### 5.3 The bindings — wired

`catalog/bodies/xpro2/controls.json` binds the controls to the transport
vocabulary, and the record claims the inputs those bindings name (the
wiring resolves a binding's name against the claimed inputs):

- Buttons press their transport commands: EXE_M (menu/OK), K_Q, K_PLAY,
  DELETE, DISP_B, VIEW (view mode), FUNCTION (the Fn1 default: movie
  record), FUNCTION2 (the Fn2 default: bright frame), AE-LOCK, AF-LOCK
- The shutter stages bind S1/S2 through transport inputs (debug-7 /
  debug-8); the kind_4 pair (keys 2/3, press-depth gated) stays
  physical, mirroring the X-T20 2.11 and X-T2 4.41 records
- The focus stick is a pad: four tilt directions (8DIR_U/D/L/R) plus the
  center press (8DIR_PUSH). The selector is a pad of four buttons
  (UP/DOWN/LEFT/RIGHT — DRIVE up, film simulation Fn4 left, white balance
  Fn5 right, AF mode Fn6 down). A pad direction resolves against a
  "{control}.{direction}" claim; the center press against the control
- The command dials press their scanned buttons (front: CMD_PUSH, key 31;
  rear: CMD2_PUSH, key 34) and step through transport-only inputs (front:
  CMD_LEFT/CMD_RIGHT; rear: CMD2_L/CMD2_R) — the rotary-encoder path is
  outside the key scanner, so the steps carry no rows. The CMD/CMD2
  assignment follows the X-T20/X-T2 record convention and is worth
  pinning with runtime evidence once the emulator runs
- The dials and the focus-mode selector select their positions through the
  same vocabulary: exposure compensation (8 positions: ±1/±2/±3 and C),
  shutter speed (17: B/T/A and the marked speeds), sensitivity (22: A
  plus the 1/3-stop ISO ladder and H/L), and MF_AF_A/C/M

77 of the 109 inputs are claimed. Unbound, mirroring the family: the
power switch and viewfinder selector (the lever's positions share one
event — 33 EVF_OVF at key 44), the diopter control and the latches
(optical/mechanical), and the metering button (its transport command is
not located; Fn3 default). Unclaimed rows: the third-stop EV/ISO ladder
steps no dial position selects, the door/card senses (events 11, 13,
14, 46, 48, 49), the 'AE' (39) and 'ND' (8257) events, POWER (row-32),
and the duplicate S1/S2 pairs (keys 4-7, kind_5).

### 5.4 The control links — the electrical layer — wired

The scanner row's mode word (w1) selects its read path in the poll loop
(family-5556 at 0xb475fc): kind_1 rows are ADC-threshold bands (a
per-row threshold in the u16 array at 0xe87968 indexed by the row's
`source`, window-checked against the ADC data registers 0x37f2/0x37f0
and 0x37de/0x37dc), kind_2 rows read GPIO directly (their `source` is
the pin register's address, `(bank << 16) | pin`), kind_5 rows name
6-instruction MMIO reader thunks (the focus selector's state byte
0xe87ab4, the speed and ISO dial value registers 0xe29a8c and
0xe29a94, the halfword threshold at 0xe8796e), and the kind_4 shutter
pair is gated on the stable and raw bytes.

`catalog/firmware/xpro2/5.11/control-links.json` links the statically
expressible rows — 24 entries: 18 kind_1 ADC bands (the button ladder
and the selector on channel 3, the exposure dial on channel 7, one
configuration_u16 interval per row) and 6 kind_2 GPIO contacts (view
mode 0-15, AE-L 1-7, the front dial press 0-13, movie record 0-14, the
rear dial press 2-2, bright frame 2-4, active low — the POWER thunk's
`eor r0, r0, #1` inverts its bit, matching the family convention).
The body declares the ten connections
(`catalog/bodies/xpro2/body.json`). The kind_5 rows stay unlinked, as
on the X-T20.

The poll gate (family 5556 at 0xb475fc) does not read the raw
contacts: its first half classifies a row by the mode word (bit 4:
threshold-array window against the ADC registers 0x37f2/0x37f0; bit 6:
the same against 0x37de/0x37dc; bits 7 and 10: single-register
windows), and its second half walks the scanner rows themselves
(28-byte entries at the table base 0xe29a98) comparing a row's key
against the stable bytes of the rows sharing its mode class. The raw
reads happen in the reader (family 5557 at 0xb47918), which dispatches
on the kind byte: kind_2 and kind_3/4 rows call the GPIO helper
0xb0c294 — `(bank[source >> 16] >> (source & 0xFFFF)) & 1` — and
compare it against an expected level from the row bounds (kind_2: the
upper bound at +0x12; the pair: the lower bound at +0x10, with lower =
1 the resting level, so a press pulls the pin low), kind_1 rows read
the two ADC window registers named by their bounds (0x381C/0x381E and
kin) and compare them against the calibrated threshold at
0xe87968[source << 1], and kind_5 rows call their thunk.

The kind_4 pair (rows 4 and 5, keys 2 and 3) therefore reads GPIO bank
0 pins 0 and 1 — the same contacts as the X-T20's shutter — and the
links claim both rows for the shutter button with those contacts,
active low. The transport inputs keep the stage bindings, and the
wiring prefers the pair's electrical, so `--actions` drives the real
contacts. 26 of the 109 inputs are linked; only the kind_5 rows remain
unlinked, as on the X-T20.

### 5.5 The UI-mode family (`ui_mode`, `ui_modes`, `remote_menu`)

The registry's `ui_hdmi_allowed_in_current_mode` locator matches the
HDMI-allowed-in-current-mode predicate by family. Family 2590 has one
member per firmware: 0xabbc3c on the X-Pro2 (19 instructions), with
the verified twins 0xbf02d8 (X-T20) and 0xbf7b0c (X-T2), both 22
instructions.

The twins load the current mode from a base-plus-offset byte in the
global state struct — X-T20: `0x11c70e0 + 0x7f64`; X-T2:
`0x120d8a0 + 0xb1d0` — allow modes {3, 5, 4, 6} (the `and
mode, #0xfd; cmp #4` pair covers 4 and 6), then load a pointer from the
literal pool and clear the answer while its object's byte
(X-T20 +0xd3, X-T2 +0x47) reads 1: the HDMI-forbidden flag, reached
through a pc-relative indirect load.

The X-Pro2 member differs in exactly the ways the locator names. It
keeps both bytes in the same global state struct — mode at
`0x109ce20 + 0xb19c`, forbidden flag at `0x109ce20 + 0xb519`, both
loaded with direct `movw`/`movt` pairs — so the pc-relative
current-mode load the locator expects never appears, and the
HDMI-forbidden check runs before the mode test. It also drops the
{3, 5} playback allowance: only modes 4 and 6 pass, so HDMI is
allowed in current mode on this body only for the record/playback
pair the `and #0xfd` accepts.

0x109ce20 is heavily corroborated as the global state struct base:
12,785 `movw`/`movt` pair sites across the X-Pro2 corpus build it,
against 16,242 building the X-T20's 0x11c70e0 and 16,325 the X-T2's
0x120d8a0 base in their own corpora — each site a function accessing
one field of the struct. The UI-mode
facts for this body are therefore: current-mode byte at
`0x109ce20 + 0xb19c` (absolute 0x10a7fbc), HDMI-forbidden byte at
`0x109ce20 + 0xb519` (absolute 0x10a8339), allowed modes {4, 6}, and
the family predicate at 0xabbc3c.

### 5.6 The factory-config storage (`usb_normal_ids`)

The registry's `storage_read_fixed_slice` locator verifies the
factory-config slice reader. Family 7679 is that reader, one member
per firmware, instruction-identical across the corpus:
X-Pro2 0xb95938, X-T20 0xcd8814, X-T2 0xce45c8 (116 instructions each).
The only per-body deltas are the absolute branch targets, the lock
variable (`str r6, [r3]` site: X-Pro2 0xe32298, X-T20 0xf833a8,
X-T2 0xfae2cc), and the fixed factory-config image base: the reader
bounds `offset + size` to 0x60000, chunks at 0x10000, and copies from
base + offset through the copy helper (X-Pro2 0xba400c) under the
lock pair 0xba092c/0xba0978 with the page-map helper 0xb94fec. The
X-Pro2's image base is 0xff3980 (X-T20 0x112a880, X-T2 0x11702c0) —
none of the three lie inside a decoded recovery region; the image is
runtime-loaded.

The verified access contract the locator wants is one level up. The
green X-T20/X-T2 records carry
`firmware.json.generated_facts.cfgdata_location` — a pointer variable
(X-T20 0xffb164, X-T2 0x1025344) holding the image base — and their
config getters load that pointer: family 7630 (getter) and 7639
(setter) load the word at the pointer, call the offset calculator
(X-T20 0xcd7404), and read or write the config byte at
pointer + offset. The X-Pro2 members of both families verify
byte-identically (0xb94708 getter, 0xb949c8 setter, offset calculator
0xb94684) and name this body's pointer: **0xea7eb8**. The firmware
record's `generated_facts.cfgdata_location` carries that fact
(`{address: 15367864, kind: pointer}`, landed 2026-12-20 from this
decode; the family-7679 candidate alone "lacks one bounded flash
base" because it reads from the fixed immediate 0xff3980 without
loading the pointer). The defaults writer above the getters (X-T20
0xcd776c, family 54069,
which walks the defaults table at 0xf5556c under the same pointer)
has no corpus pair on the X-Pro2 and is the next anchor to hunt.

## 6. The flash-reader callback transport: the X-Pro2 slot

The `xpp-cmd-callback` payload (crates/workflows `flash/xpp.rs`, guarded
invocation in `usb/operations/callback.rs`) swaps a stock service callback
word for a compiled A32 helper, fires it once per read chunk, and restores
it. The facts, decoded from the corpus and verified against the live body
(2026-12-20, all probes read-only, every session closed cleanly):

- **slot** `0x10bad68` — a 32-bit word in the resident BSS gap
  (`0xe33fec..0x1263000`, between the `main` and `section-6` units);
  alignment 4. Live read: populated.
- **stock original** `0xbbc7e8` — the registered handler, a 17-instruction
  routine (`..+0x44`, sha256
  `2f7a960a534e4cc51f871a5778935e4e011fffe7cc1bd6fca019e1ad3c363ac4`)
  that zeroes a 0x5c-byte local record, copies the 29-byte template at
  `0xcfb4c8` (`"SYS:INITCONT"`) into it and hands it to the system
  command processor `0xabe18c`.
- **dispatcher** `0xb9121c` (`..+0x24`, sha256
  `2b3c38194c9ab0109f90ca3150610db20df60ee25d32c99132a6bf64436839b1`):
  `ldr r3, [0x10ba610+0x758]; cmp r3, #0; <skip>; blx r3` — the
  zero-skip stock dispatcher the profile checks pin when the slot is
  empty, and the caller of the original otherwise.
- **registration** `0xb919a8` (called from boot data, no static callers):
  zeroes the hook structure at `0x10ba610`, copies its handler argument
  into `+0x758` (the slot) and registers the dispatcher with the
  subsystem at `0xb88ae8`.
- **live state cross-checks**: the driver-ready gate `0xe31c24` reads 1
  in service mode (matching the flash-read handler's own
  `ldrb; cmp #1` gate), and the flash driver state word `0xe82637`
  (the record's "flash driver initialized" magic `0x77686755`) reads 0
  until the update flow initializes it — consistent with the transport
  requiring the driver state before any stock read.
- **helper ABI** (the payload contract, from the stock caller
  `0xb94fa8` and `flash/xpp.rs::read_chunk`): the helper is called
  through the slot with no arguments it may rely on, reads its
  16-byte request object `{op=1, source, size, destination}` (u32 LE),
  calls `flash_read_wait(r0=destination, r1=source, r2=size, r3=flag=1)`
  at `0xb0f79c` (which builds the stock request
  `{dest, src, len, flag, 1}` and tails through `flash_read` at
  `0xb0f3d8`), then writes its 24-byte result
  `{magic=1, status, calls+1, source, size, destination}` and returns 0.
- **bulk window**: the staged `direct-query` E1 transfer buffer is
  `0x04d41020`, 512 KiB (catalog `bulk.generated.json`: query base
  `0x04d41000`, data offset 32, capacities `[524320]`, window size
  `524288`) — the per-chunk
  destination and `buffer_capacity`.
- **trigger, open**: the Rust transport fires `CommandCode 0x200001`
  with body `{f_code, 0, 0, 0, len} + text` per chunk. On this body the
  op-family semantics were measured live: f_code 1 = log read, 2 = RAM
  read, 3 = RAM write, **5 = key injection — which rejects every line
  with `{err1: 1, err2: 3}` in service mode**, **6 = console submit —
  which accepts any line** `{err1: 0}`, 7 = console response read
  (returns zeros while no output is pending). The upstream `5 +
  "CMD PROBE\r\n"` trigger (xpp.rs `execute_command`) does not parse
  here; whether the op-6 console line reaches the dispatcher above, or
  the slot only fires on the boot continuation, is the remaining
  question before the profile's trigger is final.

The callback profile is landed as `runtime/xpro2-511/callback.json`
(schema `xpp-cmd-callback-v1`, the slot/original/body facts above);
`flash/build.rs::prepare_xpp` recomputes the body check from the loaded
units, so the profile itself carries no hashes.

**The load map.** The DAT's own section table (recipe region
`section-table`, plan `0x950000`, 1024 bytes) is the firmware's load map:
36-byte rows from the row-array root `0x950040` — a signed id byte at
row+0 (`0xff` terminates; the loader walks them in `find_row` at loader
`0xc08` via `ldrb [r2, #0x24]!`), then `w1` load base, `w2` declared
extent, `w3` end, `w4` **BSS size**, `w5`/`w6` the 64 KiB-rounded DAT
offset/allocation, `w7` 32 bits, `w8` the compression flag (1 = method4).
Section-5's BSS `0xe34000..+0x42f000` ends exactly at section-6's base
and covers the callback slot; section-6's `0x18e3000..+0x6d5000` ends at
section-7's. Section-7 rides a second root (`0x9501c8`, a bank-style
sub-table), so it stays out of the authored map.
`runtime/xpro2-511/load-map.json` lands the pinned units — loader
(`kernel`), main and section-6 (`resident`) — and verifies offline
against `prepare_xpp`'s own checks: 19 stage checks pass (per-unit
decode + sha256, declared sizes, the callback slot in resident BSS, the
callback body hash equal to the corpus stock handler, and all four
flash-record code ranges byte-equal to the corpus).

**The helper.** The A32 helper is authored by
`scripts/xpro2/flash_reader_author.py` (keystone assemble + capstone
round-trip; no ARM toolchain assumed): entry saves `r4-r7, lr`, builds
its request/result addresses with `movw`/`movt`, increments
`result.calls` (`+8`), echoes `{source,size,destination}` from the
request into the result (`+12/+16/+20`), calls
`flash_read_wait(r0=destination, r1=source, r2=size, r3=flag 1)` via
`blx rN`, stores the status (`+4`), writes `result.magic=1` (`+0`) and
returns 0. Re-verified 2026-12-20 after context compaction: the image
reproduces byte-identically (168 bytes, sha256
`8c9228c02a09aa852c5fbe1577be86aa7e5af78654b9c165055e6ad0dfb49bc3`)
and 22 contract checks pass — geometry (entry `+104`, request `+0x80`
(16 B), result `+0x90` (24 B), in-image, non-overlapping, zeroed start),
the full ABI above, and the baked stock reader `11597724` (`0xb0f79c`)
equal to the flash record's `flash_read_wait`. The arena is pinned
live (2026-12-20): the captured dram window is flat
`0..0x40000000` (`state.generated.json`), the script's original
default `0x4C000000` sat outside it, and the obvious candidates read
live data (the bulk-window neighborhood `0x04c00000`/`0x04d41020`/
`0x04dc0000`, the pool `0x10000000`, the dram top `0x3fff0000`).
Scanning the resident-BSS gap at 64 KiB granularity found 40
zero-looking blocks (a 20-block run at `0x1120000..0x1260000`) and
a full sweep pinned the arena at **`0x0E40000..+0x10000`** —
all-zero, the first block past the live dispatch structures (the
block below holds the `0xe31b80+` pointer table). The helper rebuilt
at that base passes 23 contract checks: entry `0xe40000+104`, request
`0xe40080+16`, result `0xe40090+24`, image 168 bytes, sha256
`b3fc099b7facbeecdbeffe2b5e52f1c7b4bf54cd02c269c5b8739c8c79a9399c`.
One fact stays open before a stage recipe can run: the transport
trigger. `xpp.rs execute_command` hardcodes `f_code 5` +
`"CMD PROBE\r\n"` with a Success-and-echo-5 require — but on this body
f5 rejects every line with `{1,3}` while f6 accepts any line. The
static decode (2026-12-20) found the slot's whole firing chain: the
boot init `0xbbce64` → `0xb91f2c` → `0xb91ce0` registers `install`
(`0xb919a8`) as the handler for debug-tag **`0x1f` named `"beep"`**
(template `0xcfb280`) and stores `&0xbbc7e8` at `0xea7e90` — confirmed
live (the word reads `0x00bbc7e8`); `install` zeroes the hook
structure, copies `[0xea7e90]` into the slot and fires the dispatcher
`0xb9121c`. The console parser decoded too (section-6 `0x1567678`:
`"MODE" + key-table name` or `<key-table name> + "ON"|"OFF"`, tables
`0x17df6d0`/`0x17e0720`). The measured trigger state: **no USB op
re-fires the slot** — a slot-marker discriminator (publish a marker
word via fn3, submit, read: `install` copies the stock pointer in
before any call, so the marker is never executed and survives iff
install did not run) across 23 console lines (beep/CMD PROBE/SYS:
/MODE REC/REC ON/UP OFF/help/…) on f5 and f6, plus f-code probes
(f0/f8/f9/fa/fb/fc/f10 reject `{9,3}`, **f4 accepts console-style
lines like f6**) — zero re-fires. fn3 RAM writes work (markers
published and restored byte-exact, slot verified back to
`0x00bbc7e8`). The `beep` tag emission is internal (UI beeps); in
service mode nothing measured emits it, so the xpp-cmd-callback
per-chunk trigger has **no pinned USB path on this body** — the
transport needs a per-firmware trigger fact and possibly a different
trigger design; the f5 handler's own grammar (wired, `{1,3}` on every
line tried) remains the uncracked lead.

**The debug-tag subsystem** (the `beep` emit hunt, 2026-12-20): the
tags are trace/log points in a trace subsystem of their own. The
registry base `0xf5d214` indexes entries at
`base + (id-1 + 0x12A80)*8` — tag `0x1f`'s entry = `0xff2704`, live
`{+0: 0x1000, +4: 0xf7873c, +8: 0xc00}` where `+8` carries the
template's **flags** (not the handler; my earlier field map was
shifted). `+4` = the tag's context object, a log-entry buffer in the
`0xf78xxx` region filled with the `0xefefefef` erased-slot sentinel —
tag `0x1f`'s buffer is erased/empty in service mode (no beep events).
The register `0xb9fd74(template)` = an attach protocol: checks the
entry unused, stores `[template+0xc]` (flags) into `entry+8`, then a
continuation (`0xb9fe48+`) walks a second per-id table at
`0xe048fc + (id-1)*4` (live: zero slots) and the `0x4aff0` object
protocol carries the template's `+0x10` (the handler — `install`) and
`+0x14`/`+0x18` fields. The claim path `0xba15f8(id)` = look up
`entry+4`, verify the context's first four words are the erased
sentinel, and return it; `0xba14b4` = the subsystem init (tag queue at
`[0xf5d214+0x95400]`, zero-fill `0xf2fe40..+0x3e8`), with one caller
`0xba90a8`; the round-robin walker `0xba9268` steps ids via the
counter at `0xe32324` (1..0x8a) with no static callers. **The emit
site is still unpinned**: it is a log write for the `beep` tag from
the beep sound path, riding the `0x4aff0` per-tag object protocol —
decoding that protocol (whose objects carry the handler
`install 0xb919a8` and the `&stock_handler` descriptor) is the
remaining lead, and the live per-id slots at `0xe048fc` being zero
says no tag is currently claimed in service mode.

The protocol decode closed it further: `0x4aff0`, `0x4c0d4`,
`0x566d8`, `0x4a2b0` and `0x49c7c` are the **section-0 (loader) kernel
object-pool services** (id ≤ 0x7ffe, header magic check against
`[ptr] & 7`, pool head `[0x5b984]`, counter `0x5be6c`, per-id table
`0x62cfc+(id-1)*…`) — the trace tags are kernel objects and the
register's continuation (`0xb9fe48+`) is attach plumbing through the
generic error slot `0x10bd6b4` and `0xb9fc1c`. The walker `0xba9268`
has no static callers: it is itself registered data-driven, as the
tag pump — the log system's background drain over the `0xe32324`
counter — and the claim path `0xba15f8` exists only inside it. So the
beep emit is a beep-driver log write that only wakes the pump, and
**no USB-reachable path produces one in service mode** — the
per-chunk trigger verdict on this body is final at the decode level;
the residual question is only which beep-driver call site would name
it, which does not change the transport decision.

**The console ring** (the dispatch hunt, 2026-12-20): the f-code command
codes (`0x150000`/`0x1a0002`/`0x200001`/`0x580000`) appear in the image
ONLY as data-table contents — the served descriptor rows (info-tag rows
from `0x17f8980` with `{…0x2d, 0x150000, …}` and capability rows from
`0x17f6010` with `{idx, 0x01040030, 0x580000, 0x01c40002, 0x1e, …}`),
RAM-backed section-6 rodata — and as no code immediate or literal-pool
word at all, so the dispatch layer materializes no scannable constant.
The console path decodes as a **key-event ring**: a global object at
`0x1b7d908` with an index at `+8`, 224-byte entries walked by the pump
`0x156772c` (`entry = base − 224×idx`, three field pointers `+0x28`,
`+0x3c`, `+0x50` handed to the parser `0x1567678`, index incremented,
post `0x1567334`), the pump itself registered data-driven (no static
callers), inside a ~20-function console family
(`0x1566f68..0x15685xx`, including `'/'`-separated path parsing at
`0x1567c68` — reading `[0x3d6be0]` — and a template copier at
`0x1567e8c` — `[0x3d6be4]`, `0xba41f0`). Remaining climb to the
transport verdict: the ring writer (the f6 console-submit handler) →
its caller is the service f_code dispatch; then whether that dispatch is
a writable RAM table (a per-USB-op trigger by construction) or a
compiled chain.

**The dispatch verdict** (2026-12-20, the climb continued): the console
family is the **settings/config shell**, not an event ring —
`0x15681f0` is a config-value getter (224-byte rows with 12-byte cells,
`0x30 '0'`/`0x78 'x'` hex prefixes, `'a'..'z'` ranges) that ends in the
cfgdata getter `0xb94708`, and the pump/dispatch pair
(`0x156772c`/`0x156777c`) walks those rows — `0x156777c` is a
**computed jump table** (`ldrls pc,[pc,r0,lsl #2]`, 0x15 cases inline
at `0x15677c0`) indexed by a name lookup at `0x17e7700`: a compiled
switch. The live 14-word region `0xff3980` is device identity
(`0x710008cb` = the USB id) plus packed flags, not handlers. A live
cluster scan (seven globals regions, `0xe20000..0x10bb000`, 256-byte
fn2 chunks — the read cap is the cfgdata page size, 512-byte requests
are refused) found **no run of ≥4 consecutive words pointing into
`main`/`section-6`/`section-0`** anywhere: no raw handler-pointer table
in the service-adjacent RAM. With the command codes absent from code
entirely and no pointer table in RAM, the f_code dispatch is a
**compiled switch, not a writable table** — so there is no per-USB-op
slot to publish into on this body. The two surviving transports are
the landed callback slot (fires only on `beep` tag events — dead in
service mode) and the **custom-loader route** the emulator PoC
demonstrates: patch the code (the SD/FFBOOT path), which is
program-NOR-writing territory gated by the physical checklist in
`research/xpro2/NEXT-STEPS.md`, not a RAM publish.

## 7. Next steps

1. The bindings and links resolve (§5.3, §5.4), verified by
   `xpro2_bindings_locate_against_the_5_11_control_ids`
   (crates/catalog-wiring/src/lib.rs). Remaining for the timed
   `--actions` loop on the booted camera: the runtime demonstration,
   blocked until the unrelated `emulator-exr2-serial` borrow error
   (another agent's in-flight work) clears — `emulator-boot`'s test
   build depends on it
2. Propagate the remaining control records (`control-links` is done;
   `application-startup` — the latter already exists as the hand-built
   loader-start plan, and should be regenerated from these same decodes)
3. With runtime evidence once available: pin the CMD/CMD2 dial
   assignment (§5.3), locate the metering button's transport command,
   and confirm the pair's contacts and the kind_1 threshold table
   against the booted camera's power-on words
4. The `facts` ladder: the `ui_hdmi_allowed_in_current_mode` family is
   decoded (§5.5) — the X-Pro2 keeps the mode and forbidden bytes in
   the global state struct and lacks the pc-relative load the locator
   expects, so that variant needs recording before `ui_mode`,
   `ui_modes`, and `remote_menu` verify. The factory-config storage is
   decoded (§5.6): the pointer is 0xea7eb8 (the `cfgdata_location`
   fact, matching the X-T20/X-T2 records) and the fixed image base is
   0xff3980 with the 0x60000 bound; the defaults writer needs its own
   anchor. Remaining rungs: `menu_cursor_set_node` and
   `usb_service_debug_dispatch` (both zero-candidate — the X-T20's
   dispatch-bearing family 75223 @ 0xb8dee0 is a 24,005-instruction
   table-driven megafunction with no X-Pro2 family member, so its
   counterpart must be hunted structurally rather than by family;
   the service session wire protocol in `crates/usb/src/ff80/` names
   the framing the firmware side would dispatch on), the
   63-candidate `usb_service_configuration_write` weeding, and
   `app80`/`service_entry`/`service_exit.jig_deinit_link`
5. The `application-startup.generated.json` record (the X-T20/X-T2
   shape: decoded boot images, initial registers, the loader handoff)
   is generator territory — its first-start locator needs a fresh boot
   receipt, so it follows the same unblock as the runtime
   demonstration