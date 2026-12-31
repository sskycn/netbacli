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
