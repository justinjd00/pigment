# Milestones

| | Milestone | Status |
|---|---|---|
| M0 | Thinnest slice: workspace, PNG I/O, sandbox + limits, `pigment eval` with `load \| crop \| save`, compact report, CI on Windows + Linux | **done** (2026-12-04) |
| M1 | Masks, recolor, checks, strict rollback | next |
| M1b | JPEG/WebP, resize, blur/sharpen, levels/curves, composite, diff_vs, batch, threading | planned |
| M2 | MCP server (3 tools), sessions with named masks + checkpoints, token budget test | planned |
| M3 | Previews (downscale, diff heatmap, before/after) + benchmarks vs PIL and ImageMagick | planned |
| M4 | Made-of-Tales face-line recolor workflow | blocked: needs house colour rule + sample pages from the owner |
| M5 | Live viewer | to be detailed with the owner |

## M0 — done

Done criteria and the tests that prove them:

| Criterion | Test |
|---|---|
| A pipe script processes a test image correctly | `m0_pipe_crop_matches_golden` (every output pixel vs. the source pixel) |
| Output is byte-identical on Windows and Linux | `m0_output_hash_identical_win_linux` (committed golden bytes, run on both CI runners) |
| CI builds on both | `.github/workflows/ci.yml` matrix `ubuntu-latest`, `windows-latest` |
| Compact text report | `m0_feedback_golden` |

Also covered: errors with line/column and "did you mean"
(`m0_parse_error_line_col_didyoumean`), exit codes (`m0_exit_codes`), nothing written on
failure (`m0_failed_eval_writes_nothing`), sandbox escapes (`sbx_*`: `..`, absolute paths,
symlinks, Windows junctions, NTFS streams, device names, case folding, multiple roots, atomic
writes), decompression bombs (`bomb_*`: huge IHDR, zTXt bomb, oversized file, truncated
input), PNG round-trip and fixture regeneration.

An adversarial review after the first commit confirmed 14 defects (stack overflow on deep
nesting, non-transactional commit, UNC paths reaching the network, OS-dependent path handling
and error text, missing memory budget, and smaller CLI/lexer issues). All are fixed with
regression tests in `crates/pigment/tests/m0_hardening.rs` and `crates/pigment-io/tests/sandbox.rs`;
see `docs/decisions.md`. Totals: 51 tests, 0 failures on Windows; CI runs the same suite on
Windows and Linux.
