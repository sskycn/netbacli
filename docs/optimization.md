# Netba CLI optimization plan

[简体中文](optimization.zh-CN.md) · [Compiler measurements](compiler-benchmark.md) · [Architecture](design.md)

The baseline is `4b395d2`. The priority is reducing preview latency after a shared layout edit on a large site, while preserving single-page edit latency, publication consistency and offline operation.

## P0 and P1 results

The [phase benchmark](compiler-benchmark.md#retained-build-phases) alternated rebuilt P0 (`155e959`) and P1 binaries on macOS arm64 with Rust 1.100.0 and NetbaUI 0.13.0. Each version ran three groups of ten measured rounds after warmup per group. Times are milliseconds across 30 samples per case. Every case checked the manifest and output tree. The Linux test host timed out, so the measurements cover macOS only.

| 1,000 pages | P0 median | P1 median | P0 P95 | P1 P95 |
| --- | ---: | ---: | ---: | ---: |
| Fresh full build | 89.84 | 63.04 | 92.91 | 66.32 |
| Full rebuild in place | 165.01 | 131.63 | 177.25 | 143.62 |
| Shared layout edit | 165.16 | 118.60 | 179.03 | 120.67 |
| Identical save | 66.46 | 38.86 | 70.76 | 39.65 |
| Single page edit | 3.60 | 3.57 | 5.06 | 5.34 |
| Unchanged | 2.74 | 2.69 | 3.49 | 4.01 |

Median layout edit time fell 28.2%. Publication took about 60% of the baseline. Eight threads showed no consistent advantage, so the limit remains four. For large sites with unchanged output names, publication checks replacement digests in parallel and reports conflicts in the original order. Large macOS transactions split staging and cleanup across directories. Layout edit planning fell from 19.67 to 7.37 ms and cleanup from 21.24 to 15.36 ms.

Page processing fell from 62.46 to 35.33 ms. The compiler reuses regular file checks. On multicore macOS and Linux hosts, rebuilding all entries of a site with at least 256 pages uses one reader thread with up to four queued inputs of at most 64 KiB each. Templates, large inputs and read failures use the normal loader. Entry discovery took less than 25% of unchanged build time, so no entry cache was added.

Peak RSS across the three benchmark processes per version was 30,162,944 and 30,146,560 bytes respectively. The separate five-run median for a full build of the 11-page shared example changed from 26.80 to 26.77 ms.

Reversing the order for another 30 samples per version gave median layout edit times of 165.35 and 118.93 ms. Single-page P95 changed from 5.12 to 4.94 ms. Unchanged median time went from 2.72 to 2.68 ms, but P95 rose from 3.96 to 4.22 ms. Most of the difference in slow samples was in publication planning. The cause remains unclear. Unchanged builds trigger neither read-ahead nor batch digest checks. The new standard kit binary measures 20,238,192 bytes. Warm --version startup including Python subprocess launch had a median of 3.14 ms over 21 runs.

## Architecture and costs

- The CLI handles arguments, output and signals; netba-tools manages development sessions; the compiler owns the project dependency graph. Measure long-running development and one-shot commands separately because their cache lifetimes differ. Product management and Studio startup do not need compiler optimization.
- [Project::update and run](../compiler/rust/src/project/mod.rs) invalidate caches based on changes. Even when pages can be reused, the compiler visits and sorts entries, checks links and aggregates assets. These steps also detect additions, deletions and output collisions.
- The [publication transaction](../compiler/rust/src/project/output/transaction.rs) distinguishes new sites from existing output. On macOS and Linux, up to eight pure replacements can use a short path. General batches parallelize from 32 items and use up to four threads from 256 items. Existing sites also need old contents retained, conflict checks and rollback.
- Static serving and SSR have their own workers. Compiler benchmarks do not establish server throughput; server changes need separate measurements of request queues, latency and memory.

## Local samples

macOS arm64, Rust 1.100.0. These runs used an existing `target/release/examples/benchmark` and `kit/ui`; their exact correspondence to the source was not verified. Each figure is a five-sample in-process median in milliseconds. See [measurements](compiler-benchmark.md) for reproduction and separate CLI and static-read experiments.

| Project | Fresh build | Single-page edit | Layout edit | Unchanged |
| --- | ---: | ---: | ---: | ---: |
| Synthetic 1,000 pages | 99.82 | 4.16 | 168.71 | 3.29 |
| shared, 11 pages | 25.61 | 1.43 | 2.49 | 0.50 |

The layout edit rebuilds 1,000 and 5 pages respectively. For 200 SSG pages, a single model edit took 1.15 ms and a shared model edit 30.96 ms. The large site's shared layout edit took 68.89 ms more than its fresh build, but output state, cache state and edit order differed, so the responsible stage is still unknown. Single-page and unchanged runs differ by only 0.87 ms; their common fixed work merits measurement.

## Order of work and decision criteria

### 1. Measure first

Extend [benchmark.rs](../compiler/rust/examples/benchmark.rs). From the same input A, measure a fresh build of B, a full build of B after building A, and an incremental build of B after building A. B changes only layout text. Also measure saving unchanged contents. Prepare independent directories for each run, exclude preparation time, and verify rebuild counts and final file bytes.

Reuse existing stage timing names. The current pages stage includes lock waiting and entry discovery; record each separately. Split publish into change planning, staging, replacement and old-content checks, metadata commit, and cleanup. Record entry and rebuild counts, files actually written and bytes. Add a benchmark-only collector for retained projects, preserving retain semantics instead of substituting the one-shot build_analyzed. Leave it disabled by default and do not change CLI JSON.

### 2. Choose one experiment based on measurements

| Measured condition | First change | Risk control |
| --- | --- | --- |
| Large-batch publication exceeds 40% of layout edit time | Control staging and replacement concurrency separately; compare 1, 2 and 4 threads with the current policy, including 31/32 and 255/256 items and mixed file sizes | Preserve locks, old-content validation, waiting for all threads after failure, rollback and metadata-last commit. Keep the default if gains occur only on particular disks. |
| Page compilation dominates | Count template parse hits and repeated expansions first. Only if repeated parsing is significant, cache read-only templates by content and parse options within a single build. | Check the existing Templates cache first. Handle slots, arguments, dependencies and diagnostics per page. |
| Entry discovery and sorting exceed 25% of unchanged time | Keep directory enumeration; reuse the previous entry-to-output mapping and ordering only when the entry set and configuration match. | Test missed events, directory replacement, renames, deletion of linked pages, output conflicts and retries. Drop the change if set comparison offsets the gain. |

Commit experiments independently. First extract small testable functions such as entry discovery or publication timing, keeping orchestration in Project. Avoid rewriting the dependency graph, introducing a global thread pool or changing HTTP frameworks at the same time.

### 3. Acceptance and rollback

- Suggested target: at least 20% lower median shared-layout edit time for 1,000 pages against a rebuilt baseline on the same host. Recheck and investigate regressions above 5% in single-page, unchanged, small-project full build, warm CLI startup or peak RSS. These are proposed thresholds, not achieved results.
- Alternate baseline and candidate runs independently on macOS and Linux with fixed UI, compiler options and inputs. After warmup, run at least 30 samples per group; record median, P95, peak RSS and binary size. Report each platform separately. Cover the general transaction path on Windows in CI.
- Compare clean and incremental outputs, manifests and diagnostic order. Cover concurrent external edits, staging and mid-batch failures, restoration of old files and preservation of unrelated files. Run the Rust and packaging tests in the README. Any correctness difference blocks merging.
- If an experiment misses its target, retain its benchmarks and regression tests and revert the strategy. The first round needs no cache format migration or new user configuration.
