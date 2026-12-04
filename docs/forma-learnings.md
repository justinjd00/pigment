# Forma learnings

This note records what Pigment takes from Forma (wrong-nebula/forma, v0.4.5), a pure-Rust headless 3D modelling engine for AI agents. The study was ideas only. Forma is GPL-3.0-or-later. Pigment copies none of its code and is licensed MIT OR Apache-2.0. The research came from Forma's docs, benchmarks and tests. Items marked **[owner OK]** were approved by the owner on 2026-12-04 (see `docs/decisions.md`).

## Adopt

| Forma idea | Pigment mapping | Why |
|---|---|---|
| **Pipe dialect only.** Python-like calls joined with `\|`. Each op also works as a plain function call (`recolor(page, …)`). Selectors are bare identifiers. | Pigment's pipe language **[owner OK]** | Forma also built a terse positional DSL. In its ablation the pipe dialect beat it on Pass@1 (81.2% vs 72.9%) and used fewer total tokens on 3 of 4 model families. Keeping the syntax close to code models already write matters more than saving characters. |
| **Selectors by meaning.** Forma selects faces by meaning (`top_rim`) instead of index numbers. | Pigment selects by colour, region or line art and stores named masks | This removes guessing about which pixels are meant. |
| **Every eval is a transaction.** Strict mode is on by default. On failure, Forma rolls back geometry, scalars and units, and the error ends with "(auto-rolled back)". | Every eval is a transaction, and strict mode is the Pigment default | Agents almost never need to create checkpoints by hand. |
| **Cheap snapshots.** Snapshots are copy-on-write `Arc` pointers. Undo history and named checkpoints are each capped at 64. | Checkpoints, undo and revisions | Snapshots cost almost nothing, and memory use has a ceiling. |
| **Short delta report.** About 85–100 tokens of `KEY=val` fields showing only what changed. Lint prints nothing when the result is clean. | Feedback lines such as `size= changed= bbox= checks=` | Responses stay small. A clean result costs 0 tokens. |
| **Stale-output line.** `sync: rev=rN render=rM(stale)` appears only when an output is out of date. | Previews and exports older than the current revision | Stops an agent from delivering an outdated file. |
| **Extra ops loaded on demand.** Only the core spec (~485 tokens) sits in the eval tool's description. Niche ops load via `inspect(topic)`. | Batch, curves and palette tooling | Keeps the MCP schema within the ~1000-token budget. |
| **Errors that teach the fix.** Each error names the line, says what failed, lists the valid values and suggests a near match ("did you mean …"). | All errors from the parser and the checks | An agent can usually repair the call in one turn. |
| **Exit codes.** 0 ok, 1 script or I/O error, 2 bad CLI usage, 3 a strict check failed. Code 3 is kept in JSON mode. | `pigment eval` | Scripts can tell a failed check from a crash. |
| **Folder allowlist.** Paths are resolved to their real location before being checked against the allowed root. | The allowed root directories | Blocks escapes via `..` and via symlinks. |
| **Tests.** A test that replays edits and expects byte-identical output; 11,000 fuzzed ops with 0 panics and 0 NaNs; fuzzing in strict mode with rollback; regression tests named after issues; a CI job that rejects hardcoded home paths. | The Pigment test suite | Turns quality claims into checks that run. |
| **Fused call.** `eval(out=[...])` evaluates and exports in one call. | The MCP eval tool **[owner OK]** | Cut median MCP turns from 6 to 1. This is how Pigment meets M2's "solve the M1 task in one call" criterion. |

**MCP size lesson.** Forma's measured A/B test compared a 779-token schema with a 1,006-token one, both counted with tiktoken `o200k_base` over the minified `tools/list` JSON. The larger, fused schema roughly halved end-to-end tokens, cut mean turns from 7.4 to 4.0, and brought errors and bash bailouts to zero. Parameters that do a whole job in one call are worth more than a minimal schema. Pigment will make the token count a hard test. The README will carry exactly one figure, generated from that test. Forma's own files quote five different figures (721, 723, 779, 900, 1006).

## Adapt (what changes for 2D raster)

- **Location in errors.** Forma reports roughly where a self-intersection is ("near (x,y,z)"). Pigment reports the pixels that broke a check: a count, a bbox and the first N coordinates. This is M1's done criterion.
- **Snapshot cost.** Copy-on-write is not O(1) once pixels change. The choice is to copy the whole image or to split it into tiles with an `Arc` per tile. This goes in decisions.md.
- **Rollback granularity.** Forma rolls back the whole eval. The first Pigment spec said to roll back "the op whose checks fail". The owner chose Forma's model: the whole eval is atomic, and the error names the op that failed.
- **Determinism across platforms.** Forma gets its determinism from ordered maps (`BTreeMap`). Pigment needs byte-identical output on Windows and Linux:
  - integer or fixed-point resize and blur kernels
  - no platform `libm` and no FMA drift
  - SIMD that produces the same bits as the scalar code
  - parallel chunking that cannot change the output
  - CI that compares output hashes across both operating systems
- **Sandbox gaps Forma leaves open.** Forma's guard covers imports only. Its output paths are not confined, its MCP server has no filesystem flags, and there is a gap between checking a path and opening it (TOCTOU). Pigment will confine writes as well as reads, apply the guard in the MCP server too, and add decompression-bomb limits (maximum pixel count and maximum file size).
- **Dependencies.** Forma writes its own PNG and deflate encoder. Pigment also needs JPEG and WebP, so it will use established codec crates instead. Any `unsafe` code in those crates will be audited and listed in the README.

## Reject

- The DSL dialect; WASM, npm and HTTP server targets in v1.
- Linux-only CI. Pigment's M0 requires CI on both Windows and Linux.
- Skipping the heavy fuzz tests in CI.
- Benchmark prose that disagrees with its own table, and comparisons that don't match like with like (Forma's "50×" pits a native cold start against Blender's process launch).
- Shipping with no `[profile.release]` settings. Pigment will set `lto`, `codegen-units=1` and `strip`. It will keep `panic=unwind` so each MCP call can run under `catch_unwind`, which stops a panic in one call from taking down the server.

## Numbers to benchmark against

The real M3 baselines are PIL and ImageMagick. Forma's figures are reference points only, not like-for-like targets:

- Binary size: about 1.7 MB native according to the README tagline; the GitHub repo description says 1.2 MB. The two sources disagree, so both are quoted.
- Core spec: about 485 tokens.
- Diagnostic block: about 85–100 tokens.
- Peak memory (RSS): 6.1 MB on macOS, 13.5 MB on Linux.
- MCP turns: 6 → 1 with the fused eval.
- Fuzzing: 11,000 ops, 0 panics.

Pigment's M3 report will say whether runs are warm or cold, give n for every number, and publish the raw logs and the scripts that produced them.
