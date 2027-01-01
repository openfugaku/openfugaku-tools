import { releaseModels, type SiteRelease } from '../site-releases.ts';
import { releasePath } from '../patch/releases.ts';

const version = /^(\d{4}\.\d{2}\.\d{2})(?:\.([2-9]|[1-9]\d+))?$/;

/** Use the build date even when publication crosses midnight in New York. */
export function releaseDay(tag: string) {
  const match = version.exec(tag);
  if (!match) return;
  const date = match[1].replaceAll('.', '-');
  const time = Date.parse(date);
  if (Number.isFinite(time) && new Date(time).toISOString().startsWith(date)) return match[1];
}

export interface ReleaseGroup {
  version: string;
  date: string;
  builds: SiteRelease[];
  models: string[];
}

function buildNumber(tag: string) {
  return Number(version.exec(tag)?.[2] ?? 1);
}

/** History arrives newest first. A point release only changes its own day's entry. */
export function groupReleases(history: readonly SiteRelease[]): ReleaseGroup[] {
  const groups = new Map<string, ReleaseGroup>();
  for (const build of history) {
    const day = releaseDay(build.version);
    const key = day ?? build.version;
    let group = groups.get(key);
    if (!group) {
      group = {
        version: key,
        date: day ? day.replaceAll('.', '-') + 'T12:00:00.000Z' : build.publishedAt,
        builds: [],
        models: [],
      };
      groups.set(key, group);
    }
    group.builds.push(build);
  }
  for (const group of groups.values()) {
    group.builds.sort((a, b) => buildNumber(b.version) - buildNumber(a.version));
    group.models = releaseModels(group.builds.flatMap((build) => build.models ?? []));
  }
  return [...groups.values()].sort((a, b) => b.date.localeCompare(a.date));
}

export function buildDownloadPath(build: SiteRelease) {
  const tag = build.version;
  return (
    releasePath(releaseDay(tag) ?? tag) + '?build=' + encodeURIComponent(tag) + '#installation'
  );
}

const sections = ["What's new", 'Fixed', 'What to test'];

/** The notes both the home page and the release page show for an entry. */
export function groupNotes(group: ReleaseGroup) {
  return releaseDay(group.version) ? dailyNotes(group) : group.builds[0].notes;
}

/** Only combine lists in the publisher's notes format. Keep other Markdown intact.
 * A build whose notes have their own title, such as a camera's first release, comes first. */
export function dailyNotes(group: ReleaseGroup) {
  const notes = new Map<string, Map<string, Set<string>>>();
  const introductions: string[] = [];
  const extra: string[] = [];
  for (const build of group.builds) {
    const lines = build.notes
      .replace(/\r\n?/g, '\n')
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean);
    if (lines[0] === '# Fujimod ' + build.version) lines.shift();
    if (!lines.length) continue;
    if (lines[0].startsWith('# ')) {
      introductions.push(build.notes.trim());
      continue;
    }
    const cameras = /^Cameras: (.+)\.$/.exec(lines[0]);
    const models = cameras ? cameras[1].split(', ') : (build.models ?? []);
    if (cameras) lines.shift();
    // A bare bullet in a build only applies to that build's cameras.
    if (
      !models.length ||
      !lines[0]?.startsWith('## ') ||
      lines.some(
        (line) =>
          !line.startsWith('- ') && !(line.startsWith('## ') && sections.includes(line.slice(3))),
      )
    ) {
      extra.push('## ' + build.version + '\n\n' + build.notes);
      continue;
    }
    let entries = new Map<string, Set<string>>();
    for (const line of lines) {
      if (line.startsWith('## ')) {
        const section = line.slice(3);
        entries = notes.get(section) ?? new Map<string, Set<string>>();
        notes.set(section, entries);
        continue;
      }
      const text = line.slice(2);
      const suffix = / \(([^()]+)\)$/.exec(text);
      const explicit = suffix?.[1].split(', ');
      const scoped = explicit && explicit.every((model) => models.includes(model));
      const change = scoped ? text.slice(0, suffix?.index) : text;
      const recipients = entries.get(change) ?? new Set<string>();
      for (const model of scoped ? explicit : models) recipients.add(model);
      entries.set(change, recipients);
    }
  }
  const blocks: string[] = [];
  for (const section of sections) {
    const entries = notes.get(section);
    if (!entries?.size) continue;
    const items = Array.from(entries, ([change, models]) => {
      const all =
        group.models.length === models.size && group.models.every((model) => models.has(model));
      return '- ' + change + (all ? '' : ' (' + releaseModels([...models]).join(', ') + ')');
    });
    blocks.push('## ' + section + '\n\n' + items.join('\n'));
  }
  const changes = [...blocks, ...extra];
  if (introductions.length && changes.length) changes.unshift('# Changes since the last release');
  return [...introductions, ...changes].join('\n\n');
}
