# X-T20 2.11 (xt20-211) X-Processor Pro flash reader

A staged runtime flash-reader artifact for the X-T20 2.11 update image
(`FWUP0013.DAT`, 53,543,984 bytes, SHA-256
`b37faf524e6e2c72410e615a48feff05d6d2236f73f5cc6027c25863d7d48fad`), matching
the X-H1 2.15 X-Processor Pro (`xpp-command`) pattern. It is built with the
public `artifact-build` flow and needs no workflow change.

| File                | Bytes | SHA-256                                                            |
| ------------------- | ----- | ------------------------------------------------------------------ |
| `flash-reader.bin`  | 128   | `276d5e1fb5ded3a8eef177781ebfb78e28ac6433167acf4a928b941a0db12ba5` |
| `flash-reader.json` | 1,794 | `d03ae6e9bef6fe38a1ab6a4286dce515b560ce44bae25c5dd7e9a7dbc20f7ed2` |

The pair belongs at `runtime/xt20-211/flash-reader.json` and
`runtime/xt20-211/flash-reader.bin` in the served runtime tree, advertised by an
`xt20-211` entry in `runtime/catalog.json` with
`"flash_reader": "runtime/xt20-211/flash-reader.json"`. `flash-reader.bin` is
build output, not committed here: `prepare.py` reproduces it byte-for-byte (as
`helper.bin`) and the artifact build stages it into the runtime tree.

## Facts the payload declares

| Fact                   | Value                                                                                              |
| ---------------------- | -------------------------------------------------------------------------------------------------- |
| Executable reservation | `0x680000`, 64 KiB (`XN=0`, `AP3`, `TEX4 CB1` from live FF80 L1 page table at `0x108000`; verified zero in **FF80 service mode** only, below `font_library` `0x6F0000`) |
| Entry                  | `0x680000`                                                                                         |
| Request object         | `0x680040`, 16 bytes `{1, source, size, destination}`                                              |
| Result object          | `0x680050`, 24 bytes `{ok, status, calls, source, size, destination}`                              |
| Stock reader           | `flash_read_wait` at `0xc51644`, size 52, called as `flash_read_wait(dest, src, size, 1)`          |
| Callback slot          | `0xfd53a8` (zero in Stage 1 FF80 DRAM dump; `CMD`-prefixed handler slot), dispatcher `0xc21b58` (300 bytes) |
| Uncached alias         | `0x40000000` (mapped non-cacheable `TEX=1, CB=0` in live FF80 L1 page table `0x108000`; not independently alias-write-tested) |
| Bulk window            | `0x05002020`, 512 KiB per read, 32-byte alignment (from `catalog/firmware/xt20/2.11/bulk.generated.json`) |

`flash-reader.json` also carries the four stock code checks the workflow
validates before it writes anything (`0xc51274` read, `0xc51644` read wait,
`0xc50ab8` PL330 transfer helper, `0xc52344` read-mode selector), the control
chunk hash (`6675b5b0…`), and the callback's `cache_churn` window.

## Why the helper is exactly 64 bytes (and avoids `strd` alignment faults)

Like X-H1 2.15, X-Processor Pro executes only the first two 32-byte
instruction-cache lines of the reservation reliably without risking stale I-cache
fetches past line 2. The 64-byte helper (`helper.S`) is 16 A32 instructions plus
the 16-byte request object, 24-byte result object (with baked `ok = 1`), and
the 4-byte `flash_read_wait` literal (`0xc51644`), fitting cleanly inside the
128-byte image required by `crates/workflows/src/flash/xpp.rs::read_chunk`.

Unlike `strd` at `result+12` (`0x68005C`, which is `4 mod 8` and triggers an
alignment fault under `SCTLR.A = 1` on Cortex-A7), this helper uses 4-byte
aligned `ldmib` + `add ip, r4, #28` + `stmia ip, {r1, r2, r3}` while staying
within the exact 16-instruction (64-byte) two-cache-line budget.

## Verification

- Public builder staging & validation against `catalog/firmware/xt20/2.11/`:
  `cargo run -p fujimod-workflows --features artifact-build --example flash_reader_build -- stage.json`
  -> `xt20-211: staged 128-byte flash reader`.
- `prepare.py` regenerates every build input deterministically from stock
  `FWUP0013.DAT` and reproduces `flash-reader.bin` byte-for-byte.
- Emulation harness (Unicorn ARMv7-A): disassembled all 16 instructions
  (confirming zero `strd` instructions) and executed the staged 128-byte helper
  three times against a stub `flash_read_wait` at `0xc51644` that clobbers
  `r1`–`r3` and `r12`, verifying `(destination, source, size, 1)` call
  arguments, the 24-byte result struct (`ok == 1`, status, incrementing call
  counter, echoed `source`/`size`/`destination`), and `r4` preservation.
- Hardware observations (physical X-T20 v2.11, `InternalVersion 1.46`, Stage 1
  FF80 capture): live FF80 L1 page table (`0x108000`) shows `0x00614c06`
  (`XN=0`, `AP=3`, `TEX=4`, `CB=1`) for `0x600000..0x6fffff` and `0x40059c12`
  (`TEX=1`, `CB=0`) for `0x40000000`; `0x680000..0x68ffff` was 65,536/65,536
  zero bytes in FF80 service mode; `CALLBACK_SLOT` (`0xfd53a8`) = `0` and
  `FLASH_INIT_STATE` (`0xfd6228`) = `0x77666555` were observed in the Stage 1
  FF80 DRAM dump; and a 64 MiB (`67,108,864` bytes) internal SPI-NOR backup via
  `flash_read_wait` (`0xc51644`) matched `control_sha256` (`6675b5b0…`). A live
  FF80 hardware run of this exact 64-byte staged helper binary remains the final
  check before publication.

## Regenerating

```sh
python3 prepare.py --dat FWUP0013.DAT --catalog /path/to/fujimod/catalog --out build/xt20-211
cargo run -p fujimod-workflows --features artifact-build \
    --example flash_reader_build -- build/xt20-211/stage.json
```
