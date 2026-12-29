import { communityLogin } from './routes.ts';

export interface CommunityCamera {
  firmware: string;
  model: string;
  version: string;
}
export interface CommunityBuild {
  user: string;
  branch: string;
  slug: string;
  sha: string;
  tag: string;
  version: string;
  published_at: string;
  /** `untested`: its author has not marked it current. `past`: another build of
   * its branch was marked instead, or its pull request was merged or closed. */
  status: 'untested' | 'current' | 'past' | 'withdrawn';
  /** When its author last marked it current. */
  current_at: string | null;
  ahead: number;
  behind: number;
  autoloader: boolean;
  cameras: CommunityCamera[];
  new: string[];
  test: string[];
}
export interface CommunityProfile {
  login: string;
  intro?: string;
  testers?: string;
  cameras: string[];
  filament?: string;
  discord?: string;
  website?: string;
  /** The branch shown first. */
  pinned?: string;
  /** Whether the folder has a `page.md`. */
  page: boolean;
}
export interface CommunityData {
  /** Newest first. */
  builds: CommunityBuild[];
  profiles: CommunityProfile[];
}
export interface CommunityPerson {
  login: string;
  profile?: CommunityProfile;
  /** One per branch, newest first, the pinned branch before the others. */
  current: CommunityBuild[];
  /** Each branch's newest build, when it is newer than the branch's current one. */
  untested: CommunityBuild[];
  /** The last build of each branch that has neither. */
  past: CommunityBuild[];
}

const text = (value: unknown, limit: number): value is string =>
  typeof value === 'string' && value.length > 0 && value.length <= limit;
const texts = (value: unknown, count: number, limit: number): value is string[] =>
  Array.isArray(value) && value.length <= count && value.every((item) => text(item, limit));
const count = (value: unknown): value is number =>
  Number.isSafeInteger(value) && Number(value) >= 0;

function validBuild(value: unknown): value is CommunityBuild {
  const build = value as CommunityBuild | null;
  return (
    !!build &&
    typeof build === 'object' &&
    text(build.user, 39) &&
    communityLogin.test(build.user) &&
    text(build.branch, 250) &&
    text(build.slug, 60) &&
    /^[0-9a-f]{40}$/.test(build.sha) &&
    build.tag === `${build.user}_${build.slug}_${build.sha.slice(0, 7)}` &&
    text(build.version, 127) &&
    !Number.isNaN(Date.parse(build.published_at)) &&
    ['untested', 'current', 'past', 'withdrawn'].includes(build.status) &&
    (build.current_at === null
      ? build.status !== 'current'
      : !Number.isNaN(Date.parse(build.current_at))) &&
    count(build.ahead) &&
    count(build.behind) &&
    typeof build.autoloader === 'boolean' &&
    Array.isArray(build.cameras) &&
    build.cameras.length > 0 &&
    build.cameras.every(
      (camera) => text(camera?.firmware, 40) && text(camera.model, 40) && text(camera.version, 20),
    ) &&
    [build.new, build.test].every((list) => texts(list, 20, 500))
  );
}

/** A build listed without `current_at` was published before authors marked one current: its
 * `current` says only that it is its branch's newest, so it shows as untested. */
function withCurrentAt(value: unknown): unknown {
  const build = value as Partial<CommunityBuild> | null;
  if (!build || typeof build !== 'object' || 'current_at' in build) return value;
  const status = build.status === 'current' ? 'untested' : build.status;
  return { ...build, status, current_at: null };
}

/** The builds of the storage repository's `index.json`. */
export function validateBuilds(value: unknown): CommunityBuild[] {
  const index = value as { schema?: unknown; builds?: unknown } | null;
  const builds: unknown[] = Array.isArray(index?.builds) ? index.builds.map(withCurrentAt) : [];
  if (index?.schema !== 1 || !Array.isArray(index.builds) || !builds.every(validBuild))
    throw Error('The community build list is invalid.');
  return [...builds].sort((a, b) => Date.parse(b.published_at) - Date.parse(a.published_at));
}

