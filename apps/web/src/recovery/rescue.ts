import type { Firmware } from '../catalog';
import { cardFiles } from '../home/sd-boot-v2/build';
import { releaseCameras, rescueFiles } from '../home/sd-boot-v2/plan';
import { sdBootV2Firmware } from '../ota/release';
import { verifyPatch, xp4ImageMode, type PatchFirmware } from '../patch/catalog';
import { rescueCardPaths, rescuePatch, sha256 } from '../patch/patcher';
import { releaseAssetUrl, type LoadedRelease } from '../patch/release';

/** What the owner copies to the rescue SD card's top level. */
export const rescueTopLevel = ['FFINIT.BIN', 'FFBOOT.BIN', 'FUJIMOD'];

/** The cameras a rescue SD card can be made for: those offered with automatic start. */
export function rescueCameras(
  release: LoadedRelease,
  catalog: readonly Firmware[],
): PatchFirmware[] {
  const offered = new Set(
    releaseCameras(release.firmwares, catalog, release.sd_card_files ?? [])
      .filter((camera) => camera.image_mode === xp4ImageMode)
      .map((camera) => camera.id),
  );
  return release.firmwares.filter((firmware) => offered.has(sdBootV2Firmware(firmware.id)));
}

/**
 * A camera's rescue SD card. Two files are the release's own; the other two hold official firmware,
 * so they are rebuilt here from the owner's update, which never leaves the browser.
 */
export async function buildRescueCard(
  release: LoadedRelease,
  firmware: PatchFirmware,
  update: Blob,
  fetcher: typeof fetch = fetch,
) {
  const files = rescueFiles(release.sd_card_files ?? [], firmware);
  if (!files) throw Error(`This release has no rescue SD card for the ${firmware.model}.`);
  const stock = update.size === firmware.bytes ? new Uint8Array(await update.arrayBuffer()) : null;
  if (!stock || (await sha256(stock)) !== firmware.sha256)
    throw Error(`This is not the official ${firmware.model} ${firmware.version} firmware.`);
  const releaseTag = release.firmwareTags[firmware.id];
  const response = await fetcher(
    releaseAssetUrl(release, release.patches[firmware.sha256], releaseTag),
  );
  if (!response.ok) throw Error('The rescue files could not be downloaded. Please try again.');
  const patch = new Uint8Array(await response.arrayBuffer());
  await verifyPatch(release, firmware, patch, 'rescue', releaseTag);
  const rebuilt = await rescuePatch(stock, patch);
  const published = await cardFiles(
    files.map((file) => ({ ...file, from: 'release', releaseTag })),
    { assetBase: release.assetBase, releaseBases: release.releaseBases, fetcher },
  );
  return [
    { path: rescueCardPaths.ffinit.toUpperCase(), bytes: rebuilt.ffinit },
    { path: rescueCardPaths.block0, bytes: rebuilt.block0 },
    ...published,
  ];
}
