# Continuous integration

Each push to `main` requests [CI](.github/workflows/ci.yml). You can also start it by
hand. It shares its [checks](.github/workflows/checks.yml) with
[PR CI](.github/workflows/pr-ci.yml). Its jobs check Python, JavaScript/TypeScript and Rust
independently and run the native and browser suites. The Rust tests build once
with the `ci` profile (no incremental state, no debug info in dependencies)
into a [nextest](https://nexte.st) archive, which three jobs download and run in
parallel shards; doc tests and the desktop app run in jobs of their own.
The Python tests load an extension built with the same profile, so its compiles
can come from the shared compiler cache. [Where pull request CI time goes](research/ci-run-time/README.md)
records the measured costs and the planned fixes.

All GitHub caches share 10 GB, and above that GitHub deletes those unused the
longest. Only `main` saves the shared caches. The Cache budget job at the end of a
`main` run lists them in its summary. It fails when they pass 9 GB
([cache-budget.ts](scripts/ci/cache-budget.ts)) or when the firmware library is
missing, which Populate firmware cache restores. Its failure does not stop the
packages from being published.

## Pull requests

PR CI tests a pull request into `main` on request:

| Event                                                  | What PR CI does                                                            |
| ------------------------------------------------------ | -------------------------------------------------------------------------- |
| A pull request opens ready, or a draft is marked ready | Runs, for anyone's pull request                                            |
| `ci:run` label                                         | Runs on the latest commit, for anyone's pull request; the label is removed |
| A push to a ready pull request                         | Starts nothing; the new commit waits for `ci:run`                          |

Each run tests the pull request merged into the current `main`, so a branch
behind `main` is tested as it would land. The first job checks for conflicts
by merging the pull request head with the fetched `main` head. Each check
job repeats the merge with those two commits. The result is the
`CI required` commit status on the pull request's head:
pending while untested or running, then passed or failed, linked to the run.
There is no per-author run limit: runs use GitHub's hosted runners, which cost
nothing for a public repository.

The `main` rulesets require `CI required` from GitHub Actions and one approving
review from a code owner (`.github/CODEOWNERS`); a push does not dismiss an
approval. With auto-merge on, a pull request lands by rebase once both hold.
PR CI result and the 15-minute [PR approved sweep](.github/workflows/pr-approved-sweep.yml)
land a ready pull request once its head commit passes CI and an admin has
approved it, at that commit or an earlier one, unless a later commit changes
`.github/` or an admin's latest review requests changes.
Rebase is the only merge method and merged branches are deleted, so GitHub
retargets pull requests stacked on one to `main`. An admin cannot approve their
own pull request, so PR CI's **Merge** job lands an admin's pull request with
auto-merge on once its tested commit passes, using the `PR_CI_MERGE_TOKEN`
secret of the `pr-ci-merge` environment, which only `main` may deploy to.
A trusted author's pull request with auto-merge on lands the same way unless
it changes `.github/`. The repository variable `PR_CI_TRUSTED_AUTHORS` lists
trusted authors' GitHub logins, separated by spaces or commas.
Admins may bypass both rules when merging by hand.

Three workflows keep a pull request's code away from write access:

- [PR CI](.github/workflows/pr-ci.yml) runs the checks as a `pull_request` run
  from the pull request's own workflow files: a read-only token, no secrets,
  and cache entries it saves only its own pull request's runs can read. It
  reads `main`'s caches. GitHub asks an admin to approve a first-time
  contributor's run.
- [PR CI requests](.github/workflows/pr-ci-requests.yml) runs `main`'s copy on
  `pull_request_target` without checking out any code: it posts the pending
  status and removes the `ci:run` label. GitHub blocks `pull_request_target` in
  public repositories unless an Actions policy allows it, so the repository's
  Actions policy allows the event for this workflow file alone.
- [PR CI result](.github/workflows/pr-ci-result.yml) runs `main`'s copy when PR
  CI finishes, without checking out any code: it posts `CI required` for the
  tested commit and runs the Merge job.

A pull request can change its own checks, so a reviewer reads workflow changes
before approving.

## Compiler cache

Mise wraps Cargo with mbx. Run `mise exec -- cargo build --locked` in an
unactivated shell. Cargo keeps its workspace target directory. Set
`MBX_DISABLE=1` to bypass mbx for a command.

GitHub-hosted jobs keep compiler results until the runner is discarded.
Evicting an action before export would leave an incomplete bundle.
They leave incremental state out of those results, which halves the bundle.
GitHub-hosted Linux x64 builds import
compiled objects keyed on `Cargo.lock` and `mise.toml`. An older bundle can
seed a new key because mbx checks each compilation's inputs locally. Only the
Rust test build on `main` exports a missing bundle. Self-hosted runners use
their local store directly and can point `MBX_CACHE_DIR` at persistent storage.

This keeps per-compilation requests off GitHub's cache service. Downloaded
crates, mise tools, and uv and pnpm packages have separate caches. GitHub
evicts the least recently used entries beyond the repository's 10 GB.
Only `main` saves these caches; pull requests read them. An entry a pull request
saves is readable by that pull request alone and pushes shared ones out.
The Rust test archive is a separate artifact shared within a run for one day.

## Main branch packages

A build of `main` runs to completion, including publication if all checks pass.
While it runs, GitHub keeps one waiting run for `main`. A new request replaces
the waiting run, so intermediate commits may have no package.

Each successful run on `main` publishes a GitHub prerelease tagged
`build-<full Git commit>` for the revision it tested. Linux ARM64, Linux x86-64
and macOS ARM64 build in parallel. Manual rehearsals on topic branches have
separate queues per branch and read-only access.

Each release includes a native Python wheel and CLI archive for each host,
one JavaScript package with its WebAssembly runtimes, and
`fujimod-packages.json` with the commit, filenames, platforms and SHA-256
digests. The Linux builds target glibc 2.39 and the macOS builds target macOS 15. Install the wheel with uv or pip, the tarball with pnpm or npm, and the
CLI archive with mise's GitHub release backend. The archive's `bin/` contains
`fujimod-mcp` and `fujimod-emulator`.

The Linux x86-64 wheel and commands are built with that host's
[PGO bundle](crates/emulator/README.md#refresh-a-profile) when it matches the
toolchain; `PROFILED_PLATFORMS` in `scripts/distribution/native.py` lists the
platforms that do this. Without a usable bundle they get the plain release
build. The job log says `PGO used`, `PGO partly used`, `PGO not used`, `PGO not checked`
or `PGO skipped` with the reason, and anything but `PGO used` is a warning on
the run. It also counts the emulator functions that have a counter: rustc
ignores a profile whose symbol names differ, and Cargo derives those names from
crate features, Cargo profile settings and the crate's dependencies. Adding,
removing or updating a dependency below `fujimod-emulator` therefore also
switches the Rust counters off. The packages stay correct and lose only the
speed; [train the profile again](crates/emulator/README.md#refresh-a-profile)
when the run warns about it. Unicorn's C counters apply only with the major GCC
version they were trained with, so train on the image the package job runs on.

The publisher verifies every uploaded digest before exposing the draft.
Rerunning a published commit checks the existing release. GitHub Actions
artifacts used to transfer files between jobs expire after three days.
The public release assets remain addressable by their commit.

## Pixel shift program

[Pixel shift program](.github/workflows/pixel-shift-build.yml) builds
`crates/pixel-shift` for macOS on Apple silicon and Intel, Windows x64 and Linux
x64, runs its and `multishot`'s tests on each with the program that is then
packed, and starts the packed program there. The checks run it when one of the
two crates, its packing script, the checks, the tool versions, `Cargo.toml` or
`Cargo.lock` changed.

To publish it, a maintainer starts
[Pixel shift release](.github/workflows/pixel-shift-release.yml) on `main` with a
new version. It makes the prerelease `pixel-shift-<version>` with
`pixel-shift-mac.zip` (both kinds of Mac in one program), `pixel-shift-windows.zip`
and `pixel-shift-linux.tar.gz` in this repository. A published version is never
changed. The website doesn't list it: its releases come from `openfugaku/fujimod`.

The program isn't signed. The Mac program has a signature without a name, which
Apple silicon requires; macOS and Windows still warn on the first start.

## Firmware for emulator tests

Emulator integration tests read firmware from a library named by
`FUJIMOD_FIRMWARE_LIBRARY` and return early without one. CI runs them with a
library holding X70 1.10 and X100T 1.11.

A test that returns early prints `skipped: REASON` and counts as passed. Each
Rust test shard lists those tests and their reasons in its job summary
(`scripts/ci/skipped-tests.ts`, from the nextest JUnit report).

- `configurations/firmware-downloads.json` maps each firmware id to a public
  download link for its update file. The web app and the fetch command both
  read it; the catalog record's update size and SHA-256 check what arrives.
- `fujimod-emulator firmware fetch --library DIR ID...` downloads each update,
  checks it against the catalog and writes it with its source record
  (`firmware/<model>/<version>/firmware.json`). A firmware already present and
  matching is left alone. `mise run firmware-fetch` fetches CI's set into
  `target/ci-firmware`.
- The library holds no boot ROM: a boot ROM is read from a camera, never
  downloaded. The public-update tests verify both updates and build their
  EXR II SD-boot inputs. Tests that start an EXR II camera need an owner-supplied
  ROM and skip with the CI library.

Each Rust test shard restores the shared firmware cache directly. A missing
cache result can mean GitHub throttled the request, even when the restore
step succeeded. Shards retry twice with staggered delays, then fail if the
library is unavailable. They can reuse an older catalog's library when the
update hashes still match. Neither PR nor main CI contacts the firmware mirror.

### Recover a missing firmware cache

If GitHub is throttling restores, rerun the failed jobs after it recovers.
If the cache was evicted, run [Populate firmware cache](.github/workflows/firmware-cache.yml)
on `main` from Actions, then rerun the failed jobs. This manual workflow checks
GitHub's cache inventory before fetching the two updates, verifies them and
checks that the saved entry is visible. An inventory error stops the workflow
before any download. For a corrupt entry, inspect the failed checksum and
remove the affected cache entry before repopulating it.

## Planned structure

This is the agreed design for what comes next; each part replaces the
description above as it lands.

- **Build once, fan out.** One build job produces the heavy outputs, the
  WebAssembly emulator, the JavaScript bindings and the Python native extension,
  and the test jobs download them instead of compiling their own. Rust compiles
  go through a compiler cache, and each output restores only on the exact key of
  the inputs it reads.
- **The nightly web deploy ships the newest `main` commit that passed CI,**
  reusing its outputs, instead of running the checks itself. A broken check
  fails the pull request that broke it rather than blocking deploys.

## Language policy

- Python uses Astral's [ty](https://docs.astral.sh/ty/) and
  [Ruff](https://docs.astral.sh/ruff/linter/), installed through the root uv lock.
  Ruff requires annotations on every function's parameters and return type,
  including private functions and tests, and rejects explicit `Any` annotations.
  There is no allowance for a percentage of untyped functions. ty checks all
  first-party Python with warnings treated as errors and additional checks for
  missing generic arguments, unsound assignments/returns/yields and blanket or
  unused suppressions. This follows Astral's
  [stricter checking guidance](https://docs.astral.sh/ty/coming-from-mypy-or-pyright/#stricter-checking-with-ty).
  ty does not provide a numeric type-coverage report; these gates enforce complete
  function signatures and type correctness, rather than claiming every expression
  has a statically known type. Third-party native/Pyodide interfaces need accurate
  stubs or typed protocols; disabling import diagnostics would conceal gaps.
- Ruff also checks Pyflakes, pycodestyle's syntax/error groups, pyupgrade,
  bugbear, simplify, import sorting and stub hygiene. Ruff formats Python.
  The package's minimum is Python 3.14, including template-string support;
  repository tooling and native tests run on the Python 3.14 pinned in Mise.
- JavaScript/TypeScript uses [Vite+](https://viteplus.dev/guide/lint) with its
  Oxlint correctness rules, type-aware rules, full TypeScript checking and
  formatting. The web app also retains its existing Solid-specific rules.
  The root configuration covers bindings, scripts, simulation tools and USB
  sharing; generated Wasm, distributions and vendored dependencies are excluded.
- Rust uses rustfmt and the standard [Clippy](https://doc.rust-lang.org/clippy/)
  lint set across every workspace target and feature, with warnings denied.
  Pedantic/restriction lints are not enabled wholesale.
- `rust-hack-check` fails when the generated `fujimod-workspace-hack` crate no
  longer matches the dependency graph; `rust-hack` regenerates it.

No violation baselines, changed-lines-only filters or test-file typing exemptions
are used. `python-typecheck` builds the JavaScript binding and generates Python
protocols from its checked TypeScript declarations, then generates service value
declarations from Rust. Generated types stay in `target/python-types`. The
`typescript-api` dependency provides the TypeScript compiler API; TypeScript 7
checks maintained source. `typing_contract.py` checks quantity boundaries, enum
groups, immutable properties and asynchronous return types.

## Run locally

From the repository root:

```sh
mise install
uv sync --locked
pnpm install --frozen-lockfile
pnpm --filter fujimod run setup:tooling

mise run python-lint
mise run python-format-check
mise run python-typecheck
mise run rust-format-check
mise run catalog-format-check
mise run rust-check
pnpm --filter fujimod run build
mise run javascript-lint
mise run web-check
mise run javascript-format-check
```

The emulator crate builds and statically links its pinned Unicorn source.
The default Python emulator feature also needs libjpeg development headers.

`mise run python-test` builds the native binding, then runs pytest discovery
throughout the repository. This includes Python bindings, Wasm transport tests,
simulation asset preparation and CI tooling.
Install ffmpeg to exercise walkthrough media tests. Tests use scripted USB
transcripts and peers, not physical cameras.

`mise run javascript-node-test` runs the proxy/exporter, asset staging and Worker
tests, then rebuilds and tests both instrumented and production Wasm bindings.
It continues through independent suites after a failure and returns failure if
any suite failed. `mise run rust-wasm-test` additionally executes the Rust USB
core tests in the JavaScript runtime. The setup command installs the matching
`wasm-bindgen-test-runner` as well as the code generator.

CI's JavaScript job runs the Node and Wasm suites, the web unit tests, the
production build and the USB sharing check, without a browser. Browser suites
run locally:

```sh
pnpm --filter fujimod-web exec -- playwright install chromium webkit
mise run javascript-browser-test
node scripts/ci/package-tests.ts apps/web
```

The web integration runner executes every declared `test:*` package script
except interactive `*:watch` commands.

Browser scripts that take a firmware update file, a simulator bundle, a served
camera session or a connected camera run only when given those inputs; CI does
not run them.
