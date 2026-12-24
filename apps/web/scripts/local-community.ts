import { readdir, readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import type { Connect, Plugin } from 'vite';
import { communityRoute, isCommunityPath } from '../src/community/routes.ts';
import { serveCommunity } from '../src/community/worker.ts';

/** GitHub's answers read from a folder: `builds/index.json`, `builds/<tag>/<file>`
 * and `profiles/<login>/…`. Anything else, such as avatars, stays unavailable. */
export function folderFetcher(root: string): typeof fetch {
  return async (input) => {
    const url = new URL(input instanceof Request ? input.url : input);
    try {
      if (url.hostname === 'api.github.com') {
        const base = resolve(root, 'profiles');
        const entries = await readdir(base, { recursive: true, withFileTypes: true });
        const tree = entries.map((entry) => ({
          path: resolve(entry.parentPath, entry.name).slice(base.length + 1),
          type: entry.isDirectory() ? 'tree' : 'blob',
        }));
        return Response.json({ tree });
      }
      const file = decodeURIComponent(url.pathname)
        .replace(/^\/openfugaku\/community-builds\/(?:main\/)?/, 'builds/')
        .replace(/^\/openfugaku\/openfugaku-tools\/main\/community\//, 'profiles/');
      if (file.startsWith('/')) return new Response(null, { status: 404 });
      return new Response(new Uint8Array(await readFile(resolve(root, file))));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT')
        return new Response(null, { status: 404 });
      throw error;
    }
  };
}

/** The Worker's `/community` answers in the local servers, without its caches. */
export function localCommunity(folder?: string): Plugin {
  const fetcher = folder ? folderFetcher(folder) : fetch;
  const configure = (middlewares: Connect.Server, prerendered: boolean) => {
    middlewares.use(async (request, response, next) => {
      const url = new URL(request.url || '/', 'http://localhost');
      if (!isCommunityPath(url.pathname)) return next();
      if (communityRoute(url.pathname)?.kind === 'page') {
        if (prerendered) request.url = '/community/' + url.search;
        return next();
      }
      const answer = await serveCommunity(
        new Request(url, { method: request.method }),
        { match: async () => undefined, put: async () => undefined },
        { get: async () => null, put: async () => undefined },
        { waitUntil: () => undefined },
        fetcher,
      );
      response.statusCode = answer.status;
      answer.headers.forEach((value, name) => response.setHeader(name, value));
      response.setHeader('Cache-Control', 'no-store');
      response.end(Buffer.from(await answer.arrayBuffer()));
    });
  };
  return {
    name: 'local-community',
    apply: 'serve',
    configureServer: (server) => configure(server.middlewares, false),
    configurePreviewServer: (server) => configure(server.middlewares, true),
  };
}
