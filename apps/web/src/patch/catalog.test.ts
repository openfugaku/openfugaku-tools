import { expect, test } from 'vite-plus/test';
import { validateIndex, verifyPatch } from './catalog.ts';

const stock = 'a'.repeat(64);
const exrStock = 'b'.repeat(64);
const patchSha = 'c'.repeat(64);
const shared = {
  bytes: 1024,
  release_date: '2026-01-01',
  download_url: 'https://example.org/',
  boot_instructions: ['Copy files.'],
  mods: ['film-sims'],
  downloads: { sd_boot_v1: true, sd_boot_v1_installable: false },
};
function xppEntry() {
  return {
    ...shared,
    id: 'xt20-211',
    model: 'X-T20',
    version: '2.11',
    sha256: stock,
    image_mode: 'xpp-sd-boot-v2',
    release_manifest: 'XT20-211-latest.json',
  };
}
function exrEntry() {
  return {
    ...shared,
    id: 'x-e2-400',
    model: 'X-E2',
    version: '4.00',
    sha256: exrStock,
    patch_sha256: patchSha,
    patch_bytes: 128,
  };
}
const xppCardFiles = [
  {
    path: 'FFBOOT.BIN',
    asset: 'FFBOOT.BIN',
    sha256: 'd'.repeat(64),
    bytes: 4096,
    processor: 'X-Processor Pro',
  },
  {
    path: 'FFSYS.BIN',
    asset: 'FFSYS.BIN',
    sha256: 'e'.repeat(64),
    bytes: 8192,
    firmware: 'xt20-211',
  },
  {
    path: 'FFAUTO.BIN',
    asset: 'FFAUTO.BIN',
    sha256: 'f'.repeat(64),
    bytes: 2048,
    processor: 'X-Processor Pro',
  },
];
function index(firmwares: unknown[], patches: Record<string, string> = {}) {
  return { schema: 2, release: 'v2', patches, firmwares };
}

test('accepts a pure xpp-sd-boot-v2 index without patches', () => {
  const validated = validateIndex(index([xppEntry()], {}));
  expect(validated.firmwares).toHaveLength(1);
  expect(validated.firmwares[0]).toMatchObject({
    id: 'xt20-211',
    image_mode: 'xpp-sd-boot-v2',
    release_manifest: 'XT20-211-latest.json',
  });
  const validatedCard = validateIndex({
    ...index([xppEntry()], {}),
    sd_card_files: xppCardFiles,
  });
  expect(validatedCard.sd_card_files).toHaveLength(3);
});

test('accepts a mixed EXR II patched and X-T20 xpp-sd-boot-v2 index', () => {
  const validated = validateIndex(index([exrEntry(), xppEntry()], { [exrStock]: 'test.fmpatch' }));
  expect(validated.firmwares.map((entry) => entry.id)).toEqual(['x-e2-400', 'xt20-211']);
});

test('still rejects a non-XPP entry missing its patch or patch metadata', () => {
  expect(() => validateIndex(index([exrEntry()], {}))).toThrow(/invalid/);
  for (const missing of ['patch_sha256', 'patch_bytes'] as const) {
    const entry = { ...exrEntry() } as Record<string, unknown>;
    delete entry[missing];
    expect(() => validateIndex(index([entry], { [exrStock]: 'test.fmpatch' }))).toThrow(/invalid/);
  }
});

test('rejects an xpp-sd-boot-v2 entry with stray patch metadata', () => {
  expect(() => validateIndex(index([{ ...xppEntry(), release_manifest: undefined }], {}))).toThrow(
    /invalid/,
  );
  expect(() =>
    validateIndex(index([{ ...xppEntry(), release_manifest: '../XT20-211-latest.json' }], {})),
  ).toThrow(/invalid/);
  expect(() => validateIndex(index([xppEntry()], { [stock]: 'test.fmpatch' }))).toThrow(/invalid/);
  for (const extra of [{ patch_sha256: patchSha }, { patch_bytes: 128 }]) {
    expect(() => validateIndex(index([{ ...xppEntry(), ...extra }], {}))).toThrow(/invalid/);
  }
});

