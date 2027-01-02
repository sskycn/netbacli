# Local releases

[简体中文](release.zh-CN.md) · [Command reference](commands.md) · [Distribution, installation and rollback](distribution.md)

Run `netba release` in a trusted project or select one with `--project DIR`. Cross-compile Rust and Go in parallel, publish workspaces, or package static sites and Node services. No Git tags, uploads or remote activations are performed.

```sh
netba release --check --json
netba release
netba release releases/rc1 --release-version 1.2.0-rc.1 --archive zip
netba release --project ./backend --type go --test --no-archive
```

`--check` reads configuration, manifests and available Git metadata. It shows the target, format and planned external commands without creating directories, locking, installing dependencies or running builds or tests. It does not verify tool availability or destination permissions. Actual builds can run project and dependency code.

## Project selection

`--type` overrides the configured `type`. Automatic detection examines only the selected root. Resolve ambiguous matches explicitly. External projects use tools on PATH and need no UI runtime.

| Type | Marker | Output |
| --- | --- | --- |
| `rust` | Cargo.toml | Release binaries reported by Cargo. Use Cargo with `--target=host-tuple` support. A Cargo.lock in the selected root enables `--locked` by default. |
| `go` | go.mod | One main package. Prefer root main.go, then a single cmd/*/main.go, otherwise build the root. Select one of multiple commands with `go.main`. Defaults to `-trimpath -ldflags="-s -w"`. |
| `js`, `ts` | package.json, plus tsconfig.json for TS | Run the build script and collect the contents of dist by default. The script handles TypeScript compilation. |
| `netbaui` | netbaui.config.json | Verified site and netbaui-manifest.json. UI options such as `--ssr FILE` still apply. |

`--test` runs Cargo tests, `go test ./...` or the package manager's test script before the build. Node projects select npm, pnpm, Yarn or Bun using `node.packageManager`, then package.json's `packageManager`, then lockfiles, defaulting to npm. Resolve conflicting lockfiles explicitly. Dependencies are reused unless `--install` requests a locked install before tests and builds. npm uses `ci`, modern Yarn uses `install --immutable`, and other managers use `install --frozen-lockfile`. Declare Yarn 1 with `yarn@1.x` in package.json.

Use a dedicated public output tree for JS/TS. The script must remove stale files. Netba collects existing files there. Keep the release directory separate from build outputs and included paths.

## Configuration

Release prefers `netba.release.json` at the project root and falls back to the [shared build configuration](build.md) in `netba.json`. It loads one file and ignores `build.profile` and `build.outDir` for release builds. Replace it with `--release-config FILE`. Paths are relative to the selected root. UI `--config FILE` still selects a UI configuration and resolves explicit site output relative to it. Unknown fields and incompatible provider settings fail.

```json
{
  "schemaVersion": 1,
  "type": "rust",
  "name": "gateway",
  "version": "auto",
  "rust": {
    "package": "gateway",
    "bins": ["gateway"],
    "features": ["production"],
    "locked": true
  },
  "include": ["README.md", "config.example.json"],
  "archive": "auto",
  "checksum": true
}
```

Select a workspace package with `rust.package`. Empty `bins` builds all selected binary targets. If the version is declared only in a member manifest, pass its directory to `--project` or specify the version explicitly. Keep using `node scripts/build.mjs --pack` for the complete Netba CLI kit. The generic Rust provider collects binaries and explicit includes.

### Go

```json
{
  "type": "go",
  "go": {
    "main": "./cmd/gateway",
    "cgo": false,
    "trimpath": true,
    "ldflags": ["-s", "-w", "-X", "main.version=${version}"]
  }
}
```

`ldflags` replaces the defaults and supports `${name}` and `${version}`. Omit `cgo` to retain the Go environment on host builds.

### JavaScript and TypeScript

```json
{
  "type": "ts",
  "node": {
    "kind": "static",
    "packageManager": "pnpm",
    "buildScript": "build",
    "output": "dist"
  }
}
```

## Targets and parallel builds

```sh
netba release --target linux-amd64,linux-arm64,windows-amd64 --jobs 3
netba release --all --check --json
netba release --only api,web --jobs 2
netba release --only api,worker --project-target api=linux-armv7,linux-riscv64 --project-target worker=host --jobs 3
```

Set `"targets": ["linux-amd64", "linux-arm64"]` for a single project. The default builds all configured targets or the host when none are set. Use `--all` to require an explicit target list for every selected native project in CI. A comma-separated `--target` overrides configuration and conflicts with `--all`.

| Target names | Rust | Go |
| --- | --- | --- |
| `linux-` plus amd64, arm64, 386, armv5, armv6, armv7, riscv64, loong64, ppc64, ppc64le, s390x | GNU | Yes |
| Previous row except s390x, with `-musl` appended | musl | No |
| `linux-` plus mips, mipsle, mips64, mips64le | No | Yes |
| `darwin-` plus amd64, arm64 | Apple Darwin | Yes |
| `windows-` plus amd64, arm64, 386 | MSVC | Yes |
| `windows-amd64-gnu`, `windows-386-gnu` | GNU | No |
| `freebsd-` plus amd64, arm64, 386 | FreeBSD | Yes |
| `android-` plus arm64, armv7, amd64, 386 | Android | Yes |
| `wasm32-wasi`, `wasm32-web` | wasm32-wasip1, wasm32-unknown-unknown | wasip1/wasm, js/wasm |

Run `netba build --list-targets` for exact mappings. Aliases include `macos`, `win`, `x86_64`, `x64`, `aarch64`, `i686`, `armv7l` and `riscv64gc`. Use `host` for the current platform. Go uses `GOARCH=arm` with `GOARM=5`, `6` or `7` for armv5, armv6 and armv7 respectively. Rust uses Cargo's host-tuple on the host. Prepare standard libraries, linkers, SDKs and dependencies before cross-compiling.

`--project-target` overrides `--target` for the named Rust or Go member and conflicts with `--all`. To inspect a release configuration, run `netba build --doctor --build-config netba.release.json` with the same member and target options. See [toolchain settings](build.md#targets-and-toolchain-checks), [Rust platform support](https://doc.rust-lang.org/rustc/platform-support.html) and [Go architecture settings](https://go.dev/doc/install/source).

`--jobs` overrides `jobs` and accepts 1 through 64. The default is the smaller of the available CPU count and four, capped at the task count. Use one to debug serially. Parallel tasks share a CPU budget for Cargo and Go. Parallel Cargo builds use independent caches under `target/netba-release/<target>/<project>/`, with CARGO_TARGET_DIR replacing target if set. The first parallel build populates those caches.

## Reusing build products

```sh
netba build --release --incremental --only api --test
netba release --reuse-build --only api --release-version 2.1.0
```

Use the same workspace, release profile and targets. If both configuration files exist, pass `--build-config netba.release.json` to the build. Strict reuse requires verified cache hits for every target and prerequisite. A miss aborts without compiling or installing the version directory. Omit `--install` and `--test` in this mode. Use `release --incremental` to build missing products automatically.

Each invocation collects `include` files and generates fresh archives, `release.json` and checksums. A version used only for naming can change. Versions embedded in Go linker arguments must match the build. See [incremental builds and dependencies](build.md#incremental-builds-and-dependencies).

For cross-machine reuse, run `netba release --reuse-build --remote-cache ci@cache:/srv/objects --cache-namespace store-v1` in a fresh checkout with matching targets. Ordinary releases support `--worker`, `--sync-source`, `--schedule smart` and `--worker-retries N` for all dependency levels. Retries apply to the build phase only. See [remote caching and distributed builds](build.md#remote-caching-and-distributed-builds).

For a fresh build with a managed pool use `netba release --worker-pool "$HOME/netba-workers.json" --sync-incremental --progress --cache-max-age 14`. [Pool scheduling and cache limits](build.md#worker-pools-and-dynamic-scheduling) apply to the build phase. This retains source contents on trusted workers. Set the same `--cache-namespace` when reusing a previous build.

## Workspace releases

Put one `netba.release.json` in the workspace root. This example produces two Go packages, a Rust package, a static site and a host Node service.

```json
{
  "schemaVersion": 1,
  "name": "store",
  "version": "2.1.0",
  "jobs": 3,
  "targets": ["linux-amd64", "linux-arm64"],
  "projects": [
    {"name": "api", "path": "backend", "type": "go", "go": {"main": "./cmd/api"}},
    {"name": "worker", "path": "worker", "type": "rust", "targets": ["linux-arm64-musl"]},
    {"name": "web", "path": "frontend", "type": "ts", "node": {"output": "dist"}},
    {"name": "events", "path": "events", "type": "js", "node": {"kind": "server", "entry": "server.js"}}
  ]
}
```

- Give each member a unique `name` and its own relative `path` below the root. Omit `type` to detect it in that directory. Declare provider options directly in the list. Child release configuration files are not read. Use independent scripts and separate build directories.
- Set version, jobs and checksum at the root. Native targets follow CLI, member, root, then host priority. Static sites and Node services build once. `--only` builds selected members and their prerequisites, packaging only the selected members. Peers retain declaration order. Top-level `--type` is for single projects.
- `--install` applies to selected JS/TS projects. Tests run once per project on the host. Each level waits for its own preparation steps. A failure stops new tasks, waits for active processes and discards staging. External tools retain their dependencies, caches and workspace changes.
- All members share a new directory, `release.json` and checksum list. Archives go under `<member>/`, loose files under `<member>/<target>/`. Loose files for one project with multiple targets are grouped by target only. Single-target projects keep their original layout. The built-in compiler verifies workspace NetbaUI sites before packaging or publishing under `<member>/web/`. The destination appears only on complete success.

## Node services

```json
{
  "type": "ts",
  "node": {
    "kind": "server",
    "entry": "dist/server.js",
    "output": "dist",
    "buildScript": "build"
  },
  "include": ["views", "config.example.json"]
}
```

Extract into an empty directory and run `node .` with a compatible Node.js runtime. Services carry the host platform label. Native add-ons also need matching system libraries and Node ABI. Build on each deployment platform.

`entry` is a project-relative js, cjs or mjs file. It defaults to package.json main, then index.js in the output directory, or server.js and index.js for unbuilt projects. If a build script exists it runs by default and preserves the dist directory structure. Plain JS can omit a build step. List additional source files, templates and runtime assets in `include`. The runtime package.json points main at the entry and drops development dependencies and original scripts. Conventional entry names receive a start script.

Netba resolves installed production, transitive and peer dependencies in node_modules. Missing required packages fail the release. Absent optional dependencies are skipped. Workspace members may use hoisted packages. Package directory links must resolve inside workspace node_modules, including local pnpm virtual stores. Other symlinks, external workspace source links and PnP without node_modules are unsupported. Include additional dynamically loaded files explicitly. Keep installed dependencies consistent with the lockfile.

## Versions and files

Version priority is `--release-version`, configured `version`, root package version, exact Git tag without its leading v, `dev-<first eight commit characters>`, then `dev`. Use `auto` for discovery. `--version` prints the CLI version. Names and versions accept ASCII letters, digits, dots, plus, underscore and hyphen. Avoid a leading dot or hyphen and a trailing dot.

The default directory is `releases/v<VERSION>/`. A positional directory overrides it. External projects produce `<name>-<version>-<target>.tar.gz`, with ZIP as the default for Windows binaries. Static assets use target web. Override the format with `--archive auto|tar.gz|zip|none`. Use `--no-archive` for loose files.

- `release.json` contains name, version, type, commit and each artifact's file, format, target, size and SHA-256. `--json` prints the same report to stdout. External tool logs go to stderr.
- Run `sha256sum -c checksums.sha256` from the release directory. Setting `checksum` to false omits only this file.
- `include` accepts relative project files and directories without globs. Links and conflicting paths are rejected. Common private key and credential names, .env, .env.*, .git and node_modules are filtered. Review files before distribution because filename filters cannot identify all sensitive data.
- External releases serialize on `.netba-release.lock`. Keep this file and ignore it and releases/ in version control. Staged outputs are installed together without replacing existing destinations. Failed releases clean up staging and retain external tool caches and build directories.

Standalone NetbaUI retains its site layout, manifest and report. `netba ui release DIR` and `netba package DIR` always use the UI workflow and require an existing parent.
