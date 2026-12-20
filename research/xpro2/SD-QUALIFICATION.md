# X-Pro2 SD boot image and step-5 qualification matrix (draft)

Preparation for physical qualification of the FujiMods SD boot image.
Nothing in this document has been measured on a physical body. Every
"Predicted" value comes from the laboratory emulator or its records, and
every "Measured" cell stays open until the body provides it. The steps
numbering follows [NEXT-STEPS.md](NEXT-STEPS.md); this draft expands the
preparation side of steps 4–7. It is not an installation instruction.

## 1. Card image layout (the emulator's contract)

The laboratory graphs (`graph-A.json`, `graph-B.json`) and the reproduced
patch (`prepare.py`, [REPRODUCING.md](REPRODUCING.md)) fix what the boot
reads. The physical card must provide the same contract:

| Item            | Value                                              | Source                     |
| --------------- | -------------------------------------------------- | -------------------------- |
| Card capacity   | 8 GiB (16,777,216 × 512-byte sectors)             | graph `card/format/sectors` |
| Partition start | sector 8192                                       | graph `card/format`        |
| Cluster size    | 64 sectors per cluster                            | graph `card/format`        |
| Volume label    | `CAMERA`                                           | graph `card/format/label`  |
| Slots          | two: `sd` (slot 1), `sd1` (slot 2)                 | graph `storage/cards`      |
| Selector        | a card-select input (`card_selector`) picks the boot card | graph device options |

Root files, exact names as the boot ROM requests them:

| File            | Bytes      | SHA-256 (first 16)      | Content                          |
| --------------- | ---------- | ---------------------- | -------------------------------- |
| `/FFBOOT.BIN`   | 40,235,008 | `09ef2a0f2719635d…`    | The modified resident image (`ffboot.bin`, the patch output) |
| `/FFSYS.BIN`    | 2,048      | `946ba2b364ed81d1…`    | The system file (`ffsys.bin`; built from DAT offset 1248, inverted) |
| `/OPACITY.BIN`  | —          | —                      | The mod's preference file (`f1-default-preferences` asset); the preferences round-trip target |

Unknowns the layout cannot settle: whether the physical boot requires the
label, the partition geometry, or the exact capacity, and which slot the
unmodified camera selects first. Step 4 measures the selector; until then
treat every geometry fact above as the emulator's contract only.

The official update route (`FPUPDATE.DAT` through the update handshake at
SD `+0x10`, slot 2 `+0xb0`) is out of scope for this image: it rewrites NOR.
Step 7 keeps it as the last-resort rollback, under its own authorization.

## 2. Writing a candidate card

1. Produce the outputs by [REPRODUCING.md](REPRODUCING.md) steps 1–3 on the
   verified inputs; confirm `sd_sha256` matches `09ef2a0f…` and
   `stock_sha256` matches `ed400cde…`.
2. Take the preference file from the reference patch's default asset; do
   not hand-write it.
3. Format a card to the layout above, copy the three files to the root with
   the exact names, and hash the card copies against the table.
4. Mark the card read-only before insertion if the media switch allows.

## 3. Step-5 matrix: original boot under adverse card conditions

Every row runs with the **original NOR in place and untouched**; the mod
image lives on the card only. The matrix passes when each row ends in the
original boot (or a documented refusal) and no row requires NOR recovery.

Rows 2–7 were run through the reference-ROM emulator (the
[REPRODUCING.md](REPRODUCING.md) §4 example, SD strap, 60M-tick budget) with
variant graphs: the `sd` node's `files` map edited for rows 2–4, the
`sd-ffboot` asset size edited for rows 5a/5b, and container copies with
content bytes XORed for rows 6/7 (sixteen bytes at `0x10000` into the
ffboot range, eight bytes at `+0x200` into ffsys; the variant graphs
corrupted container's own hash, so the session verifies what it is fed; the
asset ranges are disjoint from the ROM/NOR-XIP decode mappings). The
transferred-image observer hash equals the modified card content in every
row, so the measurements below are verbatim-transfer evidence, not
inference. They describe the **X-T2 reference ROM in the model**, not the
X-Pro2's own mask ROM: a physical body may check more or less.

| #  | Condition                                       | Purpose                        | Predicted (reference-ROM emulator)                 | Measured |
| -- | ----------------------------------------------- | ------------------------------ | -------------------------------------------------- | -------- |
| 1  | No card, selector at NOR                         | Baseline original boot          | Boots: NOR path A booted without FFSYS/FFBOOT       | open     |
| 2  | Card present, formatted, no boot files, selector at SD | Card-present-but-empty       | Powers off before handoff: power hold FFF10004 bit 0 released | open |
| 3  | `/FFSYS.BIN` only, no `/FFBOOT.BIN`              | Split dependency               | Powers off before handoff (same refusal as row 2)    | open     |
| 4  | `/FFBOOT.BIN` only, no `/FFSYS.BIN`              | Split dependency               | Powers off before handoff (same refusal as row 2)    | open     |
| 5  | Truncated `/FFBOOT.BIN` (512 B, then 1 MiB)      | Partial read; probes step-6 integrity | No refusal: the observer hash equals the truncated card bytes zero-padded (0090c92d… / 0f24d9b5…); core 0 executes the truncated image to the budget | open |
| 6  | Corrupt `/FFBOOT.BIN` (flipped bytes at start, middle, end) | Does the body detect it (step 6) | No check at the transfer-to-handoff stage: the observer hash equals the corrupted file's own hash (10e9845a…) and execution continues | open |
| 7  | Corrupt `/FFSYS.BIN` (flipped bytes)             | Same for the system file        | No effect on the ffboot handoff: the transferred image hash stays the stock 09ef2a0f… | open     |
| 8  | Full mod card in slot 1                          | The intended configuration       | Boots the mod (emulator path B: transferred hash equal, frame equal) | open     |
| 9  | Full mod card in slot 2                          | Second-slot behavior            | Unknown (selector behavior is step 4)               | open     |
| 10 | Stock card in one slot, mod card in the other    | Mixed slots                      | Unknown until measured                              | open     |
| 11 | A mod image that faults at handoff               | Recovery from a bad mod          | Unknown until measured; do not assume NOR fallback | open     |
| 12 | Official 5.11 reinstall via `FPUPDATE.DAT`       | Rollback baseline (rewrites NOR)| The official route; last resort only, own authorization | open |

