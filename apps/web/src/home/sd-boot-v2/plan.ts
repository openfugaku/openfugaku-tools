import {
  xp4ImageMode,
  xp5StartFile,
  type SdCardFile,
  type PatchFirmware,
} from '../../patch/catalog';
import type { Firmware } from '../../catalog';
import {
  sdBootV2FirstInstallManifest,
  sdBootV2FirstInstallState,
  sdBootV2Firmware,
  sdBootV2ReleaseTag,
  sdBootV2SystemFolder,
  storeName,
  type SdBootV2Release,
} from '../../ota/release';

/** A camera the release supports, as offered in the download checklist. */
export interface CardCamera {
  /** Release identity, such as `X70-110`. */
  id: string;
  model: string;
  version: string;
  processor: string;
  /** The release's image format, which selects between a processor's kinds of SD card. */
  image_mode?: string;
  /** The mods built into this camera's release. */
  mods: readonly string[];
  /** Fujifilm's page for the camera's latest stock firmware. */
  download_url: string;
}

/** Processor generations whose SD boot files the card documents. */
export interface SdBootV2Processor {
  name: string;
  /** Second-stage loader for processor-scoped root files. */
  stage2?: string;
  /** Root files shared by every body of this processor. */
  shared?: readonly string[];
  /** Root files scoped to one body's catalog firmware id. */
  scoped?: readonly string[];
  /** The folder that holds each body's one mod file, whose name differs between bodies. */
  modFolder?: string;
  /** The root file BOOT SETUP → AUTOMATIC starts from the SD card. */
  automatic: string | null;
  /** The root files to delete to remove FujiMod. */
  remove: readonly string[];
  /** The SD card holds the boot files alone: no update store, settings or recipes. */
  rootOnly?: boolean;
  /** Which of a body's SD cards (`SdCardFile.card`) the root files come from. */
  card?: 'install';
  /** Each body also has a rescue SD card, made on the Recovery page. */
  rescue?: boolean;
  /**
   * The start buttons are held until the shooting screen shows, and the mods show as an F in its
   * corner.
   */
  holdUntilShooting?: boolean;
}
const sdBootV2Processors: Record<string, SdBootV2Processor> = {
  'EXR Processor II': {
    name: 'EXR II',
    stage2: 'FM_EXR2.BIN',
    automatic: 'FM_EXR2.BIN',
    remove: ['FFBOOT.BIN', 'FM_EXR2.BIN'],
  },
  'X-Processor 4': {
    name: 'X-Processor 4',
    shared: [],
    scoped: ['FFINIT.BIN', 'FFBOOT.BIN'],
    automatic: null,
    remove: ['FFINIT.BIN', 'FFBOOT.BIN'],
    rootOnly: true,
  },
  'X-Processor Pro': {
    name: 'X-Processor Pro',
    shared: ['FFBOOT.BIN', 'FFAUTO.BIN'],
    scoped: ['FFSYS.BIN'],
    automatic: 'FFAUTO.BIN',
    remove: ['FFBOOT.BIN', 'FFAUTO.BIN', 'FFSYS.BIN'],
  },
  'X-Processor 5': {
    name: 'X-Processor 5',
    shared: [xp5StartFile, 'FUJIMOD.BIN'],
    modFolder: 'FFDB',
    automatic: null,
    remove: [xp5StartFile, 'FUJIMOD.BIN'],
    rootOnly: true,
    holdUntilShooting: true,
  },
};
const xp4Automatic: SdBootV2Processor = {
  ...sdBootV2Processors['X-Processor 4'],
  automatic: 'FFBOOT.BIN',
  card: 'install',
  rescue: true,
};
export function sdBootV2For(processor: string, imageMode?: string): SdBootV2Processor | undefined {
  if (processor === 'X-Processor 4' && imageMode === xp4ImageMode) return xp4Automatic;
  return sdBootV2Processors[processor];
}

function sharedBootFileNames(boot: SdBootV2Processor) {
  return boot.shared ?? ['FFBOOT.BIN', 'FFSYS.BIN', ...(boot.stage2 ? [boot.stage2] : [])];
}

