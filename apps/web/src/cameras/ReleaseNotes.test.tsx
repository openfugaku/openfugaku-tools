import { render } from '@solidjs/web';
import { afterEach, expect, test } from 'vite-plus/test';
import { cameraGroups, ReleaseNotes } from './ReleaseNotes';
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});
test('limited Markdown renders headings, lists, emphasis, code and safe links', () => {
  const host = document.createElement('div');
  document.body.append(host);
  dispose = render(
    () => (
      <ReleaseNotes
        text={
          '## Changes\n- **Fast** and *clear* `menus`\n- [Read more](https://example.com)\n\n1. Test\n2. Report\n\n```\n<code>\n```'
        }
      />
    ),
    host,
  );
  expect(host.querySelector('h4')?.textContent).toBe('Changes');
  expect(host.querySelectorAll('li')).toHaveLength(4);
  expect(host.querySelector('strong')?.textContent).toBe('Fast');
  expect(host.querySelector('em')?.textContent).toBe('clear');
  expect(host.querySelector('a')?.target).toBe('_blank');
  expect(host.querySelector('pre code')?.textContent).toBe('<code>');
});
test('release content cannot inject HTML, images or script links', () => {
  const host = document.createElement('div');
  document.body.append(host);
  dispose = render(
    () => (
      <ReleaseNotes
        text={
          '<img src=x onerror=alert(1)>\n![image](https://example.com/image)\n[unsafe](javascript:alert)\n[safe](/recovery/)'
        }
      />
    ),
    host,
  );
  expect(host.querySelector('img, script')).toBeNull();
  expect(host.querySelectorAll('a')).toHaveLength(1);
  expect(host.querySelector('a')?.getAttribute('href')).toBe('/recovery/');
});

test('wrapped bullet text stays in its list item without an extra paragraph', () => {
  const host = document.createElement('div');
  document.body.append(host);
  dispose = render(
    () => (
      <ReleaseNotes
        text={
          '- **Faster menus.** Film simulation scrolling is about 4× cheaper, and themed\n  menus no longer redraw unchanged text.\n- Next item.'
        }
      />
    ),
    host,
  );
  expect(host.querySelectorAll('li')).toHaveLength(2);
  expect(host.querySelectorAll('p')).toHaveLength(0);
  expect(host.querySelector('li')?.textContent).toBe(
    'Faster menus. Film simulation scrolling is about 4× cheaper, and themed menus no longer redraw unchanged text.',
  );
  expect(host.querySelector('strong')?.textContent).toBe('Faster menus.');
});

test('uses the manual-notes destination and suppresses just the matching release title', () => {
  const host = document.createElement('div');
  dispose = render(
    () => (
      <ReleaseNotes
        title="Fujimod v0.2.0"
        text={
          '# FujiMod 0.2.0\n\n## Changes\n- [Highlight metering](feature:highlight_metering)\n- [Retired feature](feature:missing)'
        }
      />
    ),
    host,
  );
  expect([...host.querySelectorAll('h4')].map((heading) => heading.textContent)).toEqual([
    'Changes',
  ]);
  expect(host.querySelector('a.manual-feature-link')?.getAttribute('href')).toBe(
    '/docs/manual/metering/#shooting-menu--photometry',
  );
  expect(host.querySelectorAll('a')).toHaveLength(1);
  expect(host.textContent).toContain('Retired feature');
});

test('long lists are grouped by camera, shared changes first, without losing an item', () => {
  const shared = Array.from({ length: 11 }, (_, i) => `Shared ${i}`);
  expect(cameraGroups([...shared, 'Short. (X70)'].slice(1))).toBeUndefined();
  expect(cameraGroups([...shared, 'Save (RAW)', 'Same for all.'])).toBeUndefined();
  const host = document.createElement('div');
  document.body.append(host);
  const items = ['One. (X70)', 'Two. (X70, X-E2)', ...shared, 'Save (RAW)', 'Three. (X70)'];
  dispose = render(
    () => (
      <ReleaseNotes
        text={'Cameras: X70, X-E2, X-E2S.\n\n## Fixed\n\n' + items.map((i) => '- ' + i).join('\n')}
      />
    ),
    host,
  );
  expect([...host.querySelectorAll('summary')].map((s) => s.textContent)).toEqual([
    'X70, X-E2, X-E2S 12',
    'X70, X-E2 1',
    'X70 2',
  ]);
  expect(host.querySelectorAll('li')).toHaveLength(items.length);
  expect(host.querySelector('details:last-of-type li')?.textContent).toBe('One.');
});