On the body the emulator's report (error, transferred-byte hash, guest
frame) is unavailable, so the per-row evidence is: power state, a screen
photograph, card and lens activity, and which UI booted (stock versus the
FujiMods SETUP folder). Record the exact selector and button state for
every row; step 4 owns measuring what they do.

## 4. Run order and stop conditions

Step 1 of [NEXT-STEPS.md](NEXT-STEPS.md) (identification) was executed on the
physical body on 2026-12-19 over the service route, read-only: the ff80
session reports vendor FUJIFILM, product X-Pro2, device type CAMERA,
internal version 2.45 (the same internal version as the decoded
FWUP0008.DAT), framework 1.00. The serial is deliberately not recorded
here. The identify tool is `crates/usb/examples/ff80_identify.rs`.

0. Step 2 (bounded ROM read) was **executed on this body on 2026-12-20**,
   under a fresh authorization after a first attempt aborted. The
   recorded sequence: cfgdata geometry 4,325,376 bytes, 256-byte page;
   the 0xf7 USB-debug byte read 00, a one-byte write of 01 through the
   RAM view of 0x1a0002 function 3 was accepted, re-read returned 01; a
   16-byte probe at 0xfff00000 returned data; two consecutive chunked
   reads (256 bytes each) of the 32 KiB window 0xfff00000..0xfff08000
   returned byte-identical images,
   SHA-256 `632445259ac679bf36281ea3f707b127759e0802bd507ba2b8d5b926492fd59f`;
   clean session close. The ROM bytes stay in scratch (per-body identity
   data); the fact is recorded in
   `catalog/firmware/xpro2/5.11/firmware.json`.

   The measured hash equals the X-T2 reference ROM's 32 KiB prefix
   (issue #355) byte-for-byte: the reference ROM this campaign's
   emulator boots **is** this body's boot ROM in the readable window.
   The 64 KiB family hash formerly in the record (781bd91b…) is
   retired; per issue #355 it over-reads into peripheral/SRAM and was
   never a boot-ROM content hash. The ROM extent past 0xfff08000
   stays unqualified (the window read stops there).

   Incident record from the aborted first attempt, kept for the lesson:
   a 16-byte 0x200001 function-2 probe **at address 0** faults the
   service task. The stall outlived two power cycles, a battery-out
   cold boot and a SETUP→RESET settings reset (over an hour, mechanism
   unexplained), self-recovered, and the flag byte read 00 again
   afterward — so the fffw documentation's RAM-only revert claim holds
   for this body, and the earlier inference of flag persistence from
   the stall was wrong. The 0x0 address is a bad window; the function-2
   gate refuses with DeviceStatus 1/0xFFFF while the flag is clear.
   Reads beyond the ROM window keep the same discipline: mapped
   windows only, one probe, then chunked reads.

   Step 3 (the cold-cycle repeat) was **measured the same day**: after a
   full power cycle the fresh boot's flag byte read 00 (the RAM-only
   revert holds on this body), the enable ran again, and the cold-boot
   reads match the pre-cycle acquisition byte-for-byte —
   `63244525…92fd59f` across three acquisitions (pre-cycle, warm
   repeat, cold cycle), each internally consistent. The ROM rung is
   closed: the boot-ROM content in the readable 32 KiB window is
   measured, stable across boots, and byte-equal to the X-T2 reference
   prefix. No further service-route traffic goes to this body without
   fresh authorization.

0b. A first NOR-window attempt on 2026-12-21 (bounded, flag-enabled,
   same tool path) is **recorded as inconclusive, wrong transport**:
   two consecutive 32 KiB reads at 0xf0000000 returned content that
   differs in ~48% of bytes between reads and matches neither the
   CI control-region hash (`c739fbee…`, the DAT-inverted expectation)
   nor each other — the window is not stable through the 0x200001
   function-2 RAM-read path. The boot-ROM window reads stably through
   it (three identical acquisitions); the NOR window does not. The
   flash record names the correct transport: `xpp-cmd-callback`, with
   the firmware's own `flash_read`/`flash_read_wait` routines at
   alignment 4 (flash.generated.json `code_ranges`). Decoding that
   command-callback transport and building a reader for it is the
   prerequisite for the physical NOR rung; no NOR content is claimed.

1. Rows 1–2 first: they have laboratory predictions, so they test whether
   the body matches the emulator's selector model before anything else.
2. Rows 3–4 before any corrupt-data row, so a refusal can be attributed.
3. Rows 5–7 feed step 6: a body that boots corrupt bytes does not check
   them, which weakens the mod's recovery story; a body that refuses
   should have its exact screen recorded.
4. Row 8 is the payoff row; run it only after 1–7 are recorded.
5. Rows 9–10 belong with step 4's selector work.
6. Stop immediately if any row leaves the body unable to reach the original
   NOR boot; re-verify row 1 with the card out before continuing.
7. Row 12 stays closed until it is separately authorized; it is the only
   row that writes NOR.