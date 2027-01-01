import { expect, test } from 'vite-plus/test';
import type { SdCardFile, PatchFirmware } from '../../patch/catalog';
import type { Firmware } from '../../catalog';
import xt4 from '../../../../../catalog/firmware/xt4/2.12/firmware.json';
import { storeName, validateOtaRelease, type SdBootV2Release } from '../../ota/release';
import {
  sdBootV2Files,
  sdBootV2For,
  sdBootV2Plan,
  conflicting,
  offered,
  releaseCameras,
  type CardCamera,
} from './plan';

import { initialCameraSelection } from './selection';

const digest = (c: string) => c.repeat(64);
const release = (id: string, mods: number, sha: string) =>
  ({
    id,
    model: id.toUpperCase(),
    version: '1.00',
    sha256: sha,
    mods: Array(mods).fill('m'),
  }) as PatchFirmware;
const camera = (id: string, processor = 'EXR Processor II'): CardCamera => ({
  id,
  model: id,
  version: '1.00',
  processor,
  mods: ['recipes'],
  download_url: 'https://example.org/',
});
const file = (path: string, sha: string, processor?: string): SdCardFile => ({
  path,
  asset: storeName(sha),
  sha256: sha,
  bytes: 3,
  ...(processor ? { processor } : {}),
});
const firmwareFile = (path: string, sha: string, firmware: string): SdCardFile => ({
  path,
  asset: storeName(sha),
  sha256: sha,
  bytes: 3,
  firmware,
});

test('the checklist lists cameras whose processor has complete SD boot files, most mods first', () => {
  const catalog = [
    { sha256: digest('a'), processor: 'EXR Processor II' },
    { sha256: digest('b'), processor: 'EXR Processor II' },
  ] as Firmware[];
  const card = [
    file('FFBOOT.BIN', digest('1'), 'EXR Processor II'),
    file('FFSYS.BIN', digest('2'), 'EXR Processor II'),
    file('FM_EXR2.BIN', digest('3'), 'EXR Processor II'),
  ];
  const cameras = releaseCameras(
    [
      release('x70-110', 3, digest('a')),
      release('xe2-411', 9, digest('b')),
      release('x-c', 20, digest('c')),
    ],
    catalog,
    card,
  );
  expect(cameras.map((entry) => [entry.id, entry.mods.length])).toEqual([
    ['XE2-411', 9],
    ['X70-110', 3],
  ]);
  const partial = card.slice(0, 2);
  expect(releaseCameras([release('x70-110', 3, digest('a'))], catalog, partial)).toEqual([]);
  expect(releaseCameras([release('x70-110', 3, digest('a'))], catalog, [])).toEqual([]);
});

test('X-Processor Pro cameras need shared processor boot files and firmware-scoped FFSYS.BIN', () => {
  const catalog = [{ sha256: digest('a'), processor: 'X-Processor Pro' }] as Firmware[];
  const releaseCard = [
    file('FFBOOT.BIN', digest('1'), 'X-Processor Pro'),
    file('FFAUTO.BIN', digest('3'), 'X-Processor Pro'),
    firmwareFile('FFSYS.BIN', digest('2'), 'xt20-211'),
  ];
  const releases = [release('xt20-211', 4, digest('a'))];
  expect(releaseCameras(releases, catalog, releaseCard).map((entry) => entry.id)).toEqual([
    'XT20-211',
  ]);
  for (const name of ['FFBOOT.BIN', 'FFSYS.BIN', 'FFAUTO.BIN'])
    expect(
      releaseCameras(
        releases,
        catalog,
        releaseCard.filter((entry) => entry.path !== name),
      ),
    ).toEqual([]);
  // Firmware-scoped FFBOOT.BIN/FFAUTO.BIN and processor-scoped FFSYS.BIN do not satisfy XPP lookup.
  expect(
    releaseCameras(releases, catalog, [
      firmwareFile('FFBOOT.BIN', digest('1'), 'xt20-211'),
      firmwareFile('FFAUTO.BIN', digest('3'), 'xt20-211'),
      firmwareFile('FFSYS.BIN', digest('2'), 'xt20-211'),
    ]),
  ).toEqual([]);
  expect(
    releaseCameras(releases, catalog, [
      file('FFBOOT.BIN', digest('1'), 'X-Processor Pro'),
      file('FFAUTO.BIN', digest('3'), 'X-Processor Pro'),
      file('FFSYS.BIN', digest('2'), 'X-Processor Pro'),
    ]),
  ).toEqual([]);
});

