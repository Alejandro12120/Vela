# December 2026 UI and SFTP performance pass

A historic record: the app metrics here were measured on the former GPUI app, and its two
`-p vela-app` commands only run on revisions that still have it.

Measured on 2026-12-05, Arch Linux x86-64, Linux 7.3.5-arch1-1,
Intel Core i5-1155G7 (8 logical CPUs), pinned Rust 1.98.1.
Baseline: origin/main `cb916654f12060c14cfec97336a3a87a0b042eaf`.
Docker's daemon was unavailable, so these checks used the documented host fallback.
Cargo.lock and dependencies are unchanged.

## Reproduction

Use one `CARGO_TARGET_DIR=/var/tmp/vela-target-perf-speedup` for the whole task,
Cargo's default parallelism and incremental settings, and run commands sequentially:

```sh
export CARGO_TARGET_DIR=/var/tmp/vela-target-perf-speedup
cargo test --release --locked -p vela-app pane::perf_tests::benchmark_perf_suite -- --ignored --nocapture
cargo test --release --locked -p vela-app tree::tests::flattens_ten_thousand_entries_under_five_ms -- --nocapture
# Run this three times per revision:
cargo test --release --locked -p vela-core --test sshd benchmark_perf_suite -- --ignored --nocapture
cargo test --release --locked -p vela-core --test sshd benchmark_transfer_and_directory_listing -- --ignored --nocapture
```

App metrics use five samples. Flattening uses its nine-iteration median.
SSH/SFTP metrics use the median of each invocation's samples, then the median
of three invocations. Transfer throughput is one observation per revision;
the plain-directory listing uses three samples. These are sequential loopback
measurements, not a controlled alternating trial; small timing differences and
large-file throughput differences must be interpreted with that limitation.

Time reduction is `100 * (1 - after / before)`. Rate speedup is
`100 * (before / after - 1)` for timed operations and
`100 * (after / before - 1)` for throughput. Positive numbers indicate improvement.
A 50% rate speedup means the operation takes at most two thirds as long;
a 50% time reduction means it takes at most half as long.

## Implementation

- Terminal prepaint traverses visible rows directly, resolves default colors once,
  avoids extra-cell lookups for plain cells, and trims default trailing blanks only
  on rows without selection or cursor. Styled blanks, wide-character spacers,
  combining text and explicit backgrounds retain their existing handling.
- Tree preparation reserves children, reuses path storage, checks Unix names
  without component iteration, uses shared labels directly and caches local-time
  formatting for consecutive entries in the same epoch minute. Modified labels
  share their storage and Today/Yesterday reads allocate nothing.
- Text-extension detection lowercases at most eight bytes on the stack and uses
  a compiled byte-pattern match. Shared size/permission helpers format on the
  stack and use static storage for common labels.
- SFTP metadata concurrency is 64. A trial at 32 lost the initial recursive
  download gain; secondary metadata timings varied across runs. Small-file
  batches contain up to 32 files
  with a 2 MiB budget based on listed sizes. Local conflict probes share one
  blocking task. Conflict-free small downloads buffer up to 256 KiB per file
  and publish in order through one blocking task per file. A file that grows
  beyond that cap falls back to streaming. Concurrent source changes can use
  up to 32 × 256 KiB of buffers; staging-cache downloads retain streaming and
  their existing byte-limit checks. Publication preserves exclusive partial
  creation, mode, mtime, cancellation checks, cleanup and exclusive rename.
- SSH readiness checks use a 1/2/3/5/10 ms initial backoff and 15 ms polling.

## Verification

Formatting, default and dev-feature Clippy with warnings denied, and locked
workspace tests passed: 620 passed, 7 ignored. Release benchmark suites passed.
Set `SSH_AUTH_SOCK=/tmp/vela-perf-no-agent` for workspace verification to avoid
fixture signing probing the desktop agent; SSH tests create private agents.

Regression tests compare full-row and trimmed terminal frames with selection,
wide/combining characters and decorations, exhaustively compare permission
labels, and exercise buffered publication conflicts, cancellation, mtime and
partial cleanup. Native macOS/Windows compilation and graphical review were
not performed on this Linux machine.

## Results

| Metric | Before | After | Time reduction | Rate speedup |
| --- | ---: | ---: | ---: | ---: |
| local_list_prepare_10000 | 14.063585 ms | 9.104797 ms | +35.26% | +54.46% |
| tree_cursor_step_10000_x1000 | 0.069371 ms | 0.068901 ms | +0.68% | +0.68% |
| drop_resolve_10000_x500 | 0.003857 ms | 0.005606 ms | -45.35% | -31.20% |
| modified_10000 | 0.112774 ms | 0.142680 ms | -26.52% | -20.96% |
| terminal_prepaint_160x50_x500 | 52.553668 ms | 12.542780 ms | +76.13% | +319.00% |
| flatten_10004 | 0.164000 ms | 0.164000 ms | +0.00% | +0.00% |
| ssh_connect | 132.633955 ms | 120.785471 ms | +8.93% | +9.81% |
| sftp_symlink_list_100 | 0.571855 ms | 0.595242 ms | -4.09% | -3.93% |
| sftp_recursive_download_400 | 24.508624 ms | 13.793783 ms | +43.72% | +77.68% |
| sftp_recursive_remove_400 | 2.296937 ms | 2.238118 ms | +2.56% | +2.63% |
| upload | 433.220000 MB/s | 520.250000 MB/s | — | +20.09% |
| download | 858.760000 MB/s | 762.230000 MB/s | — | -11.24% |
| listing_10000 | 25.170000 ms | 24.940000 ms | +0.91% | +0.92% |

The selected work delivers more than 50% **rate speedup** for local listing/tree
preparation, terminal prepaint and recursive SFTP downloads. It does **not**
establish a universal 50% time reduction or a regression-free result. Cursor
stepping and flattening are essentially unchanged. Drop resolution and modified
labels measured slower by about 1.75 µs per 500 calls and 30 µs per 10,000 rows,
respectively; symlink listing also measured slightly slower. These regressions
remain visible rather than being rounded away.

The single large-download observation fell 11.24%. The large-file streaming
implementation is unchanged. An exploratory three-pair alternating comparison
with metadata concurrency 32 instead of the final 64 produced baseline/after
medians of 713.26/740.64 MB/s download and 384.85/522.81 MB/s upload, confirming
that sequential loopback throughput is sensitive to run conditions. That tuning
trial did not preserve the recursive-download gain, so the final code uses 64.
These observations do not prove the absence of a large-file regression.

Raw samples used by the primary table are in
[performance-speedup-samples.csv](performance-speedup-samples.csv).
The app samples precede the final SFTP-only concurrency retune; the app benchmark
has no remote operations. Both configurations passed the complete checks.
