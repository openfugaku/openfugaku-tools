# X-T3 5.11 Flash Reader

XP4 stock-query flash reader metadata for the X-T3 firmware 5.11.

## What this is

The `flash-reader.json` artifact tells the flash backup code how to read the
camera's internal flash via the stock reader already present in firmware.
Unlike XH1 (X-Processor Pro), which needs a compiled 128-byte helper, the
X-T3's `xp4-stock-query` transport borrows the firmware's own `stock flash reader`
at `0x107536C` — no code upload required.

## Building

The artifact is built from the stock update image with the public builder:

```sh
cargo run -p fujimod-workflows --features artifact-build \
    --example flash_reader_build -- stage.json
```

The stage recipe (`stage.json`) points at the catalog, the stock update image
(`firmware/xt3/5.11/original/FWUP0019.DAT`), and the update load map
(`firmware/xt3/5.11/update-load-map.json`). Build inputs are generated locally
and not committed.

## Verification

The public builder validates the artifact against the published flash contract:

- Code-range hashes from `flash.generated.json` checked against the update image
- Control block hash verified
- Restart callback facts from `restart.generated.json` used for the borrowed query

## Publication

Generated runtimes stay outside Git, so this artifact has to enter the served
runtime tree during a maintainer deploy. The deployed catalog should advertise
`flash_reader` for `xt3-511` once this is published.

Related: issue #1327 (flash-reader.json 404 for all bodies), PR #1768 (web
flash backup service-session exemption for XP4).
