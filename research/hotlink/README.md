# Hotlink SPI2 measurement peer

This ESP-IDF app targets an isolated ESP32-C5. Use it **only on a verified
four-wire SPI bus**. The X70 contact map, voltage levels, output enables
and separate receive path must be established first. In particular, do
not tie MISO and MOSI together. A shared line requires a separate design
with explicit turnaround and output gating.

## Build

Use [ESP-IDF v5.5.2](https://docs.espressif.com/projects/esp-idf/en/v5.5.2/esp32c5/get-started/linux-macos-setup.html)
with the esp32c5 tools installed. From this directory, after exporting
the IDF environment, run `idf.py build`. Use `idf.py menuconfig` under
**Hotlink bench** to change the mode, frame length, count, DMA or queue
depth. Set the mode from a capture. The defaults exercise 256 exchanges
of 64 bytes, mode 0, two descriptors and DMA. They are bench parameters.
The product of count and length must fit 65,536 bytes. Use multiples of
four. Without DMA the maximum frame length is 64 bytes.

The peer uses SPI2 IO_MUX assignments from the ESP32-C5 header
`soc/spi_pins.h`. These are chip GPIO numbers, independent of the
specific development board. Check the board schematic first.

| Signal | GPIO | Direction on C5 |
| --- | ---: | --- |
| CS0 | 10 | In |
| SCLK | 6 | In |
| MOSI | 7 | In |
| MISO | 2 | Out |

Use a common reference and a separate power supply. Keep the output
physically isolated until the host input and voltage compatibility are
known. There is no accessory detection, sync control or wireless stack
in this test. The [SPI slave documentation](https://docs.espressif.com/projects/esp-idf/en/stable/esp32c5/api-reference/peripherals/spi_slave.html)
gives a device design limit of 60 MHz with symmetric clock. At eight
clocks per byte this would be 7,500,000 raw B/s per lane. It is a
peripheral specification. Host clocks, wiring, framing and service time
can all impose lower limits.

## One trial

1. Start the console logger on USB Serial/JTAG and arm the analyzer.
   Reset the peer between runs. SPI pins remain unconfigured by the
   app until it receives a literal `!`.
2. Send `!`. After the BEGIN line the peer waits 100 ms, then submits
   its first descriptors. For an initial slow trial, wait 250 ms from
   BEGIN to the first active-low CS. The first transfer must complete
   within the 5 s receive timeout. Keep one CS assertion per frame, with
   enough idle time for the next descriptor to be armed. Verify lengths
   with an analyzer since the hardware can clip an overlong frame.
3. Send the configured number of frames, MSB first within each byte.
   Both directions begin every frame with its little-endian uint32
   sequence starting at zero. For each payload initialize a uint32 to
   sequence XOR 0x70000000 on the host or XOR 0xc5000000 on the peer.
   For each byte update x = (1664525 * x + 1013904223) modulo 2^32
   and send the high byte. No automatic retries.
4. Stop the host clocks on completion or failure. Save the raw console
   output. T and R are the actual transmit and receive buffers with byte
   offsets. A missing END, FAIL, missing block or length mismatch rejects
   the run. The peer keeps pending DMA storage alive on timeout. Isolate
   and reset it before retrying.
5. In the matching x70view branch, run
   `python -m tools.hotlink.c5 console.log peer`. Compare the results
   with the independent camera and analyzer files using
   `tools.hotlink.throughput`. The wire and endpoint files include
   sequence numbers. Known payload files exclude them.

Elapsed time runs from first queue submission to the last result,
including the host's initial wait. Armed time starts at the first setup
callback and ends at the final completion interrupt. Idle is the FreeRTOS
idle task counter delta across the queue/result window in microseconds.
Elapsed minus idle measures system non-idle time including other tasks.
It cannot isolate interrupt cost or measure X70 CPU use. Compare against
a matched idle window and include an independent host delivery timer.
Verification and USB dump happen afterward. This finite buffer measures
bursts. A sustained claim also needs a continuous run with buffer reuse,
sequence checks and no logging pauses.

## Continuous mode

After passing isolated bursts, reset the peer and send uppercase `S`
instead of `!`. Start the host from the `STREAM` line using the same
timing, sequence and patterns. The default is 131,072 exchanges with a
60-byte payload per direction, or 7,864,320 planned payload bytes each.
Change `HOTLINK_STREAM_COUNT` for longer trials. Include both the count
and actual duration in results. Exceeding 30 minutes fails the run to
bound the 32-bit idle counter interval.

The task verifies every received frame before recycling its descriptor
and generates the next transmit frame in the same slot. The measured time
includes this work. There are no per-frame prints. `STREAM_END` gives
the number of mismatching frames, the first failing zero-based index
(count if none) and the longest interval between completion interrupts.
The interval includes transmission time. Record both clocks and CS to
separate bus stalls from frame duration. No result is valid after FAIL.

Continuous mode retains only counters. Do not feed its output to the
burst importer. Independently check the receiving X70 sequence and bytes
and match both endpoints to the analyzer before reporting delivery rates.

The continuous log importer in x70view accepts
`python -m tools.hotlink.c5 console.log peer --continuous`. It emits only
peer counters. It rejects mixed burst and stream logs, invalid time
ranges and impossible first-error positions.

## Bench verification, 2026-12-24

Built the app with ESP-IDF v5.5.2 in mode 0 and checked the generated
`config/sdkconfig.h` for each configuration. All use 131,072 exchanges
for the continuous run. These are build checks. No physical C5 was present.

| DMA | Frame bytes | Burst count | Depth | hotlink.bin SHA-256 |
| --- | ---: | ---: | ---: | --- |
| Off | 64 | 256 | 2 | `6c18c23c8e4e827fb3140394d574641f4a01a45da714e4bb7d5ab3b9e444256d` |
| On | 64 | 256 | 2 | `8d8e5fdd217b8d9772e04e0b85287d65b94bae8dace48ffa1d5d2e07270a8342` |
| On | 512 | 64 | 4 | `87c8773fa45d5983cad5065142f4142ec3d5a4188e9701723ca575d662f23143` |

Use the first two configurations to isolate DMA. For a size comparison
with 512 bytes, first reduce both burst counts to 64 and hold depth at
two. Increase depth only after that comparison. Keep mode, clock,
wiring, host load and peer firmware source identical.

From the repository root, run
`cargo test --locked -p fujimod-emulator-esp32c5 --test spi --test interrupts`.
Seven SPI and two interrupt cases passed. The RAM guest models polled
CPU transfers. `Framing::EachByte` supplies a separate transaction per
shift. With `Framing::ChipSelect` the fixture must call `end_transfer`
at release. The latter test exchanges two 64-byte blocks, checks the
W0–W15 window, refuses a 65th byte and checks the guest cannot rearm
before release. The model rejects unsupported behavior. This does not
exercise a booted ESP-IDF driver, DMA or a physical clock.

## Clock sweep

This profile makes the C5 the clock source on three wires: select in, clock
out and one shared data wire. It finds the fastest clock the other end
accepts, from 250 kHz to 40 MHz, 16 frames of 32 bytes each way per rate.

| Signal | GPIO | Direction on C5 |
| --- | ---: | --- |
| Select | 10 | In |
| Clock | 6 | Out, only during a run |
| Data | 7 | Out while sending, otherwise in |

Put 330 ohms in series with each wire and join the grounds. All three pins
stay inputs until the run is armed with `c` and the other end then pulls
select low five times for 50 us. The C5 clocks one frame each time select goes
low and lets go of the wires when it stays high for 100 ms.

```sh
idf.py -B "$BUILD" -D SDKCONFIG="$BUILD/sdkconfig" \
  -D 'SDKCONFIG_DEFAULTS=sdkconfig.defaults;sdkconfig.sweep' build
python sweep.py "$BUILD" "$PORT" "$TRIAL"        # self-test, nothing connected
python sweep.py "$BUILD" "$PORT" "$TRIAL" --run  # arm for a run
```

The self-test sends and reads at every rate with weak pulls on the data pin.
It fails if the C5 still drives that pin after a send, or if the clock does
not rest high. On an ESP32-C5HF4 rev 1.0 all 12 rates passed on 2026-12-29.
Add `--openocd PATH` with the ESP32 build of OpenOCD to recover a board that
stops answering after a RAM app, without unplugging it. `sweep_frame.h` defines
the frame. Tests are numbered from the other end: 2 is to it, 3 is from it.

## Internal SPI2 receive test

This separate profile builds a pure RAM image for an isolated C5 on USB.
Use a fresh build directory with ESP-IDF v5.5.2 and its esptool 4.14.0.
Use only a local build from this source. The loader checks the target,
configuration, load ranges and entry point.

```sh
python -m unittest test_ram_test
idf.py -B "$BUILD" -D SDKCONFIG="$BUILD/sdkconfig" \
  -D 'SDKCONFIG_DEFAULTS=sdkconfig.defaults;sdkconfig.ram-test' build
python ram_test.py "$BUILD" "$PORT" "$TRIAL"
```

If already in the ROM downloader, add `--already-in-bootloader`.
The loader uses ROM RAM download only. It saves the console and writes
`results.json` only after all 54 rows and the final pass line. Reset
the board after a test. If serial stops responding, unplug the USB cable
and reconnect with BOOT held, then release BOOT.

The internal test replaces the normal peer. All SPI pin assignments
are -1. On the C5, the CPU switches the input matrix between constant
zero and one for FSPICS0, FSPICLK and FSPID. SPI2 receives mode 0
frames and the task verifies the length, descriptor order and every
byte against the host pattern. A timeout or mismatch stops the sweep.
Run three sweeps of 128 frames per configuration. Compare queue depths
1, 2 and 4, with and without DMA at 16 and 64 bytes and with DMA at
256 and 1024 bytes. The callbacks use the ESP timer in microseconds.

- `gap_sum_us / 127` gives mean completion-to-next-setup callback time.
  At depth 1 this includes the task checking RX and submitting again.
  At greater depth the driver can arm the next queued buffer immediately.
- `gap_max_us` is the largest such interval. A physical CS guard time
  also needs external edge timing and allowance for jitter.
- `span_us` runs from first setup to final completion. It includes
  software stimulus generation on the same CPU. This test cannot
  establish external SCLK limits, peer CPU cost, MISO or X70 throughput.
