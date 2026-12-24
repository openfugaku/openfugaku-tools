import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { skipped, summary } from './skipped-tests.ts';

const REPORT = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="5" failures="1" errors="0">
  <testsuite name="fujimod-emulator-camera::integration" tests="5" failures="1">
    <testcase name="xt5_rec::stock_boots_to_rec" classname="fujimod-emulator-camera::integration" time="0.01">
      <system-err>skipped: firmware library has no X-T5 4.31 update
</system-err>
    </testcase>
    <testcase name="xt5_panel::holds" classname="fujimod-emulator-camera::integration" time="0.01">
      <system-out>running 1 test
</system-out>
      <system-err><![CDATA[skipped: firmware library has no X-T5 4.31 update
]]></system-err>
    </testcase>
    <testcase name="x70_rec::rom" classname="fujimod-camera::integration" time="0.01">
      <system-err>note
  skipped: firmware library has no boot ROM for x70-110 &amp; no &lt;rom&gt;
</system-err>
    </testcase>
    <testcase name="catalog::plans" classname="fujimod-emulator-camera::integration" time="1.2"/>
    <testcase name="x70_rec::broken" classname="fujimod-camera::integration" time="0.2">
      <failure message="panicked">assertion failed</failure>
      <system-err>skipped: this output belongs to a failed test
</system-err>
    </testcase>
  </testsuite>
</testsuites>
`;

await test('finds the tests that printed a skip and passed', () => {
  const { total, skips } = skipped(REPORT);
  assert.equal(total, 5);
  assert.deepEqual(skips, [
    {
      test: 'fujimod-emulator-camera::integration xt5_rec::stock_boots_to_rec',
      reason: 'firmware library has no X-T5 4.31 update',
    },
    {
      test: 'fujimod-emulator-camera::integration xt5_panel::holds',
      reason: 'firmware library has no X-T5 4.31 update',
    },
    {
      test: 'fujimod-camera::integration x70_rec::rom',
      reason: 'firmware library has no boot ROM for x70-110 & no <rom>',
    },
  ]);
});

await test('summarizes by reason, most tests first', () => {
  const text = summary(REPORT);
  assert.match(text, /3 of 5 tests printed `skipped:`/);
  const first = text.indexOf('| firmware library has no X-T5 4.31 update | 2 |');
  const second = text.indexOf('| firmware library has no boot ROM for x70-110 & no <rom> | 1 |');
  assert.ok(first > 0 && second > first, text);
  assert.match(
    text,
    /- `fujimod-camera::integration x70_rec::rom`: firmware library has no boot ROM/,
  );
});

await test('says so when no test returned early', () => {
  const report =
    '<testsuites><testsuite><testcase name="a" classname="b"/></testsuite></testsuites>';
  assert.match(summary(report), /None of the 1 tests in this report returned early\./);
});

await test('a missing report is reported, not an error', () => {
  const result = spawnSync('node', [
    fileURLToPath(new URL('./skipped-tests.ts', import.meta.url)),
    fileURLToPath(new URL('../../target/ci/no-such-junit.xml', import.meta.url)),
  ]);
  assert.equal(result.status, 0, result.stderr?.toString());
  assert.match(result.stdout.toString(), /No test report at/);
});
