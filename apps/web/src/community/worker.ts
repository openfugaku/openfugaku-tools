import { parse } from 'smol-toml';
import { runtimeHeaders } from '../security.ts';
import {
  validateBuilds,
  validateProfile,
  type CommunityData,
  type CommunityProfile,
} from './data.ts';
import { communityFeed } from './feed.ts';
import { communityLogin, communityRoute, type CommunityRoute } from './routes.ts';

const profileRepository = 'openfugaku/openfugaku-tools';
const raw = 'https://raw.githubusercontent.com';
const buildFiles = `${raw}/openfugaku/community-builds`;
const profileFiles = `${raw}/${profileRepository}/main/community`;
const profileTree = `https://api.github.com/repos/${profileRepository}/git/trees/main:community?recursive=1`;
const dataKey = 'community';
/** Pages follow a new build or a changed profile within this many seconds. */
const fresh = 300;

export interface CommunityStore {
  get(key: string, type: 'arrayBuffer'): Promise<ArrayBuffer | null>;
  put(key: string, value: Uint8Array): Promise<unknown>;
}
export interface CommunityCache {
  match(request: Request): Promise<Response | undefined>;
  put(request: Request, response: Response): Promise<unknown>;
}
interface Context {
  waitUntil(promise: Promise<unknown>): void;
}

async function readProfiles(fetcher: typeof fetch, token?: string): Promise<CommunityProfile[]> {
  const response = await fetcher(profileTree, {
    headers: {
      Accept: 'application/vnd.github+json',
      'User-Agent': 'fujimod-web',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
  });
  if (response.status === 404) return [];
  if (!response.ok) throw Error('Community profiles unavailable.');
  const { tree } = (await response.json()) as { tree: { path: string; type: string }[] };
  const files = new Set(tree.filter((entry) => entry.type === 'blob').map((entry) => entry.path));
  const logins = [...files]
    .map((path) => /^([^/]+)\/profile\.toml$/.exec(path)?.[1] ?? '')
    .filter((login) => communityLogin.test(login));
  const profiles = await Promise.all(
    logins.map(async (login) => {
      const profile = await fetcher(`${profileFiles}/${login}/profile.toml`);
      if (!profile.ok) throw Error('Community profile unavailable.');
      const source = await profile.text();
      try {
        return validateProfile(login, parse(source), files.has(`${login}/page.md`));
      } catch {
        // One broken file must not take down everyone else's page.
        return undefined;
      }
    }),
  );
  return profiles.filter((profile) => profile !== undefined);
}

export async function readCommunity(fetcher: typeof fetch, token?: string): Promise<CommunityData> {
  const [index, profiles] = await Promise.all([
    fetcher(`${buildFiles}/main/index.json`),
    readProfiles(fetcher, token),
  ]);
  if (!index.ok) throw Error('The community build list is unavailable.');
  return { builds: validateBuilds(await index.json()), profiles };
}

const types: Record<string, string> = {
  json: 'application/json',
  md: 'text/plain; charset=utf-8',
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  webp: 'image/webp',
};

function answer(body: BodyInit | null, status: number, type: string, cache: string) {
  const response = new Response(body, { status, headers: { 'Content-Type': type } });
  for (const [name, value] of Object.entries(runtimeHeaders)) response.headers.set(name, value);
  response.headers.set('X-Content-Type-Options', 'nosniff');
  response.headers.set('Cache-Control', cache);
  return response;
}
const failure = (status: number, message: string) =>
  answer(message, status, 'text/plain; charset=utf-8', 'no-store');

type FileRoute = Exclude<CommunityRoute, { kind: 'page' | 'data' | 'feed' }>;
function source(route: FileRoute): string {
  if (route.kind === 'build-file') return `${buildFiles}/${route.tag}/${route.file}`;
  if (route.kind === 'profile-file') return `${profileFiles}/${route.login}/${route.file}`;
  return `https://github.com/${route.login}.png?size=160`;
}

async function readFile(route: FileRoute, fetcher: typeof fetch): Promise<Response> {
  const upstream = await fetcher(source(route), {
    headers: { 'User-Agent': 'fujimod-web' },
    redirect: 'follow',
  }).catch(() => undefined);
  if (!upstream?.ok)
    return failure(upstream?.status === 404 ? 404 : 502, 'Community file unavailable.');
  let type: string;
  if (route.kind === 'avatar') {
    type = upstream.headers.get('content-type') ?? '';
    if (!/^image\/(?:png|jpeg|gif|webp)$/.test(type)) return failure(502, 'Not a picture.');
  } else type = types[route.file.split('.').at(-1)!.toLowerCase()] ?? 'application/octet-stream';
  const seconds = route.kind === 'avatar' ? 86_400 : fresh;
  return answer(await upstream.arrayBuffer(), 200, type, `public, max-age=0, s-maxage=${seconds}`);
}

/** Everything under `/community` except the pages themselves. */
export async function serveCommunity(
  request: Request,
  cache: CommunityCache,
  store: CommunityStore,
  context: Context,
  fetcher: typeof fetch = fetch,
  token?: string,
): Promise<Response> {
  const url = new URL(request.url);
  const route = communityRoute(url.pathname);
  if (!route || route.kind === 'page') return failure(404, 'Community route not found.');
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    const refused = failure(405, 'Method not allowed.');
    refused.headers.set('Allow', 'GET, HEAD');
    return refused;
  }
  const head = (response: Response) =>
    request.method === 'HEAD' ? new Response(null, response) : response;
  url.search = '';
  const key = new Request(url, { method: 'GET' });
  const cached = await cache.match(key);
  if (cached) return head(cached);

  /** The stored list answers at once and is refreshed behind the answer, so
   * GitHub being down or slow never empties the page. */
  async function data(): Promise<Uint8Array<ArrayBuffer>> {
    const known = await store.get(dataKey, 'arrayBuffer');
    const refresh = async () => {
      const bytes = new TextEncoder().encode(JSON.stringify(await readCommunity(fetcher, token)));
      const same =
        known?.byteLength === bytes.length &&
        new Uint8Array(known).every((byte, index) => byte === bytes[index]);
      if (!same) await store.put(dataKey, bytes);
      return bytes;
    };
    if (!known) return refresh();
    context.waitUntil(refresh().catch(() => undefined));
    return new Uint8Array(known);
  }

  let response: Response;
  try {
    const shared = `public, max-age=0, s-maxage=${fresh}`;
    if (route.kind === 'data') response = answer(await data(), 200, types.json, shared);
    else if (route.kind === 'feed') {
      const { builds } = JSON.parse(new TextDecoder().decode(await data())) as CommunityData;
      const feed = communityFeed(builds, route);
      response = answer(feed, 200, 'application/atom+xml; charset=utf-8', shared);
    } else response = await readFile(route, fetcher);
  } catch {
    return head(failure(502, 'Community builds are unavailable. Try again later.'));
  }
  if (response.ok) context.waitUntil(cache.put(key, response.clone()));
  return head(response);
}
