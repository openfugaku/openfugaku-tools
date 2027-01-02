# SD card timings

Each file is the `timing` of an SD card in an X-Processor 5 camera description
(`catalog/schemas/emulator-camera.generated.schema.json`). Without one the
modeled card completes every command in a microsecond, and a fault that needs a
slow, stalling or silent card never shows.

**None of these numbers were measured on a card.** They are starting points for
a run that must survive such a card, not evidence of how long a camera takes.

| File            | Meant as                                                                                                           | Sequential write, before per-command costs |
| --------------- | ------------------------------------------------------------------------------------------------------------------ | ------------------------------------------ |
| `normal.json`   | A fast card                                                                                                        | 128 MB/s                                   |
| `slow.json`     | A card that only keeps speed class 10                                                                              | 10 MB/s                                    |
| `stalling.json` | The fast card, where one write in 20 stalls for 0.1 to 0.5 s and one in 50 starts garbage collection of 0.2 to 1 s | 128 MB/s between stalls                    |

The write rate of `normal.json` follows one observation: a UHS-II card in an
X-E5 takes about 120 to 140 MB/s in one large sequential write. Its command,
access and programming times, and everything in the other two files, are
assumptions. The longest stall is the 500 ms an SDXC card may stay busy after a
write. The emulated card always runs on the slot's UHS-I host: the files set
times only, not a bus mode.

Put a file's contents under `timing`:

```python
timing = json.loads(Path("examples/sd-card-timing/slow.json").read_text())
board = Board.open_camera(
    body="xe5", sd_card={"timing": timing}, run_to_rec=False, boot_cache=False
)
```

```sh
fujimod-emulator boot --seconds 20 --camera "$(jq -n \
  --slurpfile timing examples/sd-card-timing/slow.json \
  '{body: "xe5", sd_card: {timing: $timing[0]}}')"
```

A transfer that fails, or whose answer never comes, is declared in the same
description as `data_faults`, or during a run with `Board.session.card_data_fault`:

```json
{
  "data_faults": [
    { "kind": "no_answer", "direction": "write", "after_transfers": 20, "occurrences": 2 }
  ]
}
```

`no_answer` stops the transfer at the chosen sector, `lost_completion` moves all
the data and loses only the transfer complete, and `crc_error` reports a data
CRC error. The firmware's own driver has to recover. The host's data timeout
counter is not modeled, so a silent card raises no timeout error.
