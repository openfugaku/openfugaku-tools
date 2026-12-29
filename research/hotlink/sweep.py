"""Load the clock sweep into ESP32-C5 RAM, then self-test or run it."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import time
from types import SimpleNamespace

from ram_test import check_image

STEPS, FRAMES = 12, 16
STEP = re.compile(r'STEP (\d+) test=([23]) hz=(\d+) frames=(\d+) good=(\d+) bits=(\d+) late=(\d+)')
SELF = re.compile(r'SELF hz=(\d+) send_us=(\d+) faults=(\d+)')


def parse_self_test(console):
    rows = [dict(hz=int(hz), send_us=int(us), faults=int(faults)) for hz, us, faults in SELF.findall(console)]
    if len(rows) != STEPS or 'SELF_END' not in console:
        raise ValueError('Incomplete self-test')
    return rows


def parse_sweep(console):
    """Every rate in both directions, in order, even after a failed run."""
    rows = [dict(zip(('step', 'test', 'hz', 'frames', 'good', 'bits', 'late'), map(int, row)))
            for row in STEP.findall(console)]
    if [(row['step'], row['test']) for row in rows] != [(s, t) for s in range(STEPS) for t in (2, 3)]:
        raise ValueError('Incomplete sweep')
    if any(row['good'] > row['frames'] or row['frames'] > FRAMES for row in rows):
        raise ValueError('Impossible frame count')
    end = re.search(r'SWEEP_END (.+)', console)
    if not end:
        raise ValueError('Sweep has no end line')
    return dict(result=end[1].strip(), steps=rows)


def read_until(port, words, seconds, log):
    data = b''
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and not any(word in data for word in words):
        chunk = port.read(4096)
        data += chunk
        log.write(chunk)
    if not any(word in data for word in words):
        raise TimeoutError(f'No {words} from the board')
    return data.decode(errors='replace')


def restart(openocd):
    """A RAM app can leave the boot ROM waiting before it listens on USB, and
    ordinary resets keep that state. The low-power watchdog's system stage
    clears it. Set it over the built-in JTAG. Writes no flash."""
    root = Path(openocd).resolve().parents[1]
    # The reset comes within the sleep and takes OpenOCD's USB device away,
    # so OpenOCD ends in an error. It turns the watchdog off if it exits first.
    commands = ('init; halt; write_memory 0x600b1c18 32 0x50d83aa1; write_memory 0x600b1c04 32 2000; '
                'write_memory 0x600b1c00 32 0xd0000102; resume; sleep 2500; shutdown')
    done = subprocess.run([openocd, '-s', root / 'share/openocd/scripts', '-f', 'board/esp32c5-builtin.cfg',
                           '-c', commands], timeout=20, check=False, capture_output=True)
    if not done.returncode:
        raise RuntimeError('The watchdog did not reset the board')
    time.sleep(3)


def connect(port, openocd):
    import esptool

    try:
        return esptool.detect_chip(port=port, connect_attempts=2)
    except esptool.FatalError:
        if not openocd:
            raise
    restart(openocd)
    return esptool.detect_chip(port=port)


def main():
    import esptool

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('build', type=Path)
    parser.add_argument('port')
    parser.add_argument('output', type=Path)
    parser.add_argument('--run', action='store_true', help='Arm the sweep instead of the self-test')
    parser.add_argument('--openocd', help='OpenOCD for ESP32, to recover a board that stopped answering')
    args = parser.parse_args()
    binary = args.build / 'hotlink.bin'
    config = json.loads((args.build / 'config/sdkconfig.json').read_text())
    check_image(config, esptool.cmds.LoadFirmwareImage('ESP32-C5', str(binary)), 'HOTLINK_CLOCK_SWEEP')
    args.output.mkdir(parents=True, exist_ok=False)
    chip = connect(args.port, args.openocd)
    try:
        if chip.CHIP_NAME != 'ESP32-C5':
            raise ValueError('Unexpected chip')
        esptool.cmds.load_ram(chip, SimpleNamespace(filename=str(binary)))
        port = chip._port
        port.timeout = .2
        with (args.output / 'console.log').open('wb') as log:
            read_until(port, [b'Send c to arm'], 15, log)
            port.write(b'c' if args.run else b't')
            if args.run:
                read_until(port, [b'ARMED'], 5, log)
                print('ARMED', flush=True)
                result = parse_sweep(read_until(port, [b'SWEEP_END'], 130, log) +
                                     port.read(64).decode(errors='replace'))
            else:
                result = dict(self_test=parse_self_test(read_until(port, [b'SELF_END'], 15, log)))
    finally:
        chip._port.close()
    result['sha256'] = hashlib.sha256(binary.read_bytes()).hexdigest()
    (args.output / 'results.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result))


if __name__ == '__main__':
    main()
