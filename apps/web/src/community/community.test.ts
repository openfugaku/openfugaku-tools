import { expect, test } from 'vite-plus/test';
import {
  age,
  branchBuild,
  buildsOf,
  communityPeople,
  validateBuilds,
  validateProfile,
  type CommunityBuild,
} from './data.ts';
import { communityFeed } from './feed.ts';
import { buildPath, communityRoute } from './routes.ts';
import { serveCommunity } from './worker.ts';

function build(user: string, slug: string, digit: string, day: number, more = {}): CommunityBuild {
  const sha = digit.repeat(40);
  return {
    user,
    branch: slug,
    slug,
    sha,
    tag: `${user}_${slug}_${sha.slice(0, 7)}`,
    version: '2026.12.24',
    published_at: `2026-12-${String(day).padStart(2, '0')}T00:00:00Z`,
    status: 'current',
    current_at: `2026-12-${String(day).padStart(2, '0')}T01:00:00Z`,
    ahead: 1,
    behind: 2,
    autoloader: false,
    cameras: [{ firmware: 'x70-110', model: 'X70', version: '1.10' }],
    new: ['Peaking <in> yellow & cyan'],
    test: [],
    ...more,
  };
}

test('addresses name people, builds and their files, and refuse everything else', () => {
  expect(communityRoute('/community/')).toEqual({ kind: 'page', page: { kind: 'people' } });
  expect(communityRoute('/community/@mina')).toEqual({
    kind: 'page',
    page: { kind: 'person', login: 'mina' },
  });
  expect(communityRoute('/community/@mina/peaking/3f9a1c2/')).toEqual({
    kind: 'page',
    page: { kind: 'build', login: 'mina', slug: 'peaking', sha: '3f9a1c2' },
  });
  expect(communityRoute('/community/builds/mina_peaking_3f9a1c2/a.json')?.kind).toBe('build-file');
  expect(communityRoute('/community/profiles/mina/images/a.png')?.kind).toBe('profile-file');
  expect(communityRoute('/community/cameras/x-e2/feed.xml')).toEqual({
    kind: 'feed',
    camera: 'x-e2',
  });
  for (const path of [
    '/community/mina',
    '/community/@mina/peaking/main',
    '/community/@-mina',
    '/community/builds/mina_peaking_3f9a1c2/..%2findex.json',
    '/community/profiles/mina/images/a.svg',
    '/community/profiles/mina/../x/page.md',
    '/community/%',
    '/communityx',
  ])
    expect(communityRoute(path), path).toBeUndefined();
});

test('a build listed without current_at shows as untested', () => {
  const { current_at: _, ...older } = build('mina', 'peaking', 'b', 9);
  const { current_at: __, ...past } = build('mina', 'peaking', 'c', 5, { status: 'past' });
  const builds = validateBuilds({
    schema: 1,
    builds: [older, past, build('tomas', 'grain', 'a', 3)],
  });
  expect(builds.map(({ status, current_at }) => [status, current_at])).toEqual([
    ['untested', null],
    ['past', null],
    ['current', '2026-12-03T01:00:00Z'],
  ]);
  expect(() => validateBuilds({ schema: 1, builds: [{ ...older, current_at: 'soon' }] })).toThrow();
});

test('people are listed by their newest build with one build for each branch', () => {
  const builds = validateBuilds({
    schema: 1,
    builds: [
      build('tomas', 'grain', 'a', 3),
      build('mina', 'peaking', 'b', 9),
      build('mina', 'peaking', 'c', 5, { status: 'past' }),
      build('mina', 'scale', 'd', 4),
      build('mina', 'broken', 'e', 20, { status: 'withdrawn' }),
      build('mina', 'old', 'f', 1, { status: 'past' }),
    ],
  });
  const profiles = [
    validateProfile('ana', {}, false),
    validateProfile('Mina', { pinned: 'scale' }, true),
  ];
  const people = communityPeople({ builds, profiles });
  expect(people.map((person) => person.login)).toEqual(['mina', 'tomas', 'ana']);
  expect(people[0].current.map((item) => item.slug)).toEqual(['scale', 'peaking']);
  expect(people[0].past.map((item) => item.slug)).toEqual(['old']);
  expect(buildsOf({ builds, profiles }, 'MINA', 'peaking')).toHaveLength(2);
});

