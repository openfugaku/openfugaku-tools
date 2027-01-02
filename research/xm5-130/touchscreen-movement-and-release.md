# X-M5 register panel: staged movement and release experiment

Fork was synced to upstream 61e4734a5b98f5268353b2c0f8555eb50638f410 before development. The stock CLI used for offline experiment is the existing d518c608 native executable; experiment manifest and baseline are unchanged from the earlier synthetic probe (dedc024b). The new tests use independent copies of the previous state, preserving firmware and all non-target state.

| Phase | 12-byte synthetic report | cumulative reads/errors | contact 0 flags,x,y |
|---|---|---|---|
| Down | 025200810000fffff0ff0000 | 1/0 | 80,125,350 |
| Move | 81df01170000fffff0ff0000 | 2/0 | 80,240,200 |
| Up | 41df01170000fffff0ff0000 | 3/0 | 00,240,200 |

Each new replay restored the immediately preceding checkpoint after replacing only the 12 report bytes in the retained-register synthetic target. In each seed, all 165 blob hashes verified, root unchanged, only target-state blob 84 differed. Both preserved the observed writes at 0x00 and 0xff (zero). Each injected the same isolated artificial IRQ; stock acknowledged 0x20, decoded the cached report, and finished at the selected guest time without frontier or unmodeled system accesses. Firmware SHA-256 unchanged. The second contact remained inactive throughout. This confirms down/move/up parsing and coordinate changes, not a physical chip identity or full UI gesture.

## Experimental implementation

The new part recognizes normal register-pointer reads at 0x03…0x0e and admits only the observed zero writes to registers 0x00 and 0xff. No device reset, real electrical wiring, actual sleep behavior or initialization commands have been discovered. Synthetic model choices: 10 ms reports, line held pending until all 12 consecutive bytes read, one transition per report, separate falling edge from next rising edge. The I2C target is opt-in through an experimental manifest only; no production X-M5 catalog, schemas, other camera targets or controls changed. Test wiring uses the part's own IRQ (no GPIO fixture required); the earlier 19/15 synthetic route is NOT production hardware evidence.

The earlier movement/release experiment above used the retained-register fixture, not the dedicated implementation.

## Dedicated model and GUI validation

The [fork-only hosted CI run](https://github.com/deani77/openfugaku-tools/actions/runs/52617108392) compiled the native Rust integration test and passed all 151 shared emulator UI tests. Its test-only commit `1b007c9e0c82dc6d6770f72923075d29acedaafc` is a direct child of feature commit `036ee1f4d577231506a2a1e4aa3afc4dccf1906a`; the CI harness is not part of this contribution.

The actual desktop App sent LCD pointer press (125,350), drag (240,200), and release (240,200) through loopback WebRTC RPC into the native Unicorn stock X-M5 1.30 guest with the opt-in touch manifest. Guest contact flags and coordinates matched the three rows above, with cumulative read counts 1, 2, 3 and zero read errors. Release remained inactive with no additional reads for at least half a guest second. This validates the dedicated model and GUI-to-guest path for these three events in this test configuration, not a physical touchscreen, production catalog activation, controller power/reset behavior, or broader gestures. No physical camera was connected or modified; no firmware is included in this contribution.