function scopedBootFileNames(boot: SdBootV2Processor) {
  return boot.scoped ?? [];
}

function sharedBootFilesFor(card: readonly SdCardFile[], processor: string) {
  const boot = sdBootV2For(processor);
  if (!boot) return card.filter((file) => file.processor === processor);
  const sharedNames = new Set(sharedBootFileNames(boot));
  const scopedNames = new Set(scopedBootFileNames(boot));
  return card.filter(
    (file) =>
      file.processor === processor &&
      file.firmware === undefined &&
      (!scopedNames.size || sharedNames.has(file.path)),
  );
}

function xp4Payload(card: readonly SdCardFile[], firmware?: string, imageMode?: string) {
  if (imageMode !== xp4ImageMode || !firmware) return;
  return card.find(
    (file) =>
      file.firmware?.toUpperCase() === firmware.toUpperCase() &&
      file.card === 'install' &&
      file.path === 'FFBOOT.BIN',
  )?.payload;
}

/** The root files of a camera's processor: shared processor files plus any firmware-scoped ones. */
function bootFilesFor(
  card: readonly SdCardFile[],
  processor: string,
  firmware?: string,
  imageMode?: string,
) {
  const boot = sdBootV2For(processor, imageMode);
  const shared = sharedBootFilesFor(card, processor);
  if (!boot) return shared;
  const scopedNames = new Set(scopedBootFileNames(boot));
  if ((!scopedNames.size && !boot.modFolder) || firmware === undefined) return shared;
  const payload = xp4Payload(card, firmware, imageMode);
  if (payload) scopedNames.add(payload);
  const scoped = card.filter(
    (file) =>
      file.firmware?.toUpperCase() === firmware.toUpperCase() &&
      file.card === boot.card &&
      (scopedNames.has(file.path) || inModFolder(boot, file)),
  );
  return [...shared, ...scoped];
}

/** Whether the file is a body's own mod file. */
function inModFolder({ modFolder }: SdBootV2Processor, file: SdCardFile) {
  return modFolder !== undefined && file.path.startsWith(`${modFolder}/`);
}

function bootFileNames(boot: SdBootV2Processor) {
  return [...sharedBootFileNames(boot), ...scopedBootFileNames(boot)];
}

/**
 * The release's own files of one body's rescue SD card, or undefined when it can't be made. The
 * owner's update and the body's patch give the other two.
 */
export function rescueFiles(
  card: readonly SdCardFile[],
  firmware: PatchFirmware,
): SdCardFile[] | undefined {
  if (firmware.image_mode !== xp4ImageMode || !firmware.patch_sha256) return;
  const files = ['FFBOOT.BIN', 'FUJIMOD/SETTINGS.JSN'].flatMap(
    (path) =>
      card.find(
        (file) => file.firmware === firmware.id && file.card === 'rescue' && file.path === path,
      ) ?? [],
  );
  return files.length === 2 ? files : undefined;
}

/** Every release camera whose processor has complete SD boot files, most mods first. */
export function releaseCameras(
  firmwares: readonly PatchFirmware[],
  catalog: readonly Firmware[],
  card: readonly SdCardFile[],
): CardCamera[] {
  return firmwares
    .flatMap((entry) => {
      const processor = catalog.find((known) => known.sha256 === entry.sha256)?.processor;
      // An SD card that can change the camera's firmware is offered only with its rescue SD card.
      if (
        processor === 'X-Processor 4' &&
        entry.image_mode !== 'xp4-sd-boot-v2-manual' &&
        !rescueFiles(card, entry)
      )
        return [];
      return processor &&
        sdBootV2For(processor) &&
        !sdBootV2Files(card, processor, entry.id, entry.image_mode).missing.length
        ? [
            {
              id: sdBootV2Firmware(entry.id),
              model: entry.model,
              version: entry.version,
              processor,
              ...(entry.image_mode === undefined ? {} : { image_mode: entry.image_mode }),
              mods: entry.mods,
              download_url: entry.download_url,
            },
          ]
        : [];
    })
    .sort((a, b) => b.mods.length - a.mods.length || a.model.localeCompare(b.model));
}

