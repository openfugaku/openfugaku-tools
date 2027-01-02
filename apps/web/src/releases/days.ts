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

/** One line of a day's changes for one camera: entryNotes names the cameras of a change
 * that some builds lack at its end. */
function cameraLine(line: string, models: readonly string[], model: string) {
  const suffix = line.startsWith('- ') ? / \(([^()]+)\)$/.exec(line) : null;
  const named = suffix?.[1].split(', ');
  if (!suffix || !named?.every((name) => models.includes(name))) return [line];
  return named.includes(model) ? [line.slice(0, suffix.index)] : [];
}

/** The newest-first history of one camera: only its builds, and only its changes. */
export function cameraHistory(history: readonly SiteRelease[], model: string) {
  return groupReleases(history.filter((build) => build.models?.includes(model))).map((group) => {
    const notes = entryNotes(group);
    const blocks = notes.changes
      .split('\n\n')
      .map((block) =>
        block
          .split('\n')
          .flatMap((line) => cameraLine(line, group.models, model))
          .join('\n'),
      )
      .filter(Boolean);
    const heading = (block?: string) => !!block?.startsWith('## ');
    // A heading whose whole list was for other cameras goes with it.
    const changes = blocks.filter(
      (block, i) => !heading(block) || (i + 1 < blocks.length && !heading(blocks[i + 1])),
    );
    // Another camera's first release is no news for this one.
    const introductions = notes.newCameras
      .filter((camera) => camera.model !== model)
      .reduce((text, other) => text.replace(other.text, ''), notes.introductions)
      .trim();
    return { ...group, introductions, highlights: notes.highlights, changes: changes.join('\n\n') };
  });
}

const sections = ["What's new", 'Fixed', 'What to test'];

/** A new feature a release puts forward, and the cameras that have it. */
export interface Highlight {
  readonly models: readonly string[];
  readonly title: string;
  readonly text: string;
}

function highlight(line: string, models: readonly string[]): Highlight | undefined {
  const match = /^- \*\*([^*]+)\*\* (.+?)(?: \(([^()]+)\))?$/.exec(line.trim());
  if (!match) return;
  const named = match[3]?.split(', ');
  if (!named?.every((name) => models.includes(name)))
    return { models, title: match[1], text: match[2] + (named ? ` (${match[3]})` : '') };
  return { models: named, title: match[1], text: match[2] };
}

/** Take a build's highlights and its first releases of a camera out of its notes. Both open
 * the notes the release tool publishes; a camera's introduction can have its own headings. */
function takeWritten(notes: string, models: readonly string[]) {
  const [head, ...parts] = notes.replace(/\r\n?/g, '\n').split(/^(?=## )/m);
  const rest = [head];
  const highlights: Highlight[] = [];
  const newCameras: { model: string; text: string }[] = [];
  let introducing = false;
  for (const part of parts) {
    const end = part.indexOf('\n');
    const heading = part.slice(3, end < 0 ? undefined : end).trim();
    const body = end < 0 ? '' : part.slice(end);
    const model = /^New camera: (.+)$/.exec(heading)?.[1];
    if (model) {
      newCameras.push({ model, text: '# New camera: ' + model + '\n\n' + body.trim() });
      introducing = true;
      continue;
    }
    if (heading === 'Highlights') {
      const lines = body.split('\n').filter((line) => line.trim());
      const items = lines.map((line) => highlight(line, models));
      if (items.every((item) => item !== undefined)) {
        highlights.push(...items);
        introducing = false;
        continue;
      }
    }
    if (introducing && !sections.includes(heading)) {
      newCameras[newCameras.length - 1].text += '\n\n' + part.trimEnd();
      continue;
    }
    introducing = false;
    rest.push(part);
  }
  return { notes: rest.join(''), highlights, newCameras };
}

/** The parts of an entry's notes. The home page and the release page always show what
 * was written for readers and fold the changes. */
export interface EntryNotes {
  /** Text between a build's title and its first list. */
  readonly lead: string;
  /** Notes with their own title, such as a camera's first release. */
  readonly introductions: string;
  /** The introductions that are about one camera; `introductions` has them too. */
  readonly newCameras: readonly { readonly model: string; readonly text: string }[];
  /** The highlights the release itself names. */
  readonly highlights: readonly Highlight[];
  readonly changes: string;
}

/** Only combine lists in the publisher's notes format. Keep other Markdown intact.
 * A release that is not a day's entry keeps its notes whole, as its changes. */
export function entryNotes(group: ReleaseGroup): EntryNotes {
  if (!releaseDay(group.version))
    return {
      lead: '',
      introductions: '',
      newCameras: [],
      highlights: [],
      changes: group.builds[0].notes,
    };
  const leads: string[] = [];
  const notes = new Map<string, Map<string, Set<string>>>();
  const introductions: string[] = [];
  const extra: string[] = [];
  const newCameras: { model: string; text: string }[] = [];
  const highlights = new Map<string, Highlight>();
  for (const build of group.builds) {
    const shipped = /^Cameras: (.+)\.$/m.exec(build.notes)?.[1].split(', ') ?? build.models ?? [];
    const written = takeWritten(build.notes, shipped);
    newCameras.push(...written.newCameras);
    for (const item of written.highlights) {
      const key = item.title + '\n' + item.text;
      const models = [...(highlights.get(key)?.models ?? []), ...item.models];
      highlights.set(key, { ...item, models: releaseModels(models) });
    }
    const lines = written.notes
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean);
    if (lines[0] === '# Fujimod ' + build.version) lines.shift();
    if (!lines.length) continue;
    if (lines[0].startsWith('# ')) {
      introductions.push(written.notes.trim());
      continue;
    }
    const cameras = /^Cameras: (.+)\.$/.exec(lines[0]);
    const models = cameras ? cameras[1].split(', ') : (build.models ?? []);
    if (cameras) lines.shift();
    if (!lines.length) continue;
    const firstList = lines.findIndex((line) => line.startsWith('## '));
    const lead = lines.slice(0, Math.max(firstList, 0));
    if (lead.some((line) => /^(?:[-*+#>`]|\d+\. )/.test(line))) lead.length = 0;
    lines.splice(0, lead.length);
    // A bare bullet in a build only applies to that build's cameras.
    if (
      !models.length ||
      !lines[0]?.startsWith('## ') ||
      lines.some(
        (line) =>
          !line.startsWith('- ') && !(line.startsWith('## ') && sections.includes(line.slice(3))),
      )
    ) {
      extra.push('## ' + build.version + '\n\n' + written.notes);
      continue;
    }
    if (lead.length) leads.push(lead.join('\n\n'));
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
  return {
    lead: leads.join('\n\n'),
    introductions: [...newCameras.map(({ text }) => text), ...introductions].join('\n\n'),
    newCameras,
    highlights: [...highlights.values()],
    changes: [...blocks, ...extra].join('\n\n'),
  };
}
