/** Addresses under `/community`, shared by the Worker, local server and pages. */
export const communityLogin = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}$/;
const slug = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,59}$/;
const shortSha = /^[0-9a-f]{7}$/;
const buildTag = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}_[A-Za-z0-9][A-Za-z0-9_.-]{0,59}_[0-9a-f]{7}$/;
const buildFile = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const profileFile = /^(?:page\.md|images\/[A-Za-z0-9][A-Za-z0-9_-]*\.(?:png|jpe?g|webp))$/;

export type CommunityPage =
  | { kind: 'people' }
  | { kind: 'person'; login: string }
  | { kind: 'build'; login: string; slug: string; sha?: string };
export type CommunityRoute =
  | { kind: 'page'; page: CommunityPage }
  | { kind: 'data' }
  | { kind: 'feed'; login?: string; camera?: string }
  | { kind: 'avatar'; login: string }
  | { kind: 'profile-file'; login: string; file: string }
  | { kind: 'build-file'; tag: string; file: string };

function person(part: string | undefined) {
  const login = part?.startsWith('@') ? part.slice(1) : '';
  return communityLogin.test(login) ? login : undefined;
}

export function isCommunityPath(path: string) {
  return path === '/community' || path.startsWith('/community/');
}

export function communityRoute(path: string): CommunityRoute | undefined {
  if (!isCommunityPath(path)) return;
  let parts: string[];
  try {
    parts = path.replace(/\/$/, '').split('/').slice(2).map(decodeURIComponent);
  } catch {
    return;
  }
  const [first, second, third] = parts;
  if (!parts.length) return { kind: 'page', page: { kind: 'people' } };
  if (parts.length === 1 && first === 'data') return { kind: 'data' };
  if (parts.length === 1 && first === 'feed.xml') return { kind: 'feed' };
  if (parts.length === 3 && first === 'cameras' && third === 'feed.xml' && slug.test(second))
    return { kind: 'feed', camera: second };
  if (parts.length === 2 && first === 'avatars' && communityLogin.test(second))
    return { kind: 'avatar', login: second };
  if (parts.length === 3 && first === 'builds' && buildTag.test(second) && buildFile.test(third))
    return { kind: 'build-file', tag: second, file: third };
  if (first === 'profiles' && communityLogin.test(second ?? '')) {
    const file = parts.slice(2).join('/');
    return profileFile.test(file) ? { kind: 'profile-file', login: second, file } : undefined;
  }
  const login = person(first);
  if (!login) return;
  if (parts.length === 1) return { kind: 'page', page: { kind: 'person', login } };
  if (parts.length === 2 && second === 'feed.xml') return { kind: 'feed', login };
  if (!slug.test(second) || parts.length > 3) return;
  if (parts.length === 2) return { kind: 'page', page: { kind: 'build', login, slug: second } };
  return shortSha.test(third)
    ? { kind: 'page', page: { kind: 'build', login, slug: second, sha: third } }
    : undefined;
}

export const communityPath = '/community/';
export const personPath = (login: string) => `/community/@${login}/`;
export const branchPath = (login: string, name: string) =>
  `${personPath(login)}${encodeURIComponent(name)}/`;
export const buildPath = (build: { user: string; slug: string; sha: string }) =>
  `${branchPath(build.user, build.slug)}${build.sha.slice(0, 7)}/`;
export const buildAssets = (tag: string) => `/community/builds/${encodeURIComponent(tag)}/`;
export const avatarPath = (login: string) => `/community/avatars/${login}`;
export const profileFilePath = (login: string, file: string) =>
  `/community/profiles/${login}/${file}`;
export const cameraSlug = (model: string) => model.toLowerCase().replaceAll(' ', '-');
