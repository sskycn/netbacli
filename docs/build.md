# Multi-language builds

[简体中文](build.zh-CN.md) · [Command reference](commands.md) · [Releases and cross toolchains](release.md)

Run `netba build` in a trusted project root. A single project needs no additional configuration. Native projects default to a release build for the host. Repeat builds as needed. Use `netba release` for versioned archives, checksums and deployment bundles. Both commands share detection, target mapping, toolchain drivers and scheduling.

```sh
netba build --check --json
netba build
netba build --project ./api --debug --test
netba build --type rust --release --out-dir ./output
netba build --target linux-amd64,linux-arm64,windows-amd64 --jobs 3
```

`--check` reads configuration, project manifests and available Git metadata. It takes no write lock, creates no directories and runs no installation, test or compilation steps. It does not check tool availability. The `tasks` in `--check --json` show targets, output directories, arguments and environment overrides. The placeholder `<stage>/binary` is bound to a temporary file during execution.

## Targets and toolchain checks

```sh
netba build --list-targets
netba build --list-targets --type rust --json
netba build --project ./api --target linux-armv7,linux-riscv64 --doctor --json
```

`--list-targets` needs no project or compiler. It lists the [target matrix](release.md#targets-and-parallel-builds), Rust triples and Go platforms. Static sites use `web`. Both `wasm32-web` and `wasm32-wasi` produce standalone `.wasm` modules. Supply the loader and runtime separately. Android builds produce command-line binaries without APK packaging.

`--doctor` uses the build's project and target selection. It probes tools once per project, with an eight-second timeout per command. Choose one of `--doctor`, `--check` and `--list-targets`. Inspection invokes local tools for versions and target information. It skips project installation, tests and compilation and never installs toolchains itself. Local builds and round-robin dispatch skip these probes. Use [worker inspection](#ssh-workers) to check a pool.

- Rust checks Cargo, rustc, the target standard library and explicitly configured linkers. For missing libraries, run the suggested `rustup target add <triple>`. A warning may ask you to verify Cargo settings and the SDK when cross-compiling without an explicit linker.
- Go checks the platform and CGO support against the local `go tool dist list -json`. Cross builds default to CGO off except Android 386, amd64 and armv7, which require CGO and an NDK compiler. Set `go.compilers` or `CC` for CGO cross builds.
- JS and TS check Node and the package manager used by the plan. Bun-only static builds check Bun alone. NetbaUI validates the settings and matching runtime.
- `--json` returns `host`, `success` and ordered `projects` with `tools`, `targets` and `errors`. Target status is `ok`, `warning` or `error`. Warnings allow CI to proceed. Errors preserve the report and exit nonzero. Path checks for compilers and linkers cannot verify the SDK, ABI or project dependencies. Confirm them with a real build.

Set these fields on the appropriate workspace members. For single projects, use the matching provider at the root. Use program names on PATH or absolute paths without arguments.

```json
{
  "projects": [
    {"name": "worker", "path": "worker", "rust": {"linkers": {"linux-arm64": "aarch64-linux-gnu-gcc"}}},
    {"name": "api", "path": "api", "go": {"compilers": {"linux-armv7": "arm-linux-gnueabihf-gcc"}}}
  ]
}
```

`rust.linkers` sets the corresponding `CARGO_TARGET_<TRIPLE>_LINKER`. Each `go.compilers` entry sets `CC` and `CGO_ENABLED=1` only for its target and conflicts with `go.cgo: false`. Use `--check --json` to see the overrides.

## Detection and profiles

`--type rust|go|js|ts|netbaui` overrides the configured `type`. Automatic detection only examines the selected root. Specify a type if several match. Builds can execute project code. Only build trusted projects.

| Type | Detection | Behavior |
| --- | --- | --- |
| Rust | `Cargo.toml` | Cargo builds binaries and reports the actual paths. Supports `rust.package`, `bins`, `features` and `locked`. Defaults to `--locked` with Cargo.lock |
| Go | `go.mod` | Builds the root main package or a single `cmd/*/main.go`. Select among multiple commands with `go.main`. Supports `tags`, `cgo`, `trimpath` and `ldflags` |
| JS, TS | `package.json`, TS if `tsconfig.json` exists | Runs project scripts via npm, pnpm, Yarn or Bun. Scripts handle TS compilation. Static output defaults to `dist`. Override with `node.output` |
| NetbaUI | `netbaui.config.json` | Uses the embedded compiler. Standalone builds keep the UI report and site layout, default `dist/`. Use `netba ui build` to select the UI command directly |

Choose one of `--debug` or `--release`, equivalent to `--profile debug` and `--profile release`. The default is `release`.

- Rust debug uses Cargo's development mode. Go debug adds `-gcflags=all=-N -l` and retains debug information by default. Go release defaults to `-trimpath` and `-ldflags="-s -w"`. Explicit Go settings override defaults.
- JS/TS debug selects `build:debug` when present and otherwise uses `build`. An explicit `node.buildScript` takes priority. The package manager is selected by `node.packageManager`, package.json's `packageManager`, lockfiles, then npm. Local dependencies are reused. `--install` only applies to JS/TS and requires a matching lockfile.
- `node.kind: "server"` targets the host, collecting the entry, production dependencies and `include` files. Run `node .` in the resulting directory. Static sites use the `web` target. See [Node services](release.md#node-services).
- NetbaUI debug defaults to disabling minification, optimization and precompression. Standalone sites retain options like `--manifest`, `--analyze` and `--config FILE`. Workspace sites include the manifest required by `netba serve --check`.

## Configuration and workspaces

`build` reads `netba.json` first and falls back to `netba.release.json`. `release` reads `netba.release.json` first and falls back to `netba.json`. Only one file is loaded. Select it explicitly with `--build-config FILE` or `--release-config FILE` respectively. Relative paths use the root selected by `--project DIR`. Standalone UI `--config` selects the UI configuration and resolves relative site output against its directory.

The following example builds six outputs from five projects. Adapt the paths and package manager to your environment.

```json
{
  "schemaVersion": 1,
  "name": "store",
  "build": {
    "profile": "release",
    "jobs": 4,
    "targets": ["linux-amd64", "linux-arm64"]
  },
  "projects": [
    {"name": "api", "path": "api", "type": "go"},
    {"name": "worker", "path": "worker", "type": "rust", "targets": ["host"]},
    {"name": "web", "path": "web", "type": "ts", "node": {"output": "dist", "packageManager": "pnpm"}},
    {"name": "server", "path": "server", "type": "js", "node": {"kind": "server", "entry": "index.js", "packageManager": "pnpm"}},
    {"name": "admin", "path": "admin", "type": "netbaui"}
  ]
}
```

```sh
# Preview all targets and require configured targets on each selected native project
netba build --all --check --json

# Override the native target for two selected members. The site builds once.
netba build --only api,web --target linux-arm64 --jobs 2

# Three API targets, one native worker and one site
netba build --only api,worker,web --project-target api=linux-armv7,linux-riscv64,wasm32-wasi \
  --project-target worker=host --jobs 3

# Test first and then build in parallel
netba build --test --all --json
```

- Put `type`, `rust`, `go` or `node` at the root for a single project. Workspaces configure members inline under `projects` with unique names and directories. Member build description files are not read recursively. Each project must maintain its own script output directory.
- Native targets follow `--project-target`, `--target`, member `targets`, root `build.targets`, then the host. `--all` conflicts with both overrides. Root `jobs` and `targets` are accepted alternatives to `build.jobs` and `build.targets`. Do not set the same option twice. `release` shares targets and concurrency but always uses the release profile and its own output rules.
- Repeat `--project-target NAME=targets` once per selected Rust or Go member. Repeated targets are rejected after alias normalization. Examples include `host` (current platform), `win-i686` (`windows-386`), `linux-armhf` (`linux-armv7`) and `linux-loongarch64` (`linux-loong64`).
- `--jobs` accepts 1 to 64 and defaults to the smaller of available CPUs and 4, capped at the task count. `--test` runs once per project on the host. Each level completes preparation before starting target builds. Parallel workers take one target per project per round. Cargo and Go share the available CPUs with at least one thread per task. Native caches are reused. Results stay in plan order.

## Incremental builds and dependencies

The shared cache is opt-in. This `netba.json` builds a frontend before a Node service that consumes it. Both projects provide build and test scripts. The workspace contains a shared theme directory.

```json
{
  "build": {"incremental": true, "jobs": 4},
  "projects": [
    {"name": "server", "path": "server", "dependsOn": ["web"],
     "node": {"kind": "server", "entry": "dist/index.js"}},
    {"name": "web", "path": "web", "inputs": ["shared/theme"], "cacheEnv": ["PUBLIC_API_URL"]}
  ]
}
```

```sh
netba build --only server --check --json
netba build --only server --incremental --test --json
netba release --only server --reuse-build --release-version 1.2.3
```

The service build script can use `process.env.NETBA_DEPS_DIR` to copy the frontend into the service's `dist/public` directory for packaging.

```js
const fs = require("node:fs")
const path = require("node:path")
fs.cpSync(path.join(process.env.NETBA_DEPS_DIR, "web", "web"), "dist/public", {recursive: true})
```

- Set `dependsOn` on workspace members. Members run by dependency level, in declaration order within a level, subject to `--jobs`. The next level waits for all targets in the current level. Duplicate, unknown and cyclic dependencies fail during planning.
- `--only` adds direct and transitive prerequisites. Builds include their outputs. Releases package only explicitly selected members. Omitting `--only` publishes every member. `--check --json` shows `level`, `dependsOn` and `selected` without reading or writing the cache or predicting hits.
- A member with dependencies can read `NETBA_DEPS_DIR/<member>/<target>` during installation, tests and compilation. Static sites use `web`. Read only declared dependencies, leave them unchanged and never persist temporary paths. Cached dependencies have the same layout. Packaging collects extra `include` files separately.

| Option | Behavior |
| --- | --- |
| `--incremental` | Verify and reuse local snapshots. Rebuild missing or corrupt entries. Equivalent to `build.incremental: true` |
| `--rebuild` | Bypass reads and refresh the shared cache. Cargo and Go still manage their internal caches |
| `--no-cache` | Disable Netba cache reads and writes for this invocation, overriding configuration |
| `release --reuse-build` | Require verified release-profile hits for every target and dependency. Fail without compiling on a miss or corruption. Incompatible with `--install` and `--test` |

These options are mutually exclusive. Incremental builds honor explicit installation and test requests. Inspect `artifacts[].cached` in `build.json`. Hits preserve identical managed files and restore missing or edited products from independent snapshots. Releases always collect extra files and generate new archives and checksums. Version changes invalidate Go builds that bind `${version}` in linker arguments. Use matching configuration, profiles and targets for both commands.

### Cache boundaries

- Local SHA-256 snapshots live in `.netba-cache/v1/`. Inputs include project file contents, common workspace manifests, target, profile, effective build arguments, common compiler environment variables and upstream fingerprints. Changing CLI concurrency preserves hits. Release reads verified snapshots independently of mutable files in `build/`.
- Scans skip Git metadata, Netba cache and staging files, configured outputs, recognized build and release directories, the default `releases/`, Rust `target/`, Node script outputs and `node_modules/`. Node services also fingerprint the installed production dependency graph. Static sites rely on lockfiles. Links and special files in ordinary inputs cause errors.
- Configure `inputs` (additional files or directories relative to the workspace root) and `cacheEnv` (variable names) per member or at the root of a single project. Pin toolchains and lockfiles. Changes in external compilers, SDKs, network data and dependencies outside the repository may go undetected. Use `--rebuild` after upgrades or declare version inputs. Keep generated files in separate output directories.
- Reuse caches only in trusted workspaces. Checksums detect corruption and cannot authenticate sources. Historical snapshots remain until removed. Delete `.netba-cache/` when idle to reclaim space. Standalone NetbaUI keeps its native page cache. Workspace NetbaUI snapshots also track changes to the compiler and bundled runtime.

## Remote caching and distributed builds

Configure endpoints in the invoking shell or pipeline. Project files cannot select cache servers or SSH workers. Use matching sources, lockfiles, build parameters and toolchain namespaces on both machines. Checkout paths can differ.

```sh
# Both machines. Override with --remote-cache and --cache-namespace.
export NETBA_REMOTE_CACHE=ci@cache:/srv/netba/objects
export NETBA_CACHE_NAMESPACE=store-rust-1.100-gnu

# Build machine
netba build --target linux-amd64 --cache-required --json

# Fresh release machine
netba release --target linux-amd64 --reuse-build --release-version 2.1.0
```

### Storage and policy

| `--remote-cache` | Storage contract |
| --- | --- |
| `/mnt/shared/netba` | Absolute path outside the project. Use a shared mount or transfer this directory between CI jobs |
| `ci@cache:/srv/netba/objects` | POSIX storage over SSH with `mktemp` and same-directory rename. The store needs no Netba installation |
| `https://cache.example.org/build` | GET and PUT at `<base>/<64 hex digits>`. Return 200 or 404 for reads and 2xx for binary uploads. Replace each object atomically |

- Configuring storage or workers enables incremental builds. Lookup checks local then remote snapshots before dispatch. Verified downloads populate the local cache. New products upload in parallel after all build tasks succeed. Local hits skip uploads. To seed an empty store use a clean checkout or `--rebuild`. `--no-cache` ignores environment defaults and conflicts with explicit stores and workers.
- `--cache-read-only` disables remote writes. Transport and integrity errors warn by default. `--cache-required` makes them fatal. A 404 still allows a build. `release --reuse-build` never uploads or dispatches workers and requires verified hits for all tasks. A failed batch can leave complete objects uploaded before the failure.
- Supply `NETBA_CACHE_TOKEN` as a CI secret for HTTPS Bearer authentication. URLs cannot contain credentials, query or fragment. Redirects are disabled. Plain HTTP is limited to loopback tests without a token. Objects are limited to 2 GiB and 100,000 files. Network cache operations time out after five minutes. Paths, sizes, modes, file sets and SHA-256 are checked before use.
- Trust all workers and writers. Digests detect corruption. Isolate untrusted branches from production using server permissions and set a retention policy. Namespaces affect keys and provide no access control. Pin Netba, compilers and SDKs and rotate namespaces on upgrades. Set a stable `name` for projects otherwise named after the directory. Older keys containing checkout paths will miss once.
- Unix and Windows snapshots use separate permission models. Node services require matching hosts and production dependencies. Set `"go":{"cgo":false}` for portable pure Go builds. Separate namespaces for native ABIs, extensions and path-sensitive outputs. Standalone NetbaUI keeps its page cache. Use a workspace member for shared caching.

### SSH workers

This example assumes a Rust workspace where `api` depends on `tools`. Install matching Netba versions and the required toolchains on both workers. Create a writable `/srv/netba/jobs` on each host. It can be empty.

```sh
# Inspect capabilities without sending sources or artifacts
netba build --only api --doctor --json \
  --worker ci@amd64:/srv/netba/jobs --worker ci@arm64:/srv/netba/jobs

# Sync sources, match targets to workers and allow two extra remote attempts
netba build --only api --schedule smart --sync-source --worker-retries 2 \
  --worker ci@amd64:/srv/netba/jobs --worker ci@arm64:/srv/netba/jobs --jobs 2 --json

# Require verified hits and publish only api
netba release --only api --reuse-build --release-version 2.1.0
```

SSH uses batch mode and strict host key checking. Prepare credentials and known_hosts in advance. Use host aliases for custom ports. Absolute remote paths accept letters, digits, dots, underscores and hyphens within each segment. Make `netba` and the toolchains available to non-interactive SSH sessions or set `NETBA_WORKER_BIN=/opt/netba/bin/netba` on the coordinator. Upgrade both ends together for the new worker protocol.

#### Source synchronization

- By default workers use a provisioned checkout. Its project lock serializes jobs in that checkout. With `--sync-source`, the remote path is a staging parent. For each remote cache miss the coordinator sends files over SSH. The worker reconstructs the plan in a private directory, verifies the fingerprint before and after compilation, returns the product and cleans up. Existing checkouts stay untouched. Forced termination may leave `.netba-build-*` directories behind.
- The fingerprint scan selects the current member, common workspace manifests, configuration, lockfiles and explicit `inputs`. Declare shared sources, additional assets and other members needed by Cargo in `inputs`. Configuration paths must be relative to the project. Prepare `Cargo.lock`, `go.sum` and other lockfiles first. Creating or changing them during compilation causes a fingerprint mismatch.
- Send sources only to trusted hosts. The scan can include untracked files and does not use `.gitignore` to decide what to send. It skips Git metadata, caches, managed outputs and `node_modules`. Regular inputs containing links, special files or restricted paths such as `.env`, `.npmrc` and private key names block transfer. Path checks cannot identify secrets in file contents. Configure the worker environment and credentials separately.
- `--test` and preparation steps run on the coordinator. With source sync, `--install` also runs the locked JS/TS install in the worker's temporary directory. Preinstall dependencies for existing checkouts. Node services require matching host targets and production dependencies. The request including sources and dependencies is limited to 2 GiB with up to 100,000 files per tree. With plain `--sync-source`, each target sends its complete inputs. Retries reuse the staged request.

#### Scheduling and recovery

| Option | Behavior |
| --- | --- |
| `--worker HOST:/path` | Repeat for multiple workers. Include `--worker local` to use the coordinator. `--jobs` limits build concurrency |
| `--doctor --worker ...` | Report each worker's `host`, `cpus`, tool versions, target status and errors. Overall success requires at least one capable worker for each task |
| `--schedule round-robin` | Default. Assign all tasks in plan order including downstream tasks. Skip tool probing |
| `--schedule smart` | Probe the pool once on the first cache miss. Skip unavailable or incompatible workers. Prefer untried workers, fewer failures, successful checks and native targets. Break ties by running tasks per CPU, previous assignments and declaration order |
| `--schedule dynamic` | Balance by slots, weights, recent durations and load. Automatic with a worker pool |
| `--worker-retries N` | Allow 0 to 5 extra attempts, default 1. Probe transport failures and remote tasks have separate budgets. Rotate workers and use exponential backoff when revisiting a worker. Set 0 to disable retries |
| `--worker-fallback` | Build once on the coordinator when no worker qualifies or attempts run out. Requires local tools |

Probes run in the worker base directory. They cannot guarantee the SDK, linker, matching NetbaUI runtime or full environment. SSH timeouts are two minutes for discovery and 30 minutes for a build attempt. Compilation, fingerprint, transport and integrity failures may all trigger retries. Use idempotent build scripts. Automatic retries never repeat local builds, publication or deployment.

`dependsOn` retains level ordering. Once all targets of a prerequisite succeed, the coordinator forwards verified snapshots of directly declared dependencies with the downstream job. The worker verifies file sets and digests and exposes them under `NETBA_DEPS_DIR/<member>/<target>`. This works with local hits, remote hits and fresh builds on other nodes. Workers need no direct connectivity to each other. A corrupt dependency fails that attempt. Failed tasks do not commit new products.

`build --check --json` previews `distribution` and round-robin `tasks[].worker` offline. Smart and dynamic assignments happen at execution. In build results `artifacts[].source` is `local`, `worker`, `cache` or `remote`. The last two set `cached: true`. `worker` records the successful remote destination. `attempts` includes local fallback and is zero for cache hits.

### Worker pools and dynamic scheduling

Prepare writable directories and matching Netba versions on trusted workers. Keep the pool file outside the project so worker addresses stay out of the source upload. This example builds a native project on a pool of two Linux workers and reuses the same target and namespace for release.

```sh
pool="$HOME/netba-workers.json"
netba build pool "$pool" add linux1 ci@build1:/srv/netba/jobs 2 3
netba build pool "$pool" add linux2 ci@build2:/srv/netba/jobs 2
netba build pool "$pool" list --json
netba build --worker-pool "$pool" --target linux-amd64 --doctor --json

netba build --worker-pool "$pool" --target linux-amd64 --jobs 4 \
  --sync-incremental --cache-namespace api-v1 --progress \
  --progress-file "$HOME/netba-$$.jsonl" --json \
  --cache-max-age 14 --cache-max-size 4096 --cache-max-entries 500
netba release --reuse-build --target linux-amd64 --cache-namespace api-v1
```

`add NAME ADDRESS [SLOTS [WEIGHT]]` creates the JSON file on first use. Use `local` or an SSH destination. Names and addresses must each be unique. Slots range from 1 to 64 and weights from 1 to 100. Both default to 1. Pool management works outside a project.

```sh
netba build pool "$pool" disable linux2
netba build pool "$pool" set linux2 4 2
netba build pool "$pool" enable linux2
netba build pool "$pool" remove linux2
```

- `--worker-pool FILE` selects dynamic scheduling and conflicts with `--worker` and other scheduling modes. Each invocation reads the pool once and skips disabled workers. Edits replace the file atomically and take effect on the next invocation. Use `--check` for an offline plan and `--doctor` to inspect capabilities.
- The scheduler considers capability, retry history and target compatibility, then weighs in-flight work, capacity, weight and recent completion times. Higher weights attract more work under equal conditions. Linux workers report one-minute load average times 1000 as `loadMilli` during probing and after successful jobs. Scheduling normalizes this by CPU count and works without this metric on other platforms.
- When all compatible workers are full, tasks wait for a free slot. `--jobs` limits overall concurrency and `slots` limits concurrency per worker within one invocation. Independent coordinators have separate quotas. With inline `--worker ... --schedule dynamic`, the detected CPU count supplies the slot limit.

### Incremental source sync

`--sync-incremental` includes the isolated build behavior of `--sync-source` and **retains source contents on trusted worker disks**. The worker checks existing files by SHA-256. The coordinator sends only missing or corrupt contents, once per digest. Each attempt queries its selected worker and recreates a private tree from a complete manifest, reflecting deletions, renames and executable bits. Dependency snapshots still travel in full. Manifests are limited to 32 MiB and expanded sources to 2 GiB.

The store lives under `.netba-cache/sources-v1/<namespace>/` in the worker directory. The namespace defaults to `default`. Use separate accounts and directories for access control. Use `--sync-source` alone for temporary storage. To measure source transfers independently of artifact hits, pass `--rebuild`.

### Live build progress and cache retention

Both `build` and `release` support `--progress` or `--progress=json` on stderr while `--json` writes the final result to stdout. For CI use `--progress-file FILE` to stream JSON Lines outside the project without compiler diagnostics. Supply a new path for each run, including when repeating the example.

- Records include `event`, `elapsedMs`, `completed` and `total`. Follow `attempt`, `retry`, `fallback`, `completed` and `taskFailed` per task. A `heartbeat` lists `active` tasks every five seconds. `finished` or `failed` marks the build phase outcome.
- On incremental `sync`, `files` counts source paths. `sentFiles` and `sentBytes` count deduplicated source bodies in the prepared request, excluding manifests, dependencies and SSH overhead. `pruned` reports local entries and bytes removed.
- Combine positive `--cache-max-age DAYS`, `--cache-max-size MIB` and `--cache-max-entries N` limits as needed. These enable incremental builds and conflict with `--no-cache`. Local pruning is off by default. With limits, successful build tasks trigger least-recently-used snapshot eviction while protecting all current targets and dependencies.
- Incremental source stores prune per namespace during source preparation. Defaults are seven days and 2 GiB. Specifying any limit replaces both defaults with the explicit limits. Entry counts refer to file digests on workers and snapshots locally. Active inputs and pending transfers can temporarily exceed limits. Shared artifact stores, toolchain caches and release directories have independent lifecycles.

### CI/CD shards and assembly

```sh
# Separate checkouts with the same store and namespace
netba build --target linux-amd64,linux-arm64 --shard 1/2 --cache-required --json
netba build --target linux-amd64,linux-arm64 --shard 2/2 --cache-required --json

# Fresh checkout after every producer succeeds
netba release --target linux-amd64,linux-arm64 --reuse-build --json
```

Build-only `--shard I/N` partitions selected tasks round-robin in plan order. Indices start at one. The shard count cannot exceed the selected task count. Each shard retains all targets of required prerequisites, so shared upstream tasks may repeat. Use identical explicit targets, versions and configuration across jobs. Avoid `host` on mixed runners. Write redirected reports outside the checkout. For pipeline-specific provenance use a dedicated object directory or include the commit in the namespace.

The [GitHub Actions workflow](../.github/workflows/ci.yml) runs the [fixture](../tests/cache-ci.sh) on two Linux architectures. A fresh job merges the two object directories, removes compilers from PATH, assembles both executable files using strict reuse and verifies their checksums. No persistent service is required.

## Outputs and failures

Except for standalone NetbaUI, the output root follows `--out-dir`, `build.outDir`, then `build/`. Keep this directory separate from script outputs. If a frontend script already writes to `build/`, use `netba build --out-dir products`.

```text
build/
  build.json
  api/linux-amd64/release/api
  api/linux-arm64/release/api
  web/web/release/index.html
  admin/web/release/netbaui-manifest.json
```

`build.json` matches the successful `--json` result. Its `artifacts` cover only this invocation. Each `path` is relative to the output root and points to an executable, site or service directory. `size` is the file size or total file bytes in that directory. Tool logs go to stderr. Failures exit nonzero and report `error` with `--json`.

Builds and releases share `.netba-release.lock`. Outputs are staged on the same filesystem and installed after all tasks succeed, with the report committed last. Only selected project, target and profile directories are replaced. Preserve the `.release.netba.json` and `.debug.netba.json` ownership records next to those directories. Unmanaged directories, unexpected files and symlinks block replacement. Rebuilding overwrites previously tracked files. Avoid editing generated files.

A failed task stops new work and waits for active workers. Installation failures trigger a reverse sequence of moves. Forced termination can interrupt a multi-directory update. External caches, dependencies and script outputs are not rolled back. Ignore `.netba-cache/`, `build/` and `.netba-release.lock` in version control. `netba clean` remains UI-specific.
