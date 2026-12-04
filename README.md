# Pigment

Headless, checkable image editing for AI agents, in pure Rust.

Agents edit images today with ad-hoc PIL/OpenCV scripts and ImageMagick calls, then guess
whether the result is right. Pigment gives them a small pipe language instead: select pixels
by meaning, edit them, and state contracts ("nothing outside this mask changed") that the
engine checks. If a check fails, the whole script is rolled back and nothing is written.
Every run returns a short text report sized for an agent's context window.

> **Status: M1b done; the MCP server (M2) is next.** Pigment loads PNG, JPEG and WebP and
> saves them through a sandbox, selects pixels by meaning (colour, alpha, flood region, line
> art, rectangles), combines masks, recolors, palette-maps, resizes, blurs, sharpens, applies
> levels and curves, composites, checks contracts with strict rollback, and runs one script
> over many files (batch). Benchmarks follow in M3. See [MILESTONES.md](MILESTONES.md).
> Nothing below claims more than the tests prove.

## Example

```text
# M1: recolor the eyes and mouth of the line-art face; prove nothing else moved.
page = load("lines.png")
features = lines(page) & bbox(28, 30, 40, 40) | name("features")
house = palette(#7a3b2e, #ffffff, #000000)
page | recolor(features, to=#7a3b2e)
     | check(unchanged_outside(features), palette_in(features, house))
     | save("out/face_recolored.png")
```

```console
$ pigment eval m1_recolor.pig --root ./pages
ok
 l2 load lines.png 96x96
 l3 lines -> 912 px in 10,10,76,76
 l3 name features 164 px in 32,36,32,28
 l5 recolor features: 164 px changed in 32,36,32,28
 l6 check ok: unchanged_outside palette_in
 wrote out/face_recolored.png 96x96
```

When a contract breaks, the script is rolled back and the report shows where and why
(exit code 3):

```text
error l4 c8: check unchanged_outside(eyes) failed: 16 px changed outside the mask in 32,36,32,8, first 8: 34,36 37,36 58,36 61,36 32,38 39,38 56,38 63,38
  hint: all of them are within 1 px of the mask (anti-aliasing halo?); try grow(1)
(nothing written)
```

Other errors point at the line and column and suggest a fix:

```text
error l2 c8: unknown op 'crp'. did you mean crop?
(nothing written)
```

Rectangles are always `x,y,w,h`, in scripts and in reports, so an agent can paste a value
from a report straight back into the next script.

## CLI

```text
pigment eval (<script.pig> | -e <script> | -) [--root <dir>]... [--threads <n>]
             [--each <pattern> [--out <path>]]
```

| Exit code | Meaning |
|---|---|
| 0 | ok, files written |
| 1 | script or I/O error; the last line says `(nothing written)`, or `(partial write: …)` if renaming finished files into place failed partway |
| 2 | usage error |
| 3 | a check failed; nothing written |

Image kernels run on up to 16 threads (the number of CPU cores, or `--threads 1..16`). They
split every image into the same row bands whatever the thread count, so files and reports are
byte-identical with 1 thread or 16, and the memory budget does not depend on it either.

**Batch.** `--each` runs the same script once per matching file; the script reads the file
with `input()` and writes its result with `save(output())`. With `clean.pig`:

```text
page = load(input())
page | blur(150) | check(size_eq(64, 64)) | save(output())
```

```console
$ pigment eval clean.pig --each "pages/*.png" --out "out/{stem}.png"
file pages/a.png -> out/a.png
ok
 l1 load pages/a.png 64x64
 l2 blur sigma=150 (1.50 px): 1584 px changed in 0,0,64,64
 l2 check ok: size_eq
 wrote out/a.png 64x64
file pages/b.png -> out/b.png
error l2 c20: check size_eq(64, 64) failed: image is 96x96, expected 64x64
(nothing written)
batch 1 ok, 1 failed: pages/b.png
```

- `*` and `?` work in the file name only, ignore case, and skip hidden files (a leading `.`
  must be written). Matches run in byte order (`P1 < a < p10 < p2`), at most 10,000. Quote the
  pattern so the shell does not expand it.
- `{stem}` in the file name of `--out` is the input's name without its last extension. It is
  expanded by the CLI, never by the language.
- Everything is checked before the first file runs (exit 2): the pattern, every match against
  the sandbox, the `--out` paths and formats, two files with the same output (names compared
  ignoring case), and an output that would overwrite an input of the batch. One case shows
  only at run time: on Windows an output can spell the 8.3 short name (`aaaaaa~1.png`) of an
  earlier output; that file fails and nothing is overwritten.
- File lines and the summary put a name with a space in double quotes: `"pages/a b.png"`.
- Each file is its own transaction and starts from a fresh session; masks named in one file
  are unknown in the next. In a batch, `save` may write only `output()`.
- A failed file does not stop the others. Files that succeeded are written. Exit code: 0 if
  every file succeeded, 3 if only checks failed, 1 otherwise. A syntax error is reported once
  and nothing runs.

## Language

- Statements: `name = expr` or `expr`, one per line. A line starting with `|` continues the
  previous pipe; newlines inside `( )` are ignored.