test('an X-Processor Pro plan writes its boot files, manifests, store files and optional LUTs', () => {
  const card = [
    file('FFBOOT.BIN', digest('1'), 'X-Processor Pro'),
    file('FFAUTO.BIN', digest('3'), 'X-Processor Pro'),
    firmwareFile('FFSYS.BIN', digest('2'), 'xt20-211'),
    file('FUJIMOD/LUTS/FUJI.CUB', digest('4')),
    file('FUJIMOD/RECIPES/A.JSN', digest('5')),
  ];
  const releases = new Map<string, SdBootV2Release>([
    [
      'XT20-211',
      {
        firmware: 'XT20-211',
        version: '1',
        fs: { '/firmware.patch': { sha256: digest('6'), size: 7 } },
      },
    ],
  ]);
  const cameraWithLut = {
    ...camera('XT20-211', 'X-Processor Pro'),
    mods: ['recipes', 'lut-live-preview'],
  };
  const plan = sdBootV2Plan({
    cameras: [cameraWithLut],
    card,
    releases,
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files.map((entry) => entry.path).sort()).toEqual([
    'FFAUTO.BIN',
    'FFBOOT.BIN',
    'FFSYS.BIN',
    'FUJIMOD/LUTS/FUJI.CUB',
    'FUJIMOD/RECIPES/A.JSN',
    `FUJIMOD/SYSTEM/STORE/${storeName(digest('6'))}`,
    'FUJIMOD/SYSTEM/XT20-211/A.JSN',
    'FUJIMOD/SYSTEM/XT20-211/STATE.JSN',
  ]);
  const withoutLut = sdBootV2Plan({
    cameras: [{ ...cameraWithLut, mods: ['recipes'] }],
    card,
    releases,
    processorTags: {},
    excluded: new Set(),
  });
  expect(withoutLut.files.map((entry) => entry.path)).not.toContain('FUJIMOD/LUTS/FUJI.CUB');
});

test('the install steps name each processor’s automatic boot file and the files to delete', () => {
  expect(sdBootV2For('EXR Processor II')).toMatchObject({
    automatic: 'FM_EXR2.BIN',
    remove: ['FFBOOT.BIN', 'FM_EXR2.BIN'],
  });
  expect(sdBootV2For('X-Processor Pro')).toMatchObject({
    automatic: 'FFAUTO.BIN',
    remove: ['FFBOOT.BIN', 'FFAUTO.BIN', 'FFSYS.BIN'],
  });
});

test('store names and release manifests follow the camera update layer', () => {
  expect(storeName('e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855')).toBe(
    'E3B0C442.98F',
  );
  const fs = { '/firmware.patch': { sha256: digest('a'), size: 3 } };
  expect(validateOtaRelease({ firmware: 'X70-110', version: '1', fs }, 'X70-110').fs).toEqual(fs);
  for (const value of [
    { firmware: 'XE2-411', version: '1', fs },
    { firmware: 'X70-110', version: '1', date: '21 Nov', fs },
    { firmware: 'X70-110', version: '1', commit: 'not-hex', fs },
    { firmware: 'X70-110', version: '1', fs: { 'firmware.patch': fs['/firmware.patch'] } },
    { firmware: 'X70-110', version: '1', fs: { '/a/../b': fs['/firmware.patch'] } },
    // Two contents under one store name would overwrite each other on the card.
    {
      firmware: 'X70-110',
      version: '1',
      fs: {
        '/a': { sha256: digest('a'), size: 1 },
        '/b': { sha256: `${'a'.repeat(11)}${'b'.repeat(53)}`, size: 1 },
      },
    },
  ])
    expect(() => validateOtaRelease(value, 'X70-110')).toThrow();
});

test('the plan writes boot files, chosen card files, both manifests and one copy of each store file', () => {
  const card = [
    file('FFBOOT.BIN', digest('1'), 'EXR Processor II'),
    file('FFSYS.BIN', digest('2'), 'EXR Processor II'),
    file('FM_EXR2.BIN', digest('3'), 'EXR Processor II'),
    file('FUJIMOD/RECIPES/A.JSN', digest('4')),
    file('FUJIMOD/RECIPES/B.JSN', digest('5')),
  ];
  const shared = { sha256: digest('6'), size: 10 };
  const releases = new Map<string, SdBootV2Release>([
    ['X70-110', { firmware: 'X70-110', version: '1', fs: { '/etc/ssl/cert.pem': shared } }],
    [
      'XE2-411',
      {
        firmware: 'XE2-411',
        version: '1',
        date: '2026-11-21',
        commit: 'c'.repeat(40),
        fs: { '/etc/ssl/cert.pem': shared, '/firmware.patch': { sha256: digest('7'), size: 5 } },
      },
    ],
  ]);
  const plan = sdBootV2Plan({
    cameras: [camera('X70-110'), camera('XE2-411')],
    card,
    releases,
    processorTags: {},
    excluded: new Set(['FUJIMOD/RECIPES/B.JSN']),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files.map((entry) => entry.path).sort()).toEqual([
    'FFBOOT.BIN',
    'FFSYS.BIN',
    'FM_EXR2.BIN',
    'FUJIMOD/RECIPES/A.JSN',
    `FUJIMOD/SYSTEM/STORE/${storeName(digest('6'))}`,
    `FUJIMOD/SYSTEM/STORE/${storeName(digest('7'))}`,
    'FUJIMOD/SYSTEM/X70-110/A.JSN',
    'FUJIMOD/SYSTEM/X70-110/STATE.JSN',
    'FUJIMOD/SYSTEM/XE2-411/A.JSN',
    'FUJIMOD/SYSTEM/XE2-411/STATE.JSN',
  ]);
  const manifest = plan.files.find((entry) => entry.path === 'FUJIMOD/SYSTEM/XE2-411/A.JSN')!;
  expect(manifest.from === 'data' && JSON.parse(new TextDecoder().decode(manifest.data))).toEqual({
    gen: 1,
    version: '1',
    date: '2026-11-21',
    commit: 'c'.repeat(40),
    fs: { '/etc/ssl/cert.pem': digest('6'), '/firmware.patch': digest('7') },
  });
});

test('store files carry the release tag of the camera whose manifest names them', () => {
  const card = ['FFBOOT.BIN', 'FFSYS.BIN', 'FM_EXR2.BIN'].map((path, index) =>
    file(path, digest(String(index + 1)), 'EXR Processor II'),
  );
  const plan = sdBootV2Plan({
    cameras: [camera('X70-110'), camera('XE2-411')],
    card,
    releases: new Map<string, SdBootV2Release>([
      [
        'X70-110',
        {
          firmware: 'X70-110',
          version: '1',
          fs: { '/firmware.patch': { sha256: digest('4'), size: 3 } },
        },
      ],
      [
        'XE2-411',
        {
          firmware: 'XE2-411',
          version: '1',
          fs: { '/firmware.patch': { sha256: digest('5'), size: 3 } },
        },
      ],
    ]),
    firmwareTags: { 'x70-110': 'v1', 'xe2-411': 'v2' },
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files.filter((entry) => entry.from === 'store')).toMatchObject([
    { name: storeName(digest('4')), releaseTag: 'v1' },
    { name: storeName(digest('5')), releaseTag: 'v2' },
  ]);
});

test('missing boot files or release manifests stop the download', () => {
  const plan = sdBootV2Plan({
    cameras: [camera('X70-110')],
    card: [file('FFBOOT.BIN', digest('1'), 'EXR Processor II')],
    releases: new Map(),
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([
    'This release has no FFSYS.BIN, FM_EXR2.BIN for EXR Processor II cameras.',
    'The X70-110 release files are unavailable.',
  ]);
  expect(
    sdBootV2Plan({
      cameras: [],
      card: [],
      releases: new Map(),
      processorTags: {},
      excluded: new Set(),
    }).problems,
  ).toHaveLength(1);
  expect(sdBootV2Files([], 'Other').missing).toEqual([]);
});

test('cameras whose root files differ from the chosen cameras’ cannot join the card', () => {
  const card = [
    file('FFBOOT.BIN', digest('1'), 'EXR Processor II'),
    file('FFSYS.BIN', digest('2'), 'EXR Processor II'),
    file('FM_EXR2.BIN', digest('3'), 'EXR Processor II'),
    file('FFBOOT.BIN', digest('4'), 'X-Processor Pro'),
    file('FFAUTO.BIN', digest('6'), 'X-Processor Pro'),
    firmwareFile('FFSYS.BIN', digest('5'), 'xt20-211'),
    firmwareFile('FFSYS.BIN', digest('8'), 'xh1-215'),
  ];
  const x70 = camera('X70-110');
  const xe2 = camera('XE2-411');
  const xt20 = camera('XT20-211', 'X-Processor Pro');
  const xh1 = camera('XH1-215', 'X-Processor Pro');
  const all = [x70, xe2, xt20, xh1];
  expect([...conflicting(all, [x70], card)]).toEqual(['XT20-211', 'XH1-215']);
  expect([...conflicting(all, [x70, xe2], card)]).toEqual(['XT20-211', 'XH1-215']);
  expect(conflicting([x70, xe2], [x70, xe2], card).size).toBe(0);
  expect(conflicting(all, [xt20], card)).toEqual(new Set(['X70-110', 'XE2-411', 'XH1-215']));
  expect(conflicting([xt20, xh1], [xh1], card)).toEqual(new Set(['XT20-211']));
  expect([...conflicting(all, [], card)]).toEqual([]);
  // Two X-Processor Pro bodies cannot share a card even with identical FFSYS.BIN or an empty card.
  expect(conflicting([xt20, xh1], [xt20], [])).toEqual(new Set(['XH1-215']));
  const plan = sdBootV2Plan({
    cameras: [xt20, xh1],
    card,
    releases: new Map([
      ['XT20-211', { firmware: 'XT20-211', version: '1', fs: {} }],
      ['XH1-215', { firmware: 'XH1-215', version: '1', fs: {} }],
    ]),
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toContain('Choose one X-Processor Pro camera per SD card.');
});

test('recipe and film files are offered only to cameras whose release has the mod that reads them', () => {
  const recipe = file('FUJIMOD/RECIPES/A.JSN', digest('a'));
  const film = file('FUJIMOD/FILMS/A.FLM', digest('b'));
  const lut = file('FUJIMOD/LUTS/FUJI.CUB', digest('d'));
  const other = file('FUJIMOD/NOTES.TXT', digest('c'));
  const plain = { ...camera('X70-110'), mods: ['fujimod'] };
  expect([recipe, film, lut, other].map((entry) => offered(entry, [plain]))).toEqual([
    false,
    false,
    false,
    true,
  ]);
  expect(offered(recipe, [plain, camera('XE2-411')])).toBe(true);
  expect(offered(film, [{ ...plain, mods: ['card-films'] }])).toBe(true);
  expect(offered(lut, [{ ...plain, mods: ['lut-live-preview'] }])).toBe(true);
});

test('a firmware’s own SD card files never join other cameras’ cards', () => {
  const card = [
    file('FFBOOT.BIN', digest('1'), 'EXR Processor II'),
    file('FFSYS.BIN', digest('2'), 'EXR Processor II'),
    file('FM_EXR2.BIN', digest('3'), 'EXR Processor II'),
    { ...file('FUJIMOD/SETTINGS.JSN', digest('4')), firmware: 'xt4-212', card: 'rescue' },
    file('FUJIMOD/NOTES.TXT', digest('5')),
  ];
  const plan = sdBootV2Plan({
    cameras: [camera('X70-110')],
    card,
    releases: new Map([['X70-110', { firmware: 'X70-110', version: '1', fs: {} }]]),
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files.map((entry) => entry.path)).not.toContain('FUJIMOD/SETTINGS.JSN');
  expect(plan.files.map((entry) => entry.path)).toContain('FUJIMOD/NOTES.TXT');
});

test('home and release downloads start with every compatible camera, including later processors', () => {
  const cameras = [
    camera('X70'),
    camera('X-E2'),
    camera('X-E2S'),
    camera('X-T20', 'Pro'),
    camera('X-T5', 'XP5'),
  ];
  const files = [
    file('FFBOOT.BIN', digest('a'), 'EXR Processor II'),
    file('FFBOOT.BIN', digest('b'), 'Pro'),
    file('OTHER.BIN', digest('c'), 'XP5'),
  ];
  for (const params of [undefined, new URLSearchParams('view=notes')]) {
    expect([...initialCameraSelection(cameras, files, params).ids]).toEqual([
      'X70',
      'X-E2',
      'X-E2S',
      'X-T5',
    ]);
  }
  const select = (query: string) =>
    initialCameraSelection(cameras, files, new URLSearchParams(query));
  expect([...select('body=xe2s').ids]).toEqual(['X-E2S']);
  expect([...select('body=x70&body=xe2s').ids]).toEqual(['X70', 'X-E2S']);
  expect([...select('body=xt20&body=xt5').ids]).toEqual(['X-T20', 'X-T5']);
  for (const query of ['body=x70&body=unknown', 'body=xt20&body=x70']) {
    expect(select(query).ids.size).toBe(0);
    expect(select(query).error).toBeTruthy();
  }
});

test('a model folder binds the manifest to one firmware version', () => {
  const cameras = [camera('X100VI-131'), camera('X100VI-132')];
  const releases = new Map(cameras.map(({ id }) => [id, { firmware: id, version: '1', fs: {} }]));
  expect(conflicting(cameras, [cameras[0]], [])).toEqual(new Set(['X100VI-132']));
  const { files, problems } = sdBootV2Plan({
    cameras,
    card: [],
    releases,
    processorTags: {},
    excluded: new Set(),
  });
  expect(problems).toContain('Choose one firmware version for X100VI-132.');
  const manifests = files.filter((file) => file.path === 'FUJIMOD/SYSTEM/X100VI/A.JSN');
  expect(manifests).toHaveLength(1);
  const [manifest] = manifests;
  if (manifest.from !== 'data') throw Error('Expected an inline manifest.');
  expect(JSON.parse(new TextDecoder().decode(manifest.data)).firmware).toBe('X100VI-131');
});

test('manual X-Processor 4 SD cards use only their own two root files', () => {
  const processor = 'X-Processor 4';
  const manual = camera('XT3-511', processor);
  const card = [
    firmwareFile('FFINIT.BIN', digest('1'), 'xt3-511'),
    firmwareFile('FFBOOT.BIN', digest('2'), 'xt3-511'),
    firmwareFile('FFBOOT.BIN', digest('3'), 'xt4-212'),
    file('FUJIMOD/RECIPES/A.JSN', digest('4')),
    file('FUJIMOD/SETTINGS.JSN', digest('5')),
  ];
  const input = {
    cameras: [manual],
    card,
    releases: new Map<string, SdBootV2Release>(),
    processorTags: {},
    excluded: new Set<string>(),
  };
  const plan = sdBootV2Plan(input);
  expect(plan.problems).toEqual([]);
  expect(plan.files).toEqual(card.slice(0, 2).map((row) => ({ ...row, from: 'release' })));
  expect(sdBootV2For(processor)?.automatic).toBeNull();
  expect(sdBootV2Plan({ ...input, card: card.slice(1) }).problems[0]).toContain('FFINIT.BIN');
  const other = camera('X70-110');
  expect(conflicting([other], [manual], card)).toContain(other.id);
  expect(conflicting([manual], [other], card)).toContain(manual.id);
  expect(sdBootV2Plan({ ...input, cameras: [other, manual] }).problems).toHaveLength(1);
  const entry = release('xt3-511', 1, digest('a'));
  const catalog = [{ sha256: entry.sha256, processor }] as Firmware[];
  expect(releaseCameras([{ ...entry, image_mode: 'xp4-sd-boot-v2' }], catalog, card)).toEqual([]);
  expect(
    releaseCameras([{ ...entry, image_mode: 'xp4-sd-boot-v2-manual' }], catalog, card),
  ).toHaveLength(1);
});

test('the X-T4 is offered once a release has both its files and the manual image', () => {
  const processor = 'X-Processor 4';
  const catalog = [{ sha256: xt4.update.sha256, processor }] as Firmware[];
  const entry = {
    ...release(xt4.id, 1, xt4.update.sha256),
    model: 'X-T4',
    version: xt4.version,
    image_mode: 'xp4-sd-boot-v2-manual',
  };
  const card = [
    firmwareFile('FFINIT.BIN', digest('1'), xt4.id),
    firmwareFile('FFBOOT.BIN', digest('2'), xt4.id),
  ];
  const others = ['FFINIT.BIN', 'FFBOOT.BIN'].map((path) =>
    firmwareFile(path, digest('3'), 'xs10-311'),
  );
  // Not before the release has the X-T4's own files.
  for (const files of [[], card.slice(0, 1), card.slice(1), others])
    expect(releaseCameras([entry], catalog, files)).toEqual([]);
  expect(releaseCameras([], catalog, card)).toEqual([]);

  const cameras = releaseCameras([entry], catalog, [...card, ...others]);
  expect(cameras).toMatchObject([{ id: 'XT4-212', model: 'X-T4', version: '2.12', processor }]);
  const plan = sdBootV2Plan({
    cameras,
    card: [...card, ...others, file('FUJIMOD/RECIPES/A.JSN', digest('4'))],
    releases: new Map(),
    firmwareTags: { [xt4.id]: '1.0.0' },
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files).toEqual(card.map((row) => ({ ...row, from: 'release', releaseTag: '1.0.0' })));
});

/** The files a release publishes for one automatic X-Processor 4 body. */
const xp4Card = (id: string): SdCardFile[] => [
  { ...firmwareFile('FFINIT.BIN', digest('1'), id), card: 'install' },
  { ...firmwareFile('FFBOOT.BIN', digest('2'), id), card: 'install' },
  { ...firmwareFile('FFBOOT.BIN', digest('3'), id), card: 'rescue' },
  { ...firmwareFile('FUJIMOD/SETTINGS.JSN', digest('4'), id), card: 'rescue' },
];
const xp4Entry: PatchFirmware = {
  ...release(xt4.id, 1, xt4.update.sha256),
  image_mode: 'xp4-sd-boot-v2',
  patch_sha256: digest('5'),
};

test('an automatic X-Processor 4 body is offered only with all its install and rescue files', () => {
  const processor = 'X-Processor 4';
  const catalog = [{ sha256: xt4.update.sha256, processor }] as Firmware[];
  const card = xp4Card(xt4.id);
  const ids = (files: readonly SdCardFile[], entry = xp4Entry) =>
    releaseCameras([entry], catalog, files).map(({ id }) => id);
  expect(ids(card)).toEqual(['XT4-212']);
  for (const missing of card) expect(ids(card.filter((row) => row !== missing))).toEqual([]);
  expect(ids(xp4Card('xs10-311'))).toEqual([]);
  expect(ids([...xp4Card('xs10-311'), ...card.slice(1)])).toEqual([]);
  expect(ids(card, { ...xp4Entry, patch_sha256: undefined })).toEqual([]);
  // The two kinds of release never pass for each other.
  expect(ids(card, { ...xp4Entry, image_mode: 'xp4-sd-boot-v2-manual' })).toEqual([]);
});

test('an automatic X-Processor 4 SD card holds FFINIT.BIN and FFBOOT.BIN alone, without settings', () => {
  const processor = 'X-Processor 4';
  const card = xp4Card(xt4.id);
  const files = [
    ...card,
    { ...firmwareFile('FUJIMOD/SETTINGS.JSN', digest('6'), xt4.id), card: 'install' },
    file('FUJIMOD/RECIPES/A.JSN', digest('7')),
  ];
  const catalog = [{ sha256: xt4.update.sha256, processor }] as Firmware[];
  const cameras = releaseCameras([xp4Entry], catalog, files);
  const plan = sdBootV2Plan({
    cameras,
    card: files,
    releases: new Map(),
    firmwareTags: { [xt4.id]: '1.0.0' },
    processorTags: {},
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  expect(plan.files).toEqual(
    card.slice(0, 2).map((row) => ({ ...row, from: 'release', releaseTag: '1.0.0' })),
  );
  expect(sdBootV2For(processor, 'xp4-sd-boot-v2')).toMatchObject({
    automatic: 'FFBOOT.BIN',
    remove: ['FFINIT.BIN', 'FFBOOT.BIN'],
    rescue: true,
  });
  // It needs its own SD card, so it is not chosen ahead of cameras that share one.
  const x70 = camera('X70-110');
  expect(conflicting([x70], cameras, files)).toContain(x70.id);
  expect([...initialCameraSelection([...cameras, x70], files).ids]).toEqual([x70.id]);
  expect([...initialCameraSelection(cameras, files).ids]).toEqual(['XT4-212']);
});

test('the X-E5 SD card holds its two boot files and its mod file alone', () => {
  const processor = 'X-Processor 5';
  const stock = digest('a');
  const catalog = [{ sha256: stock, processor }] as Firmware[];
  const entry = {
    ...release('xe5-112', 1, stock),
    model: 'X-E5',
    version: '1.12',
    image_mode: 'xp5-sd-boot-v2',
  };
  const card = [
    file('marble_init.bin', digest('1'), processor),
    file('FUJIMOD.BIN', digest('2'), processor),
    firmwareFile('FFDB/XE5MOD.BIN', digest('3'), 'xe5-112'),
  ];
  const others = [
    firmwareFile('FFDB/OTHERMOD.BIN', digest('4'), 'xt5-431'),
    file('FUJIMOD/RECIPES/A.JSN', digest('5')),
  ];
  for (const missing of card)
    expect(
      releaseCameras([entry], catalog, [...card.filter((row) => row !== missing), ...others]),
    ).toEqual([]);

  const cameras = releaseCameras([entry], catalog, [...card, ...others]);
  expect(cameras).toMatchObject([{ id: 'XE5-112', model: 'X-E5', processor }]);
  const input = {
    cameras,
    card: [...card, ...others],
    releases: new Map<string, SdBootV2Release>(),
    firmwareTags: { 'xe5-112': 'body' },
    processorTags: { [processor]: 'boot' },
    excluded: new Set<string>(),
  };
  const plan = sdBootV2Plan(input);
  expect(plan.problems).toEqual([]);
  expect(plan.files).toEqual([
    { ...card[0], from: 'release', releaseTag: 'boot' },
    { ...card[1], from: 'release', releaseTag: 'boot' },
    { ...card[2], from: 'release', releaseTag: 'body' },
  ]);
  expect(sdBootV2Plan({ ...input, card: card.slice(0, 2) }).problems).toEqual([
    'This release has no FFDB mod file for X-Processor 5 cameras.',
  ]);

  // It needs its own SD card.
  const second = { ...cameras[0], id: 'XT5-431', model: 'X-T5' };
  const x70 = camera('X70-110');
  expect(conflicting([x70, second], cameras, input.card)).toEqual(new Set([x70.id, second.id]));
  expect(sdBootV2For(processor)).toMatchObject({ automatic: null, holdUntilShooting: true });
});

test('XP4 shares the boot pair and store while each camera has its own manifest and state', () => {
  const processor = 'X-Processor 4';
  const ids = ['xt4-212', 'xs10-311'];
  const entries = ids.map((id, i) => ({
    ...xp4Entry,
    id,
    sha256: digest(String(i)),
    release_manifest: id.toUpperCase() + '-latest.json',
  }));
  const catalog = entries.map(({ sha256 }) => ({ sha256, processor })) as Firmware[];
  const card = [
    file('FFINIT.BIN', digest('3'), processor),
    file('FFBOOT.BIN', digest('4'), processor),
    ...ids.flatMap((id) => xp4Card(id).filter((row) => row.card === 'rescue')),
  ];
  const cameras = releaseCameras(entries, catalog, card);
  expect(cameras).toHaveLength(2);
  expect(conflicting(cameras, cameras, card).size).toBe(0);
  expect(releaseCameras(entries, catalog, card.slice(1))).toEqual([]);
  const releases = new Map(
    cameras.map(({ id }, i) => [
      id,
      {
        firmware: id,
        version: '1',
        fs: {
          '/boot/fujimod.bin': { sha256: digest(String(i + 5)), size: 100 },
          '/etc/ssl/cert.pem': { sha256: digest('7'), size: 8 },
        },
      },
    ]),
  );
  const plan = sdBootV2Plan({ cameras, card, releases, processorTags: {}, excluded: new Set() });
  expect(plan.problems).toEqual([]);
  expect(plan.files.map((f) => f.path).sort()).toEqual(
    [
      'FFINIT.BIN',
      'FFBOOT.BIN',
      ...ids.flatMap((id) =>
        ['A.JSN', 'STATE.JSN'].map((name) => `FUJIMOD/SYSTEM/${id.toUpperCase()}/${name}`),
      ),
      ...['5', '6', '7'].map((c) => `FUJIMOD/SYSTEM/STORE/${storeName(digest(c))}`),
    ].sort(),
  );
  expect(
    conflicting([camera('X70-110')], cameras, [
      ...card,
      file('FFBOOT.BIN', digest('8'), 'EXR Processor II'),
    ]),
  ).toContain('X70-110');
});