test('untested builds never hide a current one', () => {
  const untested = { status: 'untested', current_at: null };
  const builds = validateBuilds({
    schema: 1,
    builds: [
      build('mina', 'peaking', 'a', 9, untested),
      build('mina', 'peaking', 'b', 8, untested),
      build('mina', 'peaking', 'c', 7),
      build('mina', 'peaking', 'd', 6, untested),
      build('mina', 'grain', 'e', 5),
      build('mina', 'grain', 'f', 4, untested),
      build('mina', 'back', '1', 3, { status: 'past' }),
      build('mina', 'back', '2', 2),
      build('tomas', 'scale', '3', 1, untested),
    ],
  });
  const [mina, tomas] = communityPeople({ builds, profiles: [] });
  const shas = (list: CommunityBuild[]) => list.map((item) => item.sha[0]);
  expect([mina.current, mina.untested, mina.past].map(shas)).toEqual([['c', 'e', '2'], ['a'], []]);
  expect([tomas.current, tomas.untested].map(shas)).toEqual([[], ['3']]);
  const shown = (login: string, slug: string) =>
    branchBuild(buildsOf({ builds, profiles: [] }, login, slug))?.sha[0];
  expect(shown('mina', 'peaking')).toBe('c');
  expect(shown('tomas', 'scale')).toBe('3');
  const feed = communityFeed(builds, {});
  expect(feed.match(/<entry>/g)).toHaveLength(4);
  expect(feed).not.toContain('scale');
});

test('a malformed build list or profile is refused', () => {
  const valid = build('mina', 'peaking', 'b', 9);
  for (const change of [
    { tag: 'other_peaking_bbbbbbb' },
    { cameras: [] },
    { status: 'new' },
    { current_at: null },
  ])
    expect(() => validateBuilds({ schema: 1, builds: [{ ...valid, ...change }] })).toThrow();
  expect(() => validateProfile('mina', { website: 'javascript:alert(1)' }, false)).toThrow(
    'website must start with https://',
  );
  expect(() => validateProfile('mina', { color: 'red' }, false)).toThrow('Unknown field: color');
});

test('builds turn old after 30 days', () => {
  const now = Date.parse('2026-12-31T00:00:00Z');
  expect(age('2026-12-30T12:00:00Z', now)).toEqual({ text: 'Under a day', old: false });
  expect(age('2026-12-30T00:00:00Z', now)).toEqual({ text: '1 day', old: false });
  expect(age('2026-12-01T00:00:00Z', now)).toEqual({ text: '4 weeks', old: true });
});

test('feeds hold the chosen builds, escaped, without withdrawn ones', () => {
  const builds = [
    build('mina', 'peaking', 'b', 9),
    build('mina', 'broken', 'e', 8, { status: 'withdrawn' }),
    build('tomas', 'grain', 'a', 3),
  ];
  const feed = communityFeed(builds, { login: 'mina' });
  expect(feed).toContain(buildPath(builds[0]));
  expect(feed).toContain('Peaking &lt;in&gt; yellow &amp; cyan');
  expect(feed).not.toContain('broken');
  expect(feed).not.toContain('grain');
  expect(communityFeed(builds, { camera: 'x-e2' })).not.toContain('<entry>');
});

function server(files: Record<string, string>) {
  const stored = new Map<string, Uint8Array>();
  const waiting: Promise<unknown>[] = [];
  const get = (path: string, method = 'GET') =>
    serveCommunity(
      new Request(`https://fujimod.com${path}`, { method }),
      { match: async () => undefined, put: async () => undefined },
      {
        get: async (key) => (stored.get(key)?.slice().buffer as ArrayBuffer | undefined) ?? null,
        put: async (key, value) => stored.set(key, value),
      },
      { waitUntil: (promise) => waiting.push(promise) },
      async (input) => {
        const url = input instanceof Request ? input.url : String(input);
        const name = Object.keys(files).find((end) => url.endsWith(end));
        return name ? new Response(files[name]) : new Response(null, { status: 404 });
      },
    );
  return { get, settle: () => Promise.all(waiting) };
}

test('the list survives GitHub being down and skips a broken profile', async () => {
  const files: Record<string, string> = {
    'main/index.json': JSON.stringify({ schema: 1, builds: [build('mina', 'peaking', 'b', 9)] }),
    'main:community?recursive=1': JSON.stringify({
      tree: ['mina/profile.toml', 'mina/page.md', 'rui/profile.toml'].map((path) => ({
        path,
        type: 'blob',
      })),
    }),
    'mina/profile.toml': 'intro = "Hello"',
    'rui/profile.toml': 'intro = ',
  };
  const { get, settle } = server(files);
  const first = await (await get('/community/data')).json();
  expect(first.builds).toHaveLength(1);
  expect(first.profiles).toEqual([{ login: 'mina', intro: 'Hello', cameras: [], page: true }]);
  for (const name of Object.keys(files)) delete files[name];
  expect(await (await get('/community/data')).json()).toEqual(first);
  await settle();
});

test('files are served with their own type, and only for reading', async () => {
  const { get } = server({ 'mina/page.md': '# Hello', 'a.bin': 'x' });
  const page = await get('/community/profiles/mina/page.md');
  expect(page.headers.get('Content-Type')).toBe('text/plain; charset=utf-8');
  expect(page.headers.get('X-Content-Type-Options')).toBe('nosniff');
  expect((await get('/community/builds/mina_peaking_3f9a1c2/none.bin')).status).toBe(404);
  expect((await get('/community/data', 'POST')).status).toBe(405);
  expect((await get('/community/data')).status).toBe(502);
});
