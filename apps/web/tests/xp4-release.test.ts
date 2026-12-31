import { expect, test } from 'vite-plus/test';
import { serveOta, serveRelease } from '../worker';
import type { Firmware } from '../src/catalog';
import { releaseCameras } from '../src/home/sd-boot-v2/plan';
import { sha256 } from '../src/patch/patcher';
import { loadRelease, type LoadedRelease } from '../src/patch/release';
import { buildRescueCard, rescueCameras } from '../src/recovery/rescue';

// Made-up releases of made-up cameras: no byte here comes from firmware.
const origin = 'https://fujimod.test';
const text = (value: string) => new TextEncoder().encode(value);
const processor = 'X-Processor 4';
type Assets = Record<string, Uint8Array>;

/** A rescue patch that copies both files from the update: `block0` whole, `ffinit` its first bytes. */
async function rescuePatchOf(update: Uint8Array, id: string, release: string) {
  const outputs = { ffinit: update.slice(0, 4), block0: update };
  const program = new Uint8Array(40);
  const view = new DataView(program.buffer);
  Object.values(outputs).forEach((data, target) => {
    program.set([1, target], target * 20);
    view.setUint32(target * 20 + 8, data.length, true);
    view.setUint32(target * 20 + 16, data.length, true);
  });
  const identity = async (data: Uint8Array) => ({ bytes: data.length, sha256: await sha256(data) });
  const meta = text(
    JSON.stringify({
      schema: 1,
      source: await identity(update),
      outputs: { ffinit: await identity(outputs.ffinit), block0: await identity(outputs.block0) },
      commands: 2,
      program_sha256: await sha256(program),
      firmware: id,
      release,
      mods: ['sd-autostart'],
    }),
  );
  const patch = new Uint8Array(12 + meta.length + program.length);
  patch.set(text('FJMODP01'));
  new DataView(patch.buffer).setUint32(8, meta.length, true);
  patch.set(meta, 12);
  patch.set(program, 12 + meta.length);
  return patch;
}

/** The assets of a release with one automatic X-Processor 4 body, as its producer names them. */
async function xp4Release(tag: string, id: string, update: Uint8Array) {
  const identity = id.toUpperCase();
  const patch = await rescuePatchOf(update, id, tag);
  const files: [card: string, path: string, asset: string][] = [
    ['install', 'FFINIT.BIN', `${identity}-FFINIT.BIN`],
    ['install', 'FFBOOT.BIN', `${identity}-FFBOOT.BIN`],
    ['rescue', 'FFBOOT.BIN', `${identity}-rescue-FFBOOT.BIN`],
    ['rescue', 'FUJIMOD/SETTINGS.JSN', `${identity}-rescue-SETTINGS.JSN`],
  ];
  const assets: Assets = { [`${id}.fmpatch`]: patch };
  const sd_card_files = [];
  for (const [card, path, asset] of files) {
    const data = (assets[asset] = text(`${tag} ${asset}`));
    const bytes = data.length;
    sd_card_files.push({ path, asset, sha256: await sha256(data), bytes, firmware: id, card });
  }
  const source = await sha256(update);
  return {
    assets,
    index: {
      schema: 2,
      release: tag,
      patches: { [source]: `${id}.fmpatch` },
      firmwares: [
        {
          id,
          model: identity.split('-')[0],
          processor,
          version: '1.00',
          sha256: source,
          bytes: update.length,
          release_date: '2026-01-01',
          download_url: 'https://example.org/',
          boot_instructions: ['Copy the files.'],
          mods: ['sd-autostart'],
          image_mode: 'xp4-sd-boot-v2',
          patch_sha256: await sha256(patch),
          patch_bytes: patch.length,
        },
      ],
      sd_card_files,
    },
  };
}
type Published = Awaited<ReturnType<typeof xp4Release>>;

