import { bodyPages, releaseBody } from './bodies/routes.ts';

/** Published releases as the site shows them, shared by the build, the Worker
 * and the browser. */
export interface SiteRelease {
  readonly version: string;
  readonly publishedAt: string;
  readonly notes: string;
  readonly models?: readonly string[];
}

export interface SiteReleaseData {
  readonly current: SiteRelease | null;
  readonly past: readonly SiteRelease[];
  readonly personalNote: {
    readonly daysSinceFirstRelease: number;
    readonly contributorCount: number;
    readonly contributorNames: readonly string[];
  };
}

/** The fields of a GitHub release the site reads. */
export interface GitHubReleaseNotes {
  tag_name: string;
  published_at: string | null;
  body: string | null;
  draft: boolean;
  assets?: readonly { name: string; state: string }[];
}

const modelNames = new Map(bodyPages.map(({ model }) => [releaseBody(model), model]));

// Mirroring replaces GitHub's publication timestamps, so keep the originals for the site history.
const mirroredReleaseDates = new Map([
  ['0.0.0', '2026-10-19T14:08:41Z'],
  ['0.0.1', '2026-10-27T18:58:45Z'],
  ['0.2.0', '2026-11-21T00:07:23Z'],
  ['0.2.1', '2026-11-22T22:37:59Z'],
  ['0.2.2', '2026-11-24T16:56:30Z'],
  ['0.2.3', '2026-11-28T02:10:59Z'],
  ['0.2.4', '2026-12-03T03:21:29Z'],
  ['0.2.5', '2026-12-03T13:56:31Z'],
  ['0.2.6', '2026-12-03T21:15:49Z'],
  ['0.3.0', '2026-12-16T17:35:49Z'],
  ['0.3.1', '2026-12-20T04:44:16Z'],
]);

const modelOrder = new Intl.Collator('en', { numeric: true, ignorePunctuation: true });

export function releaseModels(names: readonly string[]) {
  return [...new Set(names)].sort(modelOrder.compare);
}

/** Both the original patches and the newer SD boot manifests carry the firmware ID.
 * Use the assets already returned with the release, without a request per version. */
function releasedModels(assets: GitHubReleaseNotes['assets']) {
  const models: string[] = [];
  for (const { name, state } of assets ?? []) {
    if (state !== 'uploaded') continue;
    const body = /^([a-z0-9]+)-[0-9]+(?:\.fmpatch|-(?:latest|sd-bundle)\.json)$/i.exec(name)?.[1];
    const model = body && modelNames.get(body.toLowerCase());
    if (model) models.push(model);
  }
  return releaseModels(models);
}

/** Releases without anything for a camera: tool packages, and the pixel-shift
 * program for computers. */
const notForCameras = /^(?:build-[0-9a-f]{40}|pixel-shift-\d+\.\d+\.\d+)$/;

/** A published GitHub release as the site shows it; undefined for drafts and for
 * releases that aren't for cameras. */
export function siteRelease(release: GitHubReleaseNotes): SiteRelease | undefined {
  if (release.draft || !release.published_at || notForCameras.test(release.tag_name))
    return undefined;
  const models = releasedModels(release.assets);
  return {
    ...(models.length ? { models } : {}),
    version: release.tag_name,
    publishedAt: new Date(
      mirroredReleaseDates.get(release.tag_name) ?? release.published_at,
    ).toISOString(),
    notes: release.body ?? '',
  };
}

/** Newest first. */
export function sortReleases(releases: readonly SiteRelease[]): SiteRelease[] {
  return [...releases].sort((a, b) => b.publishedAt.localeCompare(a.publishedAt));
}

/** The release list the Worker serves at `/releases/list`, checked field by field. */
export function validateSiteReleases(value: unknown): SiteRelease[] {
  if (!Array.isArray(value)) throw Error('The release list is not an array.');
  return value.map((entry: unknown) => {
    const release = entry as SiteRelease;
    if (
      !release ||
      typeof release.version !== 'string' ||
      !release.version ||
      typeof release.publishedAt !== 'string' ||
      Number.isNaN(Date.parse(release.publishedAt)) ||
      typeof release.notes !== 'string' ||
      (release.models !== undefined &&
        (!Array.isArray(release.models) ||
          !release.models.every((name: unknown) => typeof name === 'string' && name.trim())))
    )
      throw Error('The release list holds an invalid release.');
    return {
      version: release.version,
      publishedAt: release.publishedAt,
      notes: release.notes,
      ...(release.models?.length ? { models: release.models } : {}),
    };
  });
}
