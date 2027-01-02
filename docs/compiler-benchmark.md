# Compiler measurements

[简体中文](compiler-benchmark.zh-CN.md) · [Optimization plan](optimization.md) · [Architecture](design.md)

Use a release checkout of NetbaCLI and record the Rust version, CPU, OS and UI input revision. Build the kit before running the Rust benchmark. The in-process runs report five-sample medians for full builds, file edits, unchanged inputs and SSG model edits.

```sh
node scripts/build.mjs
cargo run --release --locked -p netba-compiler --features project --example benchmark
```

For a production comparison, install the locked Playwright dependencies in a matching NetbaUI checkout, install Chromium there, and build the SDK library. The harness uses that checkout for its browser dependency and UI directory. Run from NetbaCLI on Linux or macOS. Set NETBA_BROWSER_CHANNEL to chrome for an installed Chrome. The harness validates deterministic outputs before reporting metrics.

```sh
cargo build --release --locked -p netba-compiler --features project --lib
NETBA_BIN="$PWD/kit/netba" node compiler/benchmark-production/run.mjs ../netbaui target/release
```

Run `sh compiler/benchmark-production/release.sh` only in a disposable checkout. It touches the SDK source timestamp to measure recompilation and reports peak RSS. The paired legacy mode requires a pre-migration UI checkout with its original binary and target layout. Previous historical measurements remain in NetbaUI's docs/compiler-benchmark.md.

## Verified reads

Run the static response benchmark separately from other tests on an idle host.

```sh
cargo test --release --locked --bin netba hot_static_responses -- --ignored --nocapture
cargo test --release --locked --bin netba large_gets_share_one_verified_snapshot -- --nocapture
```

The first test times five batches per reader count. Each batch reads 10,000 complete 4 KiB bodies and performs 10,000 bodyless checks on the same verified file. The measurements exclude sockets and HTTP parsing. The test checks the bytes and requires exactly one source digest across all batches. The second test covers concurrent disk snapshots and cache pressure.

For a CLI comparison, use a separate project per binary. Generate 1,000 files under `src/pages` named `0.html` through `999.html`, each with a title and paragraph containing the page number. Enable the manifest and disable minification, optimization and precompression. Warm each project with `netba ui build --manifest`. Alternate the binaries for nine runs per command, including process startup. Verify zero recompiled pages, compare the complete output trees and compare JSON reports byte for byte.

Local release medians in milliseconds on macOS arm64 with Rust 1.100.0 and NetbaUI 0.13.0 follow. The CLI rows use the Headless kit. Timing varies with the host and filesystem.

| Workload | 92788ff | Updated |
| --- | ---: | ---: |
| Static batch, 1 reader | 354.86 | 159.94 |
| Static batch, 4 readers | 435.83 | 74.87 |
| Unchanged CLI build with manifest | 61.32 | 20.38 |
| Unchanged CLI build with manifest and JSON | 60.98 | 21.21 |
| CLI serve --check | 51.43 | 22.62 |
| CLI check --deep --manifest | 79.87 | 62.59 |

The in-process SDK benchmark exercises a different workload. Its 1,000-page full build measured 103.01 and 102.54 ms respectively. The shared layout edit measured 236.54 and 242.11 ms. Replacing every output still requires checking prior contents and retaining rollback copies.

## Shared layout and package verification

Paired release runs on macOS arm64 with Rust 1.100.0, NetbaUI 0.13.0 and Node 24.22.3. All times are milliseconds. Each SDK row is the median of five benchmark invocations per revision, alternating execution order. Each invocation takes five samples and checks the final manifest and page bytes against a clean build.

| Workload | 0495383 | Updated |
| --- | ---: | ---: |
| 1,000 pages, shared layout edit | 250.39 | 172.11 |
| 1,000 pages, fresh build | 103.56 | 97.31 |
| 1,000 pages, single page edit | 4.13 | 4.37 |
| 1,000 pages, unchanged | 3.33 | 3.37 |
| 200 SSG pages, shared model edit | 39.29 | 31.11 |
| Headless check, first run (one sample) | 610.87 | 1,979.76 |
| Headless check, repeat median | 639.88 | 138.14 |
| Headless check, repeat P95 | 3,156.79 | 145.24 |

The layout change still rebuilds all 1,000 pages. Profiling the baseline attributed about 93 ms to file replacement and 42 ms to backup cleanup. Large batches now use up to four threads under the output lock. On macOS and Linux, independent replacements can use atomic file exchanges. The manifest and ownership state follow the pages.

For the package rows, copy the same Headless kit, archive and checksum to two clean workspaces. Alternate the order of `node scripts/check-package.mjs --headless` for 41 pairs, including process startup. Report the first pair separately and take the nearest-rank P95 of the remaining 40 checks. The first launch of a freshly extracted executable dominated the variance on macOS. Repeat checks can reuse the executable after verifying the fresh extraction and the cached bytes. First launches still vary widely.

## Migration sample

Apple M4, macOS arm64, Rust 1.100.0, Node 24.22.3. The previous CLI was 9c7f876 with the editor linked. The current column measures the standalone launcher, excluding the optional editor host. These are local samples, not budgets.

| Metric | Previous | Standalone |
| --- | ---: | ---: |
| Executable bytes | 21,585,056 | 19,944,416 |
| Warm --version including Node spawn, median of 21 | 3.61 ms | 2.54 ms |
| First admin build with manifest, single sample | 104.41 ms | 100.78 ms |
| Unchanged admin build, median of 9 invocations | 11.96 ms | 11.29 ms |
| Recompiled pages on final unchanged build | 0 | 0 |

The standalone version command reached 5,488,640 bytes maximum RSS. The production harness measured 28,475,392 bytes RSS on the examples build. The Rust benchmark for 1,000 pages measured 107.79 ms full, 4.87 ms for one page, 4.20 ms unchanged and 265.04 ms after a shared layout change. Broad invalidation can cost more than a fresh build. The cached-dependency release build of the compiler library took 9.73 s. A cold toolchain build was not timed.

## Retained build phases

With a matching kit, run the following command from the repository root.

```sh
cargo run --locked --release -p netba-compiler --features benchmark --example benchmark -- 30 > target/phases.jsonl
```

The optional benchmark feature instruments the calling thread only. The numeric argument selects one warmup round followed by that many measured rounds. Each round rotates six cases on 1,000 pages. Fresh builds start with layout B. Full and layout builds first publish A, then request a full or incremental build of B. Resave writes B over B, page edits one page under B and unchanged sends an empty change set. Each case opens its own project with a new output directory. The timed interval covers Project::build, including lock acquisition and graph retention. Setup and byte comparisons with clean manifests and complete site trees are outside the interval.

Each JSON line reports counts and wall times in nanoseconds. Writes and bytes count planned file contents including the ownership journal, excluding removals. The lock stage covers acquisition, entries covers enumeration and sorting, and pages includes asset aggregation. Publication consists of plan (including prior content checks), stage, replace (including displaced file verification), metadata (ownership journal and final checks), cleanup and publicationTail (including snapshot refresh). Skipped phases are absent. Worker times are included in the elapsed time of their parent stage. Compare per-case medians and nearest-rank P95 of total, without summing percentiles.
