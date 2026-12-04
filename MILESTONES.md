# Milestones

| | Milestone | Status |
|---|---|---|
| M0 | Thinnest slice: workspace, PNG I/O, sandbox + limits, `pigment eval` with `load \| crop \| save`, compact report, CI on Windows + Linux | **done** (2026-12-04) |
| M1 | Masks, recolor, checks, strict rollback | **done** (2026-12-04) |
| M1b | JPEG/WebP, resize, blur/sharpen, levels/curves, composite, diff_vs, batch, threading | next |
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
see `docs/decisions.md`. Totals: 52 tests, 0 failures on Windows; CI runs the same suite on
Windows and Linux.

## M1 — done

| Criterion | Test |
|---|---|
| A recolor never touches a pixel outside its mask | `m1_recolor_no_pixel_outside_mask` (3 fixtures x 200 random masks, every pixel) |
| A failing check rolls back: files and session bit-identical | `m1_failing_check_rolls_back_bit_identical`, `m1_no_file_written_on_rollback` |
| Failure text lists count, bbox and first coordinates | `m1_error_lists_count_bbox_first_coords` (exact text), `m1_unchanged_outside_exact_text` |
| `palette_in` names the offending colours | `m1_palette_in_reports_offending_colors` |
| Anti-aliasing halo hint | `m1_unchanged_outside_reports_count_bbox_coords_and_halo` |
| Selectors and mask algebra | `m1_color_tol_chebyshev_inclusive`, `m1_flood_conn4_vs_conn8`, `m1_lines_cover_the_antialiased_ring_and_no_paper`, `m1_mask_algebra_laws`, `m1_grow_shrink`, `m1_components_filter_by_size` |
| Named masks persist across evals | `m1_named_mask_persists_across_evals` |
| No panic on random scripts | `m1_fuzz_10k_scripts_no_panic` (10,000 grammar-generated scripts with extreme values) |
| Same bytes on Windows and Linux | `m1_recolor_script_matches_golden` (golden PNG and report, both CI runners) |
| Exit code 3 for a failed check | `m1_every_failed_check_is_listed_and_exit_code_is_3` |

An adversarial review of the first M1 commit confirmed 43 findings (many duplicates); the
serious ones were exponential time, stack overflow and memory outside the budget from shapes
built as closures, and values the budget did not see. All but two low ones are fixed, with
regression tests in `crates/pigment/tests/m1_hardening.rs`; see `docs/decisions.md`.
Totals: 84 tests, 0 failures on Windows and Linux (CI). Release binary 694 KB on Windows, 796 KB on Linux.