/** The site's own Worker routes over releases, oldest first; only GitHub is replaced. */
function site(releases: Record<string, Published>) {
  const assetsOf = ({ assets, index }: Published): Assets => ({
    ...assets,
    'patches.json': text(JSON.stringify(index)),
  });
  const github = (async (input) => {
    const url = new URL(input instanceof Request ? input.url : input);
    if (url.hostname === 'api.github.com')
      return Response.json(
        Object.entries(releases).map(([tag, published], day) => ({
          tag_name: tag,
          name: tag,
          draft: false,
          prerelease: true,
          published_at: `2026-02-0${day + 1}T00:00:00Z`,
          assets: Object.keys(assetsOf(published)).map((name) => ({ name, state: 'uploaded' })),
        })),
      );
    const [tag, name] = url.pathname.split('/').slice(-2);
    const data = assetsOf(releases[tag])[name];
    return data ? new Response(data.slice()) : new Response(null, { status: 404 });
  }) as typeof fetch;
  return (async (input) => {
    const request = new Request(input instanceof Request ? input : input.toString());
    const serve = new URL(request.url).pathname.startsWith('/ota/') ? serveOta : serveRelease;
    return serve(
      request,
      { match: async () => undefined, put: async () => undefined },
      { get: async () => null, put: async () => undefined },
      { waitUntil: () => undefined },
      github,
    );
  }) as typeof fetch;
}

const update = text('made-up update of camera A');
const otherUpdate = text('made-up update of camera B');

async function load(fetcher: typeof fetch) {
  const release = await loadRelease(origin, fetcher);
  if (!release) throw Error('No release');
  const catalog = release.firmwares.map((entry) => ({ sha256: entry.sha256, processor }));
  return { release, catalog: catalog as Firmware[] };
}
const offered = ({ release, catalog }: { release: LoadedRelease; catalog: Firmware[] }) =>
  releaseCameras(release.firmwares, catalog, release.sd_card_files ?? []).map(({ id }) => id);

test('a camera without an OTA manifest stays available after a newer release leaves it out', async () => {
  const fetcher = site({
    old: await xp4Release('old', 'xa4-100', update),
    new: await xp4Release('new', 'xb4-100', otherUpdate),
  });
  const loaded = await load(fetcher);
  expect(loaded.release.firmwareTags).toEqual({ 'xb4-100': 'new', 'xa4-100': 'old' });
  expect(offered(loaded).sort()).toEqual(['XA4-100', 'XB4-100']);
  expect((await fetcher(`${origin}/ota/XA4-100/latest.json`)).status).toBe(404);

  const cameras = rescueCameras(loaded.release, loaded.catalog);
  const camera = cameras.find(({ id }) => id === 'xa4-100')!;
  const files = await buildRescueCard(loaded.release, camera, new Blob([update]), fetcher);
  expect(
    Object.fromEntries(files.map(({ path, bytes }) => [path, new TextDecoder().decode(bytes)])),
  ).toEqual({
    'FFINIT.BIN': 'made',
    'FUJIMOD/BLOCK0.BIN': 'made-up update of camera A',
    'FFBOOT.BIN': 'old XA4-100-rescue-FFBOOT.BIN',
    'FUJIMOD/SETTINGS.JSN': 'old XA4-100-rescue-SETTINGS.JSN',
  });
});

test('the rescue SD card refuses a wrong update, another camera’s patch and changed files', async () => {
  const published = await xp4Release('v1', 'xa4-100', update);
  const { release } = await load(site({ v1: published }));
  const [camera] = release.firmwares;
  const build = (dat: Uint8Array, assets: Assets = {}, from = release) =>
    buildRescueCard(
      from,
      camera,
      new Blob([dat.slice()]),
      site({ v1: { ...published, assets: { ...published.assets, ...assets } } }),
    );
  await expect(build(update)).resolves.toHaveLength(4);
  for (const wrong of [otherUpdate, text('short'), new Uint8Array()])
    await expect(build(wrong)).rejects.toThrow('This is not the official XA4 1.00 firmware.');
  const foreign = await rescuePatchOf(otherUpdate, 'xb4-100', 'v1');
  await expect(build(update, { 'xa4-100.fmpatch': foreign })).rejects.toThrow(/integrity check/);
  await expect(
    build(update, { 'XA4-100-rescue-FFBOOT.BIN': text('v1 XA4-100-rescue-FFBOOT.XXX') }),
  ).rejects.toThrow(/integrity check/);
  const without = release.sd_card_files!.filter((file) => file.card !== 'rescue');
  await expect(build(update, {}, { ...release, sd_card_files: without })).rejects.toThrow(
    'no rescue SD card',
  );
});
