import { unzipSync } from 'fflate';
import { expect, test } from 'vite-plus/test';
import { serveRelease } from '../worker';
import type { Firmware } from '../src/catalog';
import { buildCard } from '../src/home/sd-boot-v2/build';
import { releaseCameras, sdBootV2Plan } from '../src/home/sd-boot-v2/plan';
import { hasModRelease } from '../src/home/state';
import { sha256 } from '../src/patch/patcher';
import { loadRelease } from '../src/patch/release';

// Made-up releases: no byte here comes from firmware.
const origin = 'https://fujimod.test';
const text = (value: string) => new TextEncoder().encode(value);
const xp5 = 'X-Processor 5';
const xp4 = 'X-Processor 4';
type Assets = Record<string, Uint8Array>;

/** A release with one body whose SD card holds the given files: path, asset, and owner. */
async function release(
  tag: string,
  id: string,
  processor: string,
  image_mode: string,
  files: [path: string, asset: string, owner: 'processor' | 'firmware'][],
  extra: object = {},
) {
  const assets: Assets = {};
  const sd_card_files = [];
  for (const [path, asset, owner] of files) {
    const data = (assets[asset] = text(`${tag} ${asset}`));
    sd_card_files.push({
      path,
      asset,
      sha256: await sha256(data),
      bytes: data.length,
      [owner]: owner === 'processor' ? processor : id,
    });
  }
  const index = {
    schema: 2,
    release: tag,
    patches: {},
    firmwares: [
      {
        id,
        model: id.split('-')[0].toUpperCase(),
        processor,
        version: '1.12',
        sha256: await sha256(text(id)),
        bytes: 1,
        release_date: '2026-01-01',
        download_url: 'https://example.org/',
        boot_instructions: ['Copy the files.'],
        mods: ['fujimod'],
        image_mode,
        ...extra,
      },
    ],
    sd_card_files,
  };
  assets['patches.json'] = text(JSON.stringify(index));
  return assets;
}

/** The site's own Worker routes over releases, oldest first; only GitHub is replaced. */
function site(releases: Record<string, Assets>) {
  const github = (async (input) => {
    const url = new URL(input instanceof Request ? input.url : input);
    if (url.hostname === 'api.github.com')
      return Response.json(
        Object.entries(releases).map(([tag, assets], day) => ({
          tag_name: tag,
          name: tag,
          draft: false,
          prerelease: true,
          published_at: `2026-02-0${day + 1}T00:00:00Z`,
          assets: Object.keys(assets).map((name) => ({ name, state: 'uploaded' })),
        })),
      );
    const [tag, name] = url.pathname.split('/').slice(-2);
    const data = releases[tag][name];
    return data ? new Response(data.slice()) : new Response(null, { status: 404 });
  }) as typeof fetch;
  return (async (input) =>
    serveRelease(
      new Request(input instanceof Request ? input : input.toString()),
      { match: async () => undefined, put: async () => undefined },
      { get: async () => null, put: async () => undefined },
      { waitUntil: () => undefined },
      github,
    )) as typeof fetch;
}

test('the X-E5 SD card still downloads after a newer release leaves the X-E5 out', async () => {
  const fetcher = site({
    old: await release(
      'old',
      'xe5-112',
      xp5,
      'xp5-sd-boot-v2',
      [
        ['marble_init.bin', 'marble_init.bin', 'processor'],
        ['FUJIMOD.BIN', 'FUJIMOD.BIN', 'processor'],
        ['FFDB/XE5MOD.BIN', 'XE5-112-XE5MOD.BIN', 'firmware'],
      ],
      { release_manifest: 'XE5-112-sd-bundle.json' },
    ),
    new: await release('new', 'xb4-100', xp4, 'xp4-sd-boot-v2-manual', [
      ['FFINIT.BIN', 'XB4-100-FFINIT.BIN', 'firmware'],
      ['FFBOOT.BIN', 'XB4-100-FFBOOT.BIN', 'firmware'],
    ]),
  });
  const loaded = await loadRelease(origin, fetcher);
  if (!loaded) throw Error('No release');
  expect(loaded.firmwareTags).toEqual({ 'xb4-100': 'new', 'xe5-112': 'old' });
  const catalog = loaded.firmwares.map(({ sha256, processor }) => ({ sha256, processor }));
  const card = loaded.sd_card_files ?? [];
  const cameras = releaseCameras(loaded.firmwares, catalog as Firmware[], card);
  expect(cameras.map(({ id }) => id).sort()).toEqual(['XB4-100', 'XE5-112']);
  // The SD card is for the camera: the site's emulator does not start mods from it.
  const { sha256: update } = loaded.firmwares.find(({ id }) => id === 'xe5-112')!;
  expect(hasModRelease(loaded, update)).toBe(false);

  const plan = sdBootV2Plan({
    cameras: cameras.filter(({ id }) => id === 'XE5-112'),
    card,
    releases: new Map(),
    firmwareTags: loaded.firmwareTags,
    processorTags: loaded.processorTags,
    excluded: new Set(),
  });
  expect(plan.problems).toEqual([]);
  const zip = await buildCard(plan.files, { ...loaded, fetcher });
  const files = unzipSync(new Uint8Array(await zip.arrayBuffer()));
  expect(
    Object.fromEntries(
      Object.entries(files).map(([path, data]) => [path, new TextDecoder().decode(data)]),
    ),
  ).toEqual({
    'marble_init.bin': 'old marble_init.bin',
    'FUJIMOD.BIN': 'old FUJIMOD.BIN',
    'FFDB/XE5MOD.BIN': 'old XE5-112-XE5MOD.BIN',
  });
});
