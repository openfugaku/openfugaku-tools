"""Load the internal SPI2 test from an ESP-IDF v5.5.2 build into C5 RAM."""
import argparse
import hashlib
import json
from pathlib import Path
import time
from types import SimpleNamespace


def check_image(config, image, app='HOTLINK_INTERNAL_TEST'):
    for key in ('APP_BUILD_TYPE_RAM', 'APP_BUILD_TYPE_PURE_RAM_APP',
                'ESP_CONSOLE_USB_SERIAL_JTAG', app):
        if config.get(key) is not True:
            raise ValueError(f'Required setting missing: {key}')
    if config.get('IDF_TARGET') != 'esp32c5':
        raise ValueError('Expected an ESP32-C5 build')
    entry = False
    for segment in image.segments:
        end = segment.addr + len(segment.data)
        if not 0x40800000 <= segment.addr < end <= 0x40850000:
            raise ValueError('Unexpected segment outside test RAM')
        entry |= segment.addr <= image.entrypoint < end
    if not entry:
        raise ValueError('Entry point outside loaded segments')


def validate(console):
    """Require all 54 trials, in order, with complete received frame counts."""
    rows = []
    expected = [(n, q, dma) for n in (16, 64, 256, 1024)
                for dma in range(int(n > 64), 2) for q in (1, 2, 4)]
    lines = iter(console.splitlines())
    for line in lines:
        if line == 'Internal SPI2 RX mode 0':
            break
    for run in range(1, 4):
        if next(lines, '') != f'RUN {run}':
            raise ValueError(f'Missing run {run}')
        for size, depth, dma in expected:
            line = next(lines, '')
            if not line.startswith('RX bytes='):
                raise ValueError(f'Missing RX measurement in run {run}')
            row = {key: int(value) for key, value in
                   (part.split('=') for part in line.split()[1:])}
            if (row['bytes'], row['depth'], row['dma'], row['frames']) != (size, depth, dma, 128):
                raise ValueError('Wrong SPI2 configuration or incomplete frame count')
            if not (0 <= row['gap_max_us'] <= row['gap_sum_us'] < row['span_us']
                    and row['gap_sum_us'] <= 127 * row['gap_max_us']):
                raise ValueError('Inconsistent timestamp deltas')
            rows.append(dict(run=run, **row))
    if next(lines, '') != 'RX PASS':
        raise ValueError('Incomplete sweep')
    return rows


def main():
    import esptool

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('build', type=Path)
    parser.add_argument('port')
    parser.add_argument('output', type=Path)
    parser.add_argument('--already-in-bootloader', action='store_true')
    args = parser.parse_args()
    binary = args.build / 'hotlink.bin'
    image = esptool.cmds.LoadFirmwareImage('ESP32-C5', str(binary))
    check_image(json.loads((args.build / 'config/sdkconfig.json').read_text()), image)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    args.output.mkdir(mode=0o700, exist_ok=False)
    mode = 'no_reset' if args.already_in_bootloader else 'default_reset'
    chip = esptool.detect_chip(port=args.port, connect_mode=mode)
    data = bytearray()
    try:
        if chip.CHIP_NAME != 'ESP32-C5':
            raise ValueError('Unexpected chip')
        esptool.cmds.load_ram(chip, SimpleNamespace(filename=str(binary)))
        # Retain the same handle so opening the port cannot discard startup lines.
        chip._port.timeout = .2
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and len(data) < 65536:
            data.extend(chip._port.read(2048))
            if b'RX PASS' in data or b'STOP bytes=' in data:
                break
    finally:
        chip._port.close()
        (args.output / 'console.log').write_bytes(data)
    rows = validate(data.decode(errors='replace'))
    result = dict(sha256=digest, trials=rows)
    (args.output / 'results.json').write_text(json.dumps(result, indent=2) + '\n')
    print(f'Verified {len(rows)} internal RX trials, image SHA-256 {digest}')


if __name__ == '__main__':
    main()
