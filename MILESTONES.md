# Milestones

| | Milestone | Status |
|---|---|---|
| M0 | Thinnest slice: workspace, PNG I/O, sandbox + limits, `pigment eval` with `load \| crop \| save`, compact report, CI on Windows + Linux | **done** (2026-12-04) |
| M1 | Masks, recolor, checks, strict rollback | **done** (2026-12-04) |
| M1b | JPEG/WebP, resize, blur/sharpen, levels/curves, composite, diff_vs, batch, threading | **done** (2026-12-05) |
| M2 | MCP server (3 tools), sessions with named masks + checkpoints, token budget test | next |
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

## M1b — done

| Criterion | Test |
|---|---|
| Codecs and kernel tables give the same bytes on Windows and Linux (debug and release) | `det_*` in `det_codecs.rs`, `det_kernel.rs` (golden files, CI release run) |
| JPEG/WebP load and save; hostile files refused before allocation | `codecs.rs` (`bomb_jpeg_*`, `bomb_webp_*`, `m1b_jpeg_rejects`, `m1b_codec_fuzz_no_panic`), `m1b_codecs.rs` (`bomb_webp_vp8l_huffman_groups`, `m1b_animated_webp_rejected`, save rules) |
| Resize, blur, sharpen match a serial reference and their goldens | `m1b_resize_matches_reference`, `m1b_blur_sharpen_match_reference`, `m1b_resize_lanczos_golden`, `m1b_blur_integer_golden`, `m1b_resize_identity`, `bomb_resize_target` |
| levels, curves, composite, diff_vs exact | `m1b_levels_lut_golden`, `m1b_curves_monotone_through_points`, `m1b_composite_exact`, `m1b_diff_vs_max` |
| Masked ops change nothing outside the mask; transparent pixels keep their bytes | `m1b_masked_ops_unchanged_outside`, `m1b_alpha0_bytes_kept` |
| 1 thread or 16: same bytes, same report, same budget verdict | `m1b_threads_1_vs_n_same_bytes`, `m1b_threads_kernels_same_bytes`, `m1b_threads_budget_independent`, `par_*` |
| Fractions in hundredths; decimals teach the rule | `m1b_fraction_teaching_errors`, `decimals_teach_the_x100_rule` |
| Batch stays in the roots, one transaction per file | `m1b_batch_respects_root_atomic_per_file`, `m1b_batch_report_golden`, `glob_*`, `m1b_batch_*` |

An adversarial review of M1b (5 reviewers, every finding re-run by a verifier) confirmed 29
findings (one rejected). The serious ones: a JPEG with many XMP segments took quadratic time,
encoded output held memory the budget did not see, an image piped into a check constructor
passed silently, temp files could delete an existing file, and Windows short names or case
folding let one batch output replace another file. All are fixed with regression tests in
`crates/pigment-io/tests/m1b_review.rs` and `crates/pigment/tests/m1b_review.rs`, except one
documented limit: a JPEG cut inside its image data and closed with an EOI marker loads with
wrong pixels below the cut (pinned by `jpeg_cut_in_scan_then_eoi_loads_known_limit`).
Totals: 202 tests on Windows, 205 on Linux (3 Linux-only), plus 8 release `det_` runs, 0
failures (CI). Release binary 1,494 KB on Windows, 1,518 KB on Linux.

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

An adversarial review of the first M1 commit confirmed 44 findings (many duplicates); the
serious ones were exponential time, stack overflow and memory outside the budget from shapes
built as closures, and values the budget did not see. All but two low ones are fixed, with
regression tests in `crates/pigment/tests/m1_hardening.rs`; see `docs/decisions.md`.
Totals: 84 tests, 0 failures on Windows and Linux (CI). Release binary 694 KB on Windows, 796 KB on Linux.