/** An X-E5 release as its producer writes it, without the mods' names. */
const xe5Entry = {
  ...shared,
  id: 'xe5-112',
  model: 'X-E5',
  version: '1.12',
  sha256: 'e'.repeat(64),
  processor: 'X-Processor 5',
  image_mode: 'xp5-sd-boot-v2',
  release_manifest: 'XE5-112-sd-bundle.json',
  downloads: { sd_boot_v1: false, sd_boot_v1_installable: false },
};
const xe5Start = {
  path: 'marble_init.bin',
  asset: 'marble_init.bin',
  sha256: '1'.repeat(64),
  bytes: 228792,
  processor: 'X-Processor 5',
};
const xe5CardFiles = [
  xe5Start,
  { ...xe5Start, path: 'FUJIMOD.BIN', asset: 'FUJIMOD.BIN', bytes: 13512 },
  {
    path: 'FFDB/XE5MOD.BIN',
    asset: 'XE5-112-XE5MOD.BIN',
    sha256: '2'.repeat(64),
    bytes: 1120208,
    firmware: 'xe5-112',
  },
];

test('an X-Processor 5 release leaves every other camera of the index available', () => {
  const validated = validateIndex({
    ...index([exrEntry(), xppEntry(), xe5Entry], { [exrStock]: 'test.fmpatch' }),
    sd_card_files: [...xppCardFiles, ...xe5CardFiles],
  });
  expect(validated.firmwares.map((entry) => entry.id)).toEqual(['x-e2-400', 'xt20-211', 'xe5-112']);
  expect(validated.sd_card_files).toHaveLength(6);
});

test('rejects an X-Processor 5 entry with a patch, an update or another processor', () => {
  for (const extra of [
    { processor: 'X-Processor 4' },
    { processor: undefined },
    { release_manifest: undefined },
    { release_manifest: '../XE5-112-sd-bundle.json' },
    { patch_sha256: patchSha },
    { patch_bytes: 4 },
    { downloads: shared.downloads },
  ])
    expect(() => validateIndex(index([{ ...xe5Entry, ...extra }]))).toThrow(/invalid/);
  expect(() => validateIndex(index([xe5Entry], { [xe5Entry.sha256]: 'test.fmpatch' }))).toThrow(
    /invalid/,
  );
});

test('only the X-Processor 5 start file may have a name the 8.3 rule refuses', () => {
  const files = (file: object) => validateIndex({ ...index([xe5Entry]), sd_card_files: [file] });
  expect(files(xe5Start).sd_card_files).toHaveLength(1);
  for (const wrong of [
    { processor: 'X-Processor 4' },
    { processor: undefined },
    { path: 'FFDB/marble_init.bin' },
    { path: '../marble_init.bin' },
    { path: 'fujimod.bin' },
  ])
    expect(() => files({ ...xe5Start, ...wrong })).toThrow(/invalid/);
});

test('rejects an orphan key in the patch map', () => {
  expect(() =>
    validateIndex(
      index([exrEntry(), xppEntry()], {
        [exrStock]: 'test.fmpatch',
        [stock]: 'stray.fmpatch',
      }),
    ),
  ).toThrow(/invalid|inconsistent/);
});

test('verifyPatch refuses an entry without patch metadata', async () => {
  const validated = validateIndex(index([xppEntry()], {}));
  await expect(verifyPatch(validated, validated.firmwares[0], new Uint8Array(0))).rejects.toThrow(
    /patch/i,
  );
});

test('manual X-Processor 4 downloads have neither an updater nor an installer', () => {
  const manual = {
    ...shared,
    id: 'xt3-511',
    model: 'X-T3',
    version: '5.11',
    sha256: stock,
    processor: 'X-Processor 4',
    image_mode: 'xp4-sd-boot-v2-manual',
    downloads: { sd_boot_v1: false, sd_boot_v1_installable: false },
  };
  expect(
    validateIndex(index([manual, exrEntry()], { [exrStock]: 'test.fmpatch' })).firmwares,
  ).toHaveLength(2);
  for (const extra of [
    { processor: 'X-Processor Pro' },
    { mods: ['sd-autostart'] },
    { release_manifest: 'XT3-511-latest.json' },
    { patch_bytes: 4 },
    { downloads: shared.downloads },
  ])
    expect(() => validateIndex(index([{ ...manual, ...extra }]))).toThrow(/invalid/);
});
