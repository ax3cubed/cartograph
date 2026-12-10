# Phase 1: the indexer vertical slice (IDX-03 to IDX-07)

Measured results for the first slice of phase 1 in [the implementation plan](../architecture.html): the store, the gix walk, the extractors and fact cache, the replay engine and `cartograph index`. Each check can be re-run from the ignored tests named below. Method as in [phase0.md](phase0.md).

**Status.** Run on 22 Nov 2026. Same machine as phase 0: Apple M4 (10 cores), 24 GB, macOS 26, rustc 1.100.0. **Not a quiet machine**: the load average was 10 to 11 during the timed runs. Counts and equalities are exact; times are upper bounds.

**Fixture.** The phase 0 bare clone of remotion, read at `2b1b0c9` (9,498 first-parent commits) unless stated. Every run writes under a temporary `CARTOGRAPH_HOME`, never `~/.cartograph`.

## Gate

| Gate line | Measured | Result |
| --- | --- | --- |
| `cartograph index <repo>` writes one SQLite index; every import link carries the commit that opened it and, where removed, the commit that closed it | remotion at `2b1b0c9`: 36,037 links, 36,628 intervals (24,540 open at head), one 83 MB file | **Pass** |
| The tree equals `ls-tree` | The walk yields 9,498 steps; the tree rebuilt from them equals `git ls-tree -r` (git's own output) at 24 sampled commits, the last one head | **Pass** |
| Replayed links equal a from-scratch index at 24 sampled commits | Equal at 24 of 24. The written intervals reproduce the link set at all 24, and the links queried from the index file as of each sampled sha equal the from-scratch index | **Pass** |
| Resolutions of the order of 60,039, not 37.8 million | **420,590** | **Partial**: 90× below 37.8 million, 7× above 60,039. See "Resolutions" below |
| Replay equals direct indexing, as a property over generated histories | `replay_equals_direct_indexing`: 96 cases a run, up to 30 steps of source, package.json and tsconfig edits and deletes; checked at every step, plus intervals and the ablation | **Pass**. A planted bug (a missed `node_modules` link change) fails it in under a second |
| Proposed: cold under 60 s, warm under 10 s, peak memory under 1 GB | `2b1b0c9`: cold 45.5 s, warm 38.7 s. HEAD (11,453 commits): cold 64 s, warm 55 s, peak RSS 1.31 GB | **Cold passes at 2b1b0c9 only; warm and memory fail** |
| Same, after the performance pass below | `2b1b0c9`: warm about 22 s (was 38.7 s). v4.0.399: cold 37 s in the build, peak memory 806 to 907 MB | **Memory passes; warm is still over 10 s** (the replay is 10 s of it) |

## The research's six checks, in Rust (IDX-06)

From `crates/cartograph-index/tests/remotion.rs` (`CARTOGRAPH_REMOTION=<clone> cargo test --release -p cartograph-index --test remotion -- --ignored --nocapture`):

| Check | Result |
| --- | --- |
| 1. Tree equals git at sampled commits | Equal at 24 (paths and blob ids, tracked files), and at head |
| 2. Replayed links equal a from-scratch index | Equal at 24 of 24. From scratch takes 41 ms a commit |
| 3. Written intervals reproduce the link set at each sampled step | Equal at 24 of 24 |
| 4. Replay without the reverse index writes identical intervals | Identical over the first 400 steps: 33,075 resolutions without the reverse index, 2,318 with it. The full ablation would take about an hour at the measured cost per resolution, so it is bounded by `CARTOGRAPH_ABLATION=<steps>`; the property test runs it in full on every generated history |
| 5. An incremental run over the last 100 commits ends in the same state | Same intervals and open links. 1.3 s, including the walk of the 100 commits |
| 6. Resolutions | 420,590 (most in one step: 10,669) |

## Resolutions

The research's 60,039 came from a candidate-list resolver with no tsconfig and no `exports`. This slice resolves with oxc_resolver, so a resolution also depends on the importer's tsconfig (which TS picks by `include`, `exclude`, `files` and `references`) and on package manifests. Each resolution waits on every path the resolver asked about, logged by the virtual file system, so a package's `tsconfig.json` is a hot key: every reference in that package waits on it.

The large steps are almost all one package's `tsconfig.json` or `package.json` changing a resolution field: `packages/renderer/tsconfig.json` alone re-resolves 2,000 to 10,000 references at each of at least 8 commits. Version bumps re-resolve nothing, because manifests are served to the resolver as their resolution fields only (the phase 0 amendment), and `compilerOptions` is narrowed to the options oxc_resolver 11.24 reads (`allowJs`, `baseUrl`, `declarationDir`, `outDir`, `paths`, `rootDirs`).

## Extraction (IDX-05)

From `crates/cartograph-index/tests/extract_remotion.rs`:

| | |
| --- | --- |
| Distinct (blob, extractor kind) pairs | 103,810 (57,072 TS/JS, the rest package.json and tsconfig) |
| Cold, 8 workers | 6.5 to 7.6 s |
| Warm | 0.37 to 0.42 s, 100% from the cache, nothing parsed |
| Skipped | 100 over 1 MB, 1 binary, 1 generated, 0 timed out |
| Distinct specifiers per blob | regex 489,481; parser 486,457 |

**Superset check: pass.** The parser finds nothing the regex lacks. Every regex-only specifier is explained:

| Class | Count | Example |
| --- | --- | --- |
| Inside a template string (code samples in docs) | 1,582 | `"@remotion/light-leaks"` |
| Inside a string | 963 | `"@remotion/cli/config"` |
| Inside a comment | 460 | `"./weird-css.css"` |
| Inside a regular expression literal | 10 | `"@remotion\/effects\/tint"` |
| In a skipped generated file | 9 | `"@docusaurus/ErrorBoundary"` |
| Unexplained | 0 | |

## Walk (IDX-04)

`crates/cartograph-git/tests/remotion.rs`: 9,498 steps and 138,141 regular-file change events (no filter), 1.6 s with author and summary read per commit; equal to `git ls-tree -r` at 24 sampled commits. With the tracked-path filter, 108,444 events.

## The index file (IDX-07)

| | `2b1b0c9` | HEAD (`970849f`) |
| --- | --- | --- |
| Commits | 9,498 | 11,453 |
| Links, intervals | 36,037, 36,628 | 47,041, 47,727 |
| Resolutions | 420,590 | 606,655 |
| File size | 83 MB | 99 MB, of which the `fact` table is 79 MB |
| Cold: walk, extract, replay and write | 1.6 s, 6.5 s, 37.4 s (45.5 s) | 1.9 s, 10.1 s, 51.0 s (64 s) |
| Warm | 38.7 s | 55 s |
| Peak RSS | | 1.31 GB cold, 1.23 GB warm |

## Performance pass: interned keys, a memo and a pipeline (IDX-06, IDX-07)

The gaps above (replay 37.4 s against the research's 385 ms, 1.3 s for 100 commits against 105 ms,
1.31 GB against 1 GB, nothing overlapping) got three changes in `crates/cartograph-facts/src/replay.rs`
and `crates/cartograph-index/src/build.rs`:

1. **Interned keys.** What the resolver's file system logs, the reverse index and each reference's key
   list are `u32` ids, not `Arc<str>`. A re-resolution that reads the same keys no longer rewrites the
   reverse index.
2. **A resolution memo (IDX-06).** A TypeScript resolution is kept per (folder, importer extension,
   specifier) and reused by every other importer in that folder while none of the keys it read has
   changed. oxc_resolver decides which tsconfig applies to a file from `include`, `exclude`, `files`
   and the extension, so the memo does not cross those lines: a tsconfig that tells two files of one
   folder apart other than by a literal file name or an extension turns the memo off for what it
   covers, and a file a tsconfig names (`exclude: ["vitest.config.ts"]`) is resolved on its own. The
   property tests and `memo_is_not_shared_with_files_a_tsconfig_selects` pin that. Each importer gets
   one cold resolver. Batching a folder behind one resolver was tried and dropped: each reference
   then carries every key the batch read, so a memo hit costs O(folder) and the 100-commit gate
   grew with the tree (86.6 ms on 3,200 files against 1.0 ms on 200).
3. **A pipeline.** A producer thread walks the history in chunks of at most 64 steps or 4,000
   changes, extracts their facts, interface facts and hunks, and hands each chunk over a one-slot
   channel while the writer replays the one before. Facts and interface facts are written with their
   chunk, before its file versions. Only the chunk in flight, the one being replayed and the facts
   the replay's tree still holds are in memory.

Before and after, same machine as above (Apple M4, load average 10 to 40 from other jobs, so
**wall-clock figures carry that noise**; instructions retired, from `/usr/bin/time -l`, do not):

| | Before | After | Target |
| --- | --- | --- | --- |
| Replay of 9,398 steps at `2b1b0c9`, facts warm, in memory (`remotion_replay_only`) | 23.1 to 25.3 s (37.4 s in the table above, under heavier load) | 13.5 s at load 8 (10.0 to 12.2 s with folder batches, dropped) | 385 ms: **not reached** |
| Resolutions, whole history | 420,888 | 235,997 (181,691 more references settled from the memo) | about 400k, within 10%: met |
| Last 100 commits, in memory, on that replay | 1.09 s, 17,801 resolutions | 0.75 s, 9,378 resolutions (0.44 to 0.60 s with folder batches) | 105 ms: **not reached** |
| Whole test run (walk, warm facts, replay), instructions retired | 909 billion | 659 billion | |
| Cold `cartograph index` of v4.0.399 (6,647 commits), `cargo xtask large-repos --row remotion`: peak memory | 1,271 MB | 806, 852 and 907 MB in three runs | 1,024 MB: met |
| Same, instructions retired | 1,605 billion | 1,503 to 1,512 billion | |
| Same, time in the build (`total_ms` in `run.stats`) | 46.4 s | 37.1 s (walk, extract and replay now overlap) | 60 s: met |
| Same, wall time of the process | 60.2 and 62.0 s | 55.5, 62.9 and 76.2 s (load average 13 to 40) | 60 s: noise-bound |
| Same, fact hash | `sha256:3d6151b88` | `sha256:3d6151b88` | unchanged: met |
| Same, index size | 300.4 MB | 304.4 MB | |

**Why the replay is not at 385 ms.** The research's replay resolved with a candidate-list lookup;
this one asks oxc_resolver, which models tsconfig `paths`, `extends`, `references`, `exports` and
the TS ESM rule. A warm resolution costs about 26 us here, and 260,000 of them (the ones a changed
tsconfig or manifest really re-asks, plus each folder's first) are about 7 s of the 10. Beating that
means either finer keys for tsconfig ownership (the doc's note 2 above), so that a `tsconfig.json`
edit re-asks fewer references, or resolving a folder's references on several threads, which needs a
per-thread view of the virtual file system. Neither is in this pass. The 100-commit figure has the
same floor: its 9,612 resolutions come mostly from the tsconfig and manifest edits described under
Resolutions.

**Facts stored twice: index format 6.** The `fact` table was 60 MB of payload at v4.0.399
(`manifest-js/package` 27 MB, `adapters` 26 MB, `ts-imports` 7 MB). There were two kinds of
repetition. The parse extractors' payloads are in the fact cache (`<data>/cache/facts.db`, keyed by
blob, kind and version, shared by every workspace and safe to delete) and again in the index's
`fact` table, byte for byte; the interface facts (`adapters`, `tables`) are in the cache per adapter
and in the index per blob. And inside the index, every (blob, extractor) row carried its own
payload, although most versions of a file produce a payload an earlier version already did:
`manifest-js` keeps only the fields resolution reads (`name`, `exports`, `main`, ...), so a version
bump or a dependency change gives the same payload, and an edit below a file's imports or routes
leaves its `ts-imports` or `adapters` payload as it was.

Format 6 keeps the index self-contained and removes the second kind: `fact` holds (blob, extractor,
payload_id), and `fact_payload` holds each distinct payload once with its SHA-256. The cache copy
stays. Dropping the index's copy instead would make every reader of facts (`config.rs`,
`aliases.rs`, `contracts.rs`, `codegen.rs`, `http.rs`, `events.rs`, `overlay.rs`, `scip.rs`, the sync
rehydrate, and at query time `versions.rs` and `scip.rs` in cartograph-query) depend on a file that
is documented as deletable, shared between workspaces and never pruned against any index; the
`adapters` rows are an aggregate the cache doesn't hold, the `tables` and `entries` scans aren't
cached at all and SCIP rows come from an imported file, not from the blob; and `verify` could no
longer compare indexes from two machines. The fact hash moves to v2 (a fact record carries the
payload's SHA-256, digested once per distinct payload), and the 5 to 6 migration folds the payloads
in SQL, sets `min_reader_version` to 6 and recomputes the stored hash.

Measured on the two TypeScript repositories available locally (remotion was not; full history,
cold, `perf` profile, load average 13 to 70 from other jobs, so wall time is noise):

| | Format 5 | Format 6, fresh build | Format 6, migrated from 5 |
| --- | --- | --- | --- |
| openai-node (2,531 commits): file | 124.6 MB | 114.4 MB (-8.2%) | 110.9 MB (-11.0%, vacuumed) |
| Same: fact payload bytes | 21.7 MB in 10,285 rows | 14.0 MB in 3,008 payloads | same as fresh |
| Same: fact hash v2, recomputed | 647 ms (digesting every row) | 79 ms | 79 ms |
| Same: migration time | | | 11.3 s |
| anthropic-sdk-typescript (1,498 commits): file | 50.5 MB | 46.5 MB (-7.9%) | 45.1 MB (-10.7%) |
| Same: fact payload bytes | 1.9 MB in 5,505 rows | 0.56 MB in 1,849 payloads | same as fresh |
| Instructions retired, openai-node cold build | 799 to 803 billion | 796 to 800 billion | |

The fact hash of a fresh format 6 build equals that of the migrated format 5 file and the v2 hash
of the format 5 file itself, on both repositories. The fixture goldens change only in their hash
line.

**The 79% figure is out of date.** It was measured before XS-25 added the symbol tables. On
openai-node now, `symbol_blob`, `symbol_name` and its index are 89 of 125 MB (71%), and the `fact`
table was 25 MB (20%); on anthropic-sdk-typescript, 41 of 50 MB and 5 MB. The symbol payloads do
not fold the same way (6,232 distinct in 7,460 rows: they carry positions), so the next size win is
there, not in facts. At remotion v4.0.399 the index was 304 MB with 60 MB of fact payload; format 6
brings it to 200 MB (measured on 10 Dec 2026, see "Remotion after format 6" below).

**Not covered here.** `cartograph sync`'s first build of a workspace still reads all its steps
before replaying; only `build_single` (`cartograph index`, rebuild) streams. The
`remotion_six_checks_and_the_stage_1_gate` test fails at check 2 on the first sampled commit, on
the base commit too: it compares the index's `http` links, added in phase 4, with an import-only
from-scratch index. It is `#[ignore]`d and was left as it is.

## Second performance pass: tsconfig edits (IDX-06)

Run on 7 Dec 2026 **without a remotion clone**; remotion was measured afterwards, in the next section.
The fixture is `support::tsconfig_monorepo_history` in `fixtures/gen`: 60 packages of 150 files in
nested folders, a tsconfig per package extending the root's `paths`, seven references per file,
then commits that rewrite sources, add and delete files, edit a package tsconfig's
`compilerOptions` every 23rd commit and a package.json's `exports` every 41st. Re-run with
`cargo test --profile perf -p cartograph-fixtures --test perf -- --ignored --nocapture replay_bench`
(`CARTOGRAPH_BENCH_COMMITS`, `CARTOGRAPH_BENCH_PHASE`); it also checks the replay against a
from-scratch index at about seven sampled steps.

Profiling the replay on that fixture put 37% of `Replay::apply` in finding the importer's tsconfig
(each importer starts a cold resolver, so each re-read and re-parsed its tsconfig and `extends`
chain) and about 15% in the replay file system's path handling. Three changes in
`crates/cartograph-facts/src/replay.rs` and `fs.rs`:

1. **A tsconfig memo** per (folder, extension), with its own keys, under the same `scoped` and
   `named` guards as the resolution memo. The resolution then runs with that tsconfig
   (`resolve_with_context`), which is what `resolve_file` does after discovery.
2. **A tsconfig edit re-resolves only what it changes.** oxc_resolver 11.24 (pinned) reads a
   tsconfig only in discovery; after it, a resolution reads only `paths`, `baseUrl` and
   `rootDirs`. A content edit (not a tsconfig appearing or going) re-runs discovery once per
   folder waiting on it, and a reference keeps its answer when its folder's tsconfig reads the
   same and its file isn't named by any tsconfig; it also waits on whatever discovery reads now.
   remotion's edits to `packages/renderer/tsconfig.json` (from its GitHub history: `references`,
   `include`, `exclude` of `vitest.config.*`) are of that kind; the `paths` edit in
   `0d080276` is not.
3. **Cheaper file system calls**: `FxHashMap`s, no normalisation for already-normal paths, and
   the reverse index moves a reference by the keys that differ only.

Same machine as above, base (`4b9c611`) and new interleaved, replay only (walk and extraction
subtracted from `/usr/bin/time -l`), load average 18 to 45:

| | Base | New |
| --- | --- | --- |
| 1,000 commits: replay of 901 steps | 675 to 776 ms, 11.0 billion instructions | 326 to 458 ms, 5.0 billion |
| Same, last 100 commits | 32.5 to 34.6 ms, 3,593 resolutions | 7.3 to 10.1 ms, 1,190 resolutions |
| 3,000 commits: replay of 2,901 steps | 1,265 to 1,441 ms, 20.3 billion instructions | 437 to 439 ms, 6.6 billion |
| Same, last 100 commits | 16.8 to 18.1 ms, 2,404 resolutions | 1.4 ms, 18 resolutions |
| Resolutions, 3,000 commits | 143,565 | 64,581 |

What is left on that fixture is mostly the first tree (63,000 references): oxc_resolver's own
work about 40% of the replay, staging 16%, the reverse index 16%. Not done, with the reason:

- **Resolving relative specifiers against the tree without oxc_resolver.** Relative resolution is
  about 11% of the replay here, and matching oxc exactly means re-implementing `extensionAlias`,
  `rootDirs`, folder `package.json` entry points and link canonicalisation; the gain does not pay
  for the risk to the oracle.
- **Resolving a step's references on several threads.** The file system is one `Mutex` that every
  oxc call takes, and its log and interner are shared, so threads would serialise on it; the
  memo's answers also depend on the order references resolve in. It needs a read-only tree with
  per-thread logs first. With resolution at 40% of the replay, the gain is at most about 1.6x.
- **package.json `exports` edits** still re-resolve every reference that read that manifest,
  including relative ones in the package; finer keys there are the next candidate.

## Remotion after format 6 and the tsconfig pass (10 Dec 2026)

The first measurement on remotion of index format 6 (#60) and the tsconfig pass above (#61), both
on `main` at `b5f8874`, against the base before either (`4b9c611`, #54). Apple M4 (`Mac16,1`, 10
cores, 24 GB). Base and new were built on the same machine (`perf` profile for the binary,
`--release` for the test) and run interleaved, alternating which went first. Load average (1 minute)
at the start of each run was 13 to 133 for the first three pairs, falling as other jobs ended, and
8 to 18 after: **wall-clock figures carry that noise**; instructions retired do not. Memory and
instructions are from `/usr/bin/time -l`. remotion is a full-history mirror of
`github.com/remotion-dev/remotion`, cloned as `cargo xtask large-repos` expects.

`remotion_replay_only` at `2b1b0c9`, three runs each:

| | Base (`4b9c611`) | New (`b5f8874`) | Target |
| --- | --- | --- | --- |
| Replay of 9,398 steps, facts warm, in memory | 13.5, 13.7 and 15.5 s | 7.1, 8.2 and 8.9 s | 385 ms: **not reached** |
| Resolutions, whole history | 235,997 (181,691 memo hits) | 96,485 (75,320 memo hits) | |
| Last 100 commits on that replay | 721, 754 and 1,324 ms; 9,378 resolutions | 353, 459 and 562 ms; 1,179 resolutions | 105 ms: **not reached**; the CI gate (1 s): met |
| Whole test (walk, cold facts, replay), instructions retired | 747 to 749 billion | 634 to 635 billion (-15%) | |

Cold `cargo xtask large-repos --row remotion` (v4.0.399, `cb5cb30`, 6,647 commits), five runs each:

| | Base (`4b9c611`) | New (`b5f8874`) | Target |
| --- | --- | --- | --- |
| Peak memory, maximum resident set (as the xtask reports, MiB) | 646, 674, 705, 774, 810 | 668, 717, 743, 753, 856 | 1,024 MB: met |
| Same, peak memory footprint (macOS `phys_footprint`, MB) | 620 to 668 | 644 to 675 | |
| Instructions retired | 1,564 to 1,573 billion | 1,471 to 1,497 billion (-6%) | |
| Wall time of the process | 54.6 to 61.1 s | 49.4 to 58.3 s, and 89.7 s at load 77 | 60 s: noise-bound |
| Index size | 304.4 MB (45.8 MB per 1,000 commits) | 200.2 MB (30.1 MB per 1,000 commits, -34%) | report only |
| Fact hash | `sha256:3d6151b88` (v1) | `sha256:4a902b7cb` (v2), the same in every run | changes with the header, as #60 says |
| Parse coverage | 100% | 100% | 90%: met |

On remotion format 6 takes a third off the file, much more than the 8 to 11% on the two smaller
repositories: remotion's 46,000 package.json versions mostly repeat the same `manifest-js` payload.

**Peak memory did not regress.** #60 reported 1.02 to 1.10 GB on openai-node against 0.76 to 0.93 GB
for the base, on a loaded machine. Re-run here, cold `cartograph --json index` on openai-node at
`467a082` (1,992 first-parent commits), three runs each, interleaved, load average 8 to 10:

| openai-node | Base (`4b9c611`) | New (`b5f8874`) |
| --- | --- | --- |
| Maximum resident set (MiB) | 978, 1,023, 1,037 | 945, 992, 1,015 |
| Peak memory footprint (MB) | 905, 966, 978 | 954, 997, 1,003 |
| Instructions retired | 780 to 781 billion | 778 billion |
| Wall time | 20.2 to 21.8 s | 21.4 to 21.7 s |

The base is over 1 GB on openai-node too, so #60's 0.76 to 0.93 GB was the machine, not the
code. Run to run the maximum resident set moves by up to 190 MiB on one binary (base 646 to 810 on
remotion), more than any difference between the two. The footprint is steadier and may be 2 to 4%
higher with the new code, which is inside that spread; the only thing #60 adds to memory is the fact
hash's map from payload id to digest, built once at the end of a build and holding 40 bytes or so
per distinct payload (a few MB at most), so there was nothing to fix.
That openai-node peaks higher than remotion, with a third of its commits, is not explained here.

**What is still open.** The replay is about 2x faster and does 59% fewer resolutions, but it is
still 18 to 23 times the 385 ms mark, and the last 100 commits are 3 to 5 times the 105 ms mark.
The 100-commit figure is no longer about resolutions: 1,179 of them at about 26 us each are about
30 ms of the 353 to 562 ms, so the rest is per-step work outside oxc_resolver, which is the next
thing to profile.

## What this changes

1. **Replay cost is the cost of a cold resolver.** Each importer's batch starts with an empty oxc cache so the logged paths are a complete key set; that costs about 85 µs a resolution, and replay is now 80% of a cold build and nearly all of a warm one. The 10 s warm mark needs one of: memoised resolutions across runs (keyed on the logged paths), or oxc reporting the manifests and tsconfigs it reads from its cache, which would let the cache stay warm. The memo and key interning in the performance pass above cut the replay by more than half, and the tsconfig pass halved it again (7.1 to 8.9 s on remotion); the 385 ms replay and the 105 ms for 100 commits are still out of reach.
2. **The resolution mark should be restated** for a resolver that models tsconfig and `exports`: of the order of 400,000 on remotion, with tsconfig edits as the hot keys. Finer keys for tsconfig ownership (which project claims a file) would cut most of it.
3. **The `fact` table dominated the index** (79 of 99 MB), mostly manifest facts repeated across 46,000 package.json versions. Done differently: index format 6 stores each distinct payload once and keeps the index self-contained (see the performance pass above). The symbol tables now dominate.
4. **Peak memory** (1.3 GB) comes from holding every step and every blob's facts at once; the pipeline in IDX-07's efficiency note (bounded channel, extraction ahead of replay) is now needed, not optional. Done: see the performance pass above (806 to 907 MB then; 668 to 856 MiB with format 6, the same as the base it replaced, on 10 Dec 2026).
5. **serde_json's `preserve_order`** is switched on for the whole workspace by oxc_resolver. Anything that renders JSON for comparison or golden files must not rely on map order; the API contract now sorts its keys, and manifest facts keep file order on purpose because `exports` condition order is semantic.
