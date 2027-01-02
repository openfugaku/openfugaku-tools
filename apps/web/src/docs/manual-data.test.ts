import { expect, test } from 'vite-plus/test';
import { manualCameras, manualChapters, manualChaptersFor, manualPageFor } from './manual-data';

const section = (anchor: string, cameras: string[]) => ({ title: anchor, anchor, cameras });
const page = {
  title: 'FOCUS',
  summary: '',
  introduction: 'For everyone.',
  sections: [section('peaking', ['X70', 'X-T20']), section('zone', ['X70']), section('all', [])],
};

test('a page for one camera keeps only its sections and its introduction', () => {
  const own = { ...page, introductions: [{ cameras: ['X-T20'], text: 'For the X-T20.' }] };
  const shown = manualPageFor(own, 'X-T20')!;
  expect(shown.sections.map(({ anchor }) => anchor)).toEqual(['peaking', 'all']);
  expect(shown.introduction).toBe('For the X-T20.');
  expect(manualPageFor(own, 'X70')?.introduction).toBe('For everyone.');
  expect(manualPageFor(own)).toBe(own);
});

test('a page with nothing for a camera is left out', () => {
  const zone = { ...page, sections: [section('zone', ['X70'])] };
  expect(manualPageFor(zone, 'X-T20')).toBeUndefined();
  expect(manualPageFor({ ...page, cameras: ['X70'] }, 'X-T20')).toBeUndefined();
});

test('every camera’s contents are part of the whole manual, without empty chapters', () => {
  const all = new Set(manualChapters().flatMap(({ pages }) => pages.map(({ href }) => href)));
  expect(manualChaptersFor()).toEqual(manualChapters());
  for (const camera of manualCameras)
    for (const chapter of manualChaptersFor(camera)) {
      expect(chapter.pages.length, camera).toBeGreaterThan(0);
      for (const { href } of chapter.pages) expect(all).toContain(href);
    }
});
