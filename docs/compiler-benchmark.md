# Compiler measurements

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