const fields = {
  intro: 300,
  testers: 300,
  filament: 200,
  discord: 100,
  website: 200,
  pinned: 250,
} as const;

/** One person's `profile.toml`, already parsed; throws what the author should fix. */
export function validateProfile(login: string, value: unknown, page: boolean): CommunityProfile {
  if (!communityLogin.test(login)) throw Error(`${login} is not a GitHub username.`);
  const profile: CommunityProfile = { login, cameras: [], page };
  for (const [name, entry] of Object.entries(value as Record<string, unknown>)) {
    if (name === 'cameras') {
      if (!texts(entry, 40, 40)) throw Error('cameras must be a list of camera names.');
      profile.cameras = entry;
    } else if (Object.hasOwn(fields, name)) {
      const field = name as keyof typeof fields;
      if (!text(entry, fields[field]))
        throw Error(`${field} must be text of at most ${fields[field]} characters.`);
      profile[field] = entry;
    } else throw Error(`Unknown field: ${name}`);
  }
  if (profile.website && !/^https:\/\/[^\s]+$/.test(profile.website))
    throw Error('website must start with https://');
  return profile;
}

/** Everyone, whoever published last first; people without a build come after. */
export function communityPeople(data: CommunityData): CommunityPerson[] {
  const people = new Map<string, CommunityPerson>();
  const find = (login: string) => {
    const key = login.toLowerCase();
    let person = people.get(key);
    if (!person) people.set(key, (person = { login, current: [], untested: [], past: [] }));
    return person;
  };
  for (const build of data.builds) {
    if (build.status === 'withdrawn') continue;
    const person = find(build.user);
    const sameBranch = (shown: CommunityBuild) => shown.slug === build.slug;
    // Newest first, so a branch's first build here is its newest.
    if (build.status === 'current') person.current.push(build);
    else if (![...person.current, ...person.untested, ...person.past].some(sameBranch))
      (build.status === 'untested' ? person.untested : person.past).push(build);
  }
  for (const person of people.values()) {
    const open = new Set([...person.current, ...person.untested].map((build) => build.slug));
    person.past = person.past.filter((build) => !open.has(build.slug));
  }
  for (const profile of [...data.profiles].sort((a, b) => a.login.localeCompare(b.login))) {
    const person = find(profile.login);
    person.profile = profile;
    person.current.sort(
      (a, b) => Number(b.branch === profile.pinned) - Number(a.branch === profile.pinned),
    );
  }
  return [...people.values()];
}

export function buildsOf(data: CommunityData, login: string, slug: string) {
  const user = login.toLowerCase();
  return data.builds.filter((build) => build.user.toLowerCase() === user && build.slug === slug);
}

/** The build a branch's own address shows: its current one, or else its newest. */
export function branchBuild(builds: readonly CommunityBuild[]) {
  return (
    builds.find((build) => build.status === 'current') ??
    builds.find((build) => build.status === 'untested') ??
    builds.find((build) => build.status === 'past')
  );
}

/** The models that have a current or untested build, for the list's filter. */
export function builtModels(data: CommunityData) {
  const models = data.builds
    .filter((build) => build.status === 'current' || build.status === 'untested')
    .flatMap((build) => build.cameras.map((camera) => camera.model));
  return [...new Set(models)].sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));
}

const day = 86_400_000;
export function age(published: string, now = Date.now()): { text: string; old: boolean } {
  const days = Math.max(0, Math.floor((now - Date.parse(published)) / day));
  const [amount, unit] =
    days < 14
      ? [days, 'day']
      : days < 60
        ? [Math.floor(days / 7), 'week']
        : [Math.floor(days / 30), 'month'];
  return {
    text: days ? `${amount} ${unit}${amount === 1 ? '' : 's'}` : 'Under a day',
    old: days >= 30,
  };
}
export const farBehind = (build: CommunityBuild) => build.behind >= 500;
