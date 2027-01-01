import { expect, test } from 'vite-plus/test';
import type { Firmware } from '../../catalog';
import { loadOtaRelease, storeName } from '../../ota/release';
import { validateIndex } from '../../patch/catalog';
import { sha256 } from '../../patch/patcher';
import { cardFiles } from './build';
import { releaseCameras, sdBootV2Plan } from './plan';

// Inert in-memory fixtures only. There is no published X-Pro2 release in this test.
const id = 'xpro2-511';
const stock = '6f9792e53a776ee116732a6df4425b0f5393ad2f53655f573924afe9c61dc54d';
const catalog = [{ sha256: stock, processor: 'X-Processor Pro' }] as Firmware[];
const roots = ['FFBOOT.BIN', 'FFSYS.BIN', 'FFAUTO.BIN'];
const encode = (name: string) => new TextEncoder().encode('test-only-' + name);

async function fixture() {
  const files = await Promise.all(
    roots.map(async (path) => ({
      path,
      ...(path === 'FFSYS.BIN' ? { firmware: id } : { processor: 'X-Processor Pro' }),
      asset: path,
      bytes: encode(path).length,
      sha256: await sha256(encode(path)),
    })),
  );
  const index = validateIndex({
    schema: 2,
    release: 'test',
    patches: {},
    sd_card_files: files,
    firmwares: [
      {
        id,
        model: 'X-Pro2',
        version: '5.11',
        sha256: stock,
        bytes: 53543908,
        release_date: '2026-01-01',
        image_mode: 'xpp-sd-boot-v2',
        release_manifest: 'fixture-xpro2.json',
        download_url: 'https://example.org/',
        boot_instructions: ['Test fixture only.'],
        mods: [],
      },
    ],
  });
  const [camera] = releaseCameras(index.firmwares, catalog, files);
  return { files, index, camera };
}

test('X-Pro2 needs three matching XPP files even on a mixed card', async () => {
  const { files, index, camera } = await fixture();
  expect(camera.id).toBe('XPRO2-511');
  for (const path of roots) {
    const mixed = files.map((f) => (f.path === path ? { ...f, firmware: 'xt20-211' } : f));
    expect(releaseCameras(index.firmwares, catalog, mixed)).toEqual([]);
    const empty = files.map((f) => (f.path === path ? { ...f, bytes: 0 } : f));
    expect(releaseCameras(index.firmwares, catalog, empty)).toEqual([]);
  }
});

test('X-Pro2 uses its own manifest, checked store and 8.3 folder', async () => {
  const { files, camera } = await fixture();
  const data = encode('store');
  const hash = await sha256(data);
  const base = 'https://example.org/releases/test/';
  const shared = 'https://example.org/releases/shared/';
  const fetcher: typeof fetch = async (input) => {
    const url = input instanceof Request ? input.url : String(input);
    if (url === base + 'fixture-xpro2.json')
      return Response.json({
        firmware: camera.id,
        version: 'test',
        fs: { '/firmware.patch': { size: data.length, sha256: hash } },
      });
    if (url === base + storeName(hash)) return new Response(data.slice());
    for (const path of roots)
      if (url === (path === 'FFSYS.BIN' ? base : shared) + path) return new Response(encode(path));
    throw Error('Unexpected release asset ' + url);
  };
  const manifest = await loadOtaRelease(base, camera.id, fetcher, camera.manifest);
  await expect(loadOtaRelease(base, 'XT20-211', fetcher, camera.manifest)).rejects.toThrow(
    /invalid/,
  );
  const plan = sdBootV2Plan({
    cameras: [camera],
    card: files,
    releases: new Map([[camera.id, manifest]]),
    firmwareTags: { [id]: 'test' },
    processorTags: { 'X-Processor Pro': 'shared' },
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  const options = {
    assetBase: 'https://example.org/wrong/',
    releaseBases: { test: base, shared },
    fetcher,
  };
  const entries = await cardFiles(plan.files, options);
  const folder = 'FUJIMOD/SYSTEM/XPRO2511/';
  expect(entries.map((e) => e.path).sort()).toEqual(
    [
      ...roots,
      folder + 'A.JSN',
      folder + 'STATE.JSN',
      'FUJIMOD/SYSTEM/STORE/' + storeName(hash),
    ].sort(),
  );
  const read = (file: string) =>
    JSON.parse(new TextDecoder().decode(entries.find((e) => e.path === folder + file)?.bytes));
  expect(read('A.JSN')).toMatchObject({ gen: 1, fs: { '/firmware.patch': hash } });
  expect(read('STATE.JSN')).toMatchObject({
    a: { attempts: 0, confirmed: false },
    b: { gen: -1, confirmed: false },
  });
  const corrupt: typeof fetch = async (input) =>
    (input instanceof Request ? input.url : String(input)).endsWith('FFAUTO.BIN')
      ? new Response(new Uint8Array(encode('FFAUTO.BIN').length))
      : fetcher(input);
  await expect(cardFiles(plan.files, { ...options, fetcher: corrupt })).rejects.toThrow(
    /integrity/,
  );
});

test('a direct card request cannot overwrite a firmware-specific boot file', async () => {
  const { files, camera } = await fixture();
  const common = {
    ...files[0],
    processor: undefined,
    firmware: undefined,
    path: 'ffboot.bin',
    sha256: 'b'.repeat(64),
  };
  const plan = sdBootV2Plan({
    cameras: [camera],
    card: [...files, common],
    processorTags: { 'X-Processor Pro': 'shared' },
    excluded: new Set(),
    releases: new Map([[camera.id, { firmware: camera.id, version: 'test', fs: {} }]]),
  });
  expect(plan.files).toEqual([]);
  expect(plan.problems.join()).toMatch(/conflict.*ffboot/i);
});

test('FAT store aliases can share identical content only', async () => {
  const { files, camera } = await fixture();
  const sha256 = 'a'.repeat(64);
  const plan = (other: string) =>
    sdBootV2Plan({
      cameras: [camera],
      card: files,
      processorTags: { 'X-Processor Pro': 'shared' },
      excluded: new Set(),
      releases: new Map([
        [
          camera.id,
          {
            firmware: camera.id,
            version: 'test',
            fs: {
              '/one': { size: 1, sha256 },
              '/two': { size: 1, sha256: other },
            },
          },
        ],
      ]),
    });
  expect(plan(sha256).files.filter((f) => f.from === 'store')).toHaveLength(1);
  const conflict = plan(sha256.slice(0, -1) + 'b');
  expect(conflict.problems.join()).toMatch(/disagree on store file/);
  expect(conflict.files).toEqual([]);
});
