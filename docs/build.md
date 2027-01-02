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

# Test first and then build in parallel
netba build --test --all --json
```

- Put `type`, `rust`, `go` or `node` at the root for a single project. Workspaces configure members inline under `projects` with unique names and directories. Member build description files are not read recursively. Each project must maintain its own script output directory.
- Native targets follow `--target`, member `targets`, root `build.targets`, then the host. `--all` conflicts with `--target`. Root `jobs` and `targets` are accepted alternatives to `build.jobs` and `build.targets`. Do not set the same option twice. `release` shares targets and concurrency but always uses the release profile and its own output rules.
- Linux, macOS and Windows accept amd64 and arm64. Rust also supports `linux-amd64-musl`, `linux-arm64-musl` and `windows-amd64-gnu`. `host` selects the current platform. Aliases include `macos` for `darwin`, `win` for `windows`, `x86_64` and `x64` for `amd64` and `aarch64` for `arm64`. Prepare Rust target libraries, linkers and SDKs in advance. Go cross builds disable CGO by default. Enabling CGO requires a cross C compiler. See the [target matrix](release.md#targets-and-parallel-builds).
- `--jobs` accepts 1 to 64 and defaults to the smaller of available CPUs and 4, capped at the task count. `--test` runs once per project on the host. Target builds start after all preparation succeeds. Parallel jobs share CPU budgets for Cargo and Go. Native caches are reused. Results stay in plan order.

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

A failed task stops new work and waits for active workers. Installation failures trigger a reverse sequence of moves. Forced termination can interrupt a multi-directory update. External caches, dependencies and script outputs are not rolled back. Ignore `build/` and `.netba-release.lock` in version control. `netba clean` remains UI-specific.
