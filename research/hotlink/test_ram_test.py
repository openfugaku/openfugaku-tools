import unittest
from types import SimpleNamespace

from ram_test import check_image, validate


def fixture():
    lines = ['Internal SPI2 RX mode 0']
    for run in range(1, 4):
        lines.append(f'RUN {run}')
        for size, dma in [(16, 0), (16, 1), (64, 0), (64, 1), (256, 1), (1024, 1)]:
            for depth in [1, 2, 4]:
                lines.append(f'RX bytes={size} depth={depth} dma={dma} frames=128 '
                             'gap_sum_us=127 gap_max_us=1 span_us=5010')
    return '\r\n'.join([*lines, 'RX PASS', ''])


class TestInternalRx(unittest.TestCase):
    def test_requires_all_runs(self):
        console = fixture()
        self.assertEqual(len(validate(console)), 54)
        for original in ('RUN 2', 'RX PASS', 'RX bytes=16'):
            with self.assertRaises(ValueError):
                validate(console.replace(original, 'STOP', 1))

    def test_bad_counts_order_and_timing(self):
        for old, new in [('frames=128', 'frames=127'), ('depth=2', 'depth=1'),
                         ('dma=1', 'dma=0'), ('gap_sum_us=127', 'gap_sum_us=128'),
                         ('span_us=5010', 'span_us=20')]:
            with self.assertRaises(ValueError):
                validate(fixture().replace(old, new, 1))

    def test_restrict_load_to_ram_test(self):
        config = dict(IDF_TARGET='esp32c5', APP_BUILD_TYPE_RAM=True,
                      APP_BUILD_TYPE_PURE_RAM_APP=True, HOTLINK_INTERNAL_TEST=True,
                      ESP_CONSOLE_USB_SERIAL_JTAG=True)
        segment = SimpleNamespace(addr=0x40800000, data=bytes(32))
        image = SimpleNamespace(entrypoint=segment.addr, segments=[segment])
        check_image(config, image)
        for key in config:
            with self.assertRaises(ValueError):
                check_image(dict(config, **{key: False}), image)
        image.entrypoint += 32
        with self.assertRaises(ValueError):
            check_image(config, image)
        image.entrypoint = segment.addr = 0x42000000
        with self.assertRaises(ValueError):
            check_image(config, image)
