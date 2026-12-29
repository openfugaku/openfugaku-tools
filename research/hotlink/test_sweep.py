import unittest

from sweep import FRAMES, STEPS, parse_self_test, parse_sweep


def console(end='ok'):
    rows = [f'STEP {s} test={t} hz={1000000 * (s + 1)} frames=16 good=16 bits=0 late=0'
            for s in range(STEPS) for t in (2, 3)]
    return '\r\n'.join(['ARMED', *rows, 'BAD 3 1 00ff', f'SWEEP_END {end}', ''])


class TestSweep(unittest.TestCase):
    def test_complete_run(self):
        result = parse_sweep(console())
        self.assertEqual((result['result'], len(result['steps'])), ('ok', 2 * STEPS))
        self.assertEqual(parse_sweep(console('select'))['result'], 'select')

    def test_refuses_missing_or_impossible_rows(self):
        for old, new in [('STEP 3 test=2', 'step'), ('SWEEP_END ok', ''), ('good=16', 'good=17'),
                         ('STEP 0 test=2', 'STEP 0 test=3'), (f'frames={FRAMES}', 'frames=17')]:
            with self.assertRaises(ValueError):
                parse_sweep(console().replace(old, new, 1))

    def test_self_test_needs_every_rate(self):
        text = ''.join(f'SELF hz={s} send_us=9 faults=0\n' for s in range(STEPS)) + 'SELF_END failed=0\n'
        self.assertEqual(len(parse_self_test(text)), STEPS)
        with self.assertRaises(ValueError):
            parse_self_test(text.replace('SELF hz=3 ', ''))