/** Root files written for one camera: the release's files, and the documented names it lacks. */
export function sdBootV2Files(
  card: readonly SdCardFile[],
  processor: string,
  firmware?: string,
  imageMode?: string,
) {
  const boot = sdBootV2For(processor, imageMode);
  const files = bootFilesFor(card, processor, firmware, imageMode);
  if (!boot) return { files, missing: [] };
  const names = bootFileNames(boot);
  const payload = xp4Payload(card, firmware, imageMode);
  if (payload) names.push(payload);
  const missing = names.filter((name) => !files.some((file) => file.path === name));
  if (boot.modFolder && !files.some((file) => inModFolder(boot, file)))
    missing.push(`${boot.modFolder} mod file`);
  return { files, missing };
}

/** Cameras whose root files would replace files another chosen camera needs. */
export function conflicting(
  cameras: readonly CardCamera[],
  chosen: readonly CardCamera[],
  card: readonly SdCardFile[],
) {
  const folders = new Map(chosen.map(({ id }) => [sdBootV2SystemFolder(id), id]));
  const scopedOwners = new Map(
    chosen
      .filter(({ processor, id, image_mode }) => {
        if (xp4Payload(card, id, image_mode)) return false;
        const boot = sdBootV2For(processor);
        return !!boot?.scoped?.length || boot?.modFolder !== undefined;
      })
      .map(({ processor, id }) => [processor, id]),
  );
  const required = new Map<string, string>();
  for (const camera of chosen)
    for (const file of bootFilesFor(card, camera.processor, camera.id, camera.image_mode))
      required.set(file.path, file.sha256);
  return new Set(
    cameras
      .filter((camera) => {
        const owner = folders.get(sdBootV2SystemFolder(camera.id));
        const scopedOwner = scopedOwners.get(camera.processor);
        return (
          chosen.some(
            (other) =>
              other.processor !== camera.processor &&
              (rootFilesOnly(other) || rootFilesOnly(camera)),
          ) ||
          (owner !== undefined && owner !== camera.id) ||
          (scopedOwner !== undefined && scopedOwner !== camera.id) ||
          chosen.some(
            (other) =>
              other.processor === camera.processor &&
              !!xp4Payload(card, other.id, other.image_mode) !==
                !!xp4Payload(card, camera.id, camera.image_mode),
          ) ||
          bootFilesFor(card, camera.processor, camera.id, camera.image_mode).some(
            (file) => required.has(file.path) && required.get(file.path) !== file.sha256,
          )
        );
      })
      .map((camera) => camera.id),
  );
}

/** Optional card folders and the mod that reads them; other folders are always offered. */
const folderMods: Readonly<Record<string, string>> = {
  RECIPES: 'recipes',
  FILMS: 'card-films',
  LUTS: 'lut-live-preview',
};

/** The recipe catalog distributed with this release. */
export function recipeCatalog(files: readonly SdCardFile[] = []) {
  return files.filter((file) => file.path.startsWith('FUJIMOD/RECIPES/'));
}

/** Whether an optional card file is useful to any of the cameras, by the mod that reads its folder. */
export function offered(file: SdCardFile, cameras: readonly CardCamera[]) {
  if (cameras.length && cameras.every(rootFilesOnly)) return false;
  const mod = folderMods[file.path.split('/')[1] ?? ''];
  return !mod || cameras.some((camera) => camera.mods.includes(mod));
}

/** One file of the download and where its bytes come from. */
export type PlannedFile = { path: string } & (
  | { from: 'release'; asset: string; releaseTag?: string; sha256: string; bytes: number }
  | { from: 'store'; name: string; releaseTag?: string; sha256: string; bytes: number }
  | { from: 'data'; data: Uint8Array }
);

export interface CardPlanInput {
  cameras: readonly CardCamera[];
  card: readonly SdCardFile[];
  releases: ReadonlyMap<string, SdBootV2Release>;
  firmwareTags?: Record<string, string>;
  /**
   * The release each processor's boot files come from (`LoadedRelease.processorTags`). Required, so
   * no caller silently takes files of an older release from the current one.
   */
  processorTags: Record<string, string> | undefined;
  /** Optional card files the user unchecked. */
  excluded: ReadonlySet<string>;
}

