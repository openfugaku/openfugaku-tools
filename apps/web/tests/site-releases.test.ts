import { expect, test } from 'vite-plus/test';
import { siteRelease } from '../src/site-releases';

test('lists SD card bundles alongside patches, once per published camera', () => {
  const release = siteRelease({
    tag_name: '2026.12.31',
    published_at: '2027-01-01T01:30:12Z',
    body: null,
    draft: false,
    assets: [
      { name: 'xs10-311.fmpatch', state: 'uploaded' },
      { name: 'XE5-112-sd-bundle.json', state: 'uploaded' },
      { name: 'XE5-112-XE5MOD.BIN', state: 'uploaded' },
      { name: 'XT4-212-sd-bundle.json', state: 'new' },
    ],
  });
  expect(release?.models).toEqual(['X-E5', 'X-S10']);
});

const mirroredDates = [
  ['0.0.0', '2026-10-19T14:08:41.000Z'],
  ['0.0.1', '2026-10-27T18:58:45.000Z'],
  ['0.2.0', '2026-11-21T00:07:23.000Z'],
  ['0.2.1', '2026-11-22T22:37:59.000Z'],
  ['0.2.2', '2026-11-24T16:56:30.000Z'],
  ['0.2.3', '2026-11-28T02:10:59.000Z'],
  ['0.2.4', '2026-12-03T03:21:29.000Z'],
  ['0.2.5', '2026-12-03T13:56:31.000Z'],
  ['0.2.6', '2026-12-03T21:15:49.000Z'],
  ['0.3.0', '2026-12-16T17:35:49.000Z'],
  ['0.3.1', '2026-12-20T04:44:16.000Z'],
] as const;

test('keeps original publication dates for all mirrored releases', () => {
  for (const [tag_name, publishedAt] of mirroredDates) {
    expect(
      siteRelease({
        tag_name,
        published_at: '2026-12-31T16:24:45Z',
        body: `Notes for ${tag_name}`,
        draft: false,
      }),
    ).toMatchObject({ version: tag_name, publishedAt });
  }
});

test('uses GitHub publication dates for releases without a mirrored date', () => {
  expect(
    siteRelease({
      tag_name: '0.4.0',
      published_at: '2026-12-31T16:24:45Z',
      body: 'New release',
      draft: false,
    }),
  ).toMatchObject({ version: '0.4.0', publishedAt: '2026-12-31T16:24:45.000Z' });
});