- `a | f(b, c)` calls `f(a, b, c)`. Arguments are positional or named (`crop(img, x=0, ...)`);
  no positional argument may follow a named one.
- Values: integers (`-5`), `"strings"`, `#rgb[a]` / `#rrggbb[aa]` colours, images, masks,
  palettes, checks. In strings `\"` and `\\` are escapes; any other `\` is kept, so
  `"C:\pages\p07.png"` works as written.
- Mask algebra: `a & b` (both), `a + b` (either), `a - b` (difference), `~a` (invert).
  Precedence, tightest first: `~`, `&`, `+ -`, `|`. So `lines(p) & bbox(...) | grow(1)` grows
  the intersection. An operator right after a pipe stage is an error; use parentheses.
- Comments: `#` followed by a space (or `#`, or end of line) runs to the end of the line.
- Variables cannot use an op's name.

| Ops | |
|---|---|
| Files | `load(path)` (PNG, JPEG, WebP), `save(img, path, [quality])` (format from the extension: `.png`, `.jpg`/`.jpeg`, `.webp`), `input()` and `output()` (the current file's paths in a batch, see [CLI](#cli)) |
| Images | `crop(img, x, y, w, h)`, `resize(img, [w], [h])` (Lanczos3 on premultiplied alpha; give one side to keep the aspect ratio), `recolor(img, mask, to)` (sets RGB, keeps each pixel's alpha, skips transparent pixels), `palette_map(img, palette, mask=all)` (nearest colour by RGB distance, keeps alpha, skips transparent pixels), `blur(img, sigma, [mask])` (Gaussian), `sharpen(img, amount=100, sigma=100, threshold=0, [mask])` (unsharp mask; alpha never changes), `levels(img, in_lo=0, in_hi=255, gamma=100, out_lo=0, out_hi=255, [mask])` (`out_lo > out_hi` inverts), `curves(img, x,y, x,y, ..., [mask=])` (monotone cubic through the points, flat outside them), `composite(img, top, x=0, y=0, opacity=100, [mask])` (Porter-Duff over; `x`, `y` may be negative, the top is clipped, the result keeps the base size) |
| Selectors | `color(img, color, tol=0)` (per-channel RGBA tolerance, inclusive), `alpha(img, min=1, max=255)`, `flood(img, x, y, tol=0, conn=4)`, `lines(img, dark=96, soft=160)` (pixels at most `dark` in lightness over white, plus their anti-aliased edge up to `soft`), `bbox(x, y, w, h)`, `all([img])` |
| Masks | `grow(mask, n=1)`, `shrink(mask, n=1)` (square neighbourhood; the image border never erodes), `components(mask, min=1, [max], conn=8)` (keeps parts by pixel count), `name(mask, "name")` |
| Values | `palette(color, ...)` (up to 256 colours) |
| Checks | `check(img, checks..., [base])` with `unchanged_outside(mask)`, `palette_in(mask, palette, tol=0)`, `size_eq(w, h)`, `no_new_colors()`, `changed_max(n)`, `diff_vs(ref, tol=0, max=0)` |

`[x]` marks an optional argument. `bbox()` and `all()` have no size of their own: they take
the size of the image or mask they meet (`m & bbox(...)`, `recolor(img, bbox(...), ...)`), and
`~` inverts them; to combine two of them, give one a size first: `bbox(...) & all(img)`.
`grow`, `shrink` and `components` need a sized mask. A check compares the
image with the **head of its pipe** (in `page | recolor(...) | check(...)`, the baseline is
`page`), or with `base=` when given. A comparing check whose baseline is the image itself is
an error, not a silent pass. `palette_in` and `no_new_colors` look at the colour of visible
pixels (alpha > 0); `unchanged_outside` and `changed_max` compare all four channels.
`diff_vs` compares with an explicit reference image of the same size: at most `max` pixels may
differ by more than `tol` in any RGBA channel, and two pixels that are both fully transparent
count as equal. Checks go inside `check()`: piping an image into one (`img | diff_vs(r)`) is
an error; piping a mask into one is fine (`m | unchanged_outside()`).
`name()` keeps a mask for later evals in the same session (the MCP server, M2); a failed eval
keeps nothing.

Fractional values are written ×100; there are no decimals (`0.8` is an error that says so).
`sigma` is in hundredths of a pixel (`blur(img, 150)` is 1.5 px, allowed 30..2000), `gamma`
in hundredths (`levels(img, gamma=80)` is 0.8 and darkens the midtones, allowed 10..1000),
and `amount` and `opacity` in percent (`sharpen(img, amount=150)` pushes each colour 1.5× its
difference from the blur; `opacity=50` is half). `threshold` (0..255) leaves channels whose
difference from the blur is smaller. `resize`, `blur` and `sharpen` work on premultiplied
alpha in integers. Ops that keep the image size (`recolor`, `palette_map`, `blur`,
`sharpen`, `levels`, `curves`, `composite`) keep the bytes of a pixel that is fully
transparent before and after; `resize` writes `0,0,0,0` for a transparent output pixel.
With a mask every pixel outside it stays byte-identical (blur still reads its neighbours).
`levels` and `curves` change the colour of visible pixels only and never alpha. `curves`
takes its points as positional `x,y` pairs (x strictly increasing, 0..255), so its mask must
be given by name: `curves(img, 0,0, 128,150, 255,255, mask=m)`.

`load` picks the format from the file's signature. EXIF orientation and ICC profiles are
ignored; CMYK, YCCK, RGB-coded (Adobe transform 0, or component ids R, G, B), 12-bit,
arithmetic and lossless JPEGs and animated WebPs are refused. *Known limit:* a JPEG cut
inside its image data and then closed with an end marker (EOI) loads without error, with
wrong pixels below the cut; a JPEG that simply ends early fails. Decoding a lossless WebP
reserves up to 300× its file size for tables, so one over about 6 MB fails the default
budget (the error says so; convert it to PNG). `save` writes PNG and lossless WebP exactly;
WebP stores at most 16384 px per side. JPEG is lossy: baseline 4:4:4 at `quality` 1..100
(default 90, `.jpg`/`.jpeg` only), the report's `wrote` line says so, and an image with any
pixel that is not fully opaque cannot be saved as JPEG (save it as `.png` or `.webp`).

## Safety

- **No shell, no network.** CI fails if shipped code uses process or socket APIs, or if a
  dependency would pull in an async runtime or HTTP stack.
- **Sandboxed files.** Every path, including the script file, must resolve inside an
  allowed root (`--root`, default: current directory). Paths are canonicalized (symlinks and
  junctions resolved) and compared component-wise. `..`, UNC/device/verbatim paths
  (`\\host\share`, `\\?\`), NTFS alternate streams, names ending in `.` or space, names with
  `< > " | ? *` or control characters, and device names (`CON`, `NUL`, `COM¹`, …) are refused
  on every OS before the filesystem is touched, so no script
  path can reach the network. `\` and `/` are both separators on every OS. Writes never go
  through a symlink.
  *Known limit:* check-then-open leaves a small race (TOCTOU) against a process that swaps
  directories for symlinks at the same moment.
- **Decompression bombs and runaway scripts.** Image size is checked from the header before
  any pixel buffer is allocated. Defaults: 256 MiB per file, 100 megapixels and 32768 px per
  side per image, 2 GiB of images, masks and scratch space per eval, 256 KiB per script,
  10,000 op calls and operators, nesting depth 256. PNG text and ICC chunks are skipped unread.
- **Transactions.** Files are written only after every statement and check succeeded: first all as temp
  files, then renamed into place. Conflicting saves (same file twice, a file another save needs
  as a directory) fail at `save()`, before anything is written.
- **`#![forbid(unsafe_code)]`** in every Pigment crate.

### Dependencies with `unsafe`

CI regenerates this list from the crates linked into the binary and fails if it changes
without review ([docs/unsafe-ledger.txt](docs/unsafe-ledger.txt)):

| Crate | Why it is acceptable |
|---|---|
| `crc32fast` | SIMD CRC-32 for PNG chunks. A checksum is exact on every code path. |
| `simd-adler32` | SIMD Adler-32 for zlib streams. Same reasoning. |
| `flate2` | zlib wrapper used by `png`. Pigment uses its pure-Rust `miniz_oxide` backend; the `unsafe` sits in buffer handling and the unused C-backend FFI layer. |
| `bitflags` | `unsafe impl` for optional `bytemuck` traits, compiled out here. |
| `zune-jpeg` | JPEG decoder. `unsafe` only in the AVX2/NEON paths behind the `x86`/`neon` features, which are off; with them off the crate is `forbid(unsafe_code)` (lib.rs:163). CI fails if any crate turns them on. |
| `jpeg-encoder` | JPEG encoder. `unsafe` only in `src/avx2`, behind `simd`, which is off; `forbid(unsafe_code)` otherwise (lib.rs:26). CI fails if any crate turns `simd` on. |
| `libm` | Pure-Rust maths. `read_volatile` to raise FP flags, unchecked indexing in release (`i!`, math/mod.rs), bit casts. If any crate enables `arch`: x86 `sqrtsd` asm and cpuid-dispatched `fma`, both correctly rounded. Pigment calls libm only while building tables. |

## Determinism

The same script and inputs produce byte-identical files on Windows and Linux (x86_64,
pinned toolchain, committed `Cargo.lock`). Per-pixel math is integer-only; floats may only
build lookup tables. The PNG encoder runs with fixed settings and writes no metadata. CI
checks every output byte-for-byte against committed golden files on both operating systems.

## Building

```console
cargo build --release   # one binary: target/release/pigment
cargo test --workspace  # PIGMENT_BLESS=1 regenerates fixtures and golden files
```

Release binary after M1b (CI, x86_64): 1,494 KB on Windows, 1,518 KB on Linux. Most of the
growth since M1 (about 700 KB) is the JPEG and WebP codecs.

## Credits

Pigment's design borrows ideas from [Forma](https://github.com/wrong-nebula/forma), a
headless 3D modelling engine for agents. Forma is GPL-3.0; Pigment copies none of its code.
What was adopted and why: [docs/forma-learnings.md](docs/forma-learnings.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