const json = (value: unknown) => new TextEncoder().encode(`${JSON.stringify(value, null, 2)}\n`);

/** Whether the camera's SD card holds its root files alone, and so serves no other camera. */
export function rootFilesOnly(camera: CardCamera) {
  return !!sdBootV2For(camera.processor, camera.image_mode)?.rootOnly;
}

/** The download's files, or why it cannot be made. */
export function sdBootV2Plan(input: CardPlanInput): { files: PlannedFile[]; problems: string[] } {
  const files: PlannedFile[] = [],
    problems: string[] = [];
  const releaseFile = (file: SdCardFile): PlannedFile => {
    const releaseTag =
      file.firmware !== undefined
        ? input.firmwareTags?.[file.firmware]
        : file.processor !== undefined
          ? input.processorTags?.[file.processor]
          : undefined;
    return { ...file, from: 'release', ...(releaseTag === undefined ? {} : { releaseTag }) };
  };
  if (!input.cameras.length) return { files, problems: ['Choose a camera.'] };
  if (
    input.cameras.length > 1 &&
    input.cameras.some(rootFilesOnly) &&
    !input.cameras.every(({ id, image_mode }) => xp4Payload(input.card, id, image_mode))
  )
    return { files, problems: ['Choose one camera for this SD card.'] };
  const rootFiles = new Map<string, string>();
  const scopedOwners = new Map<string, string>();
  const incomplete = new Set<string>();
  for (const { id, processor, image_mode } of input.cameras) {
    const boot = sdBootV2For(processor, image_mode);
    if (!boot) continue;
    if (boot.scoped?.length && !xp4Payload(input.card, id, image_mode)) {
      const owner = scopedOwners.get(processor) ?? id;
      if (owner !== id) {
        problems.push(`Choose one ${processor} camera per SD card.`);
        continue;
      }
      scopedOwners.set(processor, id);
    }
    const root = sdBootV2Files(input.card, processor, id, image_mode);
    if (root.missing.length && !incomplete.has(processor)) {
      incomplete.add(processor);
      problems.push(`This release has no ${root.missing.join(', ')} for ${processor} cameras.`);
    }
    for (const file of root.files) {
      const added = rootFiles.get(file.path);
      if (added === undefined) {
        rootFiles.set(file.path, file.sha256);
        files.push(releaseFile(file));
      } else if (added !== file.sha256)
        problems.push(`The chosen cameras need different ${file.path} files.`);
    }
  }
  if (input.cameras.some(rootFilesOnly)) return { files, problems };
  for (const file of input.card)
    if (
      file.processor === undefined &&
      file.firmware === undefined &&
      !input.excluded.has(file.path) &&
      offered(file, input.cameras)
    )
      files.push(releaseFile(file));
  const folders = new Set<string>();
  const store = new Map<string, PlannedFile>();
  for (const camera of input.cameras) {
    const release = input.releases.get(camera.id);
    if (!release || release.firmware !== camera.id) {
      problems.push(`The ${camera.model} release files are unavailable.`);
      continue;
    }
    const system = `FUJIMOD/SYSTEM/${sdBootV2SystemFolder(camera.id)}`;
    if (folders.has(system)) {
      problems.push(`Choose one firmware version for ${camera.model}.`);
      continue;
    }
    folders.add(system);
    files.push(
      { path: `${system}/A.JSN`, from: 'data', data: json(sdBootV2FirstInstallManifest(release)) },
      { path: `${system}/STATE.JSN`, from: 'data', data: json(sdBootV2FirstInstallState()) },
    );
    const releaseTag = sdBootV2ReleaseTag(input.firmwareTags, camera.id);
    for (const file of Object.values(release.fs)) {
      const name = storeName(file.sha256);
      store.set(name, {
        path: `FUJIMOD/SYSTEM/STORE/${name}`,
        from: 'store',
        name,
        ...(releaseTag === undefined ? {} : { releaseTag }),
        sha256: file.sha256,
        bytes: file.size,
      });
    }
  }
  files.push(...store.values());
  return { files, problems };
}
