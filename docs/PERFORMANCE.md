# Arch Linux performance benchmarks

The desktop figures in this file and in [PERFORMANCE-SPEEDUP.md](PERFORMANCE-SPEEDUP.md) were measured on the former GPUI app. The Rune app that replaced it is compared with the last GPUI build in [RUNE_MIGRATION.md](RUNE_MIGRATION.md#final-measurements). The SFTP figures come from `vela-core`, which both used. The commands below run on the current tree.

The baseline uses the production sources from `b448adf` with the benchmark-only commit `3709e35`. Run the same tests on the performance branch to compare. Both recorded runs used Arch Linux x86-64, Linux 7.3.5, Hyprland 0.57.2, an Intel Core i5-1155G7 with eight logical CPUs, OpenSSH 10.6p2 and Arch's Rust 1.100.0 toolchain.

Use the same Cargo target directory throughout and run one command at a time. Measure both binaries after their respective builds. Use the dev binary in the Wayland session so each launch can use a fresh configuration directory.

```sh
export CARGO_TARGET_DIR=/tmp/vela-target-perf
python3 scripts/rune-source.py
cargo build --release --locked
stat -c%s "$CARGO_TARGET_DIR/release/vela"
cargo build --release --features dev --locked
stat -c%s "$CARGO_TARGET_DIR/release/vela"

config_dir="$(mktemp -d)"
VELA_CONFIG_DIR="$config_dir" VELA_TRACE_STARTUP=1 "$CARGO_TARGET_DIR/release/vela"
```

Record the `Vela startup` line from each of three launches and close the window after the trace. In three additional launches, wait six seconds after the first frame and record `VmRSS` from `/proc/<pid>/status` and `Pss` from `/proc/<pid>/smaps_rollup` before closing the window. Divide the reported KiB by 1024 to obtain MiB. Rune builds up to `e2e46a7` print the later moment when the GPU takes over instead of the first frame.

```sh
for trial in 1 2 3; do
    cargo test --release --locked -p vela-core --test sshd benchmark_transfer_and_directory_listing -- --ignored --nocapture
done
for trial in 1 2 3; do
    cargo test --release --locked -p vela-core --test sshd benchmark_perf_suite -- --ignored --nocapture
done
cargo test --release --locked -p vela-app tree::tests::flattens_ten_thousand_entries_under_five_ms -- --nocapture
cargo test --release --locked -p vela-app files::pane_tests::benchmark_perf_suite -- --ignored --nocapture
```

The SSH fixtures use loopback and a private agent, and they verify transfer integrity. The connect latency samples measure a trusted-host connection, with a disconnect between samples. Use each invocation's median for the five connect samples and three samples per directory-listing benchmark, then take the median across invocations. The app suite times cursor steps, drop-target resolution, date labels and scrolling over a 10,000-row pane. The GPUI suite also timed the local listing with tree preparation, and terminal prepaint on a synthetic 160×50 grid. The existing tree flatten test reports the median and range across nine iterations. The other benchmarks print individual samples. Calculate percentage change as `100 * (after / before - 1)`. MB/s uses decimal megabytes.

Unrestricted loopback results varied widely between runs. The controlled comparison alternates the preserved baseline and optimized test executables for five pairs, reversing their order on every other pair. Run each executable directly with `benchmark_transfer_and_directory_listing --ignored --nocapture` under `taskset` on one logical CPU per physical core. On the measured machine those CPUs are 0 to 3. Cargo builds continue to use all available CPUs.

For the paired desktop follow-up, copy both dev binaries to the same temporary filesystem and alternate them in the same Wayland session. Run five pairs for startup and three pairs for idle memory with fresh configurations. This checks for timing differences related to test order and to the filesystem that backs the executable.

## Large-file SFTP throughput

Large transfers (downloads, new uploads, in-place overwrites and server-to-server relays) keep a sliding window of up to 8 MiB of requests in flight, which is 32 requests of the 255 KiB that OpenSSH allows. Vela sends a new request as soon as the oldest one completes and consumes the results in file order. The window depth and request size are `WINDOW_BYTES` and `REQUEST_LIMIT` in `crates/vela-core/src/sftp/pipeline.rs`. On Linux, Vela enlarges the pipes to the SFTP `ssh` child to 1 MiB (`PIPE_SIZE` in `sftp.rs`).

Run the benchmark against the loopback fixture. A userspace proxy adds latency and a byte-rate cap, so no privileges are needed. `VELA_BENCH_SCENARIOS` takes comma separated `name:round-trip µs:MB/s` entries (`0` for no cap). The default is `loopback:0:0,lan:300:117,wan:10000:117`. `VELA_BENCH_MIB` is the file size and `VELA_BENCH_DIR` is a task-owned directory, preferably on disk and not tmpfs, that the benchmark fills and empties.

```sh
export CARGO_TARGET_DIR=/var/tmp/vela-target-sftp-window
mkdir -p /var/tmp/vela-bench-sftp
VELA_BENCH_DIR=/var/tmp/vela-bench-sftp VELA_BENCH_MIB=1024 \
    cargo test --release --locked -p vela-core --test sshd benchmark_large_file_throughput -- --ignored --nocapture
rm -rf -- /var/tmp/vela-bench-sftp
```

Each scenario uploads a new file, downloads it, relays it between two sessions of the same server and overwrites it in place, verifying the SHA-256 after every step. Compare the old and new code by building the `sshd` test executable of both commits (the benchmark commit is `94ec4c1`) and alternating them, as above. `benchmark_external_download` downloads one existing file from a real server with the user's agent and known hosts (see its doc comment for the `VELA_BENCH_*` variables) and writes nothing to the server.

Arch Linux, same machine as above, 1 GiB file (256 MiB for the WAN rows), median of three alternating pairs (one pair for WAN), MB/s:

| Scenario | Operation | Before | After |
| --- | --- | ---: | ---: |
| loopback | upload / download / relay / overwrite | 310 / 497 / 249 / 220 | 508 / 650 / 403 / 471 |
| 0.3 ms RTT, 117 MB/s cap | upload / download / relay / overwrite | 101 / 115 / 98 / 78 | 116 / 116 / 116 / 114 |
| 1 ms RTT, 117 MB/s cap | upload / download / relay / overwrite | 82 / 116 / 64 / 39 | 116 / 116 / 116 / 114 |
| 10 ms RTT, 117 MB/s cap | upload / download / relay / overwrite | 42 / 45 / 12 / 6 | 111 / 114 / 111 / 112 |
| 30 ms RTT, 117 MB/s cap | upload / download / relay / overwrite | 20 / 21 / 6 / 2 | 63 / 64 / 61 / 62 |

The files are in the fixture's page cache, so the loopback and emulated-LAN rows do not include the time a real server spends reading its disk between batches. With the old batches, the server's disk sat idle while the client waited and wrote. That may explain the 40 MB/s seen against a VM with a cold 15 GB file (UNCONFIRMED, because that server was not reachable from the measuring machine). Beyond about 20 ms round trip, the 2 MiB SSH channel window limits throughput, not the request window. OpenSSH `sftp` has the same limit.

The tuning runs used loopback and the 0.3 ms scenario, because the 117 MB/s cap hides every other effect. Windows of 2 MiB or more saturate 0.3 ms and 1 ms links. Relays at 10 ms need 4 MiB or more, so the 8 MiB window leaves a margin. `flush_interval(ZERO)`, `max_pending_requests` (1000) and `responses_buffer_size` (128 B, 64 KiB) made no measurable difference against the defaults. The 1 MiB pipes raised loopback throughput by 15 to 45% in alternating runs: upload rose from 366 to between 500 and 538 MB/s, overwrite from 358 to between 455 and 469 MB/s, and download from 615 to between 699 and 711 MB/s.

### `openssh-sftp-client` 0.15.12 findings

- `File::read` and `write` cut each request to `max_read_len` and `max_write_len` (`file/mod.rs:403-430`, `434-466`) and advance the offset by the clamped length even when the server answers with fewer bytes. The limits come from `limits@openssh.com` (`sftp.rs:228-296`; OpenSSH 10 grants 261,120 bytes for both) and fall back to 20 KiB when the extension is missing (`openssh-sftp-client-lowlevel` `lib.rs:43-46`). `Sftp::max_read_len` and `File::max_read_len` exist only with the crate's `__ci-tests` feature, so Vela reads the granted size from the offset after its first request.
- `max_pending_requests` (default 100) only triggers an early flush when `flush_interval` is not zero (`auxiliary.rs:95-105`, `tasks.rs:150-163`); it does not limit requests in flight, and the crate has no other cap. With `flush_interval(ZERO)` the flush task writes whatever has queued since its previous flush after every wake-up (`tasks.rs:27-47`), so requests that arrive together still share one write and lone requests are not delayed. The default 0.5 ms interval measured the same at high concurrency, so Vela keeps ZERO for listings and other small requests.
- A buffered write copies its slice into the serializer once (`write_end.rs:484-515`); `write_zero_copy` avoids that but needs `Bytes` that live until flushed, which rules out recycling buffers. The copy is estimated at about 25 µs per 255 KiB, against 2.2 ms on a gigabit wire, so Vela keeps the copy. A read puts the payload straight into the caller's `BytesMut` (`read_end.rs:112-145`), which Vela recycles.
- `responses_buffer_size` (default 1,024) is only the header read buffer; payloads larger than it bypass it (`reader_buffered.rs:101-129`), so a larger value only adds copies.
- The runtime spawns one flush task and one read task, and the read task handles responses one at a time (`tasks.rs:58-250`). The next limits are those two tasks and the `ssh` child. Loopback transfers reach 400 to 650 MB/s, three to five times a gigabit link. The crate is not the bottleneck on a LAN.
