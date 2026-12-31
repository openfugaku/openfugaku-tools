// Report the tests that returned early. A Rust test cannot skip itself at run
// time, so a test whose inputs are absent prints "skipped: REASON" and returns,
// and the runner counts it as passed. This reads a nextest JUnit report that
// stores the output of passing tests and prints those tests as Markdown, for
// the job summary. It reports only: the exit status is 0 unless the report
// cannot be read.
import { existsSync, readFileSync } from 'node:fs';

type Skip = { test: string; reason: string };

const ENTITIES: Record<string, string> = {
  '&lt;': '<',
  '&gt;': '>',
  '&quot;': '"',
  '&apos;': "'",
  '&amp;': '&',
};

function text(xml: string): string {
  return xml
    .replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, '$1')
    .replace(/&(?:lt|gt|quot|apos|amp);/g, (entity) => ENTITIES[entity])
    .replace(/&#(x[0-9a-fA-F]+|\d+);/g, (_, code: string) =>
      String.fromCodePoint(
        code.startsWith('x') ? Number.parseInt(code.slice(1), 16) : Number.parseInt(code, 10),
      ),
    );
}

function attribute(tag: string, name: string): string {
  const match = new RegExp(`\\s${name}="([^"]*)"`).exec(tag);
  return match ? text(match[1]) : '';
}

export function skipped(report: string): { total: number; skips: Skip[] } {
  const skips: Skip[] = [];
  let total = 0;
  // A test case is self-closing when it stored no output.
  const cases = /<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g;
  for (const [, tag, body] of report.matchAll(cases)) {
    total += 1;
    if (!body || /<(?:failure|error)\b/.test(body)) continue;
    const test = `${attribute(tag, 'classname')} ${attribute(tag, 'name')}`.trim();
    const reasons = new Set<string>();
    for (const [, output] of body.matchAll(
      /<system-(?:out|err)>([\s\S]*?)<\/system-(?:out|err)>/g,
    )) {
      for (const line of text(output).split('\n')) {
        const match = /^skipped: (.+)$/.exec(line.trim());
        if (match) reasons.add(match[1]);
      }
    }
    for (const reason of reasons) skips.push({ test, reason });
  }
  return { total, skips };
}

export function summary(report: string): string {
  const { total, skips } = skipped(report);
  const tests = new Set(skips.map((skip) => skip.test)).size;
  const lines = ['### Tests that returned early', ''];
  if (tests === 0) {
    lines.push(`None of the ${total} tests in this report returned early.`);
    return `${lines.join('\n')}\n`;
  }
  lines.push(
    `${tests} of ${total} tests printed \`skipped:\` and returned without running their checks. They count as passed.`,
    '',
    '| Reason | Tests |',
    '| --- | ---: |',
  );
  const byReason = new Map<string, string[]>();
  for (const { test, reason } of skips) {
    byReason.set(reason, [...(byReason.get(reason) ?? []), test]);
  }
  const reasons = [...byReason].sort(
    ([a, left], [b, right]) => right.length - left.length || a.localeCompare(b),
  );
  for (const [reason, names] of reasons) {
    lines.push(`| ${reason.replaceAll('|', '\\|')} | ${names.length} |`);
  }
  lines.push('', '<details><summary>Tests</summary>', '');
  for (const [reason, names] of reasons) {
    for (const name of names.sort()) lines.push(`- \`${name}\`: ${reason}`);
  }
  lines.push('', '</details>');
  return `${lines.join('\n')}\n`;
}

if (import.meta.main) {
  const path = process.argv[2];
  if (!path) {
    console.error('usage: node scripts/ci/skipped-tests.ts JUNIT.xml');
    process.exitCode = 2;
  } else if (!existsSync(path)) {
    // The test run stopped before it wrote a report; its own step says why.
    process.stdout.write(`### Tests that returned early\n\nNo test report at \`${path}\`.\n`);
  } else {
    process.stdout.write(summary(readFileSync(path, 'utf8')));
  }
}
