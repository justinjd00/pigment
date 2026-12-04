# Pigment

Headless, checkable image editing for AI agents, in pure Rust.

Agents edit images today with ad-hoc PIL/OpenCV scripts and ImageMagick calls, then guess
whether the result is right. Pigment gives them a small pipe language instead: select pixels
by meaning, edit them, and state contracts ("nothing outside this mask changed") that the
engine checks. If a check fails, the whole script is rolled back and nothing is written.
Every run returns a short text report sized for an agent's context window.

> **Status: M0 of 6.** Today Pigment can `load`, `crop` and `save` PNGs through a sandbox,
> with exact error messages and a compact report. Masks, recolor, checks and rollback (M1),
> more formats and ops (M1b), the MCP server (M2) and benchmarks (M3) are next. See
> [MILESTONES.md](MILESTONES.md). Nothing below claims more than the tests prove.

## Example

```text
# cut the face out of a page
page = load("lines.png")
page | crop(24, 24, 48, 48) | save("out/face.png")
```

```console
$ pigment eval face.pig --root ./pages
ok
 l2 load lines.png 96x96
 l3 crop 96x96 -> 24,24,48,48
 wrote out/face.png 48x48
```

Errors point at the line and column and suggest a fix:

```text
error l2 c8: unknown op 'crp'. did you mean crop? valid: crop load save
(nothing written)
```

Rectangles are always `x,y,w,h`, in scripts and in reports, so an agent can paste a value
from a report straight back into the next script.

## CLI

```text
pigment eval (<script.pig> | -e <script> | -) [--root <dir>]...
```

| Exit code | Meaning |
|---|---|
| 0 | ok, files written |
| 1 | script or I/O error; the last line says `(nothing written)`, or `(partial write: …)` if renaming finished files into place failed partway |
| 2 | usage error |

## Language (M0 subset)

- Statements: `name = expr` or `expr`, one per line. A line starting with `|` continues the
  previous pipe; newlines inside `( )` are ignored.
- `a | f(b, c)` is `f(a, b, c)`. Arguments are positional or named (`crop(img, x=0, ...)`).
- Values: integers, `"strings"`, `#rrggbb[aa]` colours, images. In strings `\"` and `\\` are
  escapes; any other `\` is kept, so `"C:\pages\p07.png"` works as written.
- Comments: `#` followed by a space (or `#`, or end of line) runs to the end of the line.
- Ops: `load(path)`, `crop(img, x, y, w, h)`, `save(img, path)`.

## Safety

- **No shell, no network.** CI fails if shipped code uses process or socket APIs, or if a
  dependency would pull in an async runtime or HTTP stack.
- **Sandboxed files.** Every path, including the script file, must resolve inside an
  allowed root (`--root`, default: current directory). Paths are canonicalized (symlinks and
  junctions resolved) and compared component-wise. `..`, UNC/device/verbatim paths
  (`\\host\share`, `\\?\`), NTFS alternate streams, names ending in `.` or space, and device
  names (`CON`, `NUL`, `COM¹`, …) are refused before the filesystem is touched, so no script
  path can reach the network. `\` and `/` are both separators on every OS. Writes never go
  through a symlink.
  *Known limit:* check-then-open leaves a small race (TOCTOU) against a process that swaps
  directories for symlinks at the same moment.
- **Decompression bombs and runaway scripts.** Image size is checked from the header before
  any pixel buffer is allocated. Defaults: 256 MiB per file, 100 megapixels and 32768 px per
  side per image, 2 GiB of images per eval, 256 KiB per script, 10,000 op calls, nesting depth
  256. PNG text and ICC chunks are skipped unread.
- **Transactions.** Files are written only after every statement succeeded: first all as temp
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

Release binary after M0 (CI, x86_64): 523 KB on Windows, 645 KB on Linux.

## Credits

Pigment's design borrows ideas from [Forma](https://github.com/wrong-nebula/forma), a
headless 3D modelling engine for agents. Forma is GPL-3.0; Pigment copies none of its code.
What was adopted and why: [docs/forma-learnings.md](docs/forma-learnings.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
