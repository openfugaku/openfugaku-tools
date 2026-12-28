# Where pull request CI time goes

Measured on 2026-12-27 from nine successful [PR CI](../../.github/workflows/pr-ci.yml)
runs of that day and one `main` [CI](../../.github/workflows/ci.yml) run. Times come from GitHub's job and step
timestamps, compiler cache rates from sccache's statistics in the job logs.
[CI.md](../../CI.md) describes how CI works; this page records why it is slow
and tracks the fixes.

## Result

A pull request run took 18 to 30 minutes, median 26. **The Python tests job
finished last in eight of the nine runs.** In run 52096547776 it compiled for
23 min 17 s to run 88 s of tests.

| Run         | Total | Finished last (at)   | Next different job (at) |
| ----------- | ----: | -------------------- | ----------------------- |
| 52065769376 | 21:13 | Python (20:50)       | Rust shard 1 (19:40)    |
| 52068571690 | 25:48 | Python (25:38)       | Rust shard 3 (22:57)    |
| 52069513736 | 18:28 | Python (18:01)       | Rust shard 2 (17:52)    |
| 52084422320 | 25:35 | Python (25:11)       | Rust shard 2 (19:27)    |
| 52086121124 | 26:41 | Python (26:33)       | Rust shard 2 (21:46)    |
| 52087454562 | 30:14 | Rust shard 2 (30:03) | Rust shard 3 (21:46)    |
| 52091002012 | 23:41 | Python (23:29)       | Rust shard 3 (17:39)    |
| 52093903283 | 22:02 | Python (21:53)       | Rust shard 2 (20:42)    |
| 52096547776 | 27:09 | Python (26:59)       | Rust shard 2 (16:54)    |

The Rust shards follow closely, so removing the Python delay alone leaves runs
of about 17 to 23 minutes. Going lower needs the Rust and TypeScript fixes too.

## Causes

### 1. The Python job never hits the compiler cache

These runs used sccache. `main` switched to mbx on 27 December 2026. Its shared
bundle still comes from the `ci`-profile Rust test build, so the profile still
decides whether the Python job can reuse it.

Only the Rust test build on `main` saves a compiler cache, and it compiles with
the `ci` Cargo profile. sccache keys each compile on its flags, so a job using
another profile finds nothing. Run 52096547776:

| Job                            | Cargo profile            | Compiles | Hits | Rate |
| ------------------------------ | ------------------------ | -------: | ---: | ---: |
| Rust test build                | `ci`                     |      863 |  727 |  84% |
| Desktop app tests              | `ci`                     |      827 |  420 |  51% |
| TypeScript lint, format, types | `release-web`, `release` |      675 |  178 |  26% |
| Python lint, format, types     | `release-web`, `dev`     |      827 |  161 |  19% |
| JavaScript and Wasm tests      | `release-web`, `test`    |      971 |  173 |  18% |
| Rust format and Clippy         | `dev`                    |     1451 |  109 |   8% |
| Rust doc tests                 | `test`                   |      887 |    4 | 0.5% |
| **Python tests**               | `release`                |      879 |    0 |   0% |

The last eight minutes of the Python build were its final crates and the
ThinLTO link that `release` asks for and `ci` does not.

### 2. Slow package mirrors

Setup took a median of 83 s over 99 jobs. In one of them it took 576 s: the
runner's default Ubuntu mirror served 45 MB at about 100 kB/s, and that shard
held its whole run to 30 minutes. The connection never stalled, so a stall
timeout would not have helped. In `main` run 52071463937 the
Python lint job's setup took 592 s for the same reason (45 MB at about 100 kB/s).

### 3. Every job unpacks every tool

Of a typical setup, restoring the mise tool archive takes 37 to 56 s and the apt
packages 11 to 17 s; the compiler, crate and package caches take 4 to 7 s each.
The tool archive is 1.9 GB because every job gets every tool. Unpacked, `emsdk`
is 1.7 GB, and only the jobs that build or test the Emscripten emulator use it.
A Rust test shard compiles nothing and still restores all of it. The build and
its shards run one after the other, so a run pays this twice.

A job must keep the tools its tests look for: the recording tests return early
without `ffmpeg`, which would hide lost coverage.

### 4. Uneven Rust shards

Tests go to the three shards by hash, ignoring duration. In run 52096547776 the
shards held 785, 1204 and 773 test-seconds and ran for 240, 347 and 244 s.
Shard 2 ended with about a minute in which only one or two tests were running, because
its longest test started late. The longest tests:

| Seconds | Test                                                                                                |
| ------: | --------------------------------------------------------------------------------------------------- |
|     136 | `fujimod-mcp-camera` `the_x70_completes_when_the_pc_already_has_every_photo`                        |
|     101 | `fujimod-mcp-camera` `the_x100t_sends_a_photo_to_the_registered_pc`                                 |
|      88 | `fujimod-emulator` `m4_ssp_receive_polls_match_instruction_execution`                               |
|      85 | `fujimod-mcp-camera` `a_camera_opens_and_restores_through_the_builder`                              |
|      81 | `fujimod-catalog-resolution` `every_bundled_run_identity_and_overlay_resolves_without_path_aliases` |

With perfect balance and four tests at a time, three shards would need about
230 s, four about 173 s and five about 138 s, plus about two minutes of setup
each. This is a model from one run's test times, not a measurement.

### 5. The same WebAssembly build in three jobs

The TypeScript, JavaScript test and Python lint jobs each compile the
`release-web` bindings from scratch, 5 to 7 minutes apiece. The TypeScript job
then rebuilds variants of them several times.

### 6. Cache space

The repository held 10.9 GB of caches against GitHub's 10 GB allowance, about 7 GB of
it mise tool archives of 1.5 to 2 GB per platform. The compiler cache is also at its own
1 GiB limit. Saving more caches first would risk evicting the firmware library,
without which the Rust shards fail.

## Fixes

In order; each is measured before the next.

- [x] Build the Python tests' extension with the `ci` profile
      (`mise run python-test-ci`). Published wheels, `mise run python-test` and
      local builds stay on `release`.
- [x] Bound the package download and change mirror when it is slow.
- [ ] Install only the tools and packages each job uses, starting with `emsdk`
      and the Rust shards, and keep the packages between runs. This also frees
      cache space.
- [ ] Start the longest Rust tests first and add a fourth shard.
- [ ] Shorten the slowest `fujimod-mcp-camera` tests without weakening them.
- [ ] Build the WebAssembly bindings once per run and share them, the
      "build once, fan out" design in CI.md.
- [ ] Give the doc tests and Clippy a compiler cache they can hit, once there
      is cache space for it.

`main` runs are a separate problem: run 52071463937 took 67 minutes after leaving the
queue, 57 of them the macOS package build. That does not delay pull requests.

## Measurements of the fixes

On a 16-thread Linux workstation, eight Cargo jobs, no compiler cache:

- The `ci` extension built from cold in 161 s, the `release` one in 617 s. Other
  checks ran during part of the `release` build, so its time is somewhat high.
- The whole pytest suite took 79 s against `ci` and 66 s against `release`: the
  unoptimized extension costs about 13 s of test time.
- Four git helper tests failed there because git printed German messages; those
  test files pass with `LC_ALL=C.UTF-8`.

The apt retry logic was run against stand-in commands for a fast mirror, one
and two slow attempts, and a final failure. The effect on hosted runners is
not measured yet: it needs a PR CI run of this change.
