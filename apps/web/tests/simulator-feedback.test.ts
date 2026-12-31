import { test } from 'vite-plus/test';
import assert from 'node:assert/strict';
import { simulatorIssue } from '@fujimod/emulator-ui/ui/simulator-feedback';

test('both pathways prefill separate fields and preserve Unicode and punctuation', () => {
  for (const [model, id] of [
    ['X70', 'x70-110'],
    ['X-M1', 'xm1-150'],
  ]) {
    const camera = { model, id };
    const fault = {
      kind: 'guest-fault' as const,
      message: 'Execution fault',
      details: { device: 'SDIO', pc: '0x1234', stack: 'private long stack' },
    };
    for (const event of ['feedback', 'crash'] as const) {
      for (const description of ['', 'Dial freezes & resets? + idea 🦊']) {
        const modBuild = 'v42 / 2026-10-17T12:00:00Z';
        const submission = simulatorIssue(description, {
          event,
          camera,
          fault,
          modBuild,
          simulatorBuild: 'abc123 / 2026-10-17',
        });
        const url = new URL(submission.issue.url);
        assert.equal(url.origin + url.pathname, 'https://github.com/openfugaku/fujimod/issues/new');
        const query = url.searchParams;
        assert.equal(submission.description, description);
        assert.deepEqual(submission.issue.fields, Object.fromEntries(query));
        assert.equal(query.get('template'), `simulator-${event}.yml`);
        const labels = (query.get('labels') ?? '').split(',');
        assert(labels.includes(`Camera: ${model}`));
        assert.equal(labels.includes('bug'), event === 'crash');
        assert(!query.has('camera'));
        assert.equal(query.get('firmware'), id);
        assert.equal(query.get('feedback'), description);
        assert.equal(query.get('mod-build'), modBuild);
        assert.equal(query.get('simulator-build'), 'abc123 / 2026-10-17');
        assert.equal(query.has('crash'), event === 'crash');
        if (event === 'crash') {
          assert.match(query.get('crash')!, /The emulator stopped\nExecution fault\n/);
          assert.match(query.get('crash')!, /firmware .* · build abc123 \/ 2026-10-17/);
        }
        assert(!query.has('simulator-report'), 'a report attachment cannot be prefilled');
      }
    }
  }
});
test('unknown camera and stock firmware remain explicit without asking users to supply metadata', () => {
  const query = new URL(
    simulatorIssue('', {
      event: 'feedback',
      modBuild: 'Stock firmware (no mods)',
      simulatorBuild: 'abc123',
    }).issue.url,
  ).searchParams;
  assert(!query.has('camera'));
  assert.equal(query.get('firmware'), 'Not identified');
  assert.equal(query.get('mod-build'), 'Stock firmware (no mods)');
  assert.equal(query.get('labels'), 'Simulator');
});
